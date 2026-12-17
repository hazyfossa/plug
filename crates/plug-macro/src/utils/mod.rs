pub mod meta_passing;
pub mod parse;

macro_rules! amyhow {
    (@span $tokens:expr) => { $tokens.span() };
    (@span) => { proc_macro2::Span::call_site() };

    ($($tokens:expr)? => $($fmt:tt)*) => {
        syn::Error::new(
            $crate::amyhow!(@span $($tokens)?),
            format!($($fmt)*)
        )
    };
}
pub(crate) use amyhow;

macro_rules! bail {
    ($($tt:tt)*) => {
        return Err($crate::amyhow!($($tt)*))
    };
}
pub(crate) use bail;

macro_rules! ensure_empty_tokens {
    ($tokens:expr, $($err:tt)*) => {
        if !$tokens.is_empty() {
            bail!($tokens => $($err)*);
        }
    };
}
pub(crate) use ensure_empty_tokens;

// TODO: ponder on this
// Tokens carried through the macro_rules wormhole lose receiver/keyword hygiene
// (e.g. `self` stops resolving); re-anchor them at the invocation site.
pub(crate) fn respan(
    tokens: proc_macro2::TokenStream,
    span: proc_macro2::Span,
) -> proc_macro2::TokenStream {
    use proc_macro2::TokenTree;
    tokens
        .into_iter()
        .map(|mut tree| {
            if let TokenTree::Group(group) = &mut tree {
                *group = proc_macro2::Group::new(group.delimiter(), respan(group.stream(), span));
            }
            tree.set_span(span);
            tree
        })
        .collect()
}

pub fn retain_by_mask<T>(mask: &[bool], values: &mut Vec<T>) {
    assert_eq!(mask.len(), values.len());

    let mut iter = mask.iter();

    // Compiler should eliminate unwraps with the assert above
    values.retain(|_| *iter.next().unwrap());
}

macro_rules! TokenDef {
    ($($tt:tt)*) => {
        syn::Token![$($tt)*](proc_macro2::Span::call_site())
    };
}
pub(crate) use TokenDef;
use syn::{TypeImplTrait, TypeParamBound};

pub fn is_future(ty: &TypeImplTrait) -> bool {
    ty.bounds
        .iter()
        .find(|x| match x {
            TypeParamBound::Trait(xt) => {
                matches!(
                    xt.path.get_ident().map(|i| i.to_string()).as_deref(),
                    Some("Future")
                )
            }
            _ => false,
        })
        .is_some()
}
