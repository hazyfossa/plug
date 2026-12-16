#![allow(async_fn_in_trait)]
use serde::{Deserialize, Serialize};
use std::{fmt, marker::PhantomData};

pub use plug_macro::{Data, plug};

pub mod future;
pub mod remote;

pub trait BorrowedData<'a>: Serialize + Deserialize<'a> + 'a {}
impl<'a, T: 'a + Serialize + Deserialize<'a>> BorrowedData<'a> for T {}

pub trait Data: for<'a> BorrowedData<'a> + 'static {}
impl<T: for<'a> BorrowedData<'a> + 'static> Data for T {}

pub trait InterfaceDescriptor {
    type Object;
    type Tag: BorrowedData<'static> + PartialEq + Copy + fmt::Display;
    fn all() -> &'static [Self::Tag];
}

pub trait Tagged<I: InterfaceDescriptor> {
    const TAG: I::Tag;
}

// Renders the exhaustive set of valid tags, like a non-exhaustive match error.
// `fn() -> D` keeps the error covariant in D and free of a drop obligation.
pub struct TagParseError<D: InterfaceDescriptor> {
    _marker: PhantomData<fn() -> D>,
}

impl<D: InterfaceDescriptor> TagParseError<D> {
    pub fn new() -> Self {
        Self {
            _marker: PhantomData,
        }
    }
}

impl<D: InterfaceDescriptor> Default for TagParseError<D> {
    fn default() -> Self {
        Self::new()
    }
}

impl<D: InterfaceDescriptor> fmt::Display for TagParseError<D> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("invalid tag; expected one of: ")?;
        for (i, tag) in D::all().iter().enumerate() {
            if i != 0 {
                f.write_str(", ")?;
            }
            write!(f, "{tag}")?;
        }
        Ok(())
    }
}

impl<D: InterfaceDescriptor> fmt::Debug for TagParseError<D> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

impl<D: InterfaceDescriptor> std::error::Error for TagParseError<D> {}

#[doc(hidden)]
pub mod __codegen {
    pub use eyre; // TODO: better error handling
    pub use plug_macro;
    pub use serde;

    #[cfg(feature = "dyn")]
    pub use dyn_utils;
    #[cfg(feature = "dyn")]
    pub use link_section;
}
