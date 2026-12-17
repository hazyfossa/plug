use proc_macro2::{TokenStream, TokenTree};
use quote::{ToTokens, format_ident, quote};
use syn::{Ident, Path, Result, parse::Parse};

use crate::parse::{Bracketed, Many, Tokens, parse};

pub fn export<T: ToTokens>(marker: Ident, input: T) -> TokenStream {
    let crate_export = format_ident!(
        "{marker}_{:x}",
        getrandom::u64().expect("Failed to generate random number")
    );

    quote! {
        #[doc(hidden)]
        #[macro_export]
        macro_rules! #crate_export {
            ([$($other_imports:tt)*] $($data:tt)*) => {
                ::plug::__codegen::plug_macro::__import_advance!([[#input], $($other_imports)*] $($data)* );
            };
        }

        pub use #crate_export as #marker;
    }
}

pub struct RawImport {
    imported: Vec<TokenStream>,
    aux: TokenStream,
}

impl RawImport {
    // The aux is self-describing: a leading keyword selects the continuation
    // (interface-inherit vs impl registration).
    pub fn aux_starts_with(&self, keyword: &str) -> bool {
        self.aux
            .clone()
            .into_iter()
            .next()
            .is_some_and(|tree| matches!(tree, TokenTree::Ident(ident) if ident == keyword))
    }

    pub fn decode<Aux: Parse, Imp: Parse>(self) -> Result<(Aux, Vec<Imp>)> {
        let aux = syn::parse2(self.aux)?;

        let imported = self
            .imported
            .into_iter()
            .map(syn::parse2)
            .collect::<Result<_>>()?;

        Ok((aux, imported))
    }
}

pub type Continuation = fn(RawImport) -> Result<TokenStream>;

parse!(
    struct ImportContinuation {
        passed: Tokens,
    }
);

parse!(
    pub struct ImportChain {
        got: Bracketed<Many<Tokens>>,
        remaining_sources: Bracketed<Many<Path>>,
        cons: Bracketed<ImportContinuation>,
    }
);

impl ImportChain {
    fn new(sources: Vec<Path>, pass: TokenStream) -> Self {
        Self {
            got: Many::from(Vec::new()).into(),
            remaining_sources: Many::from(sources).into(),
            cons: ImportContinuation {
                passed: pass.into(),
            }
            .into(),
        }
    }
}

// TODO: non-empty case can be outlined as declarative macro
pub fn import_advance(mut chain: ImportChain, done: Continuation) -> Result<TokenStream> {
    match chain.remaining_sources.inner.inner.pop() {
        Some(source) => Ok(quote! { #source!(#chain); }),
        None => {
            let aux = chain.cons.inner.passed.inner;
            let imported = chain.got.inner.inner.into_iter().map(|x| x.inner).collect();
            done(RawImport { imported, aux })
        }
    }
}

pub fn import<Aux: ToTokens>(
    sources: impl IntoIterator<Item = Path>,
    aux: Aux,
    done: Continuation,
) -> Result<TokenStream> {
    let sources = sources.into_iter().collect();
    let pass = aux.to_token_stream();
    let chain = ImportChain::new(sources, pass);

    import_advance(chain, done)
}
