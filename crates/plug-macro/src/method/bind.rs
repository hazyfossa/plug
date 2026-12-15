use syn::{
    Ident, Type, parse_quote,
    visit_mut::{self, VisitMut},
};

pub fn bind_self(ty: &mut Type, object: Option<Type>, assoc_types: &[Ident]) {
    BindSelfVisitor {
        object,
        assoc_types,
    }
    .visit_type_mut(ty);
}

struct BindSelfVisitor<'a> {
    // Bare `Self` only binds to the product `Object` in return position.
    object: Option<Type>,
    assoc_types: &'a [Ident],
}

pub fn is_self(segment: &syn::PathSegment) -> bool {
    segment.ident == "Self" && segment.arguments.is_none()
}

impl VisitMut for BindSelfVisitor<'_> {
    fn visit_type_mut(&mut self, ty: &mut Type) {
        if let Type::Path(type_path) = ty
            && type_path.qself.is_none()
        {
            let segments = &type_path.path.segments;

            // `Self::Assoc` resolves to the ancillary product type in return
            // position; argument position keeps it so impls see their own type.
            if segments.len() == 2
                && is_self(&segments[0])
                && segments[1].arguments.is_none()
                && self.assoc_types.contains(&segments[1].ident)
            {
                let name = segments[1].ident.clone();
                *ty = parse_quote!(#name);
                return;
            }

            if let Some(object) = &self.object
                && segments.len() == 1
                && is_self(&segments[0])
            {
                *ty = object.clone();
                return;
            }
        }

        // Otherwise recurse into nested types:
        // Option<Self>, Result<Self, E>, Vec<(Self, Self)>, etc.
        visit_mut::visit_type_mut(self, ty);
    }
}
