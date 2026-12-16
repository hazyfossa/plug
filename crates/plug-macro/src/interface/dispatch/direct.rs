use proc_macro2::TokenStream;
use quote::{format_ident, quote};
use syn::{Ident, Path, Result, Type, parse_quote};

use crate::{
    amyhow,
    interface::{AssocType, Mode, implement::registered_module_object_marker},
    method::{CallTarget, Determinant, Method},
    parse::PathExt,
};

use super::DispatchTarget;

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
        Determinant::Tag => unreachable!("tag dispatch is a comparison chain, not a match"),
    }
}

// The method is stateful on its determinant's carrier type (`Object`, an
// associated product, or `Tag`), so dispatch always inspects `self`.
fn dispatch_one_method(impls: &[ImplRef], method: &Method, assume_unique: bool) -> TokenStream {
    let single_impl = impls.len() == 1;

    let body = match &method.determinant {
        Determinant::Tag => {
            // Tags are thin pointers to canonical static allocations, compared
            // via Tag's pointer-equality PartialEq. Const patterns are avoided
            // deliberately: they match structurally (comparing repr contents),
            // which would reintroduce memcmp-style dispatch.
            //
            // With `unsafe_assume_unique` the caller guarantees every tag is one
            // of the canonical allocations, so the fallthrough is impossible.
            let fallback = if assume_unique {
                quote! { unsafe { ::core::hint::unreachable_unchecked() } }
            } else {
                quote! { unreachable!("invalid tag") }
            };
            let mut chain = fallback;
            for impl_ in impls.iter().rev() {
                let tag = impl_.tag();
                let extractions = assoc_extractions(method, &impl_.variant, single_impl);
                let path = &impl_.path;
                let call = method.call(CallTarget::Impl, &parse_quote!(#path));
                chain = quote! { if self == #tag { #extractions #call } else { #chain } };
            }
            chain
        }
        _ => {
            // Product-enum matches cover one variant per impl and are exhaustive.
            let branches = impls.iter().map(|impl_| branch(method, impl_, single_impl));
            quote! { match self { #(#branches,)* } }
        }
    };

    let sig = method.signature(CallTarget::Interface);
    quote! { pub #sig { #body } }
}

fn current_tag_method(impls: &[ImplRef]) -> TokenStream {
    let branches = impls.iter().map(|impl_| {
        let variant = &impl_.variant;
        let tag = impl_.tag();
        quote! { Self::#variant(_) => #tag, }
    });
    quote! {
        pub fn current_tag(&self) -> Tag {
            match self { #(#branches)* }
        }
    }
}

// A product type holds one variant per impl.
// The size of product types is currently the size of largest type
// in the product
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
    assume_unique: bool,
) -> Result<TokenStream> {
    // TODO: consider making "dyn" the default, switch to static when first impl seen
    // Pros: no annoying error on first write
    // Cons: goes against "make perf cost explicit"
    let impls = resolve_impls(target, name)?;

    let tags: Vec<_> = impls.iter().map(|x| x.tag()).collect();
    let current_tag = current_tag_method(&impls);

    let dispatched: Vec<&Method> = methods.iter().filter(|m| m.requires_dispatch()).collect();

    let object_methods = dispatched
        .iter()
        .copied()
        .filter(|m| matches!(m.determinant, Determinant::SelfValue))
        .map(|m| dispatch_one_method(&impls, m, assume_unique));

    let tag_methods = dispatched
        .iter()
        .copied()
        .filter(|m| matches!(m.determinant, Determinant::Tag))
        .map(|m| dispatch_one_method(&impls, m, assume_unique));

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
            .map(|m| dispatch_one_method(&impls, m, assume_unique));

        quote! {
            #product

            impl #name {
                #current_tag
                #(#assoc_methods)*
            }
        }
    });

    let content = quote! {
        pub const ALL: &[Tag] = &[#(#tags,)*];

        pub fn all() -> &'static [Tag] {
            ALL
        }

        #object
        #(#assoc_products)*

        impl Object {
            #current_tag
            #(#object_methods)*
        }

        impl Tag {
            #(#tag_methods)*
        }
    };

    Ok(content)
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

        let tokens = dispatch_one_method(&[impl_ref()], &method, false).to_string();
        assert!(tokens.contains("fn make (self ,)"));
        assert!(tokens.contains("match self"));
        assert!(tokens.contains("Config :: TestImpl (cfg)"));
        assert!(!tokens.contains("_ =>"));
    }

    #[test]
    fn tag_determinant_is_a_pointer_comparison_chain() {
        let mut item: TraitItemFn = parse_quote! { fn make(x: u8) -> Self; };
        let method = Method::from_trait(&mut item, &[]).unwrap();

        let tokens = dispatch_one_method(&[impl_ref()], &method, false).to_string();
        assert!(tokens.contains("fn make (self , x : u8)"));
        assert!(tokens.contains("if self =="));
        assert!(tokens.contains("unreachable"));
        assert!(!tokens.contains("match self"));
        assert!(!tokens.contains("_ =>"));
    }

    #[test]
    fn tag_chain_preserves_impl_order() {
        let mut item: TraitItemFn = parse_quote! { fn make() -> Self; };
        let method = Method::from_trait(&mut item, &[]).unwrap();
        let impls = [
            ImplRef {
                path: parse_quote!(A),
                variant: ident("A"),
            },
            ImplRef {
                path: parse_quote!(B),
                variant: ident("B"),
            },
        ];

        let tokens = dispatch_one_method(&impls, &method, false).to_string();
        let a = tokens.find("< A as").unwrap();
        let b = tokens.find("< B as").unwrap();
        assert!(a < b);
        assert_eq!(tokens.matches("unreachable").count(), 1);
    }

    #[test]
    fn assume_unique_uses_unchecked_fallthrough() {
        let mut item: TraitItemFn = parse_quote! { fn make() -> Self; };
        let method = Method::from_trait(&mut item, &[]).unwrap();

        let tokens = dispatch_one_method(&[impl_ref()], &method, true).to_string();
        assert!(tokens.contains("unsafe { :: core :: hint :: unreachable_unchecked () }"));
        assert!(!tokens.contains("unreachable !"));
    }

    #[test]
    fn current_tag_maps_every_variant_to_its_impls_tag() {
        let impls = [
            ImplRef {
                path: parse_quote!(A),
                variant: ident("A"),
            },
            ImplRef {
                path: parse_quote!(B),
                variant: ident("B"),
            },
        ];

        let tokens = current_tag_method(&impls).to_string();
        assert!(tokens.contains("pub fn current_tag (& self) -> Tag"));
        assert!(tokens.contains("match self"));
        assert!(
            tokens.contains("Self :: A (_) => < A as :: plug :: Tagged < Descriptor >> :: TAG")
        );
        assert!(
            tokens.contains("Self :: B (_) => < B as :: plug :: Tagged < Descriptor >> :: TAG")
        );
        assert!(!tokens.contains("_ =>"));
        assert!(!tokens.contains("unreachable"));
    }

    // The getter is spliced into `impl Object` and into each assoc product's
    // impl block (the latter inside a closure). Parse the whole dispatch output
    // and require the `&self -> Tag` contract exactly once per carrier, so a
    // refactor that drops or duplicates either splice site fails here. The only
    // method is assoc-determinant, so `Object` has no stateful methods of its
    // own — the getter must still be emitted.
    #[test]
    fn dispatch_emits_current_tag_on_every_determinant_carrier() {
        let target = DispatchTarget {
            mode: Mode::Direct,
            paths: Some(vec![parse_quote!(A), parse_quote!(B)]),
        };
        let assoc_names = [ident("Config"), ident("Other")];
        let mut item: TraitItemFn = parse_quote! { fn make(cfg: Self::Config) -> Self; };
        let methods = [Method::from_trait(&mut item, &assoc_names).unwrap()];
        let assoc_types: Vec<_> = assoc_names
            .iter()
            .map(|name| AssocType {
                name: name.clone(),
                bounds: Vec::new(),
                default: None,
            })
            .collect();

        let tokens =
            dispatch(&target, &ident("Test"), &methods, Vec::new(), &assoc_types, false).unwrap();
        let file: syn::File = syn::parse2(tokens).unwrap();

        for carrier in ["Object", "Config", "Other"] {
            let mut getters = file
                .items
                .iter()
                .filter_map(|item| match item {
                    syn::Item::Impl(impl_) if impl_.trait_.is_none() => Some(impl_),
                    _ => None,
                })
                .filter(|impl_| {
                    matches!(&*impl_.self_ty,
                        syn::Type::Path(p) if p.path.segments.last().unwrap().ident == carrier)
                })
                .flat_map(|impl_| impl_.items.iter())
                .filter_map(|item| match item {
                    syn::ImplItem::Fn(f) if f.sig.ident == "current_tag" => Some(f),
                    _ => None,
                });

            let getter = getters
                .next()
                .unwrap_or_else(|| panic!("no current_tag on {carrier}"));
            assert!(getters.next().is_none(), "duplicate current_tag on {carrier}");

            assert!(
                matches!(getter.sig.inputs.first(),
                    Some(syn::FnArg::Receiver(r))
                        if matches!(r.kind, syn::ReceiverKind::Reference(_, _, None))),
                "current_tag on {carrier} must take &self"
            );
            assert!(
                matches!(&getter.sig.output,
                    syn::ReturnType::Type(_, ty)
                        if matches!(&**ty, syn::Type::Path(p) if p.path.segments.last().unwrap().ident == "Tag")),
                "current_tag on {carrier} must return Tag"
            );
        }
    }
}
