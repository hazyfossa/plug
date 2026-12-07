use quote::quote;
use syn::Result;

use crate::interface::dispatch::DispatchCode;

pub fn dispatch() -> Result<DispatchCode> {
    let codegen = quote! {
        pub struct Object {
            storage: Box<dyn Interface>,
        }
    };

    Ok(DispatchCode { codegen })
}
