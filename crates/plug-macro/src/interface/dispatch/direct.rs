use proc_macro2::TokenStream;
use quote::quote;
use syn::{Expr, Ident, Path, Result, Token, parse_quote, punctuated::Punctuated};

use crate::{
    amyhow,
    interface::{Mode, implement::registered_module_object_marker},
    method::{CallTarget, Method, MethodKind},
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

fn branch(method: &Method, impl_: &ImplRef, obj: &Expr) -> TokenStream {
    let ImplRef { path, variant } = impl_;

    match method.kind() {
        MethodKind::Stateful => {
            let call = method.call(CallTarget::Impl, obj);
            quote! { Self::#variant(obj) => #call }
        }
        MethodKind::Associated => {
            let tag = impl_.tag();
            let call = method.call(CallTarget::Impl, &parse_quote!(#path));
            quote! { #tag => #call }
        }
    }
}

fn dispatch_one_method(impls: &[ImplRef], method: &Method) -> TokenStream {
    let determinant = match method.kind() {
        MethodKind::Stateful => quote! { self },
        MethodKind::Associated => quote! { tag },
    };

    let obj = parse_quote!(obj);
    let branches = impls.iter().map(|impl_| branch(method, impl_, &obj));

    let sig = method.signature(CallTarget::Interface);
    quote! { pub #sig {
        match #determinant {
            #(#branches,)*

            // Completely omitting this branch requires Tag::define to be unsafe
            // TODO: measure perf
            // TODO: we can already omit this branch for stateful methods of static interfaces
            // TODO: for static traits, we can have tag_repr(enum), which the compiler can prove to be total
            // TODO: this may cause errors with const-dispatch
            _ => panic!("Caught an invalid tag. Most likely, an erroneous ::define exists somewhere."),
        }
    }}
}

fn dispatch_all_methods(impls: &[ImplRef], methods: &[Method], traits: Vec<Path>) -> DispatchCode {
    let paths: Vec<_> = impls.iter().map(|x| &x.path).collect();
    let variants: Vec<_> = impls.iter().map(|x| &x.variant).collect();
    let tags: Vec<_> = impls.iter().map(|x| x.tag()).collect();

    // Product: (Methods x Impls)
    let dispatched_methods = methods
        .iter()
        .filter(|m| m.requires_dispatch())
        .map(|m| dispatch_one_method(impls, m));

    let derives: Punctuated<Path, Token![,]> = traits.into_iter().collect();

    let codegen = quote! {
        pub const ALL: &[Tag] = &[#(#tags,)*];

        #[derive( #derives )]
        pub enum Object { #(
            #variants(#paths),
        )*}

        impl Object {
            #(#dispatched_methods)*
        }

        #(
            impl From<#paths> for Object {
                fn from(value: #paths) -> Self {
                    Self::#variants(value)
                }
            }
        )*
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
) -> Result<DispatchCode> {
    // TODO: consider making "dyn" the default, switch to static when first impl seen
    // Pros: no annoying error on first write
    // Cons: goes against "make perf cost explicit"
    let impls = resolve_impls(target, name)?;
    Ok(dispatch_all_methods(&impls, methods, traits))
}
