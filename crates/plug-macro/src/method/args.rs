use darling::FromAttributes;
use proc_macro2::TokenStream;
use quote::{ToTokens, quote};
use syn::{
    Ident, Pat, PatIdent, PatType, Result, Type,
    spanned::Spanned,
    visit::{Visit, visit_type},
};

use super::{CallTarget, bind::is_self};
use crate::{TokenDef, bail, parse::parse_attrs};

#[derive(FromAttributes)]
#[darling(attributes(plug))]
struct ArgAttrs {
    #[darling(default)]
    determinant: bool,
}

pub struct MethodArg {
    binding: PatIdent,
    pub ty: Type,
    // Some(assoc) when the argument is exactly `Self::assoc`. Such arguments
    // keep `Self::assoc` for impls, but surface as the product type at the
    // interface boundary and must be unwrapped to the impl's variant on dispatch.
    assoc: Option<Ident>,
    marked: bool,
}

impl MethodArg {
    pub fn from_pattern(p: &mut PatType, assoc_types: &[Ident]) -> Result<Self> {
        let attrs: ArgAttrs = parse_attrs(&mut p.attrs)?;

        let binding = match &*p.pat {
            Pat::Ident(x) => x.clone(),
            other => bail!(other => "Unsupported syntax"),
        };

        let ty = (*p.ty).clone();
        let assoc = assoc_arg(&ty, assoc_types)?;

        Ok(Self {
            binding,
            ty,
            assoc,
            marked: attrs.determinant,
        })
    }

    pub fn ident(&self) -> &Ident {
        &self.binding.ident
    }

    pub fn assoc(&self) -> Option<&Ident> {
        self.assoc.as_ref()
    }

    pub fn is_marked(&self) -> bool {
        self.marked
    }

    pub fn to_tokens_for(&self, target: CallTarget) -> TokenStream {
        if let (CallTarget::Interface, Some(assoc)) = (target, &self.assoc) {
            let binding = &self.binding;
            quote! { #binding: #assoc }
        } else {
            self.to_token_stream()
        }
    }
}

impl ToTokens for MethodArg {
    fn to_tokens(&self, tokens: &mut TokenStream) {
        self.binding.to_tokens(tokens);
        TokenDef![:].to_tokens(tokens);
        self.ty.to_tokens(tokens);
    }
}

// Returns the associated type name when `ty` is exactly `Self::Assoc`.
fn direct_assoc(ty: &Type, assoc_types: &[Ident]) -> Option<Ident> {
    if let Type::Path(type_path) = ty
        && type_path.qself.is_none()
    {
        let segments = &type_path.path.segments;
        if segments.len() == 2
            && is_self(&segments[0])
            && segments[1].arguments.is_none()
            && assoc_types.contains(&segments[1].ident)
        {
            return Some(segments[1].ident.clone());
        }
    }
    None
}

fn assoc_arg(ty: &Type, assoc_types: &[Ident]) -> Result<Option<Ident>> {
    if let Some(name) = direct_assoc(ty, assoc_types) {
        return Ok(Some(name));
    }

    let mut finder = FindAssoc {
        assoc_types,
        found: false,
    };
    finder.visit_type(ty);
    if finder.found {
        bail!(ty => "Associated types nested inside argument types are TBD");
    }

    Ok(None)
}

struct FindAssoc<'a> {
    assoc_types: &'a [Ident],
    found: bool,
}

impl Visit<'_> for FindAssoc<'_> {
    fn visit_type(&mut self, ty: &Type) {
        if direct_assoc(ty, self.assoc_types).is_some() {
            self.found = true;
        }
        visit_type(self, ty);
    }
}
