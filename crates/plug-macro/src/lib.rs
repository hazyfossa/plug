// TODOs:
// [ ] dyn path
// [ ] loading interfaces from config
// [ ] storage model (blocked on paradigm)
// [ ] (try to) rewrite attr parsing
// [ ] tag runtime parsing
// [ ] resolve `cfg` attrs

use proc_macro::TokenStream;
use syn::{Attribute, ItemImpl, ItemStruct, ItemTrait, Result, Token, Visibility, parse::Parse};

mod interface;
mod method;
mod object;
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
    expand(meta_passing::import_advance(chain))
}

fn expand(result: Result<proc_macro2::TokenStream>) -> TokenStream {
    match result {
        Ok(tokens) => tokens.into(),
        Err(e) => e.to_compile_error().into(),
    }
}

enum Code {
    Struct(ItemStruct),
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
        } else if target.peek(Token![struct]) {
            input.parse().map(Self::Struct)
        } else {
            Err(target.error())
        }
    }
}

fn plug_impl(attrs: proc_macro2::TokenStream, input: Code) -> Result<proc_macro2::TokenStream> {
    match input {
        Code::Trait(x) => interface::trait_to_interface(syn::parse2(attrs)?, x),
        Code::Impl(x) => interface::register_impl(syn::parse2(attrs)?, x),
        Code::Struct(x) => object::struct_to_object(syn::parse2(attrs)?, x),
    }
}
