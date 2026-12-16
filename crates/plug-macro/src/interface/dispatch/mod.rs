use proc_macro2::TokenStream;
use quote::quote;
use syn::{
    Ident, Path, Result, Token,
    parse::{Parse, ParseStream},
};

use crate::{
    interface::{AssocType, Mode},
    method::{CallTarget, Determinant, Method},
    parse::Many,
};

pub mod direct;
pub mod dynamic;

// Dispatched methods grouped by the carrier their determinant inspects. Both
// the direct (product-enum) and dynamic (erased) paths emit one impl block per
// carrier — `Object`, `Tag`, and each associated product — so they share this
// classification rather than re-filtering by determinant.
pub struct Dispatched<'a> {
    pub stateful: Vec<&'a Method>,
    pub tag: Vec<&'a Method>,
    pub assoc: Vec<&'a Method>,
}

impl<'a> Dispatched<'a> {
    pub fn new(methods: &'a [Method]) -> Self {
        let mut this = Self {
            stateful: Vec::new(),
            tag: Vec::new(),
            assoc: Vec::new(),
        };
        for method in methods.iter().filter(|m| m.requires_dispatch()) {
            match &method.determinant {
                Determinant::SelfValue => this.stateful.push(method),
                Determinant::Tag => this.tag.push(method),
                Determinant::Assoc { .. } => this.assoc.push(method),
            }
        }
        this
    }

    pub fn assoc_for(&self, name: &Ident) -> impl Iterator<Item = &'a Method> {
        self.assoc.iter().copied().filter(move |m| {
            matches!(&m.determinant, Determinant::Assoc { assoc, .. } if assoc == name)
        })
    }

    pub fn has_statics(&self) -> bool {
        !self.tag.is_empty() || !self.assoc.is_empty()
    }
}

// An interface-facing method: the determinant's carrier becomes the receiver,
// so the signature is shared across dispatch paths; only the body differs.
pub fn interface_method(method: &Method, body: TokenStream) -> TokenStream {
    let sig = method.signature(CallTarget::Interface);
    quote! { pub #sig { #body } }
}

pub fn current_tag_sig() -> TokenStream {
    quote! { pub fn current_tag(&self) -> Tag }
}

// With `unsafe_assume_unique` the caller guarantees a canonical tag, so the
// fallthrough is impossible; otherwise it is a safe panic.
pub fn invalid_tag_fallback(assume_unique: bool) -> TokenStream {
    if assume_unique {
        quote! { unsafe { ::core::hint::unreachable_unchecked() } }
    } else {
        quote! { unreachable!("invalid tag") }
    }
}

pub struct DispatchTarget {
    mode: Mode,
    paths: Option<Vec<Path>>,
}

impl DispatchTarget {
    pub fn mode(&self) -> &Mode {
        &self.mode
    }

    pub fn supports_const(&self) -> bool {
        !matches!(self.mode, Mode::Dynamic)
    }
}

impl Parse for DispatchTarget {
    fn parse(input: ParseStream) -> Result<Self> {
        let mode_parse = input.lookahead1();

        let mode = if mode_parse.peek(Token![mod]) {
            input.parse::<Token![mod]>()?;
            Mode::FromMod
        } else if mode_parse.peek(Token![dyn]) {
            input.parse::<Token![dyn]>()?;
            Mode::Dynamic
        } else {
            Mode::Direct
        };

        let paths: Option<Many<Path>> = match mode {
            Mode::Direct => Some(input.parse()?),
            Mode::FromMod => {
                let content;
                syn::parenthesized!(content in input);
                Some(content.parse()?)
            }
            Mode::Dynamic => None,
        };

        let paths = paths.map(|x| x.inner);

        Ok(DispatchTarget { mode, paths })
    }
}

// Returned TokenStream provides the following Items:
// `ALL` - array of all located tags
// `Object` - a product type of all `Object`s
// one product type per associated type of the interface
pub fn dispatch(
    target: &DispatchTarget,
    name: &Ident,
    methods: &[Method],
    traits: Vec<Path>,
    assoc_types: &[AssocType],
    assume_unique: bool,
    shared: bool,
    inline: Option<usize>,
) -> Result<TokenStream> {
    match target.mode {
        Mode::Dynamic => dynamic::dispatch(name, methods, assoc_types, assume_unique, shared, inline),
        _ => direct::dispatch(target, name, methods, traits, assoc_types, assume_unique),
    }
}
