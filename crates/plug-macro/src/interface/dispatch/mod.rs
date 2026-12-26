use proc_macro2::TokenStream;
use quote::quote;
use syn::{
    Ident, Path, Result, Token,
    parse::{Parse, ParseStream},
};

use crate::{
    amyhow, bail,
    interface::{AssocType, Mode, implement::registered_module_object_marker},
    method::{CallTarget, Determinant, Method},
    parse::{Many, PathExt},
};

pub mod direct;
pub mod dynamic;

use direct::ImplRef;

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
        self.assoc.iter().copied().filter(
            move |m| matches!(&m.determinant, Determinant::Assoc { assoc, .. } if assoc == name),
        )
    }

    pub fn has_statics(&self) -> bool {
        !self.tag.is_empty() || !self.assoc.is_empty()
    }
}

pub fn interface_method(method: &Method, body: TokenStream) -> TokenStream {
    let sig = method.signature(CallTarget::Interface);
    quote! { pub #sig { #body } }
}

pub fn current_tag_sig() -> TokenStream {
    quote! { pub fn current_tag(&self) -> Tag }
}

pub fn invalid_tag_fallback(assume_unique: bool) -> TokenStream {
    if assume_unique {
        quote! { unsafe { ::core::hint::unreachable_unchecked() } }
    } else {
        quote! { unreachable!("invalid tag") }
    }
}

pub struct DispatchTarget {
    pub(crate) mode: Mode,
    pub(crate) paths: Option<Vec<Path>>,
}

pub fn resolve_impls(target: &DispatchTarget, name: &Ident) -> Result<Vec<ImplRef>> {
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

        if let Some(paths) = &paths {
            for p in paths {
                if p.segments.len() == 1 {
                    let ident = &p.segments[0].ident;
                    const OPTIONS: &[&str] =
                        &["remote", "shared", "export", "unsafe_assume_unique", "inline", "tag_repr"];
                    if OPTIONS.contains(&ident.to_string().as_str()) {
                        bail!(ident => "`{ident}` is a helper attribute; write `#[{ident}]` above the trait, not inside `#[plug(...)]`");
                    }
                }
            }
        }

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
        Mode::Dynamic => {
            dynamic::dispatch(name, methods, assoc_types, assume_unique, shared, inline)
        }
        _ => direct::dispatch(target, name, methods, traits, assoc_types, assume_unique),
    }
}
