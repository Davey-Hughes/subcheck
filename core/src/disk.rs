//! The files subcheck reads and writes. On a computer this is `std::fs`, with the few calls of
//! `Path` that look at the disk beside it. A browser has no file system a program can open by
//! path, so there it is [`memory`]: the files the person picked, read through what the page hands
//! in, and those subcheck writes, kept for the page to offer as downloads. `scan` and `apply` name
//! files through this module, so that they are the same code in both.

#[cfg(any(target_family = "wasm", test))]
pub mod memory;

#[cfg(not(target_family = "wasm"))]
mod real {
    use std::io;
    use std::path::{Path, PathBuf};

    pub use std::fs::*;
    pub use std::os::unix::fs::MetadataExt;

    pub fn is_file(path: &Path) -> bool {
        path.is_file()
    }

    pub fn is_dir(path: &Path) -> bool {
        path.is_dir()
    }

    pub fn is_there(path: &Path) -> bool {
        path.exists()
    }

    pub fn absolute(path: &Path) -> io::Result<PathBuf> {
        std::path::absolute(path)
    }
}

#[cfg(not(target_family = "wasm"))]
pub use real::*;

#[cfg(target_family = "wasm")]
pub use memory::*;
