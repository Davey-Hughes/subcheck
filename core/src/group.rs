//! The process groups subcheck started that are still running (LLM commands, review's mpv,
//! apply's mkvmerge, audio's ffmpeg), and the files and directories to remove, so that a signal
//! that ends subcheck ends those groups too and leaves no half-written file or scratch directory
//! behind.
//!
//! The signals are taken on a thread of their own, so ending the groups is ordinary code that
//! waits for the groups being started to be registered, and stops new ones: a signal ends subcheck
//! before a group starts or after it is registered, never between. Files and directories have a
//! lock of their own, so that one stuck on a stalled mount does not keep a signal from the groups.
//!
//! A change subcheck made outside itself (review's screen: the terminal made raw and put on its
//! alternate screen) is registered too, with what puts it back ([`restoring`]), which a signal
//! runs beside that cleanup: the default action alone would leave the user's shell in a terminal
//! it cannot use.

use std::io;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, Once, PoisonError, RwLock, RwLockWriteGuard, mpsc};
use std::time::{Duration, Instant};

use rustix::process::{Pid, Signal, WaitId, WaitIdOptions, kill_process_group, waitid};
use signal_hook::iterator::Signals;
use signal_hook::low_level::emulate_default_handler;

/// The signals that end subcheck.
const SIGNALS: [libc::c_int; 3] = [libc::SIGINT, libc::SIGTERM, libc::SIGHUP];
/// How long a signal's cleanup has before a second SIGINT or SIGTERM ends subcheck without it; and
/// how long what puts a change back ([`restoring`]) has once the cleanup is done.
const PATIENCE: Duration = Duration::from_secs(1);
/// How many times a directory's removal is tried while it fails as not empty. Bounded, so that a
/// thread adding files as fast as they are removed, to a directory that could not be renamed
/// away, does not keep subcheck from dying: its directory is left.
const DIR_TRIES: usize = 10;

/// What a signal ends, each entry under the id its guard forgets it by.
struct List<T> {
    next: u64,
    entries: Vec<(u64, T)>,
}

impl<T> List<T> {
    const fn new() -> List<T> {
        List {
            next: 0,
            entries: Vec::new(),
        }
    }

    fn add(&mut self, entry: T) -> u64 {
        self.next += 1;
        self.entries.push((self.next, entry));
        self.next
    }

    fn forget(&mut self, id: u64) {
        self.entries.retain(|(i, _)| *i != id);
    }
}

/// What a signal removes.
enum Remove {
    File(PathBuf),
    /// With everything in it.
    Dir(PathBuf),
}

impl Remove {
    /// Remove it, as well as can be. A failure is dropped: the cleanup goes on to what else is
    /// registered, under a signal and in a quit alike.
    fn now(&self) {
        match self {
            Remove::File(path) => {
                let _ = std::fs::remove_file(path);
            }
            // Renamed away first, to a sibling: from then on nothing can be made under the path its
            // writers know, so a store's journal cannot land in a directory half removed and keep
            // it. A rename that fails (the sibling's name taken by a file or by a directory that is
            // not empty, say) leaves the removal where the directory is.
            Remove::Dir(path) => {
                let renamed = removing_name(path).filter(|to| std::fs::rename(path, to).is_ok());
                let dir = renamed.as_deref().unwrap_or(path);
                remove_with_tries(|| std::fs::remove_dir_all(dir));
            }
        }
    }
}

/// The name `dir` is renamed to before it is removed: a sibling, so in the same filesystem, where
/// a rename is one step, and with the process id, so that two processes' directories of one name
/// do not meet. `None` for a path with no name of its own (`/`, one ending in `..`).
fn removing_name(dir: &Path) -> Option<PathBuf> {
    let mut name = dir.file_name()?.to_os_string();
    name.push(format!(".removing-{}", std::process::id()));
    Some(dir.with_file_name(name))
}

/// Call `remove`, a directory's removal, again while it fails as not empty, [`DIR_TRIES`] times at
/// most. A file can be made in the directory between the removal's listing and its end, by a
/// thread whose making it was under way at the rename, or by any thread where the rename failed:
/// the next try takes that file too.
fn remove_with_tries(mut remove: impl FnMut() -> io::Result<()>) {
    for _ in 0..DIR_TRIES {
        match remove() {
            Err(e) if e.kind() == io::ErrorKind::DirectoryNotEmpty => {}
            _ => break,
        }
    }
}

static GROUPS: Mutex<List<Pid>> = Mutex::new(List::new());
/// The files and directories a signal removes.
static FILES: Mutex<List<Remove>> = Mutex::new(List::new());
/// Read by each spawn ([`spawn`], [`spawn_without_terminal`]) from before its child starts until
/// the child is registered, side by side; written by the signal thread, which so waits for the
/// spawns under way and stops new ones.
static STARTING: RwLock<()> = RwLock::new(());
/// What a signal runs to put back the changes made outside subcheck ([`restoring`]). A lock of its
/// own, as the files have: a terminal that takes nothing more keeps a signal from neither the
/// groups nor the files.
static RESTORES: Mutex<List<fn()>> = Mutex::new(List::new());
static INSTALL: Once = Once::new();
/// Set by the signal thread before it kills anything: from then on, a thread that comes back
/// through this module (its child killed under it, say) waits for the end instead of acting on
/// it.
static ENDING: AtomicBool = AtomicBool::new(false);
/// Set by [`end`] when its call runs the cleanup: the ending is a quit, not a signal, so
/// [`finish`] lets subcheck end its own way. Set inside `END`'s `Once`: an `end` after a signal's
/// cleanup leaves it unset, so `finish` waits for the signal to end subcheck, and a signalled
/// process does not end with a status of its own.
static QUIT: AtomicBool = AtomicBool::new(false);
/// The cleanup's, once, whether [`end`] or a signal runs it: its registry is held for good, so a
/// second `end_all` would wait for it.
static END: Once = Once::new();

/// Wait for the end, should a signal be ending subcheck.
fn wait_if_ending() {
    if ENDING.load(Ordering::SeqCst) {
        loop {
            std::thread::park();
        }
    }
}

/// A list, locked. A panic while it was held left it whole: each change is one push or retain.
fn lock<T>(list: &'static Mutex<List<T>>) -> MutexGuard<'static, List<T>> {
    list.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A registered group; dropping it forgets the group (and kills nothing).
pub struct Registered(u64);

impl Drop for Registered {
    fn drop(&mut self) {
        wait_if_ending();
        lock(&GROUPS).forget(self.0);
    }
}

/// Start `cmd` in a process group of its own, registered so that a signal that ends subcheck ends
/// it too.
pub fn spawn(cmd: &mut Command) -> io::Result<(Child, Registered)> {
    start_registered(cmd.process_group(0))
}

/// As [`spawn`], in a session of its own too, so that it has no terminal: opening one fails at
/// once, where in subcheck's session a read of it would stop the command, out of the terminal's
/// foreground group, until it is killed.
pub fn spawn_without_terminal(cmd: &mut Command) -> io::Result<(Child, Registered)> {
    // A new session's leader leads a new process group too, whose id is its pid, as [`spawn`]'s
    // child does; `process_group` is not set, since setsid fails in a group's leader.
    // SAFETY: setsid is async-signal-safe.
    unsafe {
        cmd.pre_exec(|| rustix::process::setsid().map(drop).map_err(io::Error::from));
    }
    start_registered(cmd)
}

/// Start `cmd`, registered as the process group it leads.
fn start_registered(cmd: &mut Command) -> io::Result<(Child, Registered)> {
    INSTALL.call_once(install);
    wait_if_ending();
    let _starting = STARTING.read().unwrap_or_else(PoisonError::into_inner);
    let child = cmd.spawn()?;
    let id = lock(&GROUPS).add(Pid::from_child(&child));
    Ok((child, Registered(id)))
}

/// A file or a directory a signal removes; dropping it forgets that (and removes nothing).
pub struct Removing(u64);

impl Drop for Removing {
    fn drop(&mut self) {
        wait_if_ending();
        lock(&FILES).forget(self.0);
    }
}

impl Removing {
    /// Run `f`, then forget the file or the directory, with no signal between: one that ends
    /// subcheck does so before `f` (removing it) or after it is forgotten. `f` runs with the
    /// files locked, which the signal thread takes last: it must not call into this module or
    /// drop a guard of it.
    pub fn forget_after<T>(self, f: impl FnOnce() -> T) -> T {
        wait_if_ending();
        let mut files = lock(&FILES);
        let out = f();
        files.forget(self.0);
        drop(files);
        std::mem::forget(self);
        out
    }
}

/// Make `path` with `create`, removed if a signal ends subcheck before the returned guard is
/// dropped, with no signal between the two. A `create` that fails registers nothing: a link that
/// finds the name taken leaves what has it alone. `create` runs with the files locked, which the
/// signal thread takes last: it must not call into this module or drop a guard of it.
pub fn create_removing(
    path: &Path,
    create: impl FnOnce(&Path) -> io::Result<()>,
) -> io::Result<Removing> {
    INSTALL.call_once(install);
    wait_if_ending();
    let mut files = lock(&FILES);
    create(path)?;
    Ok(Removing(files.add(Remove::File(path.to_path_buf()))))
}

/// Make a directory with `create`, registered with no signal between the two, as
/// [`create_removing`] does a file: a `create` that fails registers nothing, and it runs with the
/// files locked, so it must not call into this module or drop a guard of it. If a signal ends
/// subcheck before the returned guard is dropped, the directory is renamed away, to a sibling
/// name, so that nothing more is made under its path, and then removed with everything in it. A
/// caller that removes the directory itself does so inside the guard's
/// [`forget_after`](Removing::forget_after): removed before the guard is dropped, a signal between
/// the two would remove whatever had the name by then, and after, it would leave the directory.
/// The signals are taken from here on, as from a group's start: a process that starts no group
/// still removes its directory.
pub fn create_removing_dir<D: AsRef<Path>>(
    create: impl FnOnce() -> io::Result<D>,
) -> io::Result<(D, Removing)> {
    INSTALL.call_once(install);
    wait_if_ending();
    let mut files = lock(&FILES);
    let dir = create()?;
    let id = files.add(Remove::Dir(dir.as_ref().to_path_buf()));
    Ok((dir, Removing(id)))
}

/// A registered change; dropping it forgets what puts it back (and puts nothing back).
pub struct Restoring(u64);

impl Drop for Restoring {
    fn drop(&mut self) {
        wait_if_ending();
        lock(&RESTORES).forget(self.0);
    }
}

impl Restoring {
    /// Run `f`, which puts the change back, then forget it, with no signal between: one that ends
    /// subcheck puts the change back before `f` (which then never runs: the registry is held) or
    /// finds it forgotten. `f` runs with the restores locked: it must not call into this module
    /// or drop a guard of it.
    pub fn forget_after<T>(self, f: impl FnOnce() -> T) -> T {
        wait_if_ending();
        let mut restores = lock(&RESTORES);
        let out = f();
        restores.forget(self.0);
        drop(restores);
        std::mem::forget(self);
        out
    }
}

/// Make a change outside subcheck with `change` (review's screen: the terminal made raw and put on
/// its alternate screen), put back by `restore` if a signal ends subcheck before the returned
/// guard is dropped, with no signal between the two, as [`create_removing`] makes a file: a
/// `change` that fails registers nothing, and it runs with the restores locked, so it must not
/// call into this module or drop a guard of it. The signals are taken from here on, as from a
/// group's start: a process that starts no group still has its terminal put back.
///
/// `restore` runs on a thread of the signal's, while the thread that made the change may still be
/// at work (drawing, say), and subcheck dies of the signal once it returns or has had
/// [`PATIENCE`] past the cleanup: it must not call into this module either.
pub fn restoring(change: impl FnOnce() -> io::Result<()>, restore: fn()) -> io::Result<Restoring> {
    INSTALL.call_once(install);
    wait_if_ending();
    let mut restores = lock(&RESTORES);
    change()?;
    Ok(Restoring(restores.add(restore)))
}

/// To call as subcheck's main returns. While a signal is ending subcheck, a run returning on the
/// way would end it with a status of its own, and maybe before the cleanup is done: it waits for
/// the signal to end it instead. After an [`end`] that ran the cleanup, a quit, it returns at once;
/// after one that came once a signal's cleanup had run, it waits for that signal too.
pub fn finish() {
    if !QUIT.load(Ordering::SeqCst) {
        wait_if_ending();
    }
}

/// Why [`output`] has no output: the command did not start, or could not be waited for.
#[derive(Debug)]
pub enum Failed {
    Start(io::Error),
    Wait(io::Error),
}

struct ScopePid<'a> {
    scope: &'a CancelScope,
    pid: Pid,
}

impl Drop for ScopePid<'_> {
    fn drop(&mut self) {
        let mut pids = self
            .scope
            .pids
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(pos) = pids.iter().rposition(|&p| p == self.pid) {
            pids.swap_remove(pos);
        }
    }
}

/// Per-run cancellation scope tracking only process groups started within it.
#[derive(Debug, Default)]
pub struct CancelScope {
    cancelled: AtomicBool,
    pids: Mutex<Vec<Pid>>,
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
        let pids = self.pids.lock().unwrap_or_else(PoisonError::into_inner);
        for &pid in &*pids {
            let _ = kill_process_group(pid, Signal::KILL);
        }
    }

    fn register(&self, pid: Pid) -> ScopePid<'_> {
        let mut pids = self.pids.lock().unwrap_or_else(PoisonError::into_inner);
        pids.push(pid);
        // Re-check after pushing under the mutex so a concurrent cancel() cannot miss this pid.
        let raced = self.cancelled.load(Ordering::SeqCst);
        drop(pids);
        if raced {
            let _ = kill_process_group(pid, Signal::KILL);
        }
        ScopePid { scope: self, pid }
    }
}

/// Run `cmd` to its end with an empty stdin and its stdout and stderr captured, in a process
/// group of its own, registered so that a signal that ends subcheck ends it too.
pub fn output(cmd: &mut Command) -> Result<Output, Failed> {
    let (child, _running) = spawn(
        cmd.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped()),
    )
    .map_err(Failed::Start)?;
    child.wait_with_output().map_err(Failed::Wait)
}

fn read_pipe(
    mut pipe: impl io::Read + Send + 'static,
) -> (Arc<Mutex<Vec<u8>>>, std::thread::JoinHandle<io::Result<()>>) {
    let buf = Arc::new(Mutex::new(Vec::new()));
    let weak = Arc::downgrade(&buf);
    let handle = std::thread::spawn(move || {
        let mut chunk = [0u8; 8192];
        loop {
            let n = match pipe.read(&mut chunk) {
                Ok(0) => return Ok(()),
                Ok(n) => n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            };
            let Some(buf) = weak.upgrade() else {
                // Caller cancelled and dropped its buffer; stop reading and close the read end.
                return Ok(());
            };
            buf.lock()
                .unwrap_or_else(PoisonError::into_inner)
                .extend_from_slice(&chunk[..n]);
        }
    });
    (buf, handle)
}

/// Wait until `pid` terminates without reaping it, keeping its PID and process group pinned in the
/// kernel so a follow-up `kill_process_group` cannot hit a reused PID.
fn wait_for_exit_unreaped(pid: Pid) -> io::Result<()> {
    loop {
        match waitid(
            WaitId::Pid(pid),
            WaitIdOptions::EXITED | WaitIdOptions::NOWAIT,
        ) {
            Ok(_) => return Ok(()),
            Err(rustix::io::Errno::INTR) => {}
            Err(e) => return Err(io::Error::from(e)),
        }
    }
}

/// Run `cmd` inside `scope`, returning `Ok(None)` if `scope` cancels before or during execution.
pub fn output_in(cmd: &mut Command, scope: &CancelScope) -> Result<Option<Output>, Failed> {
    if scope.is_cancelled() {
        return Ok(None);
    }
    let (mut child, _running) = match spawn(
        cmd.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped()),
    ) {
        Ok(started) => started,
        Err(_) if scope.is_cancelled() => return Ok(None),
        Err(e) => return Err(Failed::Start(e)),
    };
    let pid = Pid::from_child(&child);
    let scope_guard = scope.register(pid);
    // Drain pipes off-thread and wait on the leader without reaping it first: once it is a zombie,
    // it cannot fork again and its PID/PGID stay kernel-pinned so a second SIGKILL or a late
    // cancel during pipe drain cannot hit a reused PID.
    let (out_buf, out_thread) = read_pipe(child.stdout.take().expect("stdout piped"));
    let (err_buf, err_thread) = read_pipe(child.stderr.take().expect("stderr piped"));
    let waited = wait_for_exit_unreaped(pid);
    if scope.is_cancelled() {
        let _ = kill_process_group(pid, Signal::KILL);
        drop(scope_guard);
        let _ = child.wait();
        return Ok(None);
    }
    let out_res = out_thread
        .join()
        .unwrap_or_else(|_| Err(io::Error::other("stdout reader panicked")));
    let err_res = err_thread
        .join()
        .unwrap_or_else(|_| Err(io::Error::other("stderr reader panicked")));
    drop(scope_guard);
    let status = child.wait();
    if scope.is_cancelled() {
        return Ok(None);
    }
    waited.map_err(Failed::Wait)?;
    out_res.map_err(Failed::Wait)?;
    err_res.map_err(Failed::Wait)?;
    let status = status.map_err(Failed::Wait)?;
    let stdout = std::mem::take(&mut *out_buf.lock().unwrap_or_else(PoisonError::into_inner));
    let stderr = std::mem::take(&mut *err_buf.lock().unwrap_or_else(PoisonError::into_inner));
    Ok(Some(Output {
        status,
        stdout,
        stderr,
    }))
}

/// Kill the process group `child` leads, as [`spawn`] started it.
pub fn kill(child: &Child) {
    let _ = kill_process_group(Pid::from_child(child), Signal::KILL);
}

/// Take [`SIGNALS`] on a thread of their own. One ignored when subcheck started stays ignored:
/// under `nohup` a hang-up must not end it.
fn install() {
    let taken: Vec<libc::c_int> = SIGNALS.into_iter().filter(|&sig| !ignored(sig)).collect();
    if taken.is_empty() {
        return;
    }
    // Taken on the thread, which says when: a signal taken with no thread to read it would be
    // lost, so a thread that does not start leaves every signal its default action.
    let (taking, taken_now) = mpsc::channel();
    let started = std::thread::Builder::new()
        .name("signals".into())
        .spawn(move || {
            let signals = Signals::new(taken);
            let _ = taking.send(());
            if let Ok(mut signals) = signals
                && let Some(sig) = signals.forever().next()
            {
                let first = Instant::now();
                // Putting a terminal back from outside its foreground group (a job a shell
                // stopped, then killed) would stop all of subcheck by SIGTTOU, cleanup and all:
                // ignored, the terminal takes the change.
                // SAFETY: SIG_IGN is a valid disposition, and nothing here takes SIGTTOU.
                unsafe { libc::signal(libc::SIGTTOU, libc::SIG_IGN) };
                // The cleanup on a thread of its own, or on this one should none start.
                let ending = std::thread::Builder::new().name("ending".into());
                if ending.spawn(move || end_by_signal(sig)).is_err() {
                    end_by_signal(sig);
                }
                // Should the cleanup wait on a stalled mount, a second SIGINT or SIGTERM (Ctrl+C
                // again) ends subcheck as if there were no handler, once the first has had
                // [`PATIENCE`], leaving what it had yet to do. Not a second SIGHUP: a terminal that
                // closes sends two, the kernel's and the shell's, and nobody is there to insist.
                if let Some(again) = signals.forever().find(|&s| s != libc::SIGHUP) {
                    std::thread::sleep(PATIENCE.saturating_sub(first.elapsed()));
                    let _ = emulate_default_handler(again);
                }
            }
        });
    if started.is_ok() {
        let _ = taken_now.recv();
    }
}

/// Whether `sig` is ignored, as `nohup` leaves SIGHUP.
fn ignored(sig: libc::c_int) -> bool {
    // SAFETY: a null new action only reads the current one into `old`.
    unsafe {
        let mut old: libc::sigaction = std::mem::zeroed();
        libc::sigaction(sig, std::ptr::null(), &raw mut old) == 0
            && old.sa_sigaction == libc::SIG_IGN
    }
}

/// Kill every registered group, then remove every registered file and directory, then die of `sig`
/// as if there were no handler. Through [`end`]'s `Once`, as `end` holds the registry for good:
/// after an `end` the cleanup is done, so it dies at once, and during one it waits for that cleanup
/// to end, where a cleanup of its own would wait for a registry no one lets go of. Should `end`'s
/// cleanup ever panic, which `end_all` cannot (each lock it takes recovers from poison), a later
/// `end` marks the `Once` done with none run, and a signal after that dies with none.
///
/// The registered changes are put back meanwhile ([`restore_all`]), on a thread of their own, or
/// on this one first should none start: a terminal that takes nothing more then keeps the signal
/// from neither the groups nor the files, and a file stuck on a stalled mount does not keep the
/// terminal raw, for the second signal to end subcheck in. Once the cleanup is done the restores
/// have [`PATIENCE`] to end.
fn end_by_signal(sig: libc::c_int) {
    let (done, restored) = mpsc::channel();
    let restoring = std::thread::Builder::new().name("restoring".into());
    let on_thread = done.clone();
    if restoring.spawn(move || restore_all(&on_thread)).is_err() {
        restore_all(&done);
    }
    // Only the restores' own end is waited for: one that panicked says nothing, and is not.
    drop(done);
    let mut held = None;
    END.call_once_force(|_| held = Some(end_all()));
    let _ = restored.recv_timeout(PATIENCE);
    let _ = emulate_default_handler(sig);
}

/// Put back every registered change, and say so on `done`. The registry is held for good, as
/// [`end_all`] holds its own: a change being made is waited for and then put back, and none is
/// made after.
fn restore_all(done: &mpsc::Sender<()>) {
    let restores = lock(&RESTORES);
    for (_, restore) in &restores.entries {
        restore();
    }
    std::mem::forget(restores);
    let _ = done.send(());
}

/// The registry as [`end_all`] leaves it: held, so no group starts and no file or directory is
/// made.
type Held = (
    RwLockWriteGuard<'static, ()>,
    MutexGuard<'static, List<Pid>>,
    MutexGuard<'static, List<Remove>>,
);

/// Kill every registered group, then remove every registered file and directory. The groups
/// running now are killed first, so a start stuck in exec does not keep them alive; then, once no
/// start is under way and none can begin, any registered since. The files and directories come
/// last, so one stuck on a stalled mount does not keep the groups alive either. Returns the
/// registry, held.
fn end_all() -> Held {
    ENDING.store(true, Ordering::SeqCst);
    let kill_all = |groups: &List<Pid>| {
        for &(_, pgid) in &groups.entries {
            let _ = kill_process_group(pgid, Signal::KILL);
        }
    };
    kill_all(&lock(&GROUPS));
    let starting = STARTING.write().unwrap_or_else(PoisonError::into_inner);
    let groups = lock(&GROUPS);
    kill_all(&groups);
    let files = lock(&FILES);
    for (_, remove) in &files.entries {
        remove.now();
    }
    (starting, groups, files)
}

/// A signal's cleanup, for a quit that leaves work under way (review's screen quit mid-scan): every
/// registered group killed and every registered file and directory removed, and the registry held
/// for good, so no group starts after. A thread that comes back through this module waits for the
/// end, as under a signal: an LLM call killed under a worker is not recorded as a failure. Unlike a
/// signal, it does not end subcheck: the caller says what it did and returns from main, where
/// [`finish`] lets it. A second call, from any thread, returns once the first has ended the groups,
/// or has panicked trying: a review session's `close` and its own thread can both end a job, and a
/// later `close` must not panic, in `Drop` or across the FFI. After a signal's cleanup, which ends
/// subcheck, it returns at once.
///
/// Call it last: a guard of this module dropped after it (review's player) would wait forever.
pub fn end() {
    END.call_once_force(|once| {
        // The cleanup runs once, whatever came of it: run again, it could wait for good on a
        // registry the first left held.
        if once.is_poisoned() {
            return;
        }
        QUIT.store(true, Ordering::SeqCst);
        std::mem::forget(end_all());
    });
}

/// Whether the groups have ended, by a signal or [`end`]: no group starts again in this process.
pub fn ended() -> bool {
    ENDING.load(Ordering::SeqCst)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustix::process::{Resource, Rlimit, kill_process, setrlimit};
    use std::io::Read;
    use std::os::unix::process::ExitStatusExt;
    use std::process::ExitStatus;

    const CHILD: &str = "group::tests::child_that_registers_a_file_and_waits";
    const STARTER: &str = "group::tests::child_that_starts_a_group_slowly";

    #[test]
    fn a_group_started_without_a_terminal_leads_a_session_of_its_own() {
        let (pid, session) = crate::test_support::a_childs_session(spawn_without_terminal);
        assert_eq!(session, Ok(pid));
        let (_, session) = crate::test_support::a_childs_session(spawn);
        assert_eq!(session, rustix::process::getsid(None));
    }

    /// Start `true` from another thread, its start stuck in exec for `secs` (its program on a
    /// stalled mount, say).
    fn start_stuck(secs: libc::time_t) {
        std::thread::spawn(move || {
            let mut stuck = Command::new("true");
            stuck.stdout(Stdio::null()).stderr(Stdio::null());
            // SAFETY: nanosleep is async-signal-safe.
            unsafe {
                stuck.pre_exec(move || {
                    let held = libc::timespec {
                        tv_sec: secs,
                        tv_nsec: 0,
                    };
                    libc::nanosleep(&raw const held, std::ptr::null_mut());
                    Ok(())
                });
            }
            let _started = spawn(&mut stuck);
        });
    }

    /// Remove the existing `path` on a signal, as [`create_removing`] does a file it makes.
    fn remove_on_signal(path: &Path) -> Removing {
        create_removing(path, |_| Ok(())).unwrap()
    }

    /// The file the child writes once it is ready, beside `path`: `<path>.ready`.
    fn ready_file(path: &Path) -> PathBuf {
        let mut ready = path.to_path_buf().into_os_string();
        ready.push(".ready");
        ready.into()
    }

    /// Time enough for a child to die of a signal, on a loaded machine too.
    const DIES: Duration = Duration::from_secs(5);

    /// How long the child holds the registry in `forget` and `create`; and in `hold`, much longer.
    const HELD: Duration = Duration::from_millis(300);
    const HELD_LONG: Duration = Duration::from_secs(10);
    const HELD_PAST: Duration = Duration::from_millis(1500);

    /// Have `sig` end this process again, should it have started with it ignored, which the module
    /// would leave so, or blocked, which would keep it from ever arriving.
    fn make_deadly(sig: libc::c_int) {
        // SAFETY: SIG_DFL is a valid disposition, and `set` is emptied before it is used.
        unsafe {
            libc::signal(sig, libc::SIG_DFL);
            let mut set: libc::sigset_t = std::mem::zeroed();
            libc::sigemptyset(&raw mut set);
            libc::sigaddset(&raw mut set, sig);
            libc::pthread_sigmask(libc::SIG_UNBLOCK, &raw const set, std::ptr::null_mut());
        }
    }

    /// Run by `signal`, as the child it signals: registers $SUBCHECK_TEST_REMOVE the way
    /// $SUBCHECK_TEST_HOW says, writes `<path>.ready`, and waits.
    #[test]
    #[ignore = "the child of the signal tests"]
    #[allow(clippy::too_many_lines)] // an arm for every way the child registers
    fn child_that_registers_a_file_and_waits() {
        let Some(path) = std::env::var_os("SUBCHECK_TEST_REMOVE") else {
            return;
        };
        let path = PathBuf::from(path);
        let ready = || std::fs::write(ready_file(&path), "").unwrap();
        let how = std::env::var("SUBCHECK_TEST_HOW").unwrap_or_default();
        let _removing = match how.as_str() {
            // A scratch directory made through the module, a store and a subdirectory with a file
            // in it; in `dir-written` a thread goes on making files in it until it cannot, and in
            // `dir-dropped` its guard is dropped before the signal.
            "dir" | "dir-written" | "dir-dropped" => {
                // Ctrl+C is the signal these tests send, and a test run in the background of a
                // script inherits it ignored.
                make_deadly(libc::SIGINT);
                let (dir, removing) = create_removing_dir(|| {
                    std::fs::create_dir(&path)?;
                    Ok(path.clone())
                })
                .unwrap();
                std::fs::write(dir.join("row-1.db"), "a store").unwrap();
                std::fs::create_dir(dir.join("sub")).unwrap();
                std::fs::write(dir.join("sub").join("file"), "in it").unwrap();
                if how == "dir-written" {
                    std::thread::spawn(move || {
                        let mut n = 0_u64;
                        while std::fs::write(dir.join(format!("more-{n}")), "").is_ok() {
                            n += 1;
                        }
                    });
                }
                if how == "dir-dropped" {
                    drop(removing);
                    ready();
                    std::thread::sleep(Duration::from_secs(10));
                    return;
                }
                removing
            }
            "nohup" => {
                // Unblocked first: a blocked one would not end it either, ignored or not.
                make_deadly(libc::SIGHUP);
                // SAFETY: setting a disposition to SIG_IGN.
                unsafe {
                    libc::signal(libc::SIGHUP, libc::SIG_IGN);
                }
                remove_on_signal(&path)
            }
            // No thread can start, so none takes the signals.
            "no-thread" => {
                let none = Rlimit {
                    current: Some(0),
                    maximum: Some(0),
                };
                setrlimit(Resource::Nproc, none).unwrap();
                remove_on_signal(&path)
            }
            // A group running, which holds the test's pipe (stderr) until it ends, and another one
            // whose start is stuck for 10 s (its program on a stalled mount, say).
            "stuck-start" => {
                let _running = spawn(Command::new("sleep").arg("20")).unwrap();
                // The group alone holds the pipe now: this process lives on, waiting for the
                // stuck start.
                let null = std::fs::File::create("/dev/null").unwrap();
                rustix::stdio::dup2_stderr(&null).unwrap();
                start_stuck(10);
                std::thread::sleep(Duration::from_millis(100));
                let _removing = remove_on_signal(&path);
                ready();
                std::thread::sleep(Duration::from_secs(10));
                return;
            }
            // A group running, which the main thread waits for and then returns, as subcheck's main
            // does when its mkvmerge dies; meanwhile another start is stuck in exec for 2 s, which
            // the signal waits for.
            "returns" => {
                let _removing = remove_on_signal(&path);
                let (mut running, _registered) = spawn(Command::new("sleep").arg("20")).unwrap();
                start_stuck(2);
                std::thread::sleep(Duration::from_millis(100));
                ready();
                let _ = running.wait();
                finish();
                return;
            }
            // A worker running a group to its end, then acting on how it ended (as `scan` records a
            // failed LLM command); meanwhile another start is stuck in exec for 2 s.
            "acts" => {
                let _removing = remove_on_signal(&path);
                let acted = path.with_extension("acted");
                std::thread::spawn(move || {
                    let _ = output(Command::new("sleep").arg("20"));
                    std::fs::write(acted, "").unwrap();
                });
                start_stuck(2);
                std::thread::sleep(Duration::from_millis(100));
                ready();
                std::thread::sleep(Duration::from_secs(10));
                return;
            }
            // A quit with work under way (review's screen quit mid-scan): a group running, which
            // holds the test's pipe (stderr) until it ends, and a worker running a group to its end
            // and then acting on how it ended. `end` kills both and removes the file; main returns
            // its own way.
            "quits" => {
                let removing = remove_on_signal(&path);
                let running = spawn(Command::new("sleep").arg("20")).unwrap();
                let acted = path.with_extension("acted");
                std::thread::spawn(move || {
                    let _ = output(Command::new("sleep").arg("20"));
                    std::fs::write(acted, "").unwrap();
                });
                std::thread::sleep(Duration::from_millis(100));
                ready();
                // Nothing of this module is dropped after `end`: review's screen drops its player
                // before it.
                std::mem::forget((removing, running));
                assert!(!ended());
                end();
                // As a session's `close` and its own thread can: the second returns.
                end();
                assert!(ended());
                finish();
                return;
            }
            // A quit's `end` done, as a window's review that stopped a job leaves it: the signal
            // that comes after, the window still up, must end the process by itself. A group ran
            // first, so that the signals are taken.
            "after-end" => {
                let (mut running, registered) = spawn(Command::new("sleep").arg("20")).unwrap();
                // Dropped after `end`, it would wait forever.
                std::mem::forget(registered);
                end();
                let _ = running.wait();
                ready();
                std::thread::sleep(Duration::from_secs(10));
                return;
            }
            // A quit's `end` under way, held on the files by a file being made: the signal that
            // comes then waits for that cleanup, and ends the process once it is done.
            "during-end" => {
                let (_, registered) = spawn(Command::new("sleep").arg("20")).unwrap();
                std::mem::forget(registered);
                let made = create_removing(&path, |path| {
                    std::fs::write(path, "half a remux")?;
                    std::thread::spawn(end);
                    // `end` in its `Once`, which it sets `ENDING` in, waiting for the files.
                    while !ended() {
                        std::thread::sleep(Duration::from_millis(1));
                    }
                    ready();
                    std::thread::sleep(HELD_PAST);
                    Ok(())
                })
                .unwrap();
                std::mem::forget(made);
                std::thread::sleep(Duration::from_secs(10));
                return;
            }
            // A first `end` that panicked: a second returns, and runs no cleanup of its own.
            "end-failed" => {
                let failed = std::panic::catch_unwind(|| END.call_once(|| panic!("an end failed")));
                assert!(failed.is_err());
                ready();
                end();
                assert!(!ended());
                return;
            }
            // A change made outside subcheck, as review's screen makes the terminal raw, and no
            // group: registering it is what takes the signals. In `restore-dropped` its guard is
            // dropped before the signal.
            "restore" | "restore-dropped" => {
                let restoring = restoring(|| change(&path), mark_restored).unwrap();
                if how == "restore-dropped" {
                    drop(restoring);
                }
                ready();
                std::thread::sleep(Duration::from_secs(10));
                return;
            }
            // The signal comes while the change is being made.
            "restore-changing" => {
                let _restoring = restoring(
                    || {
                        ready();
                        std::thread::sleep(HELD);
                        change(&path)
                    },
                    mark_restored,
                )
                .unwrap();
                std::thread::sleep(Duration::from_secs(10));
                return;
            }
            // The signal comes while the change is being put back, as the screen does on its way
            // out.
            "restore-forgetting" => {
                let restoring = restoring(|| change(&path), mark_restored).unwrap();
                restoring.forget_after(|| {
                    ready();
                    std::thread::sleep(HELD);
                });
                std::thread::sleep(Duration::from_secs(10));
                return;
            }
            // What puts the change back does not return (a terminal that takes nothing more). A
            // group running, which holds the test's pipe (stderr) until it ends, and a file.
            "restore-stuck" => {
                let _running = spawn(Command::new("sleep").arg("20")).unwrap();
                let _restoring = restoring(|| Ok(()), || std::thread::sleep(HELD_LONG)).unwrap();
                let _removing = remove_on_signal(&path);
                ready();
                std::thread::sleep(Duration::from_secs(10));
                return;
            }
            // The cleanup held on the files, as in `hold`, with a change to put back.
            "restore-held" => {
                let _restoring = restoring(|| change(&path), mark_restored).unwrap();
                remove_on_signal(&path).forget_after(|| {
                    ready();
                    std::thread::sleep(HELD_LONG);
                });
                return;
            }
            // Held far longer: only a second signal ends it before the hold does. And a group
            // running, which holds the test's pipe (stderr) until it ends.
            "hold" => {
                let _running = spawn(Command::new("sleep").arg("20")).unwrap();
                remove_on_signal(&path).forget_after(|| {
                    ready();
                    std::thread::sleep(HELD_LONG);
                });
                std::thread::sleep(Duration::from_secs(10));
                return;
            }
            // The signal comes while the registry is held, the file still registered.
            "forget" => {
                let removing = remove_on_signal(&path);
                removing.forget_after(|| {
                    ready();
                    std::thread::sleep(HELD);
                });
                std::thread::sleep(Duration::from_secs(10));
                return;
            }
            // The signal comes while the registry is held, the file made but not yet registered;
            // held longer than PATIENCE in `create-long`.
            "create" | "create-long" => {
                // `create-long` is sent a hang-up, which a test run under `nohup` inherits ignored.
                make_deadly(libc::SIGHUP);
                create_removing(&path, |path| {
                    std::fs::write(path, "half a remux")?;
                    ready();
                    std::thread::sleep(if how == "create" { HELD } else { HELD_PAST });
                    Ok(())
                })
                .unwrap()
            }
            _ => remove_on_signal(&path),
        };
        ready();
        std::thread::sleep(Duration::from_secs(10));
    }

    /// The change the `restore` children make: `<path>.changed`, beside `path`.
    fn change(path: &Path) -> io::Result<()> {
        std::fs::write(path.with_extension("changed"), "")
    }

    /// What puts the `restore` children's change back: writes `<path>.restored`, saying whether
    /// the change had been made by then. The path comes from the environment, a restore being a
    /// plain function.
    fn mark_restored() {
        let path = PathBuf::from(std::env::var_os("SUBCHECK_TEST_REMOVE").unwrap());
        let when = if path.with_extension("changed").exists() {
            "after the change"
        } else {
            "before the change"
        };
        std::fs::write(path.with_extension("restored"), when).unwrap();
    }

    /// The child on `path`, started the `how` way and sent `sig` once it is ready.
    fn signalled(path: &Path, how: &str, sig: Signal) -> Child {
        let child = start(path, how);
        kill_process(Pid::from_child(&child), sig).unwrap();
        child
    }

    /// Whether `child` ends within `limit`; killed if it does not.
    fn ended_within(mut child: Child, limit: Duration) -> bool {
        let died = died_within(&mut child, limit);
        if !died {
            child.kill().unwrap();
        }
        child.wait().unwrap();
        died
    }

    /// Whether `child` ends within `limit`.
    fn died_within(child: &mut Child, limit: Duration) -> bool {
        let deadline = Instant::now() + limit;
        loop {
            if child.try_wait().unwrap().is_some() {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// How much longer a child that missed its deadline is waited for, so that the report can say
    /// how long it took after all.
    const LATE: Duration = Duration::from_secs(30);

    /// `child`'s status if it ends within `limit`; else a report for the assertion: how long it took
    /// after all (waited for up to `late` more, then killed), its threads and how loaded the
    /// machine was when the limit passed, and what it wrote to stderr. A child slowed by a machine
    /// deep in swap and one that hangs read differently.
    fn ends_in_time(
        child: &mut Child,
        limit: Duration,
        late: Duration,
    ) -> Result<ExitStatus, String> {
        let since = Instant::now();
        if died_within(child, limit) {
            return Ok(child.wait().unwrap());
        }
        let (threads, machine) = (threads(child.id()), machine());
        let how = if died_within(child, late) {
            format!("ended after {:.1} s", since.elapsed().as_secs_f64())
        } else {
            child.kill().unwrap();
            format!(
                "still running after {:.1} s, killed",
                since.elapsed().as_secs_f64()
            )
        };
        let status = child.wait().unwrap();
        Err(format!(
            "did not end within {:.1} s: {how} ({status})\n\
             when the limit passed, its threads: {threads}\n\
             machine: {machine}\n\
             its stderr:\n{}",
            limit.as_secs_f64(),
            stderr_of(child)
        ))
    }

    /// `child`'s status once it ends within `limit`; else a panic with [`ends_in_time`]'s report.
    #[track_caller]
    fn assert_ends(child: &mut Child, limit: Duration) -> ExitStatus {
        match ends_in_time(child, limit, LATE) {
            Ok(status) => status,
            Err(report) => panic!("{report}"),
        }
    }

    /// Each of process `pid`'s threads as its state and what it waits in, from `/proc`:
    /// `S futex_wait_queue, D io_schedule`; `unknown` where there is no `/proc`.
    fn threads(pid: u32) -> String {
        let Ok(tasks) = std::fs::read_dir(format!("/proc/{pid}/task")) else {
            return "unknown".into();
        };
        let mut threads: Vec<String> = tasks
            .flatten()
            .map(|task| {
                let read = |name: &str| {
                    std::fs::read_to_string(task.path().join(name)).unwrap_or_default()
                };
                let stat = read("stat");
                // The state follows the command's name, which may hold spaces and parentheses.
                let state = stat
                    .rsplit_once(')')
                    .and_then(|(_, rest)| rest.split_whitespace().next())
                    .unwrap_or("?");
                let wchan = read("wchan");
                format!("{state} {}", wchan.trim())
            })
            .collect();
        threads.sort();
        threads.join(", ")
    }

    /// How loaded the machine is, from `/proc`: `load 22.68 21.02 18.74, 15.2 GB memory
    /// available, 45.1 GB swap used`; `unknown` for what cannot be read.
    fn machine() -> String {
        let load = std::fs::read_to_string("/proc/loadavg").map_or_else(
            |_| "unknown".to_string(),
            |l| l.split_whitespace().take(3).collect::<Vec<_>>().join(" "),
        );
        let meminfo = std::fs::read_to_string("/proc/meminfo").unwrap_or_default();
        let kb = |key: &str| {
            meminfo.lines().find_map(|l| {
                l.strip_prefix(key)?
                    .strip_prefix(':')?
                    .trim()
                    .strip_suffix(" kB")?
                    .parse::<u64>()
                    .ok()
            })
        };
        // To a tenth of a GB, in whole numbers.
        let gb = |kb: u64| format!("{}.{} GB", kb >> 20, ((kb & 0xF_FFFF) * 10) >> 20);
        let memory = kb("MemAvailable").map_or_else(|| "unknown".into(), gb);
        let swap = match (kb("SwapTotal"), kb("SwapFree")) {
            (Some(total), Some(free)) => gb(total.saturating_sub(free)),
            _ => "unknown".into(),
        };
        format!("load {load}, {memory} memory available, {swap} swap used")
    }

    /// What `child` wrote to stderr, as much as comes within half a second (a group it started may
    /// hold the pipe on): `(nothing)` for nothing, and a note when the test took the pipe itself.
    fn stderr_of(child: &mut Child) -> String {
        if child.stderr.is_none() {
            return "(read by the test)".into();
        }
        let said = pipe_ends(child);
        let deadline = Instant::now() + Duration::from_millis(500);
        let mut bytes = Vec::new();
        while let Ok(Some(chunk)) =
            said.recv_timeout(deadline.saturating_duration_since(Instant::now()))
        {
            bytes.extend(chunk);
        }
        if bytes.is_empty() {
            "(nothing)".into()
        } else {
            String::from_utf8_lossy(&bytes).into_owned()
        }
    }

    /// What `child`'s stderr says, read by read, then `None` once every process holding it has
    /// ended: the child and any group it started.
    fn pipe_ends(child: &mut Child) -> mpsc::Receiver<Option<Vec<u8>>> {
        let mut stderr = child.stderr.take().unwrap();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let mut buf = [0; 256];
            while let Ok(n @ 1..) = stderr.read(&mut buf) {
                let _ = tx.send(Some(buf[..n].to_vec()));
            }
            let _ = tx.send(None);
        });
        rx
    }

    /// Whether `said` reaches its end within `limit`.
    fn ends_within(said: &mpsc::Receiver<Option<Vec<u8>>>, limit: Duration) -> bool {
        let deadline = Instant::now() + limit;
        loop {
            match said.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                Ok(Some(_)) => {}
                Ok(None) => return true,
                Err(_) => return false,
            }
        }
    }

    /// The child on `path`, started the `how` way and ready; its stderr is a pipe.
    fn start(path: &Path, how: &str) -> Child {
        let child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", CHILD, "--ignored", "--nocapture"])
            .env("SUBCHECK_TEST_REMOVE", path)
            .env("SUBCHECK_TEST_HOW", how)
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let ready = ready_file(path);
        let deadline = Instant::now() + Duration::from_secs(5);
        while !ready.exists() {
            assert!(
                Instant::now() < deadline,
                "the child never got ready; machine: {}",
                machine()
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        child
    }

    #[test]
    fn a_child_that_misses_its_deadline_is_reported_with_its_timing_threads_stderr_and_machine() {
        // Late, but ends within the wait past its deadline.
        let mut late = Command::new("sh")
            .args(["-c", "echo on its way >&2; sleep 0.5"])
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let report = ends_in_time(
            &mut late,
            Duration::from_millis(100),
            Duration::from_secs(5),
        )
        .unwrap_err();
        // The threads come from /proc, which macOS does not have.
        let threads = if cfg!(target_os = "linux") {
            "when the limit passed, its threads: S"
        } else {
            "when the limit passed, its threads: unknown"
        };
        for part in [
            "did not end within 0.1 s: ended after ",
            threads,
            "machine: load ",
            "swap used",
            "its stderr:\non its way",
        ] {
            assert!(report.contains(part), "{part:?} in:\n{report}");
        }
        // Still running when the wait past it runs out: killed.
        let mut stuck = Command::new("sleep")
            .arg("20")
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let report = ends_in_time(
            &mut stuck,
            Duration::from_millis(100),
            Duration::from_millis(100),
        )
        .unwrap_err();
        assert!(report.contains(", killed ("), "{report}");
        assert!(report.contains("its stderr:\n(nothing)"), "{report}");
        // In time: its status.
        let mut quick = Command::new("true").stderr(Stdio::piped()).spawn().unwrap();
        assert!(ends_in_time(&mut quick, DIES, LATE).unwrap().success());
    }

    #[test]
    fn a_second_signal_soon_after_the_first_still_lets_it_clean_up() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("half.mkv");
        let mut child = start(&path, "create");
        let pid = Pid::from_child(&child);
        kill_process(pid, Signal::TERM).unwrap();
        std::thread::sleep(Duration::from_millis(50));
        kill_process(pid, Signal::TERM).unwrap();
        assert_ends(&mut child, DIES);
        assert!(!path.exists(), "the first signal's cleanup ran");
    }

    #[test]
    fn a_hang_up_twice_waits_for_the_cleanup_however_long() {
        // Closing a terminal sends SIGHUP twice: the kernel's, and the shell's to its jobs. Neither
        // is anyone insisting, so the second does not cut the wait short.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("half.mkv");
        let mut child = start(&path, "create-long");
        let pid = Pid::from_child(&child);
        kill_process(pid, Signal::HUP).unwrap();
        std::thread::sleep(Duration::from_millis(200));
        kill_process(pid, Signal::HUP).unwrap();
        assert_ends(&mut child, DIES);
        assert!(!path.exists(), "the first signal's cleanup ran");
    }

    #[test]
    fn a_second_signal_ends_subcheck_without_the_cleanup_while_the_first_waits() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("kept.mkv");
        std::fs::write(&path, "the original").unwrap();
        let mut child = start(&path, "hold");
        let group_ended = pipe_ends(&mut child);
        let pid = Pid::from_child(&child);
        kill_process(pid, Signal::TERM).unwrap();
        let waited = !died_within(&mut child, Duration::from_millis(200));
        // Again until one is read as a second: two sent before the first is read are one.
        let deadline = Instant::now() + DIES;
        while !died_within(&mut child, Duration::from_millis(100)) && Instant::now() < deadline {
            let _ = kill_process(pid, Signal::TERM);
        }
        // Well before the hold of 10 s ends, which would have let the first clean up.
        let ended = ended_within(child, Duration::ZERO);
        assert!(waited, "the first signal waits for the files");
        assert!(ended, "the second ends it");
        assert!(path.exists(), "with no cleanup of the files");
        assert!(
            ends_within(&group_ended, DIES),
            "the groups were killed all the same"
        );
    }

    #[test]
    fn a_signal_removes_a_registered_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("half.mkv");
        std::fs::write(&path, "half a remux").unwrap();
        assert_ends(&mut signalled(&path, "", Signal::TERM), DIES);
        assert!(!path.exists());
    }

    /// The names of what `dir` holds, sorted.
    fn names_in(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn a_signal_removes_a_registered_directory_and_what_is_in_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("scratch");
        let mut child = signalled(&path, "dir", Signal::INT);
        let status = assert_ends(&mut child, DIES);
        assert_eq!(status.signal(), Some(libc::SIGINT), "{status}");
        // Neither the directory nor the sibling it was renamed to.
        assert_eq!(names_in(dir.path()), ["scratch.ready"]);
    }

    #[test]
    fn a_signal_removes_a_registered_directory_while_a_thread_still_writes_into_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("scratch");
        let mut child = signalled(&path, "dir-written", Signal::INT);
        let status = assert_ends(&mut child, DIES);
        assert_eq!(status.signal(), Some(libc::SIGINT), "{status}");
        // Neither the directory nor the sibling it was renamed to.
        assert_eq!(names_in(dir.path()), ["scratch.ready"]);
    }

    #[test]
    fn a_directory_is_renamed_to_a_sibling_in_its_own_parent() {
        let pid = std::process::id();
        for (dir, sibling) in [
            ("/tmp/.tmpAbC123", format!("/tmp/.tmpAbC123.removing-{pid}")),
            ("/tmp/x/scratch", format!("/tmp/x/scratch.removing-{pid}")),
            ("/tmp/x/scratch.", format!("/tmp/x/scratch..removing-{pid}")),
            (
                "/tmp/x/scratch.d",
                format!("/tmp/x/scratch.d.removing-{pid}"),
            ),
            ("/tmp/x/scratch/", format!("/tmp/x/scratch.removing-{pid}")),
            ("scratch", format!("scratch.removing-{pid}")),
        ] {
            let renamed = removing_name(Path::new(dir)).unwrap();
            assert_eq!(renamed, Path::new(&sibling), "{dir}");
            assert_eq!(renamed.parent(), Path::new(dir).parent(), "{dir}");
        }
        // No name of its own to put a sibling beside.
        for dir in ["/", "..", "/tmp/x/.."] {
            assert_eq!(removing_name(Path::new(dir)), None, "{dir}");
        }
    }

    #[test]
    fn a_directory_alone_in_its_parent_is_removed_whatever_its_name_and_nothing_is_left_there() {
        for name in ["scratch", "scratch.", ".tmpAbC123", "scratch.d"] {
            let parent = tempfile::tempdir().unwrap();
            let dir = parent.path().join(name);
            std::fs::create_dir_all(dir.join("sub")).unwrap();
            std::fs::write(dir.join("sub").join("file"), "in it").unwrap();
            Remove::Dir(dir).now();
            assert_eq!(names_in(parent.path()), [""; 0], "{name}");
        }
    }

    #[test]
    fn a_directory_that_cannot_be_renamed_away_is_removed_where_it_is() {
        let parent = tempfile::tempdir().unwrap();
        let dir = parent.path().join("scratch");
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join("row-1.db"), "a store").unwrap();
        // Its sibling's name is taken, by a directory that is not empty.
        let taken = removing_name(&dir).unwrap();
        std::fs::create_dir(&taken).unwrap();
        std::fs::write(taken.join("kept"), "").unwrap();
        Remove::Dir(dir.clone()).now();
        assert!(!dir.exists());
        assert!(
            taken.join("kept").exists(),
            "what had the name is left alone"
        );
    }

    /// How many times a removal is called that gives `result(call)` on each call, from 1.
    fn calls(result: impl Fn(usize) -> io::Result<()>) -> usize {
        let mut calls = 0;
        remove_with_tries(|| {
            calls += 1;
            result(calls)
        });
        calls
    }

    /// A removal's failure of the `kind`.
    fn fails(kind: io::ErrorKind) -> io::Result<()> {
        Err(io::Error::from(kind))
    }

    #[test]
    fn a_removal_that_finds_the_directory_not_empty_is_tried_again_until_it_succeeds() {
        let twice_not_empty = |call| match call {
            1 | 2 => fails(io::ErrorKind::DirectoryNotEmpty),
            _ => Ok(()),
        };
        assert_eq!(calls(twice_not_empty), 3);
    }

    #[test]
    fn a_removal_that_never_finds_the_directory_empty_is_given_up_after_its_tries() {
        assert_eq!(
            calls(|_| fails(io::ErrorKind::DirectoryNotEmpty)),
            DIR_TRIES
        );
    }

    #[test]
    fn a_removal_that_fails_another_way_is_not_tried_again() {
        assert_eq!(calls(|_| fails(io::ErrorKind::PermissionDenied)), 1);
    }

    #[test]
    fn a_directory_whose_guard_was_dropped_is_left() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("scratch");
        let mut child = signalled(&path, "dir-dropped", Signal::INT);
        let status = assert_ends(&mut child, DIES);
        assert_eq!(status.signal(), Some(libc::SIGINT), "{status}");
        assert!(path.join("row-1.db").exists());
        assert!(path.join("sub").join("file").exists());
    }

    #[test]
    fn a_directory_that_cannot_be_made_registers_nothing() {
        let made = create_removing_dir(|| {
            Err::<PathBuf, _>(io::Error::from(io::ErrorKind::PermissionDenied))
        });
        assert_eq!(
            made.err().map(|e| e.kind()),
            Some(io::ErrorKind::PermissionDenied)
        );
    }

    #[test]
    fn a_start_stuck_in_exec_does_not_keep_the_running_groups_alive() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("half.mkv");
        std::fs::write(&path, "half a remux").unwrap();
        let mut child = start(&path, "stuck-start");
        let group_ended = pipe_ends(&mut child);
        kill_process(Pid::from_child(&child), Signal::TERM).unwrap();
        let killed = ends_within(&group_ended, DIES);
        // It still waits for the stuck start, to kill that one too.
        ended_within(child, Duration::ZERO);
        assert!(killed, "the running group was killed at once");
    }

    #[test]
    fn a_main_that_returns_on_the_way_still_dies_of_the_signal_cleaned_up() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("half.mkv");
        std::fs::write(&path, "half a remux").unwrap();
        let mut child = signalled(&path, "returns", Signal::TERM);
        let status = assert_ends(&mut child, DIES);
        assert_eq!(status.signal(), Some(libc::SIGTERM), "{status}");
        assert!(!path.exists(), "the cleanup ran to its end");
    }

    #[test]
    fn a_thread_whose_group_the_signal_killed_does_not_act_on_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("half.mkv");
        std::fs::write(&path, "half a remux").unwrap();
        let mut child = signalled(&path, "acts", Signal::TERM);
        let status = assert_ends(&mut child, DIES);
        assert_eq!(status.signal(), Some(libc::SIGTERM), "{status}");
        assert!(!path.with_extension("acted").exists(), "the worker went on");
        assert!(!path.exists());
    }

    #[test]
    fn a_quit_ends_the_groups_and_removes_the_files_then_returns() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("half.mkv");
        std::fs::write(&path, "half a remux").unwrap();
        let mut child = start(&path, "quits");
        let group_ended = pipe_ends(&mut child);
        // The quit returns from main.
        let status = assert_ends(&mut child, DIES);
        assert!(status.success(), "{status}");
        assert!(ends_within(&group_ended, DIES), "the groups were killed");
        assert!(!path.exists(), "the file was removed");
        assert!(!path.with_extension("acted").exists(), "the worker went on");
    }

    #[test]
    fn an_end_after_one_that_panicked_returns_and_cleans_up_nothing_again() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("half.mkv");
        let mut child = start(&path, "end-failed");
        let status = assert_ends(&mut child, DIES);
        assert!(status.success(), "{status}");
    }

    #[test]
    fn a_signal_after_a_quits_end_ends_subcheck_at_once() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("half.mkv");
        let mut child = signalled(&path, "after-end", Signal::TERM);
        let status = assert_ends(&mut child, DIES);
        assert_eq!(status.signal(), Some(libc::SIGTERM), "{status}");
    }

    #[test]
    fn a_signal_during_a_quits_end_waits_for_it_then_ends_subcheck() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("half.mkv");
        let mut child = signalled(&path, "during-end", Signal::TERM);
        let status = assert_ends(&mut child, DIES);
        assert_eq!(status.signal(), Some(libc::SIGTERM), "{status}");
        assert!(!path.exists(), "the quit's cleanup ran");
    }

    #[test]
    fn a_signal_waits_for_a_file_being_made_and_removes_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("half.mkv");
        assert_ends(&mut signalled(&path, "create", Signal::TERM), DIES);
        assert!(!path.exists());
    }

    #[test]
    fn a_signal_waits_for_a_file_being_forgotten_and_leaves_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("kept.mkv");
        std::fs::write(&path, "the original").unwrap();
        assert_ends(&mut signalled(&path, "forget", Signal::TERM), DIES);
        assert!(path.exists());
    }

    #[test]
    fn a_signal_puts_a_registered_change_back_though_no_group_was_started() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("half.mkv");
        let mut child = signalled(&path, "restore", Signal::TERM);
        let status = assert_ends(&mut child, DIES);
        assert_eq!(status.signal(), Some(libc::SIGTERM), "{status}");
        assert_eq!(
            std::fs::read_to_string(path.with_extension("restored")).ok(),
            Some("after the change".into())
        );
    }

    #[test]
    fn a_change_whose_guard_was_dropped_is_not_put_back() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("half.mkv");
        let mut child = signalled(&path, "restore-dropped", Signal::TERM);
        let status = assert_ends(&mut child, DIES);
        assert_eq!(status.signal(), Some(libc::SIGTERM), "{status}");
        assert!(!path.with_extension("restored").exists());
    }

    #[test]
    fn a_signal_waits_for_a_change_being_made_and_puts_it_back() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("half.mkv");
        let mut child = signalled(&path, "restore-changing", Signal::TERM);
        let status = assert_ends(&mut child, DIES);
        assert_eq!(status.signal(), Some(libc::SIGTERM), "{status}");
        assert_eq!(
            std::fs::read_to_string(path.with_extension("restored")).ok(),
            Some("after the change".into())
        );
    }

    #[test]
    fn a_signal_waits_for_a_change_being_put_back_and_does_not_do_so_again() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("half.mkv");
        let mut child = signalled(&path, "restore-forgetting", Signal::TERM);
        let status = assert_ends(&mut child, DIES);
        assert_eq!(status.signal(), Some(libc::SIGTERM), "{status}");
        assert!(!path.with_extension("restored").exists());
    }

    #[test]
    fn a_change_that_cannot_be_put_back_keeps_the_signal_from_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("half.mkv");
        std::fs::write(&path, "half a remux").unwrap();
        let mut child = start(&path, "restore-stuck");
        let group_ended = pipe_ends(&mut child);
        kill_process(Pid::from_child(&child), Signal::TERM).unwrap();
        assert!(ends_within(&group_ended, DIES), "the group was killed");
        // Well before the restore's 10 s are up: it has PATIENCE once the cleanup is done.
        let status = assert_ends(&mut child, DIES);
        assert_eq!(status.signal(), Some(libc::SIGTERM), "{status}");
        assert!(!path.exists(), "the file was removed");
    }

    #[test]
    fn a_change_is_put_back_while_the_cleanup_waits_for_the_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("kept.mkv");
        std::fs::write(&path, "the original").unwrap();
        let mut child = signalled(&path, "restore-held", Signal::TERM);
        let restored = path.with_extension("restored");
        let deadline = Instant::now() + DIES;
        while !restored.exists() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        let waiting = !died_within(&mut child, Duration::ZERO);
        let put_back = restored.exists();
        ended_within(child, Duration::ZERO);
        assert!(waiting, "the signal waits for the files");
        assert!(put_back, "the change was put back meanwhile");
    }

    #[test]
    fn a_change_that_cannot_be_made_registers_nothing() {
        let made = restoring(
            || Err(io::Error::from(io::ErrorKind::PermissionDenied)),
            || unreachable!("nothing to put back"),
        );
        assert_eq!(
            made.err().map(|e| e.kind()),
            Some(io::ErrorKind::PermissionDenied)
        );
        assert_eq!(lock(&RESTORES).entries.len(), 0);
    }

    #[test]
    fn without_the_signal_thread_a_signal_ends_subcheck_as_before() {
        if rustix::process::getuid().is_root() {
            eprintln!("skipped: root is not held to RLIMIT_NPROC");
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("half.mkv");
        std::fs::write(&path, "half a remux").unwrap();
        assert_ends(&mut signalled(&path, "no-thread", Signal::TERM), DIES);
    }

    #[test]
    fn a_hang_up_ignored_from_the_start_stays_ignored() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("half.mkv");
        std::fs::write(&path, "half a remux").unwrap();
        assert!(
            !ended_within(
                signalled(&path, "nohup", Signal::HUP),
                Duration::from_secs(1)
            ),
            "nohup: SIGHUP must not end it"
        );
        assert!(path.exists());
    }

    /// Run by `a_signal_while_a_group_starts_ends_that_group_too`, as the child it signals: starts
    /// `sleep 20` from another thread, the start held open for 300 ms after it writes `ready` to
    /// stderr, which the sleep goes on holding.
    #[test]
    #[ignore = "the child of the signal tests"]
    fn child_that_starts_a_group_slowly() {
        if std::env::var_os("SUBCHECK_TEST_START").is_none() {
            return;
        }
        let mut cmd = Command::new("sleep");
        cmd.arg("20");
        // SAFETY: write and nanosleep are async-signal-safe.
        unsafe {
            cmd.pre_exec(|| {
                libc::write(2, b"ready".as_ptr().cast(), 5);
                let held = libc::timespec {
                    tv_sec: 0,
                    tv_nsec: 300_000_000,
                };
                libc::nanosleep(&raw const held, std::ptr::null_mut());
                Ok(())
            });
        }
        std::thread::spawn(move || {
            let _started = spawn(&mut cmd);
            std::thread::sleep(Duration::from_secs(10));
        });
        std::thread::sleep(Duration::from_secs(10));
    }

    #[test]
    fn a_signal_while_a_group_starts_ends_that_group_too() {
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", STARTER, "--ignored", "--nocapture"])
            .env("SUBCHECK_TEST_START", "1")
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let rx = pipe_ends(&mut child);
        let mut said = Vec::new();
        while !said.windows(5).any(|w| w == b"ready") {
            match rx.recv_timeout(Duration::from_secs(5)) {
                Ok(Some(bytes)) => said.extend(bytes),
                end => panic!("never ready ({end:?}): {}", String::from_utf8_lossy(&said)),
            }
        }
        kill_process(Pid::from_child(&child), Signal::TERM).unwrap();
        let ended = ends_within(&rx, DIES);
        if child.try_wait().unwrap().is_none() {
            child.kill().unwrap();
        }
        assert_eq!(child.wait().unwrap().signal(), Some(libc::SIGTERM));
        assert!(ended, "the group it was starting outlived it");
    }

    #[test]
    fn a_dropped_registration_is_forgotten() {
        let (mut child, running) = spawn(&mut Command::new("true")).unwrap();
        let pgid = Pid::from_child(&child);
        assert!(lock(&GROUPS).entries.iter().any(|&(_, g)| g == pgid));
        drop(running);
        assert!(!lock(&GROUPS).entries.iter().any(|&(_, g)| g == pgid));
        child.wait().unwrap();

        let path = Path::new("/nonexistent/x");
        let removing = remove_on_signal(path);
        let registered = || {
            let files = lock(&FILES);
            let mut entries = files.entries.iter();
            entries.any(|(_, remove)| matches!(remove, Remove::File(p) if p == path))
        };
        assert!(registered());
        drop(removing);
        assert!(!registered());
    }

    #[test]
    fn cancel_scope_kills_in_flight_child_without_ending_global_groups() {
        let dir = tempfile::tempdir().unwrap();
        let scoped_ready = dir.path().join("scoped.ready");
        let other_ready = dir.path().join("other.ready");
        let scope = std::sync::Arc::new(CancelScope::new());

        let scope_bg = std::sync::Arc::clone(&scope);
        let scoped_ready_bg = scoped_ready.clone();
        let (tx1, rx1) = mpsc::channel();
        let t1 = std::thread::spawn(move || {
            let mut cmd = Command::new("sh");
            cmd.args(["-c", "printf ok > \"$1\"; exec sleep 30", "sh"])
                .arg(&scoped_ready_bg);
            let res = output_in(&mut cmd, &scope_bg);
            let _ = tx1.send((res, Instant::now()));
        });

        let other_ready_bg = other_ready.clone();
        let (tx2, rx2) = mpsc::channel();
        let t2 = std::thread::spawn(move || {
            let mut cmd = Command::new("sh");
            cmd.args([
                "-c",
                "printf ok > \"$1\"; sleep 0.15; printf independent",
                "sh",
            ])
            .arg(&other_ready_bg);
            let _ = tx2.send(output(&mut cmd));
        });

        let deadline = Instant::now() + Duration::from_secs(5);
        while (!scoped_ready.exists() || !other_ready.exists()) && Instant::now() < deadline {
            assert!(
                rx1.try_recv().is_err(),
                "scoped output_in returned before child signalled ready"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(scoped_ready.exists(), "scoped child never started");
        assert!(other_ready.exists(), "independent child never started");

        let cancel_at = Instant::now();
        scope.cancel();
        assert!(scope.is_cancelled());
        assert!(scope.flag().load(Ordering::Acquire));

        let (res1, finished_at) = rx1
            .recv_timeout(Duration::from_millis(500))
            .expect("output_in should finish within 500 ms of cancel");
        assert!(
            matches!(res1, Ok(None)),
            "expected Ok(None) after cancel, got {res1:?}"
        );
        assert!(
            finished_at.saturating_duration_since(cancel_at) <= Duration::from_millis(500),
            "elapsed: {:?}",
            finished_at.saturating_duration_since(cancel_at)
        );
        assert!(!ended(), "CancelScope must not set global group::ended()");

        let res2 = rx2
            .recv_timeout(Duration::from_secs(5))
            .expect("independent group::output should finish")
            .unwrap();
        assert!(res2.status.success(), "{res2:?}");
        assert_eq!(res2.stdout, b"independent");

        t1.join().unwrap();
        t2.join().unwrap();
    }

    #[test]
    fn cancel_scope_pre_cancelled_skips_spawn() {
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("ran");
        let scope = CancelScope::new();
        scope.cancel();
        assert!(scope.is_cancelled());

        let mut cmd = Command::new("sh");
        cmd.args(["-c", "touch \"$1\"; exit 1", "sh"]).arg(&marker);
        let res = output_in(&mut cmd, &scope);
        assert!(matches!(res, Ok(None)), "{res:?}");
        assert!(
            !marker.exists(),
            "pre-cancelled scope must not spawn command"
        );
    }

    #[test]
    fn cancel_scope_kills_in_group_descendant_holding_stdout_after_leader_exits() {
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("descendant.started");
        let scope = std::sync::Arc::new(CancelScope::new());
        let scope_bg = std::sync::Arc::clone(&scope);
        let marker_bg = marker.clone();
        let (tx, rx) = mpsc::channel();
        let t = std::thread::spawn(move || {
            let mut cmd = Command::new("sh");
            cmd.args(["-c", "sleep 30 & printf ok > \"$1\"", "sh"])
                .arg(&marker_bg);
            let _ = tx.send(output_in(&mut cmd, &scope_bg));
        });

        let deadline = Instant::now() + Duration::from_secs(5);
        while !marker.exists() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(marker.exists(), "leader never started");
        // Give the leader time to exit so pipe drain is what holds output_in open.
        std::thread::sleep(Duration::from_millis(50));
        assert!(
            rx.try_recv().is_err(),
            "output_in returned while in-group descendant still held stdout"
        );

        let cancel_at = Instant::now();
        scope.cancel();
        let res = rx
            .recv_timeout(Duration::from_millis(500))
            .expect("cancel should kill in-group descendant holding stdout");
        assert!(matches!(res, Ok(None)), "{res:?}");
        assert!(
            cancel_at.elapsed() <= Duration::from_millis(500),
            "elapsed: {:?}",
            cancel_at.elapsed()
        );
        t.join().unwrap();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn cancel_scope_does_not_wait_for_a_process_out_of_its_group_holding_stdout() {
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("detached.pid");
        let scope = std::sync::Arc::new(CancelScope::new());
        let scope_bg = std::sync::Arc::clone(&scope);
        let marker_bg = marker.clone();
        let (tx, rx) = mpsc::channel();
        let t = std::thread::spawn(move || {
            let mut cmd = Command::new("sh");
            cmd.args([
                "-c",
                "setsid sh -c 'printf \"%d\" \"$$\" > \"$1.tmp\" && mv \"$1.tmp\" \"$1\"; exec sleep 6' sh \"$1\" & exec sleep 30",
                "sh",
            ])
            .arg(&marker_bg);
            let _ = tx.send(output_in(&mut cmd, &scope_bg));
        });

        let deadline = Instant::now() + Duration::from_secs(5);
        while !marker.exists() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(marker.exists(), "detached child never wrote its pid");
        let detached_raw: i32 = std::fs::read_to_string(&marker)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        let detached_pid = Pid::from_raw(detached_raw).unwrap();

        let cancel_at = Instant::now();
        scope.cancel();
        let res = rx
            .recv_timeout(Duration::from_millis(500))
            .expect("output_in should return promptly despite detached stdout holder");
        assert!(matches!(res, Ok(None)), "{res:?}");
        assert!(
            cancel_at.elapsed() <= Duration::from_millis(500),
            "elapsed: {:?}",
            cancel_at.elapsed()
        );
        // Proves the detached child was still alive holding stdout when output_in returned, and
        // cleans it up immediately so it does not linger for 6 seconds.
        assert!(
            kill_process(detached_pid, Signal::KILL).is_ok(),
            "detached holder was not alive after cancel"
        );
        t.join().unwrap();
    }
}
