//! subcheck in the browser. The page (`page`) shows and asks; a worker (`worker`) has the library,
//! the opened files and the database, and answers. What goes between them is [`msg`]'s, as text,
//! with the files and the downloads beside it.

pub mod look;
pub mod msg;
pub mod place;
pub mod setup;
pub mod zip;

#[cfg(target_family = "wasm")]
pub mod page;
#[cfg(target_family = "wasm")]
pub mod worker;

/// What this page or worker counted so far, as LLVM's tools read it, for the browser tests to take.
#[cfg(all(target_family = "wasm", feature = "coverage"))]
#[wasm_bindgen::prelude::wasm_bindgen]
pub fn coverage() -> Vec<u8> {
    let mut counts = Vec::new();
    // SAFETY: it must not run beside itself, and neither the page nor the worker has a second thread.
    unsafe { minicov::capture_coverage(&mut counts) }.expect("a Vec takes all that is written");
    counts
}
