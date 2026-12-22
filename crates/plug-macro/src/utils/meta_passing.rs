use proc_macro2::TokenStream;
use quote::{ToTokens, format_ident, quote};
use syn::{Ident, Path, Result, parse::Parse};

use crate::parse::{Bracketed, Many, Tokens, parse};

pub fn export<T: ToTokens>(marker: Ident, input: T, global: bool) -> TokenStream {
    let (export, local_ident) = match global {
        true => {
            let local_ident = format_ident!(
                "{marker}_{:x}",
                getrandom::u64().expect("Failed to generate random number")
            );

            (quote! { pub use #local_ident as #marker; }, local_ident)
        }
        false => (quote! { pub(crate) use #marker; }, marker),
    };

    let maybe_macro_export = global.then_some(quote! { #[macro_export] });

    quote! {
        #[doc(hidden)]
        #maybe_macro_export
        macro_rules! #local_ident {
            ([$($other_imports:tt)*] $($data:tt)*) => {
                ::plug::__codegen::plug_macro::__import_advance!([[#input], $($other_imports)*] $($data)* );
            };
        }

        #export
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
pub fn import_advance(mut chain: ImportChain) -> Result<TokenStream> {
    match chain.remaining_sources.inner.inner.pop() {
        Some(source) => Ok(quote! { #source!(#chain); }),
        None => {
            let aux = chain.cons.inner.passed.inner;
            let imported = chain.got.inner.inner.into_iter().map(|x| x.inner).collect();
            crate::interface::finish_import(RawImport { imported, aux })
        }
    }
}

pub fn import<Aux: ToTokens>(
    sources: impl IntoIterator<Item = Path>,
    aux: Aux,
) -> Result<TokenStream> {
    let sources = sources.into_iter().collect();
    let pass = aux.to_token_stream();
    let chain = ImportChain::new(sources, pass);

    import_advance(chain)
}
