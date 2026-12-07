use std::{
    collections::HashMap,
    sync::{LazyLock, RwLock},
};

use proc_macro2::TokenStream;
use quote::{ToTokens, quote};
use syn::{Ident, LitInt, Path, Result, parse::Parse, parse_quote};

use crate::{
    amyhow,
    parse::{Bracketed, Many, Tokens, parse},
};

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

// TODO: this could be linktime...
type Callback = fn(RawImport) -> Result<TokenStream>;
type CallbackToken = u32;

#[derive(Default)]
struct CallbackRegistry {
    free_token: CallbackToken,
    inner: HashMap<CallbackToken, Callback>,
}

impl CallbackRegistry {
    fn register(&mut self, f: Callback) -> CallbackToken {
        let token = self.free_token;
        self.free_token += 1;
        self.inner.insert(token, f);
        token
    }

    // Callbacks fire exactly once per import chain; removing them keeps
    // the registry from growing for the lifetime of the proc-macro server
    fn take(&mut self, token: CallbackToken) -> Option<Callback> {
        self.inner.remove(&token)
    }
}

static CB: LazyLock<RwLock<CallbackRegistry>> =
    LazyLock::new(|| RwLock::new(CallbackRegistry::default()));

parse!(
    struct ImportContinuation {
        callback_token: LitInt,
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
    fn new(sources: Vec<Path>, callback_token: CallbackToken, pass: TokenStream) -> Self {
        Self {
            got: Many::from(Vec::new()).into(),
            remaining_sources: Many::from(sources).into(),
            cons: ImportContinuation {
                callback_token: parse_quote!(#callback_token),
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
            let cons = chain.cons.inner;

            let aux = cons.passed.inner;
            let callback_token = cons.callback_token.base10_parse()?;
            let imported = chain.got.inner.inner.into_iter().map(|x| x.inner).collect();

            let callback = CB
                .write()
                .unwrap()
                .take(callback_token)
                .ok_or_else(|| amyhow!(=> "undefined callback token: {callback_token}"))?;

            callback(RawImport { imported, aux })
        }
    }
}

pub fn import<Aux: ToTokens>(
    sources: impl IntoIterator<Item = Path>,
    aux: Aux,
    callback: Callback,
) -> Result<TokenStream> {
    let token = CB.write().unwrap().register(callback);

    let sources = sources.into_iter().collect();
    let pass = aux.to_token_stream();
    let chain = ImportChain::new(sources, token, pass);

    import_advance(chain)
}

macro_rules! with_import {
    ($source:ident => $fn:ident($aux:ident)) => {
        $crate::meta_passing::with_import!(#stack [$source] => |$aux, imported_raw| {
            let mut raw = imported_raw;
            let imp = raw.pop().unwrap();
            $fn($aux, imp)
        })
    };

    (#stack $sources:expr => |$aux:ident, $imp:ident| { $($body:tt)* } ) => {
        $crate::meta_passing::import($sources, $aux, move |raw| {
            let ($aux, $imp) = raw.decode()?;
            $($body)*
        })
    };
}

pub(crate) use with_import;
