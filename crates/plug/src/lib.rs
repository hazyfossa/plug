#![allow(async_fn_in_trait)]
use serde::{Deserialize, Serialize};

pub use plug_macro::{Data, plug};

pub mod future;
pub mod remote;

pub trait BorrowedData<'a>: Serialize + Deserialize<'a> + 'a {}
impl<'a, T: 'a + Serialize + Deserialize<'a>> BorrowedData<'a> for T {}

pub trait Data: for<'a> BorrowedData<'a> + 'static {}
impl<T: for<'a> BorrowedData<'a> + 'static> Data for T {}

pub trait InterfaceDescriptor {
    type Object;
    type Tag: BorrowedData<'static> + PartialEq + Copy;
    const ALL: &[Self::Tag];
}

pub trait Tagged<I: InterfaceDescriptor> {
    const TAG: I::Tag;
}

#[doc(hidden)]
pub mod __codegen {
    pub use eyre; // TODO: better error handling
    pub use plug_macro;
    pub use serde;
}
