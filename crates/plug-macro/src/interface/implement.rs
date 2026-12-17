use proc_macro2::TokenStream;
use quote::{ToTokens, format_ident, quote};
use syn::{
    Ident, ImplItem, ImplItemFn, ItemImpl, Path, Result, Signature, Type, parse_quote,
    spanned::Spanned,
};

use crate::{
    TokenDef, bail,
    interface::{InterfaceMeta, Mode, dispatch::dynamic::dyn_registration},
    meta_passing::{RawImport, import},
    method::{CallTarget, FnKind, Method},
    parse::{Many, PathExt, Tokens, parse},
};

pub fn const_redirect(name: &Ident) -> Ident {
    format_ident!("__const_{}", name)
}

pub fn registered_module_object_marker(interface: &Ident) -> Ident {
    format_ident!("registered_{interface}_impl_for_this_module")
}

struct Impl {
    interface: Path,
    object: Path,
    inherents: Vec<TokenStream>,
    methods: Vec<Signature>,
}

impl Impl {
    fn new(interface: Path, object: Path) -> Self {
        Self {
            interface,
            object,
            inherents: Vec::new(),
            methods: Vec::new(),
        }
    }

    fn copy_to_inherent(&mut self, func: &ImplItemFn) {
        let mut inherent = func.clone();

        inherent.vis = parse_quote!(pub(crate)); // TODO: consider the implications of this
        inherent.attrs.push(parse_quote!(#[doc(hidden)]));
        inherent.sig.ident = const_redirect(&func.sig.ident);
        inherent.sig.constness = Some(TokenDef![const]);

        self.inherents.push(inherent.to_token_stream());
    }

    fn register_method(&mut self, func: &mut ImplItemFn) -> Result<()> {
        let method = Method::from_impl(func, &[])?;

        if matches!(method.fn_kind, FnKind::Const) {
            self.copy_to_inherent(func);

            let call = method.call_via_self(CallTarget::Impl);
            func.block = parse_quote!({ #call });
        };

        Ok(())
    }

    fn codegen(self, input: ItemImpl, tag: TokenStream) -> Result<TokenStream> {
        let Self {
            interface,
            object,
            inherents,
            methods,
        } = self;

        let ctx = Context {
            object: object.clone(),
            interface,
            tag: tag.into(),
            item_impl: input,
            impl_methods: methods.into(),
        };

        let meta = ctx.interface.join(format_ident!("__meta"));
        let cons = import([meta], ctx, finish_import)?;

        let inherent_impl = (!inherents.is_empty()).then(|| {
            quote! {
                impl #object {
                    #(#inherents)*
                }
            }
        });

        let content = quote! {
            #cons
            #inherent_impl
        };

        Ok(content)
    }
}

parse!(
    struct Context {
        object: Path,
        interface: Path,
        tag: Tokens,
        item_impl: ItemImpl,
        impl_methods: Many<Signature>,
    }
);

fn interface_from_impl(input: &ItemImpl) -> Option<Path> {
    let (path, _) = input.trait_.as_ref()?;

    if path.segments.len() < 2 || path.segments.last()?.ident != "Interface" {
        return None;
    }

    let mut path = path.clone();
    path.segments.pop();
    path.segments.pop_punct();

    Some(path)
}

pub fn register_impl(tag: TokenStream, mut input: ItemImpl) -> Result<TokenStream> {
    let interface = match interface_from_impl(&input) {
        Some(x) => x,
        None => bail!(=> "This macro only makes sense for interface implementations"),
    };

    // NOTE: the following code does not actually check if the path resolves to a thing
    // that implements "plug::Object". It only saves downstream code from working with
    // obviously wrong inputs (since, for example, plug::Object will surely never be
    // implemented for a slice or tuple)
    let object = match &*input.self_ty {
        Type::Path(x) => x.path.clone(),
        other => bail!(other => "Interfaces can only be implemented on objects"),
    };

    let tag = (!tag.is_empty())
        .then_some(tag)
        .unwrap_or(object.require_ident()?.to_string().to_token_stream());

    let mut impl_ = Impl::new(interface, object);

    for item in &mut input.items {
        if let ImplItem::Fn(func) = item {
            impl_.register_method(func)?
        }
    }

    // The impl and its TAG const are emitted in the meta-import continuation,
    // where interface defaults and `unsafe_assume_unique` are known.
    impl_.codegen(input, tag)
}

// Terminal import continuation: decode the captured `Context` and the gathered
// interface meta, then finish registering the impl. A pure fn so the terminal
// `__import_advance` step can re-invoke it without proc-macro-server state.
pub fn finish_import(raw: RawImport) -> Result<TokenStream> {
    if raw.aux_starts_with("__plug_interface") {
        return super::finish_interface_import(raw);
    }
    let (ctx, mut imported) = raw.decode::<Context, InterfaceMeta>()?;
    let meta = imported.pop().unwrap();
    register_impl_inner(ctx, meta)
}

fn register_impl_inner(ctx: Context, meta: InterfaceMeta) -> Result<TokenStream> {
    let Context {
        object,
        interface,
        tag,
        mut item_impl,
        impl_methods,
    } = ctx;

    let mode = meta.mode.clone();
    let assoc_metas = meta.assoc_types.inner.inner;
    let assoc_names: Vec<Ident> = assoc_metas.iter().map(|a| a.name.clone()).collect();

    for assoc in &assoc_metas {
        let Some(ty) = &assoc.default else { continue };
        let name = &assoc.name;

        let already_set = item_impl
            .items
            .iter()
            .any(|item| matches!(item, ImplItem::Type(a) if &a.ident == name));

        if !already_set {
            item_impl.items.push(parse_quote! { type #name = #ty; });
        }
    }

    let tag_type = quote! { <#interface::Descriptor as ::plug::InterfaceDescriptor>::Tag };
    let tag_repr = meta.tag_repr;
    let repr = tag.inner;

    // Signal is the thing that allows us to gather implementations
    let signal = match &mode {
        Mode::Direct => None,
        Mode::FromMod => {
            let marker = registered_module_object_marker(interface.last_ident()?);

            Some(quote! {
                #[doc(hidden)]
                pub(crate) type #marker = #object;
            })
        }
        Mode::Dynamic => Some(dyn_registration(
            &object,
            &interface,
            &tag_type,
            &assoc_names,
            &mut item_impl,
        )?),
        // An inherit interface exports its effective (resolved) mode, so impls
        // never observe Inherit here.
        Mode::Inherit => bail!(=> "inherit mode must be resolved before impl registration"),
    };

    for sig in impl_methods.inner {
        if meta.const_methods.inner.contains(&sig.ident) {
            // TODO: the following currently never fires,
            // because rustc aborts parent mod prior to macro exec
            // with reason: (inherent) method not found
            if sig.constness.is_none() {
                bail!(sig.ident => "function must be const")
            }
        }

        if meta.variable_async_methods.inner.contains(&sig.ident) {
            todo!("variable async path");
        };
    }

    let define_call = if meta.assume_unique.0 {
        quote! { unsafe { #tag_type::define(&REPR) } }
    } else {
        quote! { #tag_type::define(&REPR) }
    };

    let tagged_impl = quote! {
        impl ::plug::Tagged<#interface::Descriptor> for #object {
            const TAG: #tag_type = {
                static REPR: #tag_repr = #repr;
                #define_call
            };
        }
    };

    let content = quote! {
        #tagged_impl #item_impl #signal
    };

    Ok(content)
}
