use proc_macro2::TokenStream;
use quote::quote;
use syn::{Ident, Result};

use crate::{
    derive_data,
    method::{CallTarget, Method},
};

fn request(methods: &[Method]) -> TokenStream {
    let variants = methods.iter().map(|method| {
        let name = &method.name;
        let arguments = method.arguments(CallTarget::Interface);
        quote! { #name { #arguments } }
    });

    let derive_data = derive_data();

    quote! {
        #derive_data
        pub enum Request { #(#variants),* }
    }
}

// TODO: when we (inevitably) reach for our own wire format
// consider making responses *untagged* unions, as it should be possible
// to prove safety of variant deref based on protocol state
fn response(methods: &[Method]) -> TokenStream {
    let variants = methods.iter().map(|method| {
        let name = &method.name;
        let ret = &method.ret;

        // TODO: consider Result as special case of ret here

        quote! { #name( #ret ) }
    });

    let derive_data = derive_data();

    quote! {
        #derive_data
        pub enum Response { #(#variants),* }
    }
}

fn client_impl(methods: &[Method]) -> TokenStream {
    let body = methods.iter().map(|method| {
        let name = &method.name;

        let args = method.arguments(CallTarget::Interface);
        let inputs = method.inputs(CallTarget::Interface);

        let ret = &method.ret;

        quote! {
            pub async fn #name(&mut self, #args) -> eyre::Result<#ret> {
                // TODO: add context here that error comes from caller
                let ret = self.raw().call(Request::#name { #inputs }).await?;
                match ret {
                    Response::#name(output) => Ok(output),
                    other => todo!("Invalid variant error"),
                }
            }
        }
    });

    quote! {
        impl<C> Client<C>
        where
            C: Caller<Descriptor>,
            eyre::Error: From<C::Error>,

        {
            #[inline(always)]
            pub(crate) fn raw(&mut self) -> &mut C {
                &mut self.0
            }

            #(#body)*
        }

        impl<C> From<C> for Client<C>
            where C: Caller<Descriptor>
        {
            fn from(caller: C) -> Self {
                Self(caller)
            }
        }
    }
}

fn caller_impl(methods: &[Method]) -> TokenStream {
    let body = methods.iter().map(|method| {
        let name = &method.name;
        let inputs = method.inputs(CallTarget::Interface);
        let call = method.call_via_self(CallTarget::Interface);

        quote! { Request::#name { #inputs } => {
            let ret = #call;
            Ok(Response::#name(ret))
        } }
    });

    quote! {
        impl Caller<Descriptor> for Object {
            type Error = std::convert::Infallible;
            async fn call(&mut self, request: Request) -> Result<Response, std::convert::Infallible> {
                match request { #(#body)* }
            }
        }
    }
}

pub fn remote_codegen(methods: &[Method], scope_name: Ident, object: Ident) -> Result<TokenStream> {
    let request = request(methods);
    let response = response(methods);
    let client_impl = client_impl(methods);
    let caller_impl = caller_impl(methods);

    let content = quote! {
        mod #scope_name {
            use super::*;
            use ::plug::remote::*;
            use ::plug::__codegen::*;

            pub struct Client<C>(C);

            impl RemoteDescriptor for #object {
                type Request = Request;
                type Response = Response;
                type Client<C: Caller<Self>> = Client<C>;
            }

            type Descriptor = #object;

            #request #response #client_impl #caller_impl
        }
    };

    Ok(content)
}
