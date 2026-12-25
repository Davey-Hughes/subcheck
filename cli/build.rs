//! Gives `subcheck --version` the commit a build is of (`subcheck 0.1.0 (e63cd6f)`), so that a bug
//! report can name its build, where git can say: in a checkout of subcheck's own repository. A
//! source tree with no repository (a tarball, a packager's copy), one merely unpacked inside some
//! other repository, a git that is missing or refuses the directory: each leaves the version as
//! `Cargo.toml` has it. Nothing here can fail a build.

use std::path::{Path, PathBuf};
use std::process::Command;

/// Where this package is in subcheck's repository, as `git rev-parse --show-prefix` says it. In
/// any other place a repository is someone else's, and its commit says nothing of this source.
const PREFIX: &str = "cli/";

fn main() {
    // Named, so that cargo does not run this again for every change to the package's files.
    println!("cargo::rerun-if-changed=build.rs");
    let version = std::env::var("CARGO_PKG_VERSION").unwrap_or_default();
    let dir = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap_or_default());
    match commit(&dir) {
        Some(commit) => println!("cargo::rustc-env=SUBCHECK_VERSION={version} ({commit})"),
        None => println!("cargo::rustc-env=SUBCHECK_VERSION={version}"),
    }
}

/// The short name of the commit checked out in `dir`'s repository, when `dir` is this package in
/// subcheck's own; and cargo told to run this again when the checkout moves.
fn commit(dir: &Path) -> Option<String> {
    if git(dir, &["rev-parse", "--show-prefix"])? != PREFIX {
        return None;
    }
    let commit = git(dir, &["rev-parse", "--short", "HEAD"])?;
    if commit.is_empty() || !commit.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    // HEAD changes when another branch or commit is checked out, and its log with every commit,
    // reset or pull on the branch it names. A path that is not there would have cargo run this on
    // every build, so only those that are.
    let git_dir = PathBuf::from(git(dir, &["rev-parse", "--absolute-git-dir"])?);
    for moved in [git_dir.join("HEAD"), git_dir.join("logs").join("HEAD")] {
        if moved.exists() {
            println!("cargo::rerun-if-changed={}", moved.display());
        }
    }
    Some(commit)
}

/// What `git` with `args` prints, run in `dir`, without its last newline; `None` when there is no
/// git, or it fails. The repository is the one `dir` is in, whatever the environment names: a
/// build run from a git hook has `GIT_DIR` set.
fn git(dir: &Path, args: &[&str]) -> Option<String> {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8(out.stdout).ok()?.trim_end().to_string())
}
