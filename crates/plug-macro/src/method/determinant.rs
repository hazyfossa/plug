use syn::{Ident, Result};

use super::{Method, args::MethodArg};
use crate::bail;

// The value matched on to pick the dispatch target: the receiver, the product
// enum of an associated-type argument, or the `tag` quasi-receiver.
pub enum Determinant {
    SelfValue,
    Assoc { assoc: Ident, arg: Ident },
    Tag,
}

impl Determinant {
    pub fn resolve(method: &Method) -> Result<Self> {
        let marked: Vec<&MethodArg> = method.args.iter().filter(|arg| arg.is_marked()).collect();

        if method.receiver.is_some() {
            if let Some(arg) = marked.first() {
                bail!(arg.ident() => "#[plug(determinant)] is only valid on associated methods");
            }
            return Ok(Self::SelfValue);
        }

        match marked.as_slice() {
            [] => {
                let assoc_args: Vec<(&MethodArg, &Ident)> = method
                    .args
                    .iter()
                    .filter_map(|arg| arg.assoc().map(|assoc| (arg, assoc)))
                    .collect();

                match assoc_args.as_slice() {
                    [] => Ok(Self::Tag),
                    [(arg, assoc)] => Ok(Self::Assoc {
                        assoc: (*assoc).clone(),
                        arg: arg.ident().clone(),
                    }),
                    _ => bail!(
                        method.name =>
                        "Several associated-type arguments: annotate the dispatch target with #[plug(determinant)]"
                    ),
                }
            }
            [arg] => match arg.assoc() {
                Some(assoc) => Ok(Self::Assoc {
                    assoc: assoc.clone(),
                    arg: arg.ident().clone(),
                }),
                None => bail!(
                    arg.ident() =>
                    "#[plug(determinant)] requires an associated-type argument (`Self::Assoc`)"
                ),
            },
            [_, second, ..] => {
                bail!(second.ident() => "Only one argument may be marked #[plug(determinant)]")
            }
        }
    }

    // Whether the dispatch match already binds this argument to the impl's variant.
    pub fn binds_arg(&self, arg: &Ident) -> bool {
        matches!(self, Self::Assoc { arg: bound, .. } if bound == arg)
    }
}
