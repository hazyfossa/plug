use darling::FromAttributes;
use proc_macro2::TokenStream;
use quote::quote;
use syn::{
    Attribute, Expr, FnArg, Ident, ImplItemFn, Receiver, Result, ReturnType, Signature,
    TraitItemFn, Type, parse_quote, spanned::Spanned,
};

use crate::{bail, interface::const_redirect, is_future, parse::parse_attrs};

mod args;
mod bind;
mod determinant;

pub use args::MethodArg;
use bind::bind_self;
pub use determinant::Determinant;

pub enum FnKind {
    Regular,
    Async { sync_path: bool },
    Const,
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
    pub determinant: Determinant,
}

impl Method {
    pub fn from_trait(item: &mut TraitItemFn, assoc_types: &[Ident]) -> Result<Self> {
        let attrs = &mut item.attrs;
        let sig = &mut item.sig;

        if let ReturnType::Type(_, ret) = &mut sig.output {
            bind_self(ret, Some(parse_quote!(Object)), assoc_types);
        }

        let mut method = Self::parse(attrs, sig, assoc_types)?;
        method.determinant = Determinant::resolve(&method)?;

        Ok(method)
    }

    pub fn from_impl(func: &mut ImplItemFn) -> Result<Self> {
        Self::parse(&mut func.attrs, &mut func.sig, &[])
    }

    // Impl-side parse that also detects associated-type arguments and resolves
    // the determinant, so the dyn registration can build static-dispatch wrappers.
    pub fn from_impl_with_assocs(func: &mut ImplItemFn, assoc_types: &[Ident]) -> Result<Self> {
        let mut method = Self::parse(&mut func.attrs, &mut func.sig, assoc_types)?;
        method.determinant = Determinant::resolve(&method)?;
        Ok(method)
    }

    pub fn receiver(&self) -> Option<&Receiver> {
        self.receiver.as_ref()
    }

    pub fn args(&self) -> &[MethodArg] {
        &self.args
    }

    fn parse(
        fn_attrs: &mut Vec<Attribute>,
        sig: &mut Signature,
        assoc_types: &[Ident],
    ) -> Result<Self> {
        let attrs: MethodAttrs = parse_attrs(fn_attrs)?;
        let is_final = attrs.is_final;

        let name = sig.ident.clone();

        let is_const = sig.constness.is_some() || attrs.is_const;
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

        for arg in &mut sig.inputs {
            match arg {
                FnArg::Receiver(r) => receiver = Some(r.clone()),
                FnArg::Typed(p) => args.push(MethodArg::from_pattern(p, assoc_types)?),
            }
        }

        let ret = match &sig.output {
            ReturnType::Default => parse_quote!(()),
            ReturnType::Type(_, x) => (**x).clone(),
        };

        if let Type::ImplTrait(t) = ret {
            if is_future(&t) {
                bail!(t => "Define as `async` instead");
            }

            bail!(t => "Not supported. Consider returning an associated type.")
        }

        // Provisional: only trait items resolve the determinant against the
        // interface's associated types; impl-side methods never dispatch.
        // TODO: is this even necessary here
        let determinant = match receiver {
            Some(_) => Determinant::SelfValue,
            None => Determinant::Tag,
        };

        if matches!(fn_kind, FnKind::Const) {
            // Const methods are not supported as trait items by rustc
            // const-ness is later restored by redirecting the call chain
            // through an inherent impl
            sig.constness = None;

            // This silences an inaccurate warning, which happens
            // because of our const-method redirection through inherents
            fn_attrs.push(parse_quote!(#[allow(dead_code)]));
        }

        Ok(Self {
            name,
            receiver,
            args,
            ret,

            fn_kind,
            is_final,
            determinant,
        })
    }

    pub fn requires_dispatch(&self) -> bool {
        !self.is_final
    }

    // At the interface boundary the determinant argument becomes the receiver,
    // so it disappears from the argument list.
    fn args_for(&self, target: CallTarget) -> impl Iterator<Item = &MethodArg> {
        self.args.iter().filter(move |arg| {
            matches!(target, CallTarget::Impl) || !self.determinant.binds_arg(arg.ident())
        })
    }

    pub fn arguments(&self, target: CallTarget) -> TokenStream {
        let args = self.args_for(target).map(|arg| arg.to_tokens_for(target));
        quote! { #(#args),* }
    }

    // Arguments typed as an associated type, paired with the product enum they
    // must be unwrapped from at the interface boundary.
    pub fn assoc_args(&self) -> impl Iterator<Item = (&Ident, &Ident)> {
        self.args
            .iter()
            .filter_map(|arg| arg.assoc().map(|assoc| (arg.ident(), assoc)))
    }

    pub fn inputs(&self, target: CallTarget) -> TokenStream {
        let args = self.args_for(target).map(|arg| arg.ident());
        quote! { #(#args),* }
    }

    // The wire boundary keeps every argument (the determinant included, as the
    // product type) and carries `tag` explicitly for tag-dispatched methods,
    // since a remote caller has no local receiver to dispatch on.
    pub fn wire_arguments(&self) -> TokenStream {
        let tag = matches!(self.determinant, Determinant::Tag).then_some(quote! { tag: Tag, });
        let args = self
            .args
            .iter()
            .map(|arg| arg.to_tokens_for(CallTarget::Interface));
        quote! { #tag #(#args),* }
    }

    pub fn wire_inputs(&self) -> TokenStream {
        let tag = matches!(self.determinant, Determinant::Tag).then_some(quote! { tag, });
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

        // Interface methods are stateful on their determinant's carrier type
        let access = match target {
            CallTarget::Interface => quote! { . },
            CallTarget::Impl => match self.receiver {
                Some(_) => quote! { . },
                None => quote! { :: },
            },
        };

        let maybe_await = matches!(self.fn_kind, FnKind::Async { .. }).then_some(quote! { .await });

        parse_quote! { #callee #access #name(#inputs) #maybe_await }
    }

    pub fn call_via_self(&self, target: CallTarget) -> Expr {
        let callee = match target {
            CallTarget::Impl => match self.receiver {
                Some(_) => parse_quote!(self),
                None => parse_quote!(Self),
            },
            CallTarget::Interface => match &self.determinant {
                Determinant::SelfValue => parse_quote!(self),
                Determinant::Assoc { arg, .. } => parse_quote!(#arg),
                Determinant::Tag => parse_quote!(tag),
            },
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
        let receiver = match target {
            CallTarget::Impl => self.receiver.as_ref().map(|r| quote! { #r, }),
            // Associated methods become stateful on their determinant's carrier
            CallTarget::Interface => Some(match &self.receiver {
                Some(r) => quote! { #r, },
                None => quote! { self, },
            }),
        };
        let args = self.arguments(target);
        let ret = &self.ret;

        parse_quote! { #modifier fn #name(#receiver #args) -> #ret }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use syn::parse_quote;

    fn assoc_names(names: &[&str]) -> Vec<Ident> {
        names
            .iter()
            .map(|name| Ident::new(name, proc_macro2::Span::call_site()))
            .collect()
    }

    #[test]
    fn signature_separates_receiver_and_args() {
        let mut item: TraitItemFn = parse_quote! { fn add(&self, x: u8, y: u8) -> u8; };
        let method = Method::from_trait(&mut item, &[]).unwrap();

        let sig = method.signature(CallTarget::Interface);
        assert_eq!(sig.inputs.len(), 3);

        let _: Signature = syn::parse2(quote! { #sig }).unwrap();
    }

    #[test]
    fn tag_methods_become_stateful_on_tag() {
        let mut item: TraitItemFn = parse_quote! { fn make(x: u8) -> Self; };
        let method = Method::from_trait(&mut item, &[]).unwrap();

        assert!(matches!(method.determinant, Determinant::Tag));

        let sig = method.signature(CallTarget::Interface);
        assert!(
            matches!(&sig.inputs[0], FnArg::Receiver(r) if matches!(r.kind, syn::ReceiverKind::Value))
        );
        assert_eq!(sig.inputs.len(), 2);

        let impl_sig = method.signature(CallTarget::Impl);
        assert_eq!(impl_sig.inputs.len(), 1);
    }

    #[test]
    fn assoc_arg_becomes_the_determinant() {
        let assoc = assoc_names(&["Config"]);
        let mut item: TraitItemFn = parse_quote! { fn make(cfg: Self::Config) -> Self; };
        let method = Method::from_trait(&mut item, &assoc).unwrap();

        assert!(
            matches!(&method.determinant, Determinant::Assoc { assoc, arg } if assoc == "Config" && arg == "cfg")
        );

        // The determinant argument becomes the receiver
        let sig = method.signature(CallTarget::Interface);
        assert!(
            matches!(&sig.inputs[0], FnArg::Receiver(r) if matches!(r.kind, syn::ReceiverKind::Value))
        );
        assert_eq!(sig.inputs.len(), 1);
    }

    #[test]
    fn several_assoc_args_require_a_marked_determinant() {
        let assoc = assoc_names(&["A", "B"]);
        let mut item: TraitItemFn = parse_quote! { fn make(a: Self::A, b: Self::B); };
        assert!(Method::from_trait(&mut item, &assoc).is_err());
    }

    #[test]
    fn determinant_annotation_selects_the_arg() {
        let assoc = assoc_names(&["A", "B"]);
        let mut item: TraitItemFn =
            parse_quote! { fn make(a: Self::A, #[plug(determinant)] b: Self::B); };
        let method = Method::from_trait(&mut item, &assoc).unwrap();

        assert!(
            matches!(&method.determinant, Determinant::Assoc { assoc, arg } if assoc == "B" && arg == "b")
        );

        // The annotation is consumed, not re-emitted into the trait
        assert!(!quote! { #item }.to_string().contains("plug"));
    }

    #[test]
    fn determinant_on_plain_arg_is_rejected() {
        let mut item: TraitItemFn = parse_quote! { fn make(#[plug(determinant)] x: u8); };
        assert!(Method::from_trait(&mut item, &[]).is_err());
    }

    #[test]
    fn double_determinant_is_rejected() {
        let assoc = assoc_names(&["A", "B"]);
        let mut item: TraitItemFn = parse_quote! {
            fn make(#[plug(determinant)] a: Self::A, #[plug(determinant)] b: Self::B);
        };
        assert!(Method::from_trait(&mut item, &assoc).is_err());
    }

    #[test]
    fn determinant_on_stateful_method_is_rejected() {
        let assoc = assoc_names(&["Config"]);
        let mut item: TraitItemFn =
            parse_quote! { fn apply(&self, #[plug(determinant)] cfg: Self::Config); };
        assert!(Method::from_trait(&mut item, &assoc).is_err());
    }

    #[test]
    fn impl_side_strips_determinant_annotations() {
        let mut func: ImplItemFn = parse_quote! {
            fn make(#[plug(determinant)] cfg: Self::Config) -> Object { todo!() }
        };
        Method::from_impl(&mut func).unwrap();
        assert!(!quote! { #func }.to_string().contains("plug"));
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
        let assoc = assoc_names(&["Config"]);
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
        let assoc = assoc_names(&["Config"]);
        let mut item: TraitItemFn = parse_quote! { fn apply(&self, cfg: Self::Config); };
        let method = Method::from_trait(&mut item, &assoc).unwrap();

        // The trait item and the impl-facing signature keep `Self::Config`, so
        // each impl sees only its own concrete associated type.
        let trait_tokens = quote! { #item }.to_string();
        assert!(trait_tokens.contains("cfg : Self :: Config"));

        let impl_sig = method.signature(CallTarget::Impl);
        assert!(
            quote! { #impl_sig }
                .to_string()
                .contains("cfg : Self :: Config")
        );
    }

    #[test]
    fn assoc_args_are_detected() {
        let assoc = assoc_names(&["Config"]);
        let mut item: TraitItemFn = parse_quote! { fn apply(&self, cfg: Self::Config, plain: u8); };
        let method = Method::from_trait(&mut item, &assoc).unwrap();

        let pairs: Vec<_> = method
            .assoc_args()
            .map(|(arg, assoc)| (arg.to_string(), assoc.to_string()))
            .collect();
        assert_eq!(pairs, vec![("cfg".to_string(), "Config".to_string())]);
    }

    #[test]
    fn nested_assoc_arg_is_rejected() {
        let assoc = assoc_names(&["Config"]);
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

    // Both branches of the `is_future` decision: a bare `impl Future` return is
    // redirected to `async`, any other `impl Trait` return is rejected outright.
    #[test]
    fn impl_trait_returns_are_rejected() {
        let mut future: TraitItemFn = parse_quote! { fn f() -> impl Future; };
        let err = Method::from_trait(&mut future, &[])
            .err()
            .expect("impl Future return must be rejected")
            .to_string();
        assert!(err.contains("async"), "{err}");

        let mut other: TraitItemFn = parse_quote! { fn f() -> impl Clone; };
        let err = Method::from_trait(&mut other, &[])
            .err()
            .expect("impl Trait return must be rejected")
            .to_string();
        assert!(err.contains("associated type"), "{err}");
    }
}
