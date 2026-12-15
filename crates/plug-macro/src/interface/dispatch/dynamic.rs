use proc_macro2::TokenStream;
use quote::quote;
use syn::Result;

pub fn dispatch() -> Result<TokenStream> {
    let codegen = quote! {
        pub struct Object {
            storage: Box<dyn Interface>,
        }
    };

    Ok(codegen)
}
