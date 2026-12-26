//! [`group`](crate::group) where there are no processes, in a browser: no command starts, and no
//! signal comes, so the files it registers need no removing but by whoever made them.

use std::io;
use std::path::Path;
use std::process::{Child, Command, Output};
use std::sync::atomic::{AtomicBool, Ordering};

pub struct Registered(());

/// A file or a directory made; nothing removes it but its maker.
pub struct Removing(());

impl Removing {
    pub fn forget_after<T>(self, f: impl FnOnce() -> T) -> T {
        f()
    }
}

pub fn create_removing(
    path: &Path,
    create: impl FnOnce(&Path) -> io::Result<()>,
) -> io::Result<Removing> {
    create(path)?;
    Ok(Removing(()))
}

pub fn create_removing_dir<D: AsRef<Path>>(
    create: impl FnOnce() -> io::Result<D>,
) -> io::Result<(D, Removing)> {
    Ok((create()?, Removing(())))
}

#[derive(Debug)]
pub enum Failed {
    Start(io::Error),
    Wait(io::Error),
}

fn no_processes() -> io::Error {
    io::Error::new(
        io::ErrorKind::Unsupported,
        "a browser cannot start a program",
    )
}

pub fn spawn(_: &mut Command) -> io::Result<(Child, Registered)> {
    Err(no_processes())
}

pub fn spawn_without_terminal(_: &mut Command) -> io::Result<(Child, Registered)> {
    Err(no_processes())
}

pub fn output(_: &mut Command) -> Result<Output, Failed> {
    Err(Failed::Start(no_processes()))
}

pub fn output_in(_: &mut Command, _: &CancelScope) -> Result<Option<Output>, Failed> {
    Err(Failed::Start(no_processes()))
}

pub fn kill(_: &Child) {}

pub fn end() {}

pub fn ended() -> bool {
    false
}

pub fn finish() {}

#[derive(Debug, Default)]
pub struct CancelScope {
    cancelled: AtomicBool,
}

impl CancelScope {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn flag(&self) -> &AtomicBool {
        &self.cancelled
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
    }
}
