use proc_macro2::TokenStream;
use quote::{format_ident, quote};
use syn::{Ident, Path, Result, Type, parse_quote};

use crate::{
    amyhow,
    interface::{AssocType, Mode, implement::registered_module_object_marker},
    method::{CallTarget, Determinant, Method},
    parse::PathExt,
};

use super::{DispatchCode, DispatchTarget};

// Technically, this is a self-referrential struct
struct ImplRef {
    path: Path,
    variant: Ident,
}

impl ImplRef {
    // Uses well-known items from scope: Descriptor
    fn tag(&self) -> TokenStream {
        let path = &self.path;
        quote! { <#path as ::plug::Tagged<Descriptor>>::TAG }
    }
}

// Unwrap each associated-type argument from the product enum down to the
// dispatched impl's own variant, so the impl only ever sees its concrete type.
// The determinant argument is skipped: the dispatch match binds it directly.
fn assoc_extractions(method: &Method, variant: &Ident, single_impl: bool) -> TokenStream {
    let lets = method
        .assoc_args()
        .filter(|(arg, _)| !method.determinant.binds_arg(arg))
        .map(|(ident, assoc)| {
            if single_impl {
                // With one impl the product has a single variant: the pattern is
                // irrefutable, so a plain let avoids an unreachable else branch.
                quote! { let #assoc::#variant(#ident) = #ident; }
            } else {
                quote! {
                    let #assoc::#variant(#ident) = #ident else {
                        panic!("Associated type variant does not match the dispatch target")
                    };
                }
            }
        });
    quote! { #(#lets)* }
}

fn branch(method: &Method, impl_: &ImplRef, single_impl: bool) -> TokenStream {
    let ImplRef { path, variant } = impl_;
    let extractions = assoc_extractions(method, variant, single_impl);

    match &method.determinant {
        Determinant::SelfValue => {
            let call = method.call(CallTarget::Impl, &parse_quote!(obj));
            quote! { Self::#variant(obj) => { #extractions #call } }
        }
        Determinant::Assoc { assoc, arg } => {
            let call = method.call(CallTarget::Impl, &parse_quote!(#path));
            quote! { #assoc::#variant(#arg) => { #extractions #call } }
        }
        Determinant::Tag => {
            let tag = impl_.tag();
            let call = method.call(CallTarget::Impl, &parse_quote!(#path));
            quote! { #tag => { #extractions #call } }
        }
    }
}

// The method is stateful on its determinant's carrier type (`Object`, an
// associated product, or `Tag`), so the dispatch match always matches on `self`.
fn dispatch_one_method(impls: &[ImplRef], method: &Method) -> TokenStream {
    let single_impl = impls.len() == 1;
    let branches = impls.iter().map(|impl_| branch(method, impl_, single_impl));

    // Product-enum matches cover one variant per impl and are exhaustive.
    // Tags are an open set, so only tag dispatch needs a catch-all.
    let fallback = matches!(method.determinant, Determinant::Tag).then(|| {
        quote! {
            // Completely omitting this branch requires Tag::define to be unsafe
            // TODO: measure perf
            // TODO: for static traits, we can have tag_repr(enum), which the compiler can prove to be total
            // TODO: this may cause errors with const-dispatch
            _ => panic!("Caught an invalid tag. Most likely, an erroneous ::define exists somewhere."),
        }
    });

    let sig = method.signature(CallTarget::Interface);
    quote! { pub #sig {
        match self {
            #(#branches,)*
            #fallback
        }
    }}
}

// A product type holds one variant per impl. `Object` and every associated
// type share this shape, differing only in the per-impl field type.
fn product_type(name: &Ident, derives: &[Path], fields: &[(Ident, Type)]) -> TokenStream {
    let variants: Vec<_> = fields.iter().map(|(variant, _)| variant).collect();
    let types: Vec<_> = fields.iter().map(|(_, ty)| ty).collect();

    let maybe_derive = (!derives.is_empty()).then(|| quote! { #[derive(#(#derives),*)] });

    quote! {
        #maybe_derive
        // silences confusing "unused field" errors,
        // which, for example, happen on interfaces without stateful methods
        #[allow(unused)]
        pub enum #name {
            #(#variants(#types),)*
        }

        #(
            impl From<#types> for #name {
                fn from(value: #types) -> Self {
                    Self::#variants(value)
                }
            }
        )*
    }
}

fn dispatch_all_methods(
    impls: &[ImplRef],
    methods: &[Method],
    traits: Vec<Path>,
    assoc_types: &[AssocType],
) -> DispatchCode {
    let tags: Vec<_> = impls.iter().map(|x| x.tag()).collect();

    // Product: (Methods x Impls)
    let dispatched: Vec<&Method> = methods.iter().filter(|m| m.requires_dispatch()).collect();

    let object_methods = dispatched
        .iter()
        .copied()
        .filter(|m| matches!(m.determinant, Determinant::SelfValue))
        .map(|m| dispatch_one_method(impls, m));

    let tag_methods = dispatched
        .iter()
        .copied()
        .filter(|m| matches!(m.determinant, Determinant::Tag))
        .map(|m| dispatch_one_method(impls, m));

    let object_fields: Vec<(Ident, Type)> = impls
        .iter()
        .map(|impl_| {
            let path = &impl_.path;
            (impl_.variant.clone(), parse_quote!(#path))
        })
        .collect();

    let object = product_type(&format_ident!("Object"), &traits, &object_fields);

    let assoc_products = assoc_types.iter().map(|assoc| {
        let name = &assoc.name;
        let fields: Vec<(Ident, Type)> = impls
            .iter()
            .map(|impl_| {
                let path = &impl_.path;
                (
                    impl_.variant.clone(),
                    parse_quote!(<#path as Interface>::#name),
                )
            })
            .collect();
        let product = product_type(name, &assoc.bounds, &fields);

        let assoc_methods = dispatched
            .iter()
            .copied()
            .filter(|m| matches!(&m.determinant, Determinant::Assoc { assoc: a, .. } if a == name))
            .map(|m| dispatch_one_method(impls, m));

        quote! {
            #product

            impl #name {
                #(#assoc_methods)*
            }
        }
    });

    let codegen = quote! {
        pub const ALL: &[Tag] = &[#(#tags,)*];

        #object
        #(#assoc_products)*

        impl Object {
            #(#object_methods)*
        }

        impl Tag {
            #(#tag_methods)*
        }
    };

    DispatchCode { codegen }
}

fn resolve_impls(target: &DispatchTarget, name: &Ident) -> Result<Vec<ImplRef>> {
    let paths = target
        .paths
        .as_deref()
        .filter(|p| !p.is_empty())
        .ok_or_else(
            || amyhow!(name => "At least one impl or `dyn` is required for interface dispatch"),
        )?;

    paths
        .iter()
        .map(|path| {
            let variant = path.last_ident()?.clone();

            let path = match target.mode {
                Mode::FromMod => {
                    let marker = registered_module_object_marker(name);
                    path.join(marker)
                }
                _ => path.clone(),
            };

            Ok(ImplRef { variant, path })
        })
        .collect()
}

pub fn dispatch(
    target: &DispatchTarget,
    name: &Ident,
    methods: &[Method],
    traits: Vec<Path>,
    assoc_types: &[AssocType],
) -> Result<DispatchCode> {
    // TODO: consider making "dyn" the default, switch to static when first impl seen
    // Pros: no annoying error on first write
    // Cons: goes against "make perf cost explicit"
    let impls = resolve_impls(target, name)?;
    Ok(dispatch_all_methods(&impls, methods, traits, assoc_types))
}

#[cfg(test)]
mod tests {
    use super::*;
    use syn::TraitItemFn;

    fn ident(name: &str) -> Ident {
        Ident::new(name, proc_macro2::Span::call_site())
    }

    fn method_with_assoc_arg() -> Method {
        let assoc = [ident("Config")];
        let mut item: TraitItemFn = parse_quote! { fn apply(&self, cfg: Self::Config); };
        Method::from_trait(&mut item, &assoc).unwrap()
    }

    fn impl_ref() -> ImplRef {
        ImplRef {
            path: parse_quote!(TestImpl),
            variant: ident("TestImpl"),
        }
    }

    #[test]
    fn single_impl_unwraps_with_plain_let() {
        let method = method_with_assoc_arg();
        let variant = ident("TestImpl");

        let tokens = assoc_extractions(&method, &variant, true).to_string();
        assert!(tokens.contains("let Config :: TestImpl (cfg) = cfg"));
        assert!(!tokens.contains("else"));
    }

    #[test]
    fn multi_impl_unwraps_with_let_else() {
        let method = method_with_assoc_arg();
        let variant = ident("TestImpl");

        let tokens = assoc_extractions(&method, &variant, false).to_string();
        assert!(tokens.contains("let Config :: TestImpl (cfg) = cfg else"));
        assert!(tokens.contains("panic"));
    }

    #[test]
    fn determinant_arg_is_bound_by_the_match() {
        let assoc = [ident("A"), ident("B")];
        let mut item: TraitItemFn =
            parse_quote! { fn make(#[plug(determinant)] a: Self::A, b: Self::B); };
        let method = Method::from_trait(&mut item, &assoc).unwrap();
        let variant = ident("TestImpl");

        let tokens = assoc_extractions(&method, &variant, false).to_string();
        assert!(tokens.contains("let B :: TestImpl (b) = b else"));
        assert!(!tokens.contains("let A"));
    }

    #[test]
    fn assoc_determinant_becomes_the_receiver() {
        let assoc = [ident("Config")];
        let mut item: TraitItemFn = parse_quote! { fn make(cfg: Self::Config) -> Self; };
        let method = Method::from_trait(&mut item, &assoc).unwrap();

        let tokens = dispatch_one_method(&[impl_ref()], &method).to_string();
        assert!(tokens.contains("fn make (self)"));
        assert!(tokens.contains("match self"));
        assert!(tokens.contains("Config :: TestImpl (cfg)"));
        assert!(!tokens.contains("_ =>"));
    }

    #[test]
    fn tag_determinant_keeps_the_catch_all() {
        let mut item: TraitItemFn = parse_quote! { fn make(x: u8) -> Self; };
        let method = Method::from_trait(&mut item, &[]).unwrap();

        let tokens = dispatch_one_method(&[impl_ref()], &method).to_string();
        assert!(tokens.contains("fn make (self , x : u8)"));
        assert!(tokens.contains("match self"));
        assert!(tokens.contains("_ =>"));
    }
}
