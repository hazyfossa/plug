use proc_macro2::TokenStream;
use syn::{
    Ident, Path, Result, Token,
    parse::{Parse, ParseStream},
};

use crate::{
    interface::{AssocType, Mode},
    method::Method,
    parse::Many,
};

pub mod direct;
pub mod dynamic;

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
