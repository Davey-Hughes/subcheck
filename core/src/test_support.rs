//! Helpers the tests share. The library's own tests reach them through `cfg(test)`; integration
//! tests, which see only what the library exports, through the `test-support` feature.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use crate::llm;
use crate::store::{RunHeader, ScanRow};

mod server;
pub use server::*;

/// How long a timing test tries again when the machine spoiled its try.
pub const TRIES_FOR: Duration = Duration::from_secs(10);

/// Calls `case` until it returns `true` (a try that ran); a `false` is a spoiled try. Panics
/// once `TRIES_FOR` has passed since the first call.
pub fn tries(mut case: impl FnMut() -> bool) {
    let began = Instant::now();
    while !case() {
        assert!(
            began.elapsed() < TRIES_FOR,
            "every try for {TRIES_FOR:?} was spoiled by a machine too busy to keep to the test's timing"
        );
    }
}

/// The pid of a child `start` starts, and the session it is in; the child is killed after.
pub fn a_childs_session(
    start: fn(&mut Command) -> std::io::Result<(std::process::Child, crate::group::Registered)>,
) -> (
    rustix::process::Pid,
    rustix::io::Result<rustix::process::Pid>,
) {
    let mut sleep = Command::new("sleep");
    let (mut child, _running) = start(sleep.arg("5")).unwrap();
    let pid = rustix::process::Pid::from_child(&child);
    let session = rustix::process::getsid(Some(pid));
    crate::group::kill(&child);
    let _ = child.wait();
    (pid, session)
}

/// The pid of the shell that runs a command, the session that shell is in, and what `run` gave.
/// `run` is given the command's text and runs it through `sh -c` to its end, the way under test.
/// Only a running process has a session to ask for, so the command says its pid and waits to be
/// told it was asked, then does `then`.
pub fn a_commands_session<T: Send>(
    then: &str,
    run: impl FnOnce(&str) -> T + Send,
) -> (
    rustix::process::Pid,
    rustix::io::Result<rustix::process::Pid>,
    T,
) {
    let dir = tempfile::tempdir().unwrap();
    let (said, asked) = (dir.path().join("pid"), dir.path().join("asked"));
    let cmd = format!(
        "echo $$ > '{}'; until [ -e '{}' ]; do sleep 0.05; done; {then}",
        said.display(),
        asked.display()
    );
    std::thread::scope(|s| {
        let ran = s.spawn(|| run(&cmd));
        let pid = loop {
            // The whole line: the shell makes the file, then writes it.
            match std::fs::read_to_string(&said) {
                Ok(line) if line.ends_with('\n') => break line.trim().parse().unwrap(),
                _ if ran.is_finished() => panic!("the command ended without saying its pid"),
                _ => std::thread::sleep(std::time::Duration::from_millis(10)),
            }
        };
        let pid = rustix::process::Pid::from_raw(pid).unwrap();
        let session = rustix::process::getsid(Some(pid));
        std::fs::write(&asked, "").unwrap();
        (pid, session, ran.join().unwrap())
    })
}

/// A file under core/tests/fixtures/, built by dev/make-fixtures.sh.
pub fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
}

/// The subtitle lines typos.mkv sends the LLM.
pub const TYPOS_LINES: usize = 4;

/// The most lines a chunk holds in a call's share of `share` tokens, its reply given the room it
/// has by default: [`llm::Budget::lines`].
pub fn fitting_lines(share: u64) -> usize {
    llm::Budget::new(share, None).lines()
}

/// core/tests/fake-llm.sh, the stand-in LLM the tests scan with.
pub fn fake_llm() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fake-llm.sh")
}

/// A copy of fixture `name`, in a temporary directory, with `edit` applied to the first of the
/// `count` places `pattern` occurs (the count is checked, so a regenerated fixture that moves the
/// bytes fails loudly instead of patching the wrong place).
pub fn patched(
    name: &str,
    pattern: &[u8],
    count: usize,
    edit: impl Fn(&mut [u8]),
) -> (tempfile::TempDir, PathBuf) {
    let mut bytes = std::fs::read(fixture(name)).unwrap();
    let at = first_of(&bytes, pattern, count, name);
    edit(&mut bytes[at..at + pattern.len()]);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(name);
    std::fs::write(&path, bytes).unwrap();
    (dir, path)
}

/// `bytes` with the first of the `count` places `from` occurs overwritten by `to`, which is as
/// long (both checked, as in [`patched`]).
pub fn patch(bytes: &mut [u8], from: &[u8], count: usize, to: &[u8]) {
    assert_eq!(from.len(), to.len(), "a patch keeps the length");
    let at = first_of(bytes, from, count, "the bytes");
    bytes[at..at + to.len()].copy_from_slice(to);
}

/// Where the first of the `count` places `pattern` occurs in `bytes` (of `what`, for the message)
/// is; the count is checked.
fn first_of(bytes: &[u8], pattern: &[u8], count: usize, what: &str) -> usize {
    let at: Vec<usize> = (0..bytes.len())
        .filter(|&i| bytes[i..].starts_with(pattern))
        .collect();
    assert_eq!(at.len(), count, "{pattern:02X?} in {what}");
    at[0]
}

/// A copy of fixture `name`, in a temporary directory.
pub fn copied(name: &str) -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(name);
    std::fs::copy(fixture(name), &path).unwrap();
    (dir, path)
}

/// Cut the file at `path` to its first `len` bytes, as an interrupted copy leaves one.
pub fn cut(path: &Path, len: u64) {
    std::fs::OpenOptions::new()
        .write(true)
        .open(path)
        .unwrap()
        .set_len(len)
        .unwrap();
}

/// Whether mkvmerge can be run. The tests that need it pass without checking anything when it
/// cannot (macOS CI has none), and say so; with SUBCHECK_NEED_MKVMERGE set (CI on Linux, and
/// dev/check-all.sh) they fail instead, so a broken install cannot pass unseen.
pub fn have_mkvmerge() -> bool {
    let ok = std::process::Command::new("mkvmerge")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success());
    let needed = std::env::var_os("SUBCHECK_NEED_MKVMERGE").is_some_and(|v| !v.is_empty());
    assert!(
        ok || !needed,
        "mkvmerge not found, and SUBCHECK_NEED_MKVMERGE is set"
    );
    if !ok {
        eprintln!("skipped: mkvmerge not found");
    }
    ok
}

/// Whether ffmpeg can be run, as [`have_mkvmerge`] asks of mkvmerge: the `audio` tests skip
/// without it, and fail instead with SUBCHECK_NEED_FFMPEG set.
pub fn have_ffmpeg() -> bool {
    let ok = std::process::Command::new("ffmpeg")
        .arg("-version")
        .output()
        .is_ok_and(|o| o.status.success());
    let needed = std::env::var_os("SUBCHECK_NEED_FFMPEG").is_some_and(|v| !v.is_empty());
    assert!(
        ok || !needed,
        "ffmpeg not found, and SUBCHECK_NEED_FFMPEG is set"
    );
    if !ok {
        eprintln!("skipped: ffmpeg not found");
    }
    ok
}

/// An executable script `name` in `dir`: `#!/bin/sh` and `body`. A child writes it, not this
/// process. Tests run on threads that start processes, and a child forked while this process held
/// the script open for writing keeps it open until that child execs. Running the script then fails
/// with "Text file busy" (ETXTBSY).
pub fn script(dir: &Path, name: &str, body: &str) -> PathBuf {
    let path = dir.join(name);
    let mut sh = Command::new("sh")
        .args(["-c", "cat > \"$1\" && chmod 755 \"$1\"", "sh"])
        .arg(&path)
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    sh.stdin
        .take()
        .unwrap()
        .write_all(format!("#!/bin/sh\n{body}").as_bytes())
        .unwrap();
    assert!(sh.wait().unwrap().success(), "writing {}", path.display());
    path
}

/// A scan named `r` that used `backend` and checked `langs`.
pub fn scan_row(backend: &str, langs: &[&str]) -> ScanRow {
    ScanRow {
        id: 1,
        name: "r".into(),
        header: RunHeader {
            started: jiff::Timestamp::UNIX_EPOCH,
            backend: backend.into(),
            command: Vec::new(),
            prompt_version: llm::PROMPT_VERSION,
            version: String::new(),
            langs: langs.iter().map(|l| (*l).to_string()).collect(),
            asr_backend: None,
        },
    }
}
