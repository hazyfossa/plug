// TODOs:
// storage model (blocked on paradigm)
// (try to) rewrite attr parsing
// resolve `cfg` attrs
// token wormhole for assoc type defaults
// #[plug(manual)] trait bounds
// hint when toplevel macro is placed on `fn`
// consider re-using the parent product type inside a wrapper on inherit

use proc_macro::TokenStream;
use quote::quote;
use syn::{
    Attribute, DeriveInput, ItemImpl, ItemTrait, Result, Token, Visibility, parse::Parse,
    parse_quote,
};

mod interface;
mod method;
mod remote;

mod utils;
use utils::*;

const NAME: &str = "plug";

#[proc_macro_attribute]
pub fn plug(attrs: TokenStream, input: TokenStream) -> TokenStream {
    let input = syn::parse_macro_input!(input as Code);
    expand(plug_impl(attrs.into(), input))
}

#[proc_macro]
#[doc(hidden)]
pub fn __import_advance(input: TokenStream) -> TokenStream {
    let chain = syn::parse_macro_input!(input as meta_passing::ImportChain);
    // Impl registration is the only import-chain user, so its pure continuation
    // is reconstructed here from the chain tokens rather than carried through them.
    expand(meta_passing::import_advance(
        chain,
        interface::finish_import,
    ))
}

#[proc_macro_derive(Data, attributes(serde))]
pub fn data(input: TokenStream) -> TokenStream {
    let mut item = syn::parse_macro_input!(input as DeriveInput);
    item.attrs
        .push(parse_quote!(#[::plug::__codegen::plug_macro::__annihilate]));

    quote! {
        #[derive(
            ::plug::__codegen::serde::Serialize,
            ::plug::__codegen::serde::Deserialize
        )]
        #[serde(crate = "::plug::__codegen::serde")]
        #item
    }
    .into()
}

#[doc(hidden)]
#[proc_macro_attribute]
pub fn __annihilate(_: TokenStream, _: TokenStream) -> TokenStream {
    TokenStream::new()
}

fn expand(result: Result<proc_macro2::TokenStream>) -> TokenStream {
    match result {
        Ok(tokens) => tokens.into(),
        Err(e) => e.to_compile_error().into(),
    }
}

enum Code {
    Trait(ItemTrait),
    Impl(ItemImpl),
}

impl Parse for Code {
    fn parse(input: syn::parse::ParseStream) -> Result<Self> {
        // Skip attributes
        let tmp = input.fork();
        let _ = tmp.call(Attribute::parse_outer)?;
        let _ = tmp.parse::<Visibility>();
        let target = tmp.lookahead1();

        if target.peek(Token![trait]) {
            input.parse().map(Self::Trait)
        } else if target.peek(Token![impl]) {
            input.parse().map(Self::Impl)
        } else {
            Err(target.error())
        }
    }
}

fn plug_impl(attrs: proc_macro2::TokenStream, input: Code) -> Result<proc_macro2::TokenStream> {
    match input {
        Code::Trait(x) => interface::trait_to_interface(syn::parse2(attrs)?, x),
        Code::Impl(x) => interface::register_impl(syn::parse2(attrs)?, x),
    }
}
