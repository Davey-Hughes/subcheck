//! Review's jobs: the scan, the recheck and apply, each on a thread of its own, sending what
//! happens to the channel `update`'s inputs come in on (the terminal's loop's, or a session's), as
//! an `Input` or a message of that loop's own that one becomes. The runner starts them for
//! `update`'s tasks, and a UI that opens on a scan starts that one itself. Each runs to its end or
//! the process's: quitting with a job running ends its LLM calls or mkvmerge through `group::end`,
//! and its threads with the process.

use std::any::Any;
use std::ffi::OsStr;
use std::io;
use std::panic::{self, AssertUnwindSafe};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;

use super::update::Input;
use crate::apply::{self, ApplyEnd, Mode};
use crate::scan::{self, ExecuteEnd, Options, Plan};
use crate::store::{Run, Store};

/// How a review job (scan, recheck, or apply) ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JobEnd<T> {
    Done(T),
    Cancelled(T),
    Failed(String),
}

/// Run `plan` on a thread of its own, saving through `store`, a connection of its own: each step
/// sent as `Input::Scan`, then how it ended as `Input::ScanEnded`. What `scan` would log goes
/// nowhere: the review has each file's lines from the scan's events. A panic is `Input::Fatal`.
pub fn scan<T: From<Input> + Send + 'static>(
    plan: Plan,
    opts: Options,
    store: Store,
    tx: Sender<T>,
) -> io::Result<()> {
    check(
        plan,
        opts,
        store,
        tx,
        false,
        Arc::new(AtomicBool::new(false)),
    )
}

/// Run `plan` as [`scan()`] does, on a thread named `recheck`, readying `opts.backend` there first
/// ([`Backend::ready`](crate::llm::Backend::ready)): a server's key fetched and the server asked
/// what it serves; then sizing it ([`Backend::sized`](crate::llm::Backend::sized)), which has
/// Ollama load a model it has not. What those wait on (the key command, the check, the load) is
/// sent as `Input::Scan(scan::Event::Waiting(..))` as each starts and ends, so the status line
/// names it while nothing is counted yet. An error of either ends the job as
/// `Input::ScanEnded(JobEnd::Failed(..))` with nothing checked, its wait ended first. A warning of
/// the server's context ([`Options::size_warning`]) is sent as `Input::Warned` before the scan's
/// first step: a recheck sizes its chunks by the entry and the server as they are now, never by a
/// `--chunk-lines` the run's own scan had, so that scan may not have said it. Readying's own
/// warnings are dropped, as the scan that made the run said them; one it did not say (its entry
/// has changed since) goes unseen.
pub fn recheck<T: From<Input> + Send + 'static>(
    plan: Plan,
    opts: Options,
    store: Store,
    tx: Sender<T>,
) -> io::Result<()> {
    recheck_until(plan, opts, store, tx, Arc::new(AtomicBool::new(false)))
}

/// Run `plan` as [`recheck()`] does, stopping cooperatively between setup steps, files, or chunks
/// when `cancel` becomes `true`.
pub fn recheck_until<T: From<Input> + Send + 'static>(
    plan: Plan,
    opts: Options,
    store: Store,
    tx: Sender<T>,
    cancel: Arc<AtomicBool>,
) -> io::Result<()> {
    check(plan, opts, store, tx, true, cancel)
}

/// [`scan()`], or with `ready_first` [`recheck()`].
fn check<T: From<Input> + Send + 'static>(
    plan: Plan,
    mut opts: Options,
    mut store: Store,
    tx: Sender<T>,
    ready_first: bool,
    cancel: Arc<AtomicBool>,
) -> io::Result<()> {
    std::thread::Builder::new()
        .name(if ready_first { "recheck" } else { "scan" }.into())
        .spawn(move || {
            let report = |event: scan::Event| {
                let _ = tx.send(Input::Scan(event).into());
            };
            let ran = panic::catch_unwind(AssertUnwindSafe(|| -> JobEnd<scan::Summary> {
                if ready_first && !cancel.load(Ordering::Acquire) {
                    let waits = |wait| report(scan::Event::Waiting(wait));
                    let ready = match opts.backend.ready(&waits) {
                        Ok((backend, _)) => backend,
                        Err(e) => return JobEnd::Failed(e),
                    };
                    if cancel.load(Ordering::Acquire) {
                        opts.backend = ready;
                    } else {
                        let sized = match ready.sized(&waits) {
                            Ok(backend) => backend,
                            Err(e) => return JobEnd::Failed(e),
                        };
                        opts.backend = sized;
                        if !cancel.load(Ordering::Acquire)
                            && let Some(w) = opts.size_warning()
                        {
                            let _ = tx.send(Input::Warned(format!("warning: {w}")).into());
                        }
                    }
                }
                match scan::execute_until(
                    plan,
                    &opts,
                    &mut store,
                    &mut io::sink(),
                    &report,
                    &cancel,
                ) {
                    Ok(ExecuteEnd::Done(s)) => JobEnd::Done(s),
                    Ok(ExecuteEnd::Cancelled(s)) => JobEnd::Cancelled(s),
                    Err(e) => JobEnd::Failed(format!("{e:#}")),
                }
            }));
            let last = match ran {
                Ok(ended) => Input::ScanEnded(ended),
                Err(panic) => {
                    Input::Fatal(format!("the scan panicked: {}", panic_text(panic.as_ref())))
                }
            };
            let _ = tx.send(last.into());
        })?;
    Ok(())
}

/// Apply `run`'s accepted fixes on a thread of their own (with `dry_run`, say what would change
/// and write nothing), as a bare `subcheck apply` does: the original kept as `.orig`, the quick
/// check. Saving through `store`, a connection of its own; the fixed tracks written under `state`
/// before the remux. Each step is sent as `Input::Apply`, then how it ended as
/// `Input::ApplyEnded`. What `apply` prints goes nowhere: the review has each file's block from
/// the apply's events. A panic is `Input::Fatal`.
pub fn apply<T: From<Input> + Send + 'static>(
    run: Run,
    dry_run: bool,
    karaoke: bool,
    store: Store,
    state: PathBuf,
    tx: Sender<T>,
) -> io::Result<()> {
    apply_until(
        run,
        dry_run,
        karaoke,
        store,
        state,
        tx,
        Arc::new(AtomicBool::new(false)),
    )
}

/// Run apply as [`apply()`] does, stopping cooperatively between episodes when `cancel` becomes
/// `true`.
pub fn apply_until<T: From<Input> + Send + 'static>(
    run: Run,
    dry_run: bool,
    karaoke: bool,
    mut store: Store,
    state: PathBuf,
    tx: Sender<T>,
    cancel: Arc<AtomicBool>,
) -> io::Result<()> {
    std::thread::Builder::new()
        .name("apply".into())
        .spawn(move || {
            let report = |event: apply::Event| {
                let _ = tx.send(Input::Apply(event).into());
            };
            let mode = if dry_run {
                Mode::DryRun
            } else {
                Mode::Apply {
                    backup: true,
                    full: false,
                }
            };
            let ran = panic::catch_unwind(AssertUnwindSafe(|| {
                apply::run_until(
                    &run,
                    &mut store,
                    &state,
                    &mode,
                    karaoke,
                    OsStr::new("mkvmerge"),
                    &mut io::sink(),
                    &report,
                    &cancel,
                )
            }));
            let last = match ran {
                Ok(Ok(ApplyEnd::Done(s))) => Input::ApplyEnded(JobEnd::Done(s)),
                Ok(Ok(ApplyEnd::Cancelled(s))) => Input::ApplyEnded(JobEnd::Cancelled(s)),
                Ok(Err(e)) => Input::ApplyEnded(JobEnd::Failed(format!("{e:#}"))),
                Err(panic) => {
                    Input::Fatal(format!("apply panicked: {}", panic_text(panic.as_ref())))
                }
            };
            let _ = tx.send(last.into());
        })?;
    Ok(())
}

/// What a panic said, for a thread that ends on one with `Input::Fatal`.
pub fn panic_text(panic: &(dyn Any + Send)) -> String {
    panic
        .downcast_ref::<&str>()
        .map(|s| (*s).to_string())
        .or_else(|| panic.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "no message".into())
}
