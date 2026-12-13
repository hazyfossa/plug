use darling::FromAttributes;
use proc_macro2::TokenStream;
use quote::{ToTokens, quote};
use syn::{
    Attribute, Expr, FnArg, Ident, Pat, PatIdent, PatType, Receiver, Result, ReturnType, Signature,
    TraitItemFn, Type, parse_quote,
    spanned::Spanned,
    visit::{Visit, visit_type},
    visit_mut::{self, VisitMut},
};

use crate::{TokenDef, bail, interface::const_redirect, parse::parse_attrs};

pub enum FnKind {
    Regular,
    Async { sync_path: bool },
    Const,
}

pub enum MethodKind {
    Stateful,
    Associated,
}

#[derive(FromAttributes)]
#[darling(attributes(plug))]
struct MethodAttrs {
    #[darling(default, rename = "final")]
    is_final: bool,
    #[darling(default, rename = "const")]
    is_const: bool,
    #[darling(default, rename = "sync")]
    is_sync_path: bool,
}

pub struct MethodArg {
    binding: PatIdent,
    pub ty: Type,
    // Some(assoc) when the argument is exactly `Self::assoc`. Such arguments
    // keep `Self::assoc` for impls, but surface as the product type at the
    // interface boundary and must be unwrapped to the impl's variant on dispatch.
    assoc: Option<Ident>,
}

impl MethodArg {
    fn from_pattern(p: &PatType) -> Result<Self> {
        let binding = match &*p.pat {
            Pat::Ident(x) => x.clone(),
            other => bail!(other => "Unsupported syntax"),
        };

        Ok(Self {
            binding,
            ty: (*p.ty).clone(),
            assoc: None,
        })
    }

    pub fn ident(&self) -> &Ident {
        &self.binding.ident
    }

    fn to_tokens_for(&self, target: CallTarget) -> TokenStream {
        if let (CallTarget::Interface, Some(assoc)) = (target, &self.assoc) {
            let binding = &self.binding;
            quote! { #binding: #assoc }
        } else {
            self.to_token_stream()
        }
    }
}

impl ToTokens for MethodArg {
    fn to_tokens(&self, tokens: &mut TokenStream) {
        self.binding.to_tokens(tokens);
        TokenDef![:].to_tokens(tokens);
        self.ty.to_tokens(tokens);
    }
}

#[derive(Clone, Copy)]
pub enum CallTarget {
    Impl,
    Interface,
}

pub struct Method {
    pub name: Ident,
    receiver: Option<Receiver>,
    args: Vec<MethodArg>,
    pub ret: Type,

    pub fn_kind: FnKind,
    pub is_final: bool,
}

impl Method {
    pub fn from_trait(item: &mut TraitItemFn, assoc_types: &[Ident]) -> Result<Self> {
        let attrs = &mut item.attrs;
        let sig = &mut item.sig;

        if let ReturnType::Type(_, ret) = &mut sig.output {
            bind_self(ret, Some(parse_quote!(Object)), assoc_types);
        }

        let mut method = Self::parse(attrs, sig)?;

        // Arguments keep `Self::Assoc` so each impl sees only its own concrete
        // type; the product enum is unwrapped to the impl's variant on dispatch.
        for arg in &mut method.args {
            arg.assoc = assoc_arg(&arg.ty, assoc_types)?;
        }

        if matches!(method.fn_kind, FnKind::Const) {
            // Const methods are not supported as trait items by rustc
            // const-ness is later restored by redirecting the call chain
            // through an inherent impl
            sig.constness = None;

            // This silences an inaccurate warning, which happens
            // because of our const-method redirection through inherents
            attrs.push(parse_quote!(#[allow(dead_code)]));
        }

        Ok(method)
    }

    pub fn parse(attrs: &mut Vec<Attribute>, sig: &Signature) -> Result<Self> {
        let attrs: MethodAttrs = parse_attrs(attrs)?;
        let is_final = attrs.is_final;

        let name = sig.ident.clone();

        let is_const = sig.constness.is_some() || attrs.is_const;
        // TODO: support `impl Future` syntax
        let is_async = sig.asyncness.is_some();

        if is_async && is_const {
            bail!(sig.asyncness.unwrap() => "constant async methods are impossible")
        }

        let fn_kind = if is_async {
            FnKind::Async {
                sync_path: attrs.is_sync_path,
            }
        } else if is_const {
            FnKind::Const
        } else {
            FnKind::Regular
        };

        let mut receiver = None;
        let mut args = Vec::new();

        for arg in &sig.inputs {
            match arg {
                FnArg::Receiver(r) => receiver = Some(r.clone()),
                FnArg::Typed(p) => args.push(MethodArg::from_pattern(p)?),
            }
        }

        let ret = match &sig.output {
            ReturnType::Default => parse_quote!(()),
            ReturnType::Type(_, x) => (**x).clone(),
        };

        Ok(Self {
            name,
            receiver,
            args,
            ret,

            fn_kind,
            is_final,
        })
    }

    pub fn kind(&self) -> MethodKind {
        match self.receiver.is_some() {
            true => MethodKind::Stateful,
            false => MethodKind::Associated,
        }
    }

    pub fn requires_dispatch(&self) -> bool {
        !self.is_final
    }

    fn requires_tag(&self, target: CallTarget) -> bool {
        // When calling an associated method of an interface,
        // the interface has no knowledge of what impl to use.
        //
        // Thus, `tag` is required as a quasi-receiver.
        //
        // These `receiver-like` variables are called determinants
        // in dispatch code.
        //
        // TODO: also consider moving associated methods to
        // bound methods of `Tag`. Pros: cleaner syntax with `ALL.iter()`
        matches!(target, CallTarget::Interface) && matches!(self.kind(), MethodKind::Associated)
    }

    pub fn arguments(&self, target: CallTarget) -> TokenStream {
        let tag = self.requires_tag(target).then_some(quote! { tag: Tag, });
        let args = self.args.iter().map(|arg| arg.to_tokens_for(target));
        quote! { #tag #(#args),* }
    }

    // Arguments typed as an associated type, paired with the product enum they
    // must be unwrapped from at the interface boundary.
    pub fn assoc_args(&self) -> impl Iterator<Item = (&Ident, &Ident)> {
        self.args
            .iter()
            .filter_map(|arg| arg.assoc.as_ref().map(|assoc| (arg.ident(), assoc)))
    }

    pub fn inputs(&self, target: CallTarget) -> TokenStream {
        let tag = self.requires_tag(target).then_some(quote! { tag, });
        let args = self.args.iter().map(|x| x.ident());
        quote! { #tag #(#args),* }
    }

    fn call_name(&self, target: CallTarget) -> Ident {
        if matches!(self.fn_kind, FnKind::Const) && matches!(target, CallTarget::Impl) {
            const_redirect(&self.name)
        } else {
            self.name.clone()
        }
    }

    pub fn call(&self, target: CallTarget, callee: &Expr) -> Expr {
        let name = self.call_name(target);
        let inputs = self.inputs(target);

        let access = match self.kind() {
            MethodKind::Associated => quote! { :: },
            MethodKind::Stateful => quote! { . },
        };

        let maybe_await = matches!(self.fn_kind, FnKind::Async { .. }).then_some(quote! { .await });

        parse_quote! { #callee #access #name(#inputs) #maybe_await }
    }

    pub fn call_via_self(&self, target: CallTarget) -> Expr {
        let callee = match self.kind() {
            MethodKind::Associated => parse_quote!(Self),
            MethodKind::Stateful => parse_quote!(self),
        };

        self.call(target, &callee)
    }

    pub fn signature(&self, target: CallTarget) -> Signature {
        let modifier = match self.fn_kind {
            FnKind::Async { .. } => Some(quote! { async }),
            FnKind::Const => Some(quote! { const }),
            FnKind::Regular => None,
        };

        let name = &self.name;
        // Receiver tokens carry no trailing comma of their own
        let receiver = self.receiver.as_ref().map(|r| quote! { #r, });
        let args = self.arguments(target);
        let ret = &self.ret;

        parse_quote! { #modifier fn #name(#receiver #args) -> #ret }
    }
}

fn bind_self(ty: &mut Type, object: Option<Type>, assoc_types: &[Ident]) {
    BindSelfVisitor {
        object,
        assoc_types,
    }
    .visit_type_mut(ty);
}

struct BindSelfVisitor<'a> {
    // Bare `Self` only binds to the product `Object` in return position.
    object: Option<Type>,
    assoc_types: &'a [Ident],
}

fn is_self(segment: &syn::PathSegment) -> bool {
    segment.ident == "Self" && segment.arguments.is_none()
}

impl VisitMut for BindSelfVisitor<'_> {
    fn visit_type_mut(&mut self, ty: &mut Type) {
        if let Type::Path(type_path) = ty
            && type_path.qself.is_none()
        {
            let segments = &type_path.path.segments;

            // `Self::Assoc` resolves to the ancillary product type in return
            // position; argument position keeps it so impls see their own type.
            if segments.len() == 2
                && is_self(&segments[0])
                && segments[1].arguments.is_none()
                && self.assoc_types.contains(&segments[1].ident)
            {
                let name = segments[1].ident.clone();
                *ty = parse_quote!(#name);
                return;
            }

            if let Some(object) = &self.object
                && segments.len() == 1
                && is_self(&segments[0])
            {
                *ty = object.clone();
                return;
            }
        }

        // Otherwise recurse into nested types:
        // Option<Self>, Result<Self, E>, Vec<(Self, Self)>, etc.
        visit_mut::visit_type_mut(self, ty);
    }
}

// Returns the associated type name when `ty` is exactly `Self::Assoc`.
fn direct_assoc(ty: &Type, assoc_types: &[Ident]) -> Option<Ident> {
    if let Type::Path(type_path) = ty
        && type_path.qself.is_none()
    {
        let segments = &type_path.path.segments;
        if segments.len() == 2
            && is_self(&segments[0])
            && segments[1].arguments.is_none()
            && assoc_types.contains(&segments[1].ident)
        {
            return Some(segments[1].ident.clone());
        }
    }
    None
}

fn assoc_arg(ty: &Type, assoc_types: &[Ident]) -> Result<Option<Ident>> {
    if let Some(name) = direct_assoc(ty, assoc_types) {
        return Ok(Some(name));
    }

    let mut finder = FindAssoc {
        assoc_types,
        found: false,
    };
    finder.visit_type(ty);
    if finder.found {
        bail!(ty => "Associated types nested inside argument types are TBD");
    }

    Ok(None)
}

struct FindAssoc<'a> {
    assoc_types: &'a [Ident],
    found: bool,
}

impl Visit<'_> for FindAssoc<'_> {
    fn visit_type(&mut self, ty: &Type) {
        if direct_assoc(ty, self.assoc_types).is_some() {
            self.found = true;
        }
        visit_type(self, ty);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use syn::parse_quote;

    #[test]
    fn signature_separates_receiver_and_args() {
        let mut item: TraitItemFn = parse_quote! { fn add(&self, x: u8, y: u8) -> u8; };
        let method = Method::from_trait(&mut item, &[]).unwrap();

        let sig = method.signature(CallTarget::Interface);
        assert_eq!(sig.inputs.len(), 3);

        let _: Signature = syn::parse2(quote! { #sig }).unwrap();
    }

    #[test]
    fn associated_interface_methods_take_tag() {
        let mut item: TraitItemFn = parse_quote! { fn make(x: u8) -> Self; };
        let method = Method::from_trait(&mut item, &[]).unwrap();

        let sig = method.signature(CallTarget::Interface);
        assert!(
            matches!(&sig.inputs[0], FnArg::Typed(p) if matches!(&*p.pat, Pat::Ident(p) if p.ident == "tag"))
        );
        assert_eq!(sig.inputs.len(), 2);

        let impl_sig = method.signature(CallTarget::Impl);
        assert_eq!(impl_sig.inputs.len(), 1);
    }

    #[test]
    fn const_impl_calls_redirect_to_inherent() {
        let mut item: TraitItemFn = parse_quote! { const fn bar(&self) -> u8; };
        let method = Method::from_trait(&mut item, &[]).unwrap();

        let call = method.call_via_self(CallTarget::Impl);
        assert!(quote! { #call }.to_string().contains("__const_bar"));

        let facade = method.call_via_self(CallTarget::Interface);
        assert!(!quote! { #facade }.to_string().contains("__const_bar"));
    }

    #[test]
    fn async_calls_await() {
        let mut item: TraitItemFn = parse_quote! { async fn foo(&self) -> bool; };
        let method = Method::from_trait(&mut item, &[]).unwrap();

        let call = method.call_via_self(CallTarget::Interface);
        assert!(matches!(call, Expr::Await(_)));
    }

    #[test]
    fn self_return_types_bind_to_object() {
        let mut item: TraitItemFn = parse_quote! { fn make() -> Option<Self>; };
        let method = Method::from_trait(&mut item, &[]).unwrap();

        let sig = method.signature(CallTarget::Interface);
        assert!(quote! { #sig }.to_string().contains("Option < Object >"));
    }

    #[test]
    fn assoc_args_bind_to_product_at_interface() {
        let assoc = [Ident::new("Config", proc_macro2::Span::call_site())];
        let mut item: TraitItemFn =
            parse_quote! { fn apply(&self, cfg: Self::Config) -> Option<Self::Config>; };
        let method = Method::from_trait(&mut item, &assoc).unwrap();

        let sig = method.signature(CallTarget::Interface);
        let tokens = quote! { #sig }.to_string();
        assert!(tokens.contains("cfg : Config"));
        assert!(tokens.contains("Option < Config >"));
        assert!(!tokens.contains("Self"));
    }

    #[test]
    fn assoc_args_stay_self_for_impls() {
        let assoc = [Ident::new("Config", proc_macro2::Span::call_site())];
        let mut item: TraitItemFn = parse_quote! { fn apply(&self, cfg: Self::Config); };
        let method = Method::from_trait(&mut item, &assoc).unwrap();

        // The trait item and the impl-facing signature keep `Self::Config`, so
        // each impl sees only its own concrete associated type.
        let trait_tokens = quote! { #item }.to_string();
        assert!(trait_tokens.contains("cfg : Self :: Config"));

        let impl_sig = method.signature(CallTarget::Impl);
        assert!(quote! { #impl_sig }.to_string().contains("cfg : Self :: Config"));
    }

    #[test]
    fn assoc_args_are_detected() {
        let assoc = [Ident::new("Config", proc_macro2::Span::call_site())];
        let mut item: TraitItemFn =
            parse_quote! { fn apply(&self, cfg: Self::Config, plain: u8); };
        let method = Method::from_trait(&mut item, &assoc).unwrap();

        let pairs: Vec<_> = method
            .assoc_args()
            .map(|(arg, assoc)| (arg.to_string(), assoc.to_string()))
            .collect();
        assert_eq!(pairs, vec![("cfg".to_string(), "Config".to_string())]);
    }

    #[test]
    fn nested_assoc_arg_is_rejected() {
        let assoc = [Ident::new("Config", proc_macro2::Span::call_site())];
        let mut item: TraitItemFn = parse_quote! { fn apply(&self, cfg: Option<Self::Config>); };
        assert!(Method::from_trait(&mut item, &assoc).is_err());
    }

    #[test]
    fn unregistered_self_assoc_is_left_alone() {
        let mut item: TraitItemFn = parse_quote! { fn apply(&self, cfg: Self::Other); };
        let method = Method::from_trait(&mut item, &[]).unwrap();

        let sig = method.signature(CallTarget::Interface);
        assert!(quote! { #sig }.to_string().contains("Self :: Other"));
    }
}
