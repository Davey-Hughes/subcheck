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
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;

use super::progress::{self, PrepareStage};
use super::update::{Input, Job, ScanPrepared, ScanRequest};
use crate::apply::{self, ApplyEnd, Mode};
use crate::llm::{self, Backend};
use crate::scan::{self, ExecuteEnd, Options, Plan, PlanEnd, Planned};
use crate::settings::Settings;
use crate::store::{Run, Selector, Store};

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
                    if plan.needs_llm() {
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
                    if plan.needs_asr()
                        && !cancel.load(Ordering::Acquire)
                        && let Some(asr) = &opts.asr
                    {
                        if let Err(e) = crate::audio::decode::check(asr.ffmpeg.as_os_str()) {
                            return JobEnd::Failed(e);
                        }
                        if let Err(e) = asr.provider.ready() {
                            return JobEnd::Failed(e);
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

/// Resolve LLM settings, ready the backend, plan a fresh scan (`plan_until`), size it if needed,
/// switch into its folder view (`ScanPrepared`), and execute `execute_until` on a worker thread.
pub fn start_scan_until<T: From<Input> + Send + 'static>(
    request: ScanRequest,
    settings_path: Option<PathBuf>,
    mut store: Store,
    tx: Sender<T>,
    cancel: Arc<AtomicBool>,
) -> io::Result<()> {
    std::thread::Builder::new()
        .name("scan".into())
        .spawn(move || {
            let ran = panic::catch_unwind(AssertUnwindSafe(|| {
                run_start_scan(&request, settings_path.as_deref(), &mut store, &tx, &cancel);
            }));
            if let Err(panic) = ran {
                let _ = tx.send(
                    Input::Fatal(format!("the scan panicked: {}", panic_text(panic.as_ref())))
                        .into(),
                );
            }
        })?;
    Ok(())
}

fn resolve_scan_backend(
    llm: Option<&str>,
    settings_path: Option<&Path>,
) -> Result<Backend, String> {
    let explicit = llm.map(str::trim).filter(|s| !s.is_empty());
    // Built-in presets (`claude`, `gpt`, `ollama:<model>`) do not depend on `config.toml`, so they
    // still run when the user's config file has syntax or default-entry errors.
    if let Some(name) = explicit
        && let Ok(preset) = Backend::preset(name)
    {
        return Ok(preset);
    }
    let settings = match settings_path {
        Some(path) => Settings::read(path)?,
        None => Settings::load()?,
    };
    match explicit {
        Some(name) => Backend::named(name, &settings),
        None => match settings.default.as_deref() {
            Some(name) => Backend::named(name, &settings).map_err(|_| {
                format!(
                    "{}: default {name:?} names no LLM: use claude, gpt, ollama:<model>, \
                     or an entry in the file",
                    settings.path.display()
                )
            }),
            None => Backend::preset("claude"),
        },
    }
}

struct PreparedScan {
    plan: Plan,
    opts: Options,
    warnings: Vec<String>,
}

fn prepare_scan<T: From<Input> + Send + 'static>(
    request: &ScanRequest,
    settings_path: Option<&Path>,
    store: &mut Store,
    tx: &Sender<T>,
    cancel: &AtomicBool,
) -> Option<PreparedScan> {
    let send = |input: Input| {
        let _ = tx.send(input.into());
    };
    let backend = match resolve_scan_backend(request.llm.as_deref(), settings_path) {
        Ok(backend) => backend,
        Err(error) => {
            send(Input::ScanPrepared(ScanPrepared::Failed(error)));
            return None;
        }
    };
    let langs = scan::normalize_langs(&request.langs);
    if cancel.load(Ordering::Acquire) {
        send(Input::ScanPrepared(ScanPrepared::Cancelled));
        return None;
    }
    let mut opts = Options {
        chunk_lines: None,
        jobs: backend.jobs,
        backend,
        langs,
        force: request.force,
        verbose: false,
        into: None,
        asr: None,
    };
    let needs_llm = match scan::needs_llm_for_paths(&request.paths, &opts, store, cancel) {
        Ok(Some(needs)) => needs,
        Ok(None) => {
            send(Input::ScanPrepared(ScanPrepared::Cancelled));
            return None;
        }
        Err(error) => {
            if cancel.load(Ordering::Acquire) {
                send(Input::ScanPrepared(ScanPrepared::Cancelled));
            } else {
                send(Input::ScanPrepared(ScanPrepared::Failed(format!(
                    "{error:#}"
                ))));
            }
            return None;
        }
    };
    let mut warnings = Vec::new();
    if needs_llm {
        let waits = |wait: Option<llm::Wait>| {
            if let Some(wait) = wait {
                send(Input::ScanPreparing(PrepareStage::Waiting(wait)));
            }
        };
        let (backend, ready_warnings) = match opts.backend.ready(&waits) {
            Ok(res) => res,
            Err(error) => {
                if cancel.load(Ordering::Acquire) {
                    send(Input::ScanPrepared(ScanPrepared::Cancelled));
                } else {
                    send(Input::ScanPrepared(ScanPrepared::Failed(error)));
                }
                return None;
            }
        };
        opts.backend = backend;
        warnings.extend(ready_warnings.into_iter().map(|w| format!("warning: {w}")));
    }
    if cancel.load(Ordering::Acquire) {
        send(Input::ScanPrepared(ScanPrepared::Cancelled));
        return None;
    }
    send(Input::ScanPreparing(PrepareStage::ScanningFolders));
    let mut warn_buf = Vec::new();
    let planned = scan::plan_until(&request.paths, &opts, store, &mut warn_buf, cancel);
    warnings.extend(
        String::from_utf8_lossy(&warn_buf)
            .lines()
            .filter(|l| !l.is_empty())
            .map(ToString::to_string),
    );
    finish_planned(planned, opts, warnings, store, tx, cancel)
}

fn finish_planned<T: From<Input> + Send + 'static>(
    planned: anyhow::Result<PlanEnd>,
    opts: Options,
    warnings: Vec<String>,
    store: &mut Store,
    tx: &Sender<T>,
    cancel: &AtomicBool,
) -> Option<PreparedScan> {
    let send = |input: Input| {
        let _ = tx.send(input.into());
    };
    let planned = match planned {
        Ok(planned) => planned,
        Err(error) => {
            if cancel.load(Ordering::Acquire) {
                send(Input::ScanPrepared(ScanPrepared::Cancelled));
            } else {
                send(Input::ScanPrepared(ScanPrepared::Failed(format!(
                    "{error:#}"
                ))));
            }
            return None;
        }
    };
    let plan = match planned {
        PlanEnd::Cancelled => {
            send(Input::ScanPrepared(ScanPrepared::Cancelled));
            return None;
        }
        PlanEnd::Planned(Planned::Nothing(summary)) => {
            if cancel.load(Ordering::Acquire) {
                send(Input::ScanPrepared(ScanPrepared::Cancelled));
                return None;
            }
            let view = if summary.files > 0 {
                store.view(&Selector::Paths(summary.paths)).ok()
            } else {
                None
            };
            if cancel.load(Ordering::Acquire) {
                send(Input::ScanPrepared(ScanPrepared::Cancelled));
                return None;
            }
            send(Input::ScanPrepared(ScanPrepared::Nothing {
                files: summary.files,
                cached: summary.cached,
                view,
                warnings,
            }));
            return None;
        }
        PlanEnd::Planned(Planned::Scan(plan)) => plan,
    };
    Some(PreparedScan {
        plan,
        opts,
        warnings,
    })
}

fn size_scan<T: From<Input> + Send + 'static>(
    mut prepared: PreparedScan,
    store: &mut Store,
    tx: &Sender<T>,
    cancel: &AtomicBool,
) -> Option<PreparedScan> {
    let send = |input: Input| {
        let _ = tx.send(input.into());
    };
    let scan_id = prepared.plan.scan().id;
    if prepared.plan.needs_llm() {
        if cancel.load(Ordering::Acquire) {
            let _ = store.delete_empty_scan(scan_id);
            send(Input::ScanPrepared(ScanPrepared::Cancelled));
            return None;
        }
        let waits = |wait: Option<llm::Wait>| {
            if let Some(wait) = wait {
                send(Input::ScanPreparing(PrepareStage::Waiting(wait)));
            }
        };
        prepared.opts.backend = match prepared.opts.backend.sized(&waits) {
            Ok(backend) => backend,
            Err(error) => {
                let _ = store.delete_empty_scan(scan_id);
                if cancel.load(Ordering::Acquire) {
                    send(Input::ScanPrepared(ScanPrepared::Cancelled));
                } else {
                    send(Input::ScanPrepared(ScanPrepared::Failed(error)));
                }
                return None;
            }
        };
        if let Some(w) = prepared.opts.size_warning() {
            prepared.warnings.push(format!("warning: {w}"));
        }
    }
    if cancel.load(Ordering::Acquire) {
        let _ = store.delete_empty_scan(scan_id);
        send(Input::ScanPrepared(ScanPrepared::Cancelled));
        return None;
    }
    Some(prepared)
}

fn run_start_scan<T: From<Input> + Send + 'static>(
    request: &ScanRequest,
    settings_path: Option<&Path>,
    store: &mut Store,
    tx: &Sender<T>,
    cancel: &AtomicBool,
) {
    let Some(prepared) = prepare_scan(request, settings_path, store, tx, cancel)
        .and_then(|p| size_scan(p, store, tx, cancel))
    else {
        return;
    };
    let PreparedScan {
        plan,
        opts,
        warnings,
    } = prepared;
    let send = |input: Input| {
        let _ = tx.send(input.into());
    };
    let scan_id = plan.scan().id;
    let scan_name = plan.scan().name.clone();
    let opening_run = match store.opening_folders_view(plan.scan()) {
        Ok(run) => run,
        Err(error) => {
            let _ = store.delete_empty_scan(scan_id);
            send(Input::ScanPrepared(ScanPrepared::Failed(format!(
                "{error:#}"
            ))));
            return;
        }
    };
    let job = Job {
        run: scan_name.clone(),
        resume: progress::resume_command(&scan_name, &request.paths),
    };
    send(Input::ScanPrepared(ScanPrepared::Scan {
        run: opening_run,
        job,
        warnings,
    }));
    let report = |event: scan::Event| {
        send(Input::Scan(event));
    };
    let ended = match scan::execute_until(plan, &opts, store, &mut io::sink(), &report, cancel) {
        Ok(ExecuteEnd::Done(s)) => {
            if s.checked == 0 {
                let _ = store.delete_empty_scan(scan_id);
            }
            JobEnd::Done(s)
        }
        Ok(ExecuteEnd::Cancelled(s)) => {
            let _ = store.delete_empty_scan(scan_id);
            JobEnd::Cancelled(s)
        }
        Err(e) => {
            let _ = store.delete_empty_scan(scan_id);
            JobEnd::Failed(format!("{e:#}"))
        }
    };
    send(Input::ScanEnded(ended));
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

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use super::*;

    fn test_opts() -> Options {
        Options {
            chunk_lines: None,
            jobs: 1,
            backend: Backend::preset("claude").unwrap(),
            langs: vec!["eng".into()],
            force: false,
            verbose: false,
            into: None,
            asr: None,
        }
    }

    #[test]
    fn finish_planned_honors_cancel_on_err_and_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::open_at(&dir.path().join("subcheck.db")).unwrap();

        // Err while cancelled -> ScanPrepared::Cancelled (not Failed).
        let (tx, rx) = mpsc::channel::<Input>();
        let cancel = AtomicBool::new(true);
        assert!(
            finish_planned(
                Err(anyhow::anyhow!("boom")),
                test_opts(),
                vec![],
                &mut store,
                &tx,
                &cancel,
            )
            .is_none()
        );
        assert!(matches!(
            rx.recv().unwrap(),
            Input::ScanPrepared(ScanPrepared::Cancelled)
        ));

        // Err while not cancelled -> ScanPrepared::Failed.
        let (tx, rx) = mpsc::channel::<Input>();
        let cancel = AtomicBool::new(false);
        assert!(
            finish_planned(
                Err(anyhow::anyhow!("boom")),
                test_opts(),
                vec![],
                &mut store,
                &tx,
                &cancel,
            )
            .is_none()
        );
        assert!(matches!(
            rx.recv().unwrap(),
            Input::ScanPrepared(ScanPrepared::Failed(msg)) if msg == "boom"
        ));

        // Planned::Nothing while cancelled -> ScanPrepared::Cancelled (does not switch view).
        let (tx, rx) = mpsc::channel::<Input>();
        let cancel = AtomicBool::new(true);
        let summary = scan::Summary {
            files: 2,
            cached: 2,
            paths: vec![dir.path().to_path_buf()],
            ..scan::Summary::default()
        };
        assert!(
            finish_planned(
                Ok(PlanEnd::Planned(Planned::Nothing(summary))),
                test_opts(),
                vec![],
                &mut store,
                &tx,
                &cancel,
            )
            .is_none()
        );
        assert!(matches!(
            rx.recv().unwrap(),
            Input::ScanPrepared(ScanPrepared::Cancelled)
        ));

        // Planned::Nothing while not cancelled -> ScanPrepared::Nothing.
        let (tx, rx) = mpsc::channel::<Input>();
        let cancel = AtomicBool::new(false);
        let summary = scan::Summary {
            files: 2,
            cached: 1,
            paths: vec![dir.path().to_path_buf()],
            ..scan::Summary::default()
        };
        assert!(
            finish_planned(
                Ok(PlanEnd::Planned(Planned::Nothing(summary))),
                test_opts(),
                vec!["warning: note".into()],
                &mut store,
                &tx,
                &cancel,
            )
            .is_none()
        );
        assert!(matches!(
            rx.recv().unwrap(),
            Input::ScanPrepared(ScanPrepared::Nothing {
                files: 2,
                cached: 1,
                warnings,
                ..
            }) if warnings == ["warning: note"]
        ));
    }

    #[test]
    fn prepare_scan_defers_backend_ready_when_llm_already_fresh() {
        let dir = tempfile::tempdir().unwrap();
        let media = dir.path().join("E01.mkv");
        std::fs::write(&media, b"fake").unwrap();
        let (size, mtime) = scan::file_stamp(&media).unwrap();
        let path_str = media.to_string_lossy().into_owned();

        let closed = crate::test_support::closed_port_url();
        let settings_path = dir.path().join("config.toml");
        std::fs::write(
            &settings_path,
            format!("[llm.srv]\nurl = \"{closed}\"\nmodel = \"m\"\n"),
        )
        .unwrap();

        let mut store = Store::open_at(&dir.path().join("subcheck.db")).unwrap();
        let scan = store
            .begin_scan(
                &crate::store::RunHeader {
                    started: jiff::Timestamp::UNIX_EPOCH,
                    backend: "srv@m".into(),
                    command: vec![],
                    prompt_version: crate::llm::PROMPT_VERSION,
                    version: "0.1.0".into(),
                    langs: vec!["eng".into()],
                    asr_backend: None,
                },
                std::slice::from_ref(&media),
            )
            .unwrap();
        store
            .save(
                &crate::store::Attempt {
                    scan: scan.id,
                    path: &path_str,
                    size,
                    mtime,
                    tracks: &[],
                    truncated: None,
                    at: jiff::Timestamp::UNIX_EPOCH,
                },
                vec![
                    crate::store::Made {
                        with: crate::store::CheckedWith::new(
                            "srv@m",
                            &["eng".into()],
                            crate::llm::PROMPT_VERSION,
                        ),
                        lines: 1,
                        findings: vec![],
                    },
                    crate::store::Made {
                        with: crate::store::CheckedWith::timing(
                            &["eng".into()],
                            crate::timing::RULES_VERSION,
                        ),
                        lines: 0,
                        findings: vec![],
                    },
                ],
            )
            .unwrap();

        let (tx, rx) = mpsc::channel::<Input>();
        let cancel = Arc::new(AtomicBool::new(false));
        let req = ScanRequest {
            paths: vec![media],
            llm: Some("srv".into()),
            langs: vec!["eng".into()],
            force: false,
        };
        start_scan_until(req, Some(settings_path), store, tx, cancel).unwrap();
        let prepared = loop {
            match rx.recv().unwrap() {
                Input::ScanPreparing(_) => {}
                Input::ScanPrepared(p) => break p,
                other => panic!("unexpected input: {other:?}"),
            }
        };
        assert!(
            matches!(
                prepared,
                ScanPrepared::Nothing {
                    files: 1,
                    cached: 1,
                    ..
                }
            ),
            "{prepared:?}"
        );
    }
}
