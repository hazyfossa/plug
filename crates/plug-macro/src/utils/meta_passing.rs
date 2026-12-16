use proc_macro2::TokenStream;
use quote::{ToTokens, quote};
use syn::{Ident, Path, Result, parse::Parse};

use crate::parse::{Bracketed, Many, Tokens, parse};

pub fn export<T: ToTokens>(marker: Ident, input: T) -> TokenStream {
    quote! {
        #[doc(hidden)]
        macro_rules! #marker {
            ([$($other_imports:tt)*] $($data:tt)*) => {
                ::plug::__codegen::plug_macro::__import_advance!([[#input], $($other_imports)*] $($data)* );
            };
        }

        pub(crate) use #marker;
    }
}

pub struct RawImport {
    imported: Vec<TokenStream>,
    aux: TokenStream,
}

impl RawImport {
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
