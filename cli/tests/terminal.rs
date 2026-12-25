//! Review's screen on a real terminal, a pty: what is left of the terminal when the screen ends
//! some other way than by its own keys, or has no terminal to open on.

use subcheck_core::test_support as common;

use std::fs::File;
use std::io::Read;
use std::os::fd::{AsFd, AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use common::{fake_llm, fixture};

/// What crossterm writes to take the alternate screen and to leave it, the last of what it writes
/// to let go of the mouse, and what shows the cursor.
const ENTER: &[u8] = b"\x1b[?1049h";
const LEAVE: &[u8] = b"\x1b[?1049l";
const MOUSE_OFF: &[u8] = b"\x1b[?1000l";
const SHOW_CURSOR: &[u8] = b"\x1b[?25h";

/// Time enough for the screen to come up, or for subcheck to die of a signal, on a loaded machine
/// too.
const LIMIT: Duration = Duration::from_secs(30);

/// A terminal of 100 columns by 30 rows: the end that reads what a program writes to it, and the
/// end the program has as its terminal.
fn pty() -> (OwnedFd, OwnedFd) {
    let (mut master, mut slave) = (0, 0);
    let mut size = libc::winsize {
        ws_row: 30,
        ws_col: 100,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    // SAFETY: openpty writes the two descriptors, takes no name and no modes, and reads the size.
    let made = unsafe {
        libc::openpty(
            &raw mut master,
            &raw mut slave,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &raw mut size,
        )
    };
    assert_eq!(made, 0, "{}", std::io::Error::last_os_error());
    // SAFETY: openpty made both, and nothing else owns them.
    unsafe { (OwnedFd::from_raw_fd(master), OwnedFd::from_raw_fd(slave)) }
}

/// The terminal's modes: its input, output, control and local flags. Raw mode clears some of each.
/// Without `PENDIN`, which is no mode: macOS sets it as a terminal goes from raw back to reading by
/// lines, for what was typed meanwhile to be read again.
fn modes(terminal: &OwnedFd) -> [libc::tcflag_t; 4] {
    // SAFETY: tcgetattr fills the termios it is given.
    let modes = unsafe {
        let mut modes: libc::termios = std::mem::zeroed();
        assert_eq!(libc::tcgetattr(terminal.as_raw_fd(), &raw mut modes), 0);
        modes
    };
    let local = modes.c_lflag & !libc::PENDIN;
    [modes.c_iflag, modes.c_oflag, modes.c_cflag, local]
}

/// What is written to the terminal `master` reads, read by read.
fn written(master: OwnedFd) -> Receiver<Vec<u8>> {
    let mut master = File::from(master);
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut buf = [0; 4096];
        while let Ok(n @ 1..) = master.read(&mut buf) {
            if tx.send(buf[..n].to_vec()).is_err() {
                break;
            }
        }
    });
    rx
}

fn position(bytes: &[u8], part: &[u8]) -> Option<usize> {
    bytes.windows(part.len()).position(|w| w == part)
}

/// Add what the terminal is sent to `seen` until `part` is in it; a panic with what was seen if
/// that takes longer than [`LIMIT`].
#[track_caller]
fn read_until(said: &Receiver<Vec<u8>>, seen: &mut Vec<u8>, part: &[u8]) {
    let deadline = Instant::now() + LIMIT;
    while position(seen, part).is_none() {
        let left = deadline.saturating_duration_since(Instant::now());
        let Ok(bytes) = said.recv_timeout(left) else {
            panic!(
                "the terminal was never sent {:?}; it was sent {:?}",
                String::from_utf8_lossy(part),
                String::from_utf8_lossy(seen)
            );
        };
        seen.extend(bytes);
    }
}

/// What more the terminal is sent, until nothing comes for a moment.
fn read_rest(said: &Receiver<Vec<u8>>) -> Vec<u8> {
    let mut rest = Vec::new();
    while let Ok(bytes) = said.recv_timeout(Duration::from_millis(300)) {
        rest.extend(bytes);
    }
    rest
}

/// `child`'s status once it ends; killed, and a panic, if that takes longer than [`LIMIT`].
#[track_caller]
fn ends(child: &mut Child) -> ExitStatus {
    let deadline = Instant::now() + LIMIT;
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            return status;
        }
        if Instant::now() >= deadline {
            child.kill().unwrap();
            child.wait().unwrap();
            panic!("subcheck did not end");
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// `subcheck` with `args` on a state directory, a store, a settings file and a runtime directory
/// (mpv's socket) of the test's own, all in `dir`.
fn subcheck(dir: &Path, args: &[&str]) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_subcheck"));
    cmd.args(args)
        .env("XDG_STATE_HOME", dir)
        .env("XDG_RUNTIME_DIR", dir)
        .env("SUBCHECK_DB", dir.join("subcheck.db"))
        .env("SUBCHECK_CONFIG", dir.join("config.toml"));
    cmd
}

/// A run with typos.mkv's two findings in `dir`'s store, for review to open on.
fn scanned(dir: &Path) {
    let fake = format!("'{}'", fake_llm().display());
    let typos = fixture("typos.mkv");
    let out = subcheck(dir, &["scan", "--llm-cmd", &fake, typos.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn a_signal_that_ends_review_puts_the_terminal_back() {
    let dir = tempfile::tempdir().unwrap();
    scanned(dir.path());
    let (master, terminal) = pty();
    let before = modes(&terminal);
    let on_terminal = || Stdio::from(terminal.try_clone().unwrap());
    let mut review = subcheck(dir.path(), &["review"])
        .stdin(on_terminal())
        .stdout(on_terminal())
        .stderr(on_terminal())
        .spawn()
        .unwrap();
    let said = written(master);

    // The screen is up once its list is drawn: the alternate screen, in raw mode.
    let mut screen = Vec::new();
    read_until(&said, &mut screen, ENTER);
    read_until(&said, &mut screen, b"findings");
    assert_ne!(modes(&terminal), before, "the screen's terminal is raw");
    screen.extend(read_rest(&said));

    // As `kill`, `timeout` or the session's end sends it.
    let pid = rustix::process::Pid::from_child(&review);
    rustix::process::kill_process(pid, rustix::process::Signal::TERM).unwrap();
    let status = ends(&mut review);
    assert_eq!(status.signal(), Some(libc::SIGTERM), "{status}");

    let after = read_rest(&said);
    let sent = String::from_utf8_lossy(&after);
    assert!(position(&after, MOUSE_OFF).is_some(), "{sent:?}");
    let left = position(&after, LEAVE).unwrap_or_else(|| panic!("{sent:?}"));
    // On the main screen the cursor is shown, and nothing of the screen is drawn there.
    assert_eq!(
        String::from_utf8_lossy(&after[left + LEAVE.len()..]),
        String::from_utf8_lossy(SHOW_CURSOR)
    );
    assert_eq!(modes(&terminal), before, "the terminal is as it was");
}

/// The child [`as_a_shell`] starts, a test only by the harness that runs it: the shell of the
/// terminal on its stdin, running `subcheck` with the arguments in `SUBCHECK_TEST_ARGS`, a line
/// each, as a job of its own, whose pid it writes to the file `SUBCHECK_TEST_SHELL` names. Once
/// the job stops, it sends it what a shell's `kill` does: SIGTERM, and SIGCONT to take it. It
/// passes when the job dies of it with the terminal's modes as they were.
#[test]
fn child_that_is_subchecks_shell() {
    let Some(pid_file) = std::env::var_os("SUBCHECK_TEST_SHELL") else {
        return;
    };
    let pid_file = std::path::PathBuf::from(pid_file);
    let background = std::env::var_os("SUBCHECK_TEST_BACKGROUND").is_some();
    let terminal = std::io::stdin().as_fd().try_clone_to_owned().unwrap();
    // As a shell ignores it, to take the terminal back from a job.
    // SAFETY: SIG_IGN is a valid disposition.
    unsafe { libc::signal(libc::SIGTTOU, libc::SIG_IGN) };
    let before = modes(&terminal);
    let on_terminal = || Stdio::from(terminal.try_clone().unwrap());
    let args = std::env::var("SUBCHECK_TEST_ARGS").unwrap();
    let args: Vec<&str> = args.lines().collect();
    let mut job = subcheck(pid_file.parent().unwrap(), &args);
    job.stdin(on_terminal())
        .stdout(on_terminal())
        .stderr(on_terminal())
        .process_group(0);
    // SAFETY: tcsetpgrp, getpid and signal are async-signal-safe.
    unsafe {
        job.pre_exec(move || {
            if !background && libc::tcsetpgrp(0, libc::getpid()) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            libc::signal(libc::SIGTTOU, libc::SIG_DFL);
            Ok(())
        });
    }
    #[allow(clippy::zombie_processes)] // waited for by waitpid, which tells of a stop too
    let job = job.spawn().unwrap();
    std::fs::write(&pid_file, job.id().to_string()).unwrap();
    let job = libc::pid_t::try_from(job.id()).unwrap();
    let ended_or_stopped = || {
        let mut status = 0;
        // SAFETY: waitpid writes the status it is given.
        assert_eq!(
            unsafe { libc::waitpid(job, &raw mut status, libc::WUNTRACED) },
            job
        );
        ExitStatus::from_raw(status)
    };
    let stopped = ended_or_stopped();
    assert!(stopped.stopped_signal().is_some(), "{stopped}");
    // SAFETY: neither call takes a pointer; the job is this process's child, not yet waited for.
    let ended = unsafe {
        assert_eq!(libc::tcsetpgrp(0, libc::getpgrp()), 0);
        libc::kill(-job, libc::SIGTERM);
        libc::kill(-job, libc::SIGCONT);
        ended_or_stopped()
    };
    if ended.stopped_signal().is_some() {
        // SAFETY: as above.
        unsafe { libc::kill(-job, libc::SIGKILL) };
    }
    assert_eq!(ended.signal(), Some(libc::SIGTERM), "{ended}");
    assert_eq!(modes(&terminal), before, "the terminal is as it was");
}

/// [`child_that_is_subchecks_shell`] on `terminal`, the terminal of a session of its own, running
/// `subcheck` with `args` on the files in `dir`; and the file it writes subcheck's pid to.
fn as_a_shell(
    dir: &Path,
    terminal: &OwnedFd,
    args: &[&str],
    background: bool,
) -> (Child, std::path::PathBuf) {
    let pid_file = dir.join("subcheck.pid");
    let mut shell = Command::new(std::env::current_exe().unwrap());
    shell
        .args(["child_that_is_subchecks_shell", "--exact", "--nocapture"])
        .env("SUBCHECK_TEST_SHELL", &pid_file)
        .env("SUBCHECK_TEST_ARGS", args.join("\n"))
        .stdin(terminal.try_clone().unwrap());
    if background {
        shell.env("SUBCHECK_TEST_BACKGROUND", "1");
    }
    // SAFETY: setsid and ioctl are async-signal-safe.
    unsafe {
        shell.pre_exec(|| {
            rustix::process::setsid()?;
            rustix::process::ioctl_tiocsctty(std::io::stdin())?;
            Ok(())
        });
    }
    (shell.spawn().unwrap(), pid_file)
}

#[test]
fn a_signal_ends_a_screen_that_was_stopped() {
    let dir = tempfile::tempdir().unwrap();
    scanned(dir.path());
    let (master, terminal) = pty();
    let (mut shell, pid_file) = as_a_shell(dir.path(), &terminal, &["review"], false);
    let said = written(master);
    let mut screen = Vec::new();
    read_until(&said, &mut screen, ENTER);
    read_until(&said, &mut screen, b"findings");
    screen.extend(read_rest(&said));

    let pid = std::fs::read_to_string(pid_file).unwrap().parse().unwrap();
    let pid = rustix::process::Pid::from_raw(pid).unwrap();
    rustix::process::kill_process(pid, rustix::process::Signal::STOP).unwrap();
    let status = ends(&mut shell);
    assert!(status.success(), "the shell's own panic says why: {status}");
    let after = read_rest(&said);
    assert!(position(&after, LEAVE).is_some(), "{after:?}");
}

#[test]
fn a_signal_ends_a_review_started_in_the_background() {
    let dir = tempfile::tempdir().unwrap();
    scanned(dir.path());
    let (master, terminal) = pty();
    let (mut shell, _) = as_a_shell(dir.path(), &terminal, &["review"], true);
    let said = written(master);
    let status = ends(&mut shell);
    assert!(status.success(), "the shell's own panic says why: {status}");
    // It stopped before it had the terminal, so it drew nothing on it.
    assert_eq!(String::from_utf8_lossy(&read_rest(&said)), "");
}

// Looking for the LLM's command takes the signals, long before the screen does: the scan stops
// before any of its work, the store with it.
#[test]
fn a_signal_ends_a_scan_started_in_the_background() {
    let dir = tempfile::tempdir().unwrap();
    let typos = fixture("typos.mkv");
    let args = ["scan", "--llm-cmd", "cat", typos.to_str().unwrap()];
    let (master, terminal) = pty();
    let (mut shell, _) = as_a_shell(dir.path(), &terminal, &args, true);
    let said = written(master);
    let status = ends(&mut shell);
    assert!(status.success(), "the shell's own panic says why: {status}");
    assert_eq!(String::from_utf8_lossy(&read_rest(&said)), "");
    assert!(!dir.path().join("subcheck.db").exists());
}

#[test]
fn review_with_stdout_not_a_terminal_says_so_and_opens_no_screen() {
    let dir = tempfile::tempdir().unwrap();
    scanned(dir.path());
    let message = "subcheck: review's screen needs a terminal, and stdout is not one: \
                   `subcheck list` prints the findings\n";

    // As `subcheck review > out.txt` in a terminal: the keys could be read, but the screen would
    // be drawn into the file. Without the check the screen stays up, waiting for a key.
    let (_master, terminal) = pty();
    let before = modes(&terminal);
    let mut review = subcheck(dir.path(), &["review"])
        .stdin(Stdio::from(terminal.try_clone().unwrap()))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    ends(&mut review);
    let out = review.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(String::from_utf8_lossy(&out.stderr), message);
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        "",
        "no screen is drawn"
    );
    assert_eq!(modes(&terminal), before, "the terminal is not made raw");

    // With no terminal at all.
    let out = subcheck(dir.path(), &["review"])
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(String::from_utf8_lossy(&out.stderr), message);
    assert_eq!(String::from_utf8_lossy(&out.stdout), "");
}
