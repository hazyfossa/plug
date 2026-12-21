use std::marker::PhantomData;

use proc_macro2::TokenStream;
use quote::{ToTokens, TokenStreamExt, quote};
use syn::{
    Attribute, Expr, ExprLit, Ident, Lit, Path, Result, Token, Type,
    parse::{Parse, ParseStream},
    punctuated::Punctuated,
    spanned::Spanned,
};

use crate::{TokenDef, bail};

// Many

pub struct Many<T, C = Vec<T>> {
    pub inner: C,
    _phantom: PhantomData<T>,
}

impl<T, C> From<C> for Many<T, C> {
    fn from(value: C) -> Self {
        Self {
            inner: value,
            _phantom: PhantomData,
        }
    }
}

impl<T: Parse, C: FromIterator<T>> Parse for Many<T, C> {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        Punctuated::<T, Token![,]>::parse_terminated(input)
            .map(|x| Self::from(x.into_iter().collect::<C>()))
    }
}

impl<T, C> ToTokens for Many<T, C>
where
    T: ToTokens,
    for<'a> &'a C: IntoIterator<Item = &'a T>,
{
    fn to_tokens(&self, tokens: &mut TokenStream) {
        tokens.append_terminated(&self.inner, TokenDef![,]);
    }
}

// Bracketed

pub struct Bracketed<T> {
    pub inner: T,
}

impl<T> From<T> for Bracketed<T> {
    fn from(value: T) -> Self {
        Self { inner: value }
    }
}

impl<T> Parse for Bracketed<T>
where
    T: Parse,
{
    fn parse(input: syn::parse::ParseStream) -> Result<Self> {
        let content;
        syn::bracketed!(content in input);
        let inner = content.parse()?;
        Ok(Self { inner })
    }
}

impl<T> ToTokens for Bracketed<T>
where
    T: ToTokens,
{
    fn to_tokens(&self, tokens: &mut TokenStream) {
        let this = &self.inner;
        tokens.append_all(quote! { [#this] });
    }

    fn into_token_stream(self) -> TokenStream
    where
        Self: Sized,
    {
        let this = &self.inner;
        quote! { [#this] }
    }
}

pub type Tokens = Bracketed<TokenStream>;

// Macro

macro_rules! parse {
    (
        $(#[$($attr:meta)*])*
        $vis:vis enum $name:ident {
            $( $field:ident = $tok:tt ),* $(,)?
            $(@default $default:ident)?
        }
) => {
        $(#[$($attr)*])*
        $vis enum $name {
            $($field,)*
            $($default)?
        }

        impl syn::parse::Parse for $name {
            fn parse(input: syn::parse::ParseStream) -> Result<Self> {
                let next = input.lookahead1();

                $(
                    if next.peek(syn::Token![$tok]) {
                        // TODO: consider not discarding the span here
                        let _ = input.parse::<syn::Token![$tok]>()?;
                        return Ok(Self::$field);
                    }
                )*

                $(
                    return Ok(Self::$default);
                )?

                #[allow(unused)]
                Err(next.error())
            }
        }

        impl quote::ToTokens for $name {
            fn to_tokens(&self, tokens: &mut TokenStream) {
                match self {
                    $(Self::$field => syn::Token![$tok](proc_macro2::Span::call_site()).to_tokens(tokens),)*
                    $(Self::$default => (),)?
                }
            }
        }
    };


    ($vis:vis struct $name:ident {
        $( $field:ident: $ty:ty ),* $(,)?
    }) => {
        $vis struct $name {
            $($field: $ty),*
        }

        impl syn::parse::Parse for $name {
            fn parse(input: syn::parse::ParseStream) -> syn::Result<Self> {
                Ok(Self {
                    $($field: input.parse()?),*
                })
            }
        }

        impl quote::ToTokens for $name {
            fn to_tokens(&self, tokens: &mut TokenStream) {
                $(self.$field.to_tokens(tokens);)*
            }
        }
    };
}
pub(crate) use parse;

// Declarative attribute structs: each field is a bare helper attribute named
// after the field. `bool` fields are flags (`#[sealed]`), `Option<T>` fields are
// name-value pairs (`#[inline = 16]`). Unrelated attributes are left in place.
macro_rules! attrs {
    ($vis:vis struct $name:ident {
        $( $field:ident : $ty:ty ),* $(,)?
    }) => {
        $vis struct $name {
            $($field: $ty),*
        }

        impl $crate::parse::FromAttrs for $name {
            fn from_attrs(attrs: &mut Vec<syn::Attribute>) -> syn::Result<Self> {
                Ok(Self {
                    $($field: $crate::parse::take_attr::<$ty>(attrs, stringify!($field))?),*
                })
            }
        }
    };
}
pub(crate) use attrs;

// Path

pub trait PathExt {
    fn last_ident(&self) -> Result<&Ident>;
    fn join(&self, ident: Ident) -> Path;
}

impl PathExt for Path {
    fn last_ident(&self) -> Result<&Ident> {
        match self.segments.last() {
            Some(x) => Ok(&x.ident),
            None => bail!(self => "expected non-empty path"),
        }
    }

    fn join(&self, ident: Ident) -> Path {
        let mut new_path = self.clone();

        new_path.segments.push(syn::PathSegment {
            ident,
            arguments: syn::PathArguments::None,
        });

        new_path
    }
}

// Attrs

pub trait FromAttrs: Sized {
    fn from_attrs(attrs: &mut Vec<Attribute>) -> Result<Self>;
}

pub fn parse_attrs<T: FromAttrs>(x: &mut Vec<Attribute>) -> Result<T> {
    T::from_attrs(x)
}

// A single field's attribute shape, selected by the field's type.
pub trait AttrField: Default + Sized {
    fn parse_attr(attr: &Attribute) -> Result<Self>;
}

impl AttrField for bool {
    fn parse_attr(attr: &Attribute) -> Result<Self> {
        attr.meta.require_path_only()?;
        Ok(true)
    }
}

impl<T: AttrValue> AttrField for Option<T> {
    fn parse_attr(attr: &Attribute) -> Result<Self> {
        let nv = attr.meta.require_name_value()?;
        T::from_value(&nv.value).map(Some)
    }
}

// The value of a `#[name = value]` attribute. syn parses the value as an `Expr`;
// types that are not valid expressions are recovered by re-parsing its tokens.
pub trait AttrValue: Sized {
    fn from_value(value: &Expr) -> Result<Self>;
}

impl AttrValue for usize {
    fn from_value(value: &Expr) -> Result<Self> {
        match value {
            Expr::Lit(ExprLit {
                lit: Lit::Int(int), ..
            }) => int.base10_parse(),
            other => bail!(other => "expected an integer literal"),
        }
    }
}

impl AttrValue for Type {
    fn from_value(value: &Expr) -> Result<Self> {
        match value {
            Expr::Lit(ExprLit {
                lit: Lit::Str(s), ..
            }) => s.parse(),
            other => syn::parse2(other.to_token_stream()),
        }
    }
}

// Removes and parses the single attribute named `name`; absent yields the
// default, more than one is an error.
pub fn take_attr<T: AttrField>(attrs: &mut Vec<Attribute>, name: &str) -> Result<T> {
    let matching: Vec<Attribute> = attrs
        .extract_if(.., |attr| attr.path().is_ident(name))
        .collect();

    match matching.as_slice() {
        [] => Ok(T::default()),
        [attr] => T::parse_attr(attr),
        [_, second, ..] => bail!(second => "duplicate attribute `#[{name}]`"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // The wrappers must parse and re-emit symmetrically: `Many` is comma-terminated
    // (trailing comma included), `Bracketed` round-trips through `[]`. The meta
    // import chain relies on this symmetry to pass data between macro expansions.
    #[test]
    fn many_and_bracketed_roundtrip() {
        let many: Many<Path> = syn::parse_str("A, B,").unwrap();
        assert_eq!(many.inner.len(), 2);
        assert_eq!(many.to_token_stream().to_string(), "A , B ,");

        let bracketed: Bracketed<Many<Path>> = syn::parse_str("[A, B]").unwrap();
        let tokens = bracketed.to_token_stream();
        assert_eq!(tokens.to_string(), "[A , B ,]");

        let reparsed: Bracketed<Many<Path>> = syn::parse2(tokens).unwrap();
        assert_eq!(reparsed.inner.inner.len(), 2);
    }

    attrs! {
        struct Options {
            flag: bool,
            count: Option<usize>,
            ty: Option<Type>,
        }
    }

    #[test]
    fn attrs_parse_flags_values_and_preserve_the_rest() {
        let mut item: syn::ItemFn = syn::parse_quote! {
            #[flag]
            #[count = 16]
            #[ty = u8]
            #[allow(dead_code)]
            fn f() {}
        };

        let options = Options::from_attrs(&mut item.attrs).unwrap();
        assert!(options.flag);
        assert_eq!(options.count, Some(16));
        assert_eq!(options.ty.unwrap().into_token_stream().to_string(), "u8");

        // Only the unrelated attribute survives.
        assert_eq!(item.attrs.len(), 1);
        assert!(item.attrs[0].path().is_ident("allow"));
    }

    #[test]
    fn attrs_default_when_absent() {
        let mut item: syn::ItemFn = syn::parse_quote! { fn f() {} };
        let options = Options::from_attrs(&mut item.attrs).unwrap();
        assert!(!options.flag);
        assert_eq!(options.count, None);
        assert!(options.ty.is_none());
    }

    #[test]
    fn duplicate_attr_is_rejected() {
        let mut item: syn::ItemFn = syn::parse_quote! {
            #[flag]
            #[flag]
            fn f() {}
        };
        assert!(Options::from_attrs(&mut item.attrs).is_err());
    }

    #[test]
    fn type_value_accepts_paths_and_strings() {
        let mut item: syn::ItemFn = syn::parse_quote! {
            #[ty = "Vec<u8>"]
            fn f() {}
        };
        let options = Options::from_attrs(&mut item.attrs).unwrap();
        assert_eq!(
            options.ty.unwrap().into_token_stream().to_string(),
            "Vec < u8 >"
        );
    }
}
