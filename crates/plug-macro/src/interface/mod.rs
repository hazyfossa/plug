use std::collections::BTreeSet;

use darling::FromAttributes;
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
    meta_passing::{RawImport, export, import},
    method::{FnKind, Method},
    parse::{Bracketed, Many, PathExt, parse, parse_attrs},
    remote::remote_codegen,
    retain_by_mask,
};

mod dispatch;
mod implement;

use dispatch::{DispatchTarget, InheritSource, direct::ImplRef};

pub use implement::{const_redirect, finish_import, register_impl};

syn::custom_keyword!(inherit);
// Marks an import-chain aux as an interface-inherit context (vs an impl Context).
syn::custom_keyword!(__plug_interface);

#[derive(Clone)]
pub enum Mode {
    FromMod,
    Dynamic,
    Inherit,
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
        } else if next.peek(inherit) {
            input.parse::<inherit>()?;
            Ok(Self::Inherit)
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
            Self::Inherit => inherit::default().to_tokens(tokens),
            Self::Direct => (),
        }
    }
}

#[derive(FromAttributes)]
#[darling(attributes(plug))]
struct InterfaceOptions {
    #[darling(default, rename = "remote")]
    is_remote: bool,

    #[darling(default, rename = "unsafe_assume_unique")]
    assume_unique: bool,

    // dyn-only: add Send + Sync bounds to the erased storage so Object is shareable.
    #[darling(default, rename = "shared")]
    shared: bool,

    // dyn-only: inline storage capacity in bytes; larger impls fall back to the heap.
    #[darling(default)]
    inline: Option<usize>,

    tag_repr: Option<Type>,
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

    fn export_meta(&self) -> Result<TokenStream> {
        let mut variable_async_methods = BTreeSet::new();
        let mut const_methods = BTreeSet::new();

        for method in &self.methods {
            let ident = &method.name;
            match method.fn_kind {
                FnKind::Const => {
                    const_methods.insert(ident.clone());
                }
                FnKind::Async { sync_path: true } => {
                    variable_async_methods.insert(ident.clone());
                }
                _ => (),
            };
        }

        let assoc_metas: Vec<AssocMeta> = self
            .assoc_types
            .iter()
            .map(|assoc| AssocMeta {
                name: assoc.name.clone(),
                default: assoc.default.clone(),
            })
            .collect();

        let impl_metas: Vec<ImplRefMeta> = match self.dispatch_target.mode() {
            Mode::Direct | Mode::FromMod => self
                .dispatch_target
                .impl_refs(&self.name)?
                .iter()
                .map(|impl_| ImplRefMeta {
                    variant: impl_.variant.clone(),
                    path: impl_.path.clone(),
                })
                .collect(),
            _ => Vec::new(),
        };

        let data = InterfaceMeta {
            mode: self.dispatch_target.mode().clone(),
            assume_unique: AssumeUnique(self.options.assume_unique),
            tag_repr: self
                .options
                .tag_repr
                .clone()
                .unwrap_or_else(|| parse_quote! { &'static str }),
            assoc_types: Many::from(assoc_metas).into(),
            impls: Many::from(impl_metas).into(),
            const_methods: const_methods.into(),
            variable_async_methods: variable_async_methods.into(),
        };

        Ok(export(format_ident!("__meta"), data))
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
        if is_dynamic && options.is_remote {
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
            .is_remote
            .then(|| remote_codegen(&methods, format_ident!("remote"), format_ident!("Object")))
            .transpose()?;

        let codegen = dispatch::dispatch(
            &dispatch_target,
            &name,
            &methods,
            traits,
            &assoc_types,
            options.assume_unique,
            options.shared,
            options.inline,
        )?;

        let maybe_unsafe = options.assume_unique.then_some(quote! { unsafe });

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
                pub(crate) const #maybe_unsafe fn define(repr: &'static #tag_repr) -> Self { Self(repr) }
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

    if matches!(attrs.mode(), Mode::Inherit) {
        return inherit_interface(attrs, trait_);
    }

    let vis = trait_.vis.clone();

    let shape = InterfaceShape::parse(&mut trait_, attrs)?;

    let name = shape.name.clone();
    let meta = shape.export_meta()?;

    let dispatched = shape.codegen()?;

    Ok(interface_module(
        vis,
        name,
        trait_,
        meta,
        dispatched,
        TokenStream::new(),
    ))
}

fn interface_module(
    vis: syn::Visibility,
    name: Ident,
    trait_: ItemTrait,
    meta: TokenStream,
    dispatched: TokenStream,
    extra: TokenStream,
) -> TokenStream {
    quote! {
        #[allow(non_snake_case, non_camel_case_types)]
        #vis mod #name {
            use super::*;

            #trait_ #meta #dispatched #extra
        }
    }
}

// An `inherit` interface cannot dispatch until it knows the parent's mode and
// targets, which are only available through the parent's exported meta. The
// trait declaration is emitted here (source spans keep `self` hygienic); the
// wormhole fills the module with meta + dispatch + `From<Parent::Object>`. The
// carried trait is re-parsed for codegen only, never re-emitted.
fn inherit_interface(target: DispatchTarget, trait_: ItemTrait) -> Result<TokenStream> {
    let paths = target.paths.as_deref().unwrap_or(&[]);
    let [parent] = paths else {
        bail!(trait_.ident => "`inherit` takes exactly one parent interface");
    };
    let parent = parent.clone();

    let vis = trait_.vis.clone();
    let name = trait_.ident.clone();

    // Provisional Direct parse only to produce the trait declaration (rename to
    // Interface, strip non-implementable methods); the effective mode is applied
    // in the continuation, which re-checks mode-sensitive rules such as const.
    let mut declaration = trait_.clone();
    let provisional = DispatchTarget {
        mode: Mode::Direct,
        paths: None,
        inherit: None,
    };
    InterfaceShape::parse(&mut declaration, provisional)?;

    let ctx = InheritContext {
        trait_,
        parent: parent.clone(),
    };
    let source = parent.join(format_ident!("__meta"));
    let dispatch_hole = import([source], ctx, finish_interface_import)?;

    Ok(quote! {
        #[allow(non_snake_case, non_camel_case_types)]
        #vis mod #name {
            use super::*;

            #declaration
            #dispatch_hole
        }
    })
}

pub struct InheritContext {
    trait_: ItemTrait,
    parent: Path,
}

impl Parse for InheritContext {
    fn parse(input: ParseStream) -> Result<Self> {
        input.parse::<__plug_interface>()?;
        let trait_ = input.parse()?;
        let parent = input.parse()?;
        Ok(Self { trait_, parent })
    }
}

impl ToTokens for InheritContext {
    fn to_tokens(&self, tokens: &mut TokenStream) {
        __plug_interface::default().to_tokens(tokens);
        self.trait_.to_tokens(tokens);
        self.parent.to_tokens(tokens);
    }
}

// Terminal continuation for an `inherit` interface: resolve the effective
// dispatch from the parent's meta, then expand the child like a normal interface
// plus a `From<Parent::Object>` conversion.
pub fn finish_interface_import(raw: RawImport) -> Result<TokenStream> {
    let (ctx, mut imported) = raw.decode::<InheritContext, InterfaceMeta>()?;
    let parent_meta = imported.pop().unwrap();
    let InheritContext { mut trait_, parent } = ctx;

    let parent_impls: Vec<ImplRef> = parent_meta
        .impls
        .inner
        .inner
        .iter()
        .map(|meta| ImplRef {
            variant: meta.variant.clone(),
            path: meta.path.clone(),
        })
        .collect();

    let is_dyn = matches!(parent_meta.mode, Mode::Dynamic);
    let effective = DispatchTarget {
        mode: if is_dyn { Mode::Dynamic } else { Mode::Direct },
        paths: None,
        inherit: Some(InheritSource {
            impls: if is_dyn {
                Vec::new()
            } else {
                parent_impls.clone()
            },
        }),
    };

    // __import_advance runs inside a macro_rules expansion, where freshly
    // generated `self` receivers lose their hygiene. Anchor the generated items
    // to a source span carried in from the original trait so they resolve.
    let anchor = trait_.ident.span();

    let shape = InterfaceShape::parse(&mut trait_, effective)?;
    let meta = shape.export_meta()?;
    let dispatched = shape.codegen()?;
    let from = inherit_from(&parent, is_dyn, &parent_impls);

    let content = quote! { #meta #dispatched #from };
    Ok(crate::respan(content, anchor))
}

fn inherit_from(parent: &Path, is_dyn: bool, impls: &[ImplRef]) -> TokenStream {
    if is_dyn {
        quote! {
            impl From<#parent::Object> for Object {
                fn from(value: #parent::Object) -> Self {
                    let mut __any = value.__plug_into_any();
                    for __r in REGISTRY.as_slice() {
                        match (__r.__plug_from_any)(__any) {
                            Ok(__obj) => return __obj,
                            Err(__back) => __any = __back,
                        }
                    }
                    panic!("inherited object's impl does not implement this interface")
                }
            }
        }
    } else {
        let variants: Vec<&Ident> = impls.iter().map(|impl_| &impl_.variant).collect();
        quote! {
            impl From<#parent::Object> for Object {
                fn from(value: #parent::Object) -> Self {
                    match value {
                        #(#parent::Object::#variants(__value) => Self::#variants(__value),)*
                    }
                }
            }
        }
    }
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

parse!(
    struct InterfaceMeta {
        mode: Mode,
        assume_unique: AssumeUnique,
        tag_repr: Type,
        assoc_types: Bracketed<Many<AssocMeta>>,
        // Resolved dispatch impls (empty for dyn); lets an `inherit` child reuse
        // the parent's exact product variants.
        impls: Bracketed<Many<ImplRefMeta>>,
        const_methods: Many<Ident, BTreeSet<Ident>>,
        // TODO: revisit this once we settle the AsyncMethod flow
        // might need more state than an Ident
        variable_async_methods: Many<Ident, BTreeSet<Ident>>,
    }
);

// A resolved dispatch impl as carried through the meta wormhole: the product
// variant name plus the concrete object path (module marker already joined).
pub struct ImplRefMeta {
    pub variant: Ident,
    pub path: Path,
}

impl Parse for ImplRefMeta {
    fn parse(input: ParseStream) -> Result<Self> {
        let variant = input.parse()?;
        input.parse::<Token![=]>()?;
        let path = input.parse()?;
        Ok(Self { variant, path })
    }
}

impl ToTokens for ImplRefMeta {
    fn to_tokens(&self, tokens: &mut TokenStream) {
        self.variant.to_tokens(tokens);
        TokenDef![=].to_tokens(tokens);
        self.path.to_tokens(tokens);
    }
}
