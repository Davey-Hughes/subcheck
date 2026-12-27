//! subcheck in the browser. The page (`page`) shows and asks; a worker (`worker`) has the library,
//! the opened files and the database, and answers. What goes between them is [`msg`]'s, as text,
//! with the files and the downloads beside it.

pub mod msg;
pub mod place;
pub mod setup;
pub mod zip;

#[cfg(target_family = "wasm")]
pub mod page;
#[cfg(target_family = "wasm")]
pub mod worker;
