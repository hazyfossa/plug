use proc_macro2::TokenStream;
use quote::{format_ident, quote};
use syn::{Ident, ImplItem, ItemImpl, Path, Result, Signature, Type, parse_quote};

use crate::{
    amyhow, bail,
    interface::AssocType,
    method::{CallTarget, Determinant, Method, MethodArg},
    parse::PathExt,
};

use super::{Dispatched, current_tag_sig, interface_method, invalid_tag_fallback};

// Inline storage capacity (bytes) when the interface does not set `inline = N`.
// Impls that fit are stored in place; larger ones fall back to the heap.
const DEFAULT_INLINE: usize = 128;

// The interface-facing type of an argument: associated-type arguments surface as
// their erased container, everything else keeps its own type.
fn interface_arg_ty(arg: &MethodArg) -> Type {
    if let Some(assoc) = arg.assoc() {
        parse_quote!(#assoc)
    } else {
        arg.ty.clone()
    }
}

// A stateful method's mirror signature. Async methods return a lifetime-carrying
// erased future (they borrow the receiver); everything else matches the interface
// signature, which already binds `Self`/`Self::Assoc` to the erased carriers.
fn mirror_sig(method: &Method, shared: bool) -> Signature {
    if method.is_async() {
        let name = &method.name;
        let mutability = &method.receiver().unwrap().mutability;
        let args = method.arguments(CallTarget::Interface);
        let ret = &method.ret;
        if shared {
            parse_quote! {
                fn #name<'a>(&'a #mutability self, #args) -> ::plug::future::BoxFutureSend<'a, #ret>
            }
        } else {
            parse_quote! {
                fn #name<'a>(&'a #mutability self, #args) -> ::plug::future::BoxFuture<'a, #ret>
            }
        }
    } else {
        method.signature(CallTarget::Interface)
    }
}

// Unwrap each associated-type argument from its erased container down to the
// impl's own concrete type, which the blanket bridge knows as `__T::Assoc`.
fn assoc_unwraps(method: &Method) -> TokenStream {
    let lets = method.assoc_args().map(|(arg, assoc)| {
        quote! {
            let #arg = #arg.inner
                .downcast::<<__T as Interface>::#assoc>()
                .expect("Associated type variant does not match the dispatch target");
        }
    });
    quote! { #(#lets)* }
}

fn bridge_method(method: &Method, shared: bool) -> TokenStream {
    let sig = mirror_sig(method, shared);
    let name = &method.name;
    let inputs = method.inputs(CallTarget::Interface);
    let unwraps = assoc_unwraps(method);

    let call = quote! { <__T as Interface>::#name(self, #inputs) };
    let body = if method.is_async() {
        quote! { #unwraps ::std::boxed::Box::pin(#call) }
    } else {
        quote! { #unwraps #call }
    };
    quote! { #sig { #body } }
}

// Object forwards a stateful method straight into the erased mirror trait object.
fn object_method(method: &Method) -> TokenStream {
    let call = method.call(CallTarget::Interface, &parse_quote!(self.inner));
    interface_method(method, quote! { #call })
}

// A registry call returns a value (or a 'static erased future for async statics).
fn await_if_async(method: &Method, call: TokenStream) -> TokenStream {
    if method.is_async() {
        quote! { #call.await }
    } else {
        call
    }
}

// The fn-pointer type stored in the registry for a static method. The determinant
// (an assoc container) is passed explicitly; async statics return a 'static
// erased future since their arguments are owned.
fn registry_fn_type(method: &Method, shared: bool) -> Type {
    let ret = &method.ret;
    let ret: Type = if method.is_async() {
        if shared {
            parse_quote!(::plug::future::DynAsyncMethodSend<#ret>)
        } else {
            parse_quote!(::plug::future::DynAsyncMethod<#ret>)
        }
    } else {
        ret.clone()
    };

    let params: Vec<Type> = match &method.determinant {
        Determinant::Tag => method.args().iter().map(interface_arg_ty).collect(),
        Determinant::Assoc { assoc, arg } => {
            let mut params: Vec<Type> = vec![parse_quote!(#assoc)];
            params.extend(
                method
                    .args()
                    .iter()
                    .filter(|a| a.ident() != arg)
                    .map(interface_arg_ty),
            );
            params
        }
        Determinant::SelfValue => unreachable!("stateful methods are not registered"),
    };

    parse_quote!(fn(#(#params),*) -> #ret)
}

// A tag-dispatched static becomes a method on Tag that looks up its registration.
fn tag_method(method: &Method) -> TokenStream {
    let name = &method.name;
    let inputs = method.inputs(CallTarget::Interface);
    let call = quote! { (registration(self).#name)(#inputs) };
    interface_method(method, await_if_async(method, call))
}

// An assoc-dispatched static becomes a method on the assoc container.
fn assoc_method(method: &Method) -> TokenStream {
    let name = &method.name;
    let inputs = method.inputs(CallTarget::Interface);
    let call = quote! { (registration(self.tag).#name)(self, #inputs) };
    interface_method(method, await_if_async(method, call))
}

#[cfg(feature = "dyn")]
fn is_supported() -> bool {
    true
}
#[cfg(not(feature = "dyn"))]
fn is_supported() -> bool {
    false
}

pub fn dispatch(
    name: &Ident,
    methods: &[Method],
    assoc_types: &[AssocType],
    assume_unique: bool,
    shared: bool,
    inline: Option<usize>,
) -> Result<TokenStream> {
    if !is_supported() {
        bail!(=> "Not supported: current cargo tree does not enable plug/dyn feature")
    }

    let cap = inline.unwrap_or(DEFAULT_INLINE);

    let shared_bounds = if shared {
        quote! { + Send + Sync }
    } else {
        quote! {}
    };
    let dyn_object_bounds = if shared {
        quote! { , bounds = Send + Sync }
    } else {
        quote! {}
    };
    let dyn_utils: syn::Path = parse_quote!(::plug::__codegen::dyn_utils);
    let storage: Type = parse_quote!(#dyn_utils::storage::RawOrBox<#cap>);

    // Erased carriers store their tag, so the getter just reads the field.
    let current_tag = {
        let sig = current_tag_sig();
        quote! { #sig { self.tag } }
    };

    let dispatched = Dispatched::new(methods);

    // By-value (and other typed) receivers cannot be expressed on a
    // dyn-compatible mirror; only borrowed receivers dispatch here.
    for method in &dispatched.stateful {
        if !matches!(
            method.receiver().unwrap().kind,
            syn::ReceiverKind::Reference(..)
        ) {
            bail!(method.name => "By-value `self` receivers are not supported with dynamic dispatch");
        }
    }

    let mirror_methods = dispatched.stateful.iter().map(|m| mirror_sig(m, shared));
    let bridge_methods = dispatched.stateful.iter().map(|m| bridge_method(m, shared));
    let object_methods = dispatched.stateful.iter().map(|m| object_method(m));

    let mirror = quote! {
        #[#dyn_utils::dyn_object(crate = #dyn_utils #dyn_object_bounds)]
        pub trait Mirror {
            #(#mirror_methods ;)*
        }

        impl<__T: Interface #shared_bounds + 'static> Mirror for __T {
            #(#bridge_methods)*
        }
    };

    let object = quote! {
        pub struct Object {
            tag: Tag,
            inner: #dyn_utils::DynObject<dyn Mirror #shared_bounds, #storage>,
        }

        impl Object {
            #current_tag
            #(#object_methods)*
        }

        impl<__T: Interface + ::plug::Tagged<Descriptor> #shared_bounds + 'static> From<__T> for Object {
            fn from(value: __T) -> Self {
                Self {
                    tag: <__T as ::plug::Tagged<Descriptor>>::TAG,
                    inner: #dyn_utils::DynObject::new(value),
                }
            }
        }
    };

    let assoc_products = assoc_types.iter().map(|assoc| {
        let assoc_name = &assoc.name;
        let methods = dispatched.assoc_for(assoc_name).map(|m| assoc_method(m));
        quote! {
            pub struct #assoc_name {
                tag: Tag,
                inner: #dyn_utils::DynObject<dyn ::core::any::Any #shared_bounds, #storage>,
            }

            impl #assoc_name {
                #current_tag

                // Wraps a concrete impl's associated value; impls call this from
                // their generated `From` impls (which live in other modules).
                pub fn from_impl<__T: Interface + ::plug::Tagged<Descriptor> #shared_bounds + 'static>(
                    value: __T::#assoc_name,
                ) -> Self {
                    Self {
                        tag: <__T as ::plug::Tagged<Descriptor>>::TAG,
                        inner: #dyn_utils::DynObject::new(value),
                    }
                }

                // Recovers the concrete associated value; used by impl-side
                // registration closures, which live in other modules.
                #[doc(hidden)]
                pub fn __downcast<__V: ::core::any::Any>(self) -> __V {
                    self.inner
                        .downcast::<__V>()
                        .expect("Associated type variant does not match the dispatch target")
                }

                #(#methods)*
            }
        }
    });

    let reg_fields = dispatched
        .tag
        .iter()
        .chain(dispatched.assoc.iter())
        .map(|m| {
            let field = &m.name;
            let ty = registry_fn_type(m, shared);
            quote! { pub #field: #ty, }
        });

    // Tie the section statics to the interface trait's source location so that
    // link-section derives distinct section names for different interfaces.
    let registry_ident = Ident::new("REGISTRY", name.span());
    let tags_ident = Ident::new("TAGS", name.span());
    let link_section: syn::Path = parse_quote!(::plug::__codegen::link_section);

    let registry = quote! {
        pub struct Registration {
            pub tag: Tag,
            #(#reg_fields)*
        }

        #[#link_section::section(typed)]
        pub static #registry_ident: #link_section::TypedSection<Registration>;

        #[#link_section::section(typed)]
        pub static #tags_ident: #link_section::TypedSection<Tag>;
    };

    let lookup = dispatched.has_statics().then(|| {
        let fallback = invalid_tag_fallback(assume_unique);
        quote! {
            fn registration(tag: Tag) -> &'static Registration {
                for r in REGISTRY.as_slice() {
                    if r.tag == tag {
                        return r;
                    }
                }
                #fallback
            }
        }
    });

    let tag_methods = dispatched.tag.iter().map(|m| tag_method(m));
    let tag_impl = (!dispatched.tag.is_empty()).then(|| {
        quote! {
            impl Tag {
                #(#tag_methods)*
            }
        }
    });

    let content = quote! {
        #mirror
        #object
        #(#assoc_products)*
        #registry
        #lookup
        #tag_impl

        pub fn all() -> &'static [Tag] {
            TAGS.as_slice()
        }
    };

    Ok(content)
}

// The registry entry initializer for one static method: a fn pointer (tag
// determinant) or a non-capturing closure that downcasts erased assoc arguments
// back to the impl's concrete types before forwarding the call.
fn dyn_static_field(method: &Method, object: &Path, interface: &Path, shared: bool) -> Result<TokenStream> {
    let name = &method.name;
    let iface = quote! { <#object as #interface::Interface> };
    let args = method.args();
    let call_inputs: Vec<Ident> = args.iter().map(|a| a.ident().clone()).collect();
    let async_ = method.is_async();

    let call = quote! { #iface::#name(#(#call_inputs),*) };
    let call = if async_ {
        if shared {
            quote! { ::plug::future::DynAsyncMethodSend::Deferred(::std::boxed::Box::pin(#call)) }
        } else {
            quote! { ::plug::future::DynAsyncMethod::Deferred(::std::boxed::Box::pin(#call)) }
        }
    } else {
        call
    };

    let field = match &method.determinant {
        Determinant::Tag => {
            if async_ {
                quote! { #name: |#(#call_inputs),*| #call, }
            } else {
                quote! { #name: #iface::#name, }
            }
        }
        Determinant::Assoc { arg, .. } => {
            let mut params: Vec<Ident> = vec![arg.clone()];
            params.extend(
                args.iter()
                    .filter(|a| a.ident() != arg)
                    .map(|a| a.ident().clone()),
            );
            let downcasts = args.iter().filter_map(|a| {
                a.assoc().map(|assoc| {
                    let id = a.ident();
                    quote! { let #id = #id.__downcast::<#iface::#assoc>(); }
                })
            });
            quote! { #name: |#(#params),*| { #(#downcasts)* #call }, }
        }
        Determinant::SelfValue => unreachable!("stateful methods are not registered"),
    };

    Ok(field)
}

// Submits this impl into the interface's link-section registry (one entry per
// impl, holding its tag plus a fn pointer per static method) and tag set, and
// generates the `From` impls that wrap concrete associated values.
pub fn dyn_registration(
    object: &Path,
    interface: &Path,
    tag_type: &TokenStream,
    assoc_names: &[Ident],
    item_impl: &mut ItemImpl,
    shared: bool,
) -> Result<TokenStream> {
    let tag_expr = quote! { <#object as ::plug::Tagged<#interface::Descriptor>>::TAG };

    let mut static_fields = Vec::new();
    for item in &mut item_impl.items {
        if let ImplItem::Fn(func) = item {
            let method = Method::from_impl(func, assoc_names)?;
            if method.receiver().is_none() && method.requires_dispatch() {
                static_fields.push(dyn_static_field(&method, object, interface, shared)?);
            }
        }
    }

    // Include the interface name: one type may implement several interfaces in
    // the same module.
    let iface_name = interface.last_ident()?;
    let obj_name = object.last_ident()?;
    let reg_ident = format_ident!("__plug_reg_{iface_name}_{obj_name}");
    let tag_ident = format_ident!("__plug_tag_{iface_name}_{obj_name}");
    let link_section = quote! { ::plug::__codegen::link_section };

    let registry = quote! {
        #[allow(non_upper_case_globals)]
        #[#link_section::in_section(#interface::REGISTRY)]
        static #reg_ident: #interface::Registration = #interface::Registration {
            tag: #tag_expr,
            #(#static_fields)*
        };

        #[allow(non_upper_case_globals)]
        #[#link_section::in_section(#interface::TAGS)]
        const #tag_ident: #tag_type = #tag_expr;
    };

    let froms = assoc_names
        .iter()
        .map(|assoc| {
            let concrete = item_impl
                .items
                .iter()
                .find_map(|item| match item {
                    ImplItem::Type(t) if &t.ident == assoc => Some(t.ty.clone()),
                    _ => None,
                })
                .ok_or_else(|| amyhow!(assoc => "associated type `{assoc}` is not set"))?;

            Ok(quote! {
                impl From<#concrete> for #interface::#assoc {
                    fn from(value: #concrete) -> Self {
                        #interface::#assoc::from_impl::<#object>(value)
                    }
                }
            })
        })
        .collect::<Result<Vec<_>>>()?;

    Ok(quote! { #registry #(#froms)* })
}

#[cfg(test)]
mod tests {
    use super::*;
    use syn::{TraitItemFn, parse_quote};

    fn ident(name: &str) -> Ident {
        Ident::new(name, proc_macro2::Span::call_site())
    }

    fn method(item: TraitItemFn) -> Method {
        let mut item = item;
        Method::from_trait(&mut item, &[]).unwrap()
    }

    fn dispatch_with(methods: &[Method], shared: bool, inline: Option<usize>) -> TokenStream {
        dispatch(&ident("Test"), methods, &[], false, shared, inline).unwrap()
    }

    #[test]
    fn emits_mirror_object_and_registry() {
        let methods = [
            method(parse_quote! { fn value(&self) -> u64; }),
            method(parse_quote! { fn make(x: u64) -> Self; }),
        ];
        let tokens = dispatch_with(&methods, false, None);
        let file: syn::File = syn::parse2(tokens).unwrap();

        let has_trait = file
            .items
            .iter()
            .any(|i| matches!(i, syn::Item::Trait(t) if t.ident == "Mirror"));
        let has_object = file
            .items
            .iter()
            .any(|i| matches!(i, syn::Item::Struct(s) if s.ident == "Object"));
        let registration = file
            .items
            .iter()
            .find_map(|i| match i {
                syn::Item::Struct(s) if s.ident == "Registration" => Some(s),
                _ => None,
            })
            .expect("Registration struct");

        assert!(has_trait, "mirror trait emitted");
        assert!(has_object, "Object emitted");
        // the tag-dispatched static becomes a registry fn-pointer field
        assert!(
            registration
                .fields
                .iter()
                .any(|f| matches!(&f.ident, Some(id) if id == "make"))
        );
    }

    #[test]
    fn stateful_methods_stay_out_of_the_registry() {
        let methods = [method(parse_quote! { fn value(&self) -> u64; })];
        let tokens = dispatch_with(&methods, false, None);
        let file: syn::File = syn::parse2(tokens).unwrap();
        let registration = file
            .items
            .iter()
            .find_map(|i| match i {
                syn::Item::Struct(s) if s.ident == "Registration" => Some(s),
                _ => None,
            })
            .unwrap();
        // no fn pointer for the stateful method (tag is the only field)
        assert!(
            !registration
                .fields
                .iter()
                .any(|f| matches!(&f.ident, Some(id) if id == "value"))
        );
    }

    #[test]
    fn shared_adds_send_sync_and_inline_sets_capacity() {
        let methods = [method(parse_quote! { fn value(&self) -> u64; })];
        let tokens = dispatch_with(&methods, true, Some(64)).to_string();
        assert!(tokens.contains("Send + Sync"));
        assert!(tokens.contains("RawOrBox < 64"));
    }

    #[test]
    fn by_value_self_is_rejected() {
        let methods = [method(parse_quote! { fn consume(self) -> u64; })];
        let err = dispatch(&ident("Test"), &methods, &[], false, false, None).unwrap_err();
        assert!(err.to_string().contains("By-value"), "{err}");
    }
}
