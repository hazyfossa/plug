use proc_macro2::TokenStream;
use quote::{ToTokens, format_ident, quote};
use syn::{
    Ident, ItemTrait, Path, Result, Token, TraitItem, TraitItemFn, TraitItemType, Type,
    TypeParamBound,
    parse::{Parse, ParseStream},
    parse_quote,
    spanned::Spanned,
};

use crate::{
    TokenDef, bail, ensure_empty_tokens,
    meta_passing::export,
    method::{FnKind, Method},
    parse::{Bracketed, Many, attrs, parse, parse_attrs},
    remote::remote_codegen,
    retain_by_mask,
};

mod dispatch;
mod implement;

use dispatch::DispatchTarget;

pub use implement::{const_redirect, finish_import, register_impl};

#[derive(Clone)]
pub enum Mode {
    FromMod,
    Dynamic,
    Direct,
}

impl Parse for Mode {
    fn parse(input: ParseStream) -> Result<Self> {
        let next = input.lookahead1();

        if next.peek(Token![mod]) {
            input.parse::<Token![mod]>()?;
            Ok(Self::FromMod)
        } else if next.peek(Token![dyn]) {
            input.parse::<Token![dyn]>()?;
            Ok(Self::Dynamic)
        } else {
            Ok(Self::Direct)
        }
    }
}

impl ToTokens for Mode {
    fn to_tokens(&self, tokens: &mut TokenStream) {
        match self {
            Self::FromMod => TokenDef![mod].to_tokens(tokens),
            Self::Dynamic => TokenDef![dyn].to_tokens(tokens),
            Self::Direct => (),
        }
    }
}

attrs! {
    struct InterfaceOptions {
        remote: bool,
        export: bool,
        unsafe_assume_unique: bool,
        // dyn-only: add Send + Sync bounds to the erased storage so Object is shareable.
        shared: bool,
        // dyn-only: inline storage capacity in bytes; larger impls fall back to the heap.
        inline: Option<usize>,
        tag_repr: Option<Type>,
    }
}

pub struct AssocType {
    pub name: Ident,
    pub bounds: Vec<Path>,
    pub default: Option<Type>,
}

struct InterfaceShape {
    name: Ident,
    options: InterfaceOptions,
    dispatch_target: DispatchTarget,

    methods: Vec<Method>,
    final_methods: Vec<TraitItemFn>,

    traits: Vec<Path>,
    assoc_types: Vec<AssocType>,
}

impl InterfaceShape {
    fn parse(input: &mut ItemTrait, dispatch_target: DispatchTarget) -> Result<Self> {
        let options = parse_attrs(&mut input.attrs)?;

        let traits = input
            .supertraits
            .iter()
            .map(|x| match x {
                TypeParamBound::Trait(bound) => Ok(bound.path.clone()),
                other => bail!(other => "Unsupported in interfaces"),
            })
            .collect::<Result<_>>()?;

        let mut this = Self {
            name: input.ident.clone(),
            options,
            dispatch_target,
            methods: Vec::new(),
            final_methods: Vec::new(),
            traits,
            assoc_types: Vec::new(),
        };

        input.vis = parse_quote!(pub);
        input.ident = format_ident!("Interface");

        // Associated types are collected first so that method signatures can
        // bind `Self::Assoc` to the ancillary product type regardless of item order.
        for item in &mut input.items {
            if let TraitItem::Type(assoc) = item {
                this.register_assoc_type(assoc)?;
            }
        }

        let assoc_names: Vec<Ident> = this.assoc_types.iter().map(|x| x.name.clone()).collect();

        let mut mask = Vec::new();

        for item in input.items.iter_mut() {
            match item {
                TraitItem::Fn(f) => {
                    let method = this.register_method(f, &assoc_names)?;
                    mask.push(method.requires_dispatch())
                }
                TraitItem::Type(_) => mask.push(true),
                TraitItem::Const(x) => {
                    bail!(x => "Not supported. Consider defning a `const fn {}() -> {}` getter instead",
                        x.ident.to_string().to_lowercase(),
                        x.ty.clone().into_token_stream().to_string()
                    )
                }
                TraitItem::Macro(x) => {
                    bail!(x => "Cannot define a part of an interface via macros")
                }
                x => bail!(x => "This syntax is not supported inside interfaces"),
            }
        }

        // This removes all methods that are not implementable
        retain_by_mask(&mask, &mut input.items);

        Ok(this)
    }

    fn register_assoc_type(&mut self, assoc: &mut TraitItemType) -> Result<()> {
        ensure_empty_tokens!(assoc.generics.params, "Generic associated types are TBD");
        if assoc.generics.where_clause.is_some() {
            bail!(assoc => "Where clauses on associated types are TBD");
        }

        // Bounds become derives on the product type, just like supertraits do
        // for `Object`.
        let bounds = assoc
            .bounds
            .iter()
            .map(|x| match x {
                TypeParamBound::Trait(bound) => Ok(bound.path.clone()),
                other => bail!(other => "Unsupported bound on associated types"),
            })
            .collect::<Result<_>>()?;

        // The default is stripped from the trait and re-applied through the
        // interface meta to impls that leave the associated type unset.
        let default = assoc.default.take().map(|(_, ty)| ty);

        self.assoc_types.push(AssocType {
            name: assoc.ident.clone(),
            bounds,
            default,
        });
        Ok(())
    }

    fn register_method(
        &mut self,
        input: &mut TraitItemFn,
        assoc_names: &[Ident],
    ) -> Result<&Method> {
        let method = Method::from_trait(input, assoc_names)?;

        if matches!(method.fn_kind, FnKind::Const) && !self.dispatch_target.supports_const() {
            bail!(
                input.sig.ident =>
                "Const fn is not supported when using dynamic dispatch"
            );
        }

        let ret = self.methods.push_mut(method);

        Ok(ret)
    }

    fn export_meta(&self) -> TokenStream {
        let assoc_metas: Vec<AssocMeta> = self
            .assoc_types
            .iter()
            .map(|assoc| AssocMeta {
                name: assoc.name.clone(),
                default: assoc.default.clone(),
            })
            .collect();

        let data = InterfaceMeta {
            mode: self.dispatch_target.mode().clone(),
            assume_unique: AssumeUnique(self.options.unsafe_assume_unique),
            shared: Shared(self.options.shared),
            tag_repr: self
                .options
                .tag_repr
                .clone()
                .unwrap_or_else(|| parse_quote! { &'static str }),
            assoc_types: Many::from(assoc_metas).into(),
        };

        export(format_ident!("__meta"), data, self.options.export)
    }

    fn codegen(self) -> Result<TokenStream> {
        let Self {
            name,
            options,
            dispatch_target,
            methods,
            final_methods,
            traits,
            assoc_types,
        } = self;

        let is_dynamic = matches!(dispatch_target.mode(), Mode::Dynamic);
        if is_dynamic && options.remote {
            bail!(name => "`remote` is not supported with dynamic dispatch");
        }
        if is_dynamic && !traits.is_empty() {
            bail!(name => "Supertraits are not supported with dynamic dispatch");
        }

        let default_repr = options.tag_repr.is_none();
        let tag_repr = options
            .tag_repr
            .unwrap_or_else(|| parse_quote! { &'static str });

        // The wire reads the repr back in a deserializable form: the default
        // `&'static str` repr is deserialized as a borrowed `&str`, a custom repr
        // as itself (which must then be `Deserialize`).
        let wire_repr: Type = if default_repr {
            parse_quote!(&'de str)
        } else {
            tag_repr.clone()
        };

        let maybe_remote = options
            .remote
            .then(|| remote_codegen(&methods, format_ident!("remote"), format_ident!("Object")))
            .transpose()?;

        let codegen = dispatch::dispatch(
            &dispatch_target,
            &name,
            &methods,
            traits,
            &assoc_types,
            options.unsafe_assume_unique,
            options.shared,
            options.inline,
        )?;

        let maybe_unsafe = options.unsafe_assume_unique.then_some(quote! { unsafe });

        let content = quote! {
            #codegen // ALL, Object
            #maybe_remote

            // A tag is a thin pointer to its repr, which lives in a private
            // 'static allocation. Every tag is pointer-sized regardless of the repr.
            #[derive(Clone, Copy)]
            pub struct Tag(&'static #tag_repr);

            // Pointer equality: distinct tags point to distinct static locations
            impl PartialEq for Tag {
                fn eq(&self, other: &Self) -> bool {
                    ::core::ptr::eq(self.0, other.0)
                }
            }
            impl Eq for Tag {}

            impl Tag {
                pub const #maybe_unsafe fn define(repr: &'static #tag_repr) -> Self { Self(repr) }
            }

            pub fn parse_tag(
                value: impl PartialEq<#tag_repr>,
            ) -> ::core::result::Result<Tag, ::plug::TagParseError<Descriptor>> {
                all().iter()
                    .find(|tag| value.eq(tag.0))
                    .copied()
                    .ok_or_else(::plug::TagParseError::new)
            }

            impl ::core::fmt::Display for Tag {
                fn fmt(&self, f: &mut ::core::fmt::Formatter<'_>) -> ::core::fmt::Result {
                    ::core::fmt::Display::fmt(&*self.0, f)
                }
            }

            // Serde is the only place the repr is read: serialize the pointee,
            // deserialize a wire value and intern it back to a canonical tag.
            impl ::plug::__codegen::serde::Serialize for Tag {
                fn serialize<S>(&self, serializer: S) -> ::core::result::Result<S::Ok, S::Error>
                where
                    S: ::plug::__codegen::serde::Serializer,
                {
                    ::plug::__codegen::serde::Serialize::serialize(&*self.0, serializer)
                }
            }

            impl<'de> ::plug::__codegen::serde::Deserialize<'de> for Tag {
                fn deserialize<D>(deserializer: D) -> ::core::result::Result<Self, D::Error>
                where
                    D: ::plug::__codegen::serde::Deserializer<'de>,
                {
                    let value: #wire_repr =
                        <#wire_repr as ::plug::__codegen::serde::Deserialize>::deserialize(deserializer)?;
                    parse_tag(value).map_err(|e| {
                        <D::Error as ::plug::__codegen::serde::de::Error>::custom(e)
                    })
                }
            }

            pub struct Descriptor;

            impl ::plug::InterfaceDescriptor for Descriptor {
                type Object = Object;
                type Tag = Tag;
                fn all() -> &'static [Self::Tag] {
                    all()
                }
            }

            impl Object {
                #(#final_methods)*
            }
        };

        Ok(content)
    }
}

pub fn trait_to_interface(attrs: DispatchTarget, mut trait_: ItemTrait) -> Result<TokenStream> {
    ensure_empty_tokens!(trait_.generics.params, "Generic interfaces are TBD");

    let vis = trait_.vis.clone();

    let shape = InterfaceShape::parse(&mut trait_, attrs)?;

    let name = shape.name.clone();
    let shared = shape.options.shared;
    let meta = shape.export_meta();
    let dispatched = shape.codegen()?;

    // `#[shared]` objects are awaited across threads, so the erased async
    // methods must yield Send futures. async_fn_in_trait does not promise Send,
    // which would break the Mirror bridge cast; desugar to RPITIT + Send.
    if shared {
        for item in &mut trait_.items {
            if let TraitItem::Fn(f) = item
                && f.sig.asyncness.take().is_some()
            {
                let ret = match &f.sig.output {
                    syn::ReturnType::Default => parse_quote!(()),
                    syn::ReturnType::Type(_, ty) => (*ty).clone(),
                };
                f.sig.output =
                    parse_quote! { -> impl ::core::future::Future<Output = #ret> + Send };
            }
        }
    }

    Ok(quote! {
        #[allow(non_snake_case, non_camel_case_types)]
        #vis mod #name {
            use super::*;

            #trait_ #meta #dispatched
        }
    })
}

// Interface meta is imported by impls

pub struct AssocMeta {
    pub name: Ident,
    pub default: Option<Type>,
}

impl syn::parse::Parse for AssocMeta {
    fn parse(input: syn::parse::ParseStream) -> Result<Self> {
        let name = input.parse()?;
        let default = if input.peek(syn::Token![=]) {
            input.parse::<syn::Token![=]>()?;
            Some(input.parse()?)
        } else {
            None
        };
        Ok(Self { name, default })
    }
}

impl quote::ToTokens for AssocMeta {
    fn to_tokens(&self, tokens: &mut TokenStream) {
        self.name.to_tokens(tokens);
        if let Some(ty) = &self.default {
            TokenDef![=].to_tokens(tokens);
            ty.to_tokens(tokens);
        }
    }
}

// TODO: custom "bool" type instead (needs to be bracketed like Many)
syn::custom_keyword!(unsafe_assume_unique);

// Optional meta flag: parses the keyword when present, emits it only when set.
#[derive(Clone, Copy)]
pub struct AssumeUnique(pub bool);

impl syn::parse::Parse for AssumeUnique {
    fn parse(input: syn::parse::ParseStream) -> Result<Self> {
        if input.peek(unsafe_assume_unique) {
            input.parse::<unsafe_assume_unique>()?;
            Ok(Self(true))
        } else {
            Ok(Self(false))
        }
    }
}

impl quote::ToTokens for AssumeUnique {
    fn to_tokens(&self, tokens: &mut TokenStream) {
        if self.0 {
            let kw = unsafe_assume_unique::default();
            quote::ToTokens::to_tokens(&kw, tokens);
        }
    }
}

syn::custom_keyword!(shared);

// Optional meta flag mirroring `#[shared]`: carried to impl-side registration so
// erased async statics can use Send futures.
#[derive(Clone, Copy)]
pub struct Shared(pub bool);

impl syn::parse::Parse for Shared {
    fn parse(input: syn::parse::ParseStream) -> Result<Self> {
        if input.peek(shared) {
            input.parse::<shared>()?;
            Ok(Self(true))
        } else {
            Ok(Self(false))
        }
    }
}

impl quote::ToTokens for Shared {
    fn to_tokens(&self, tokens: &mut TokenStream) {
        if self.0 {
            let kw = shared::default();
            quote::ToTokens::to_tokens(&kw, tokens);
        }
    }
}

parse!(
    struct InterfaceMeta {
        mode: Mode,
        assume_unique: AssumeUnique,
        shared: Shared,
        tag_repr: Type,
        assoc_types: Bracketed<Many<AssocMeta>>,
    }
);
