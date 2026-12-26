//! Review's jobs: the scan, the recheck and apply, each on a thread of its own, sending what
//! happens to the channel `update`'s inputs come in on (the terminal's loop's, or a session's), as
//! an `Input` or a message of that loop's own that one becomes. The runner starts them for
//! `update`'s tasks, and a UI that opens on a scan starts that one itself. Each runs to its end or
//! the process's: quitting with a job running ends its LLM calls or mkvmerge through `group::end`,
//! and its threads with the process. A session that ends also sets the cancel flag of the job its
//! runner started, so that one with no process to end stops between files or chunks.

use std::any::Any;
use std::ffi::OsStr;
use std::io;
use std::panic::{self, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::task::Poll;
use std::time::Duration;

use super::progress::{self, PrepareStage};
use super::update::{ApplyPrepared, ApplyTarget, Input, Job, ScanPrepared, ScanRequest};
use crate::apply::{self, ApplyEnd, Mode};
use crate::disk;
use crate::llm::wire::{Blocking, NoAnswer, Request, Response, Wire, now};
use crate::llm::{self, Backend};
use crate::scan::{self, ExecuteEnd, Options, Plan, PlanEnd, Planned};
use crate::settings::Settings;
use crate::store::{self, Run, Selector, State, Store};

/// How a review job (scan, recheck, or apply) ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JobEnd<T> {
    Done(T),
    Cancelled(T),
    Failed(String),
}

/// A browser page that review runs in ([`super::session::Turns`]), where a scan has no threads: it
/// is a future the page polls, whose requests are the page's own.
pub trait Page {
    /// Polls `job` until it is done: when it asks to be, and whenever review has taken an input or
    /// been let go of, either of which may have cancelled it. What it sent review waits in
    /// review's queue ([`super::session::Turns::take`]).
    fn run(&self, job: Later<()>);

    /// Sends `request`; letting go of the answer gives the request up.
    fn send(&self, request: Request) -> Later<Result<Response, NoAnswer>>;

    /// Is done once the page has done what else it had to.
    fn rest(&self) -> Later<()>;

    /// Is done once `wait` is over: before a busy server is asked again.
    fn pause(&self, wait: Duration) -> Later<()>;

    /// The person's settings as the page has them, in place of a settings file.
    fn settings(&self) -> Settings;
}

/// What a [`Page`] answers once it can.
pub type Later<T> = Pin<Box<dyn Future<Output = T>>>;

/// What a scan's job runs by: threads that wait for each answer, or a page's own requests.
trait Host: Wire {
    fn execute(
        &self,
        plan: Plan,
        opts: &Options,
        store: &mut Store,
        report: &(dyn Fn(scan::Event) + Sync),
        cancel: &AtomicBool,
    ) -> impl Future<Output = anyhow::Result<ExecuteEnd>>;
}

struct Threads;

impl Wire for Threads {
    fn send(
        &self,
        request: Request,
        cancel: Option<&AtomicBool>,
    ) -> impl Future<Output = Result<Response, NoAnswer>> {
        Blocking.send(request, cancel)
    }

    fn pause(&self, wait: Duration, over: &dyn Fn() -> bool) -> impl Future<Output = ()> {
        Blocking.pause(wait, over)
    }
}

impl Host for Threads {
    fn execute(
        &self,
        plan: Plan,
        opts: &Options,
        store: &mut Store,
        report: &(dyn Fn(scan::Event) + Sync),
        cancel: &AtomicBool,
    ) -> impl Future<Output = anyhow::Result<ExecuteEnd>> {
        let ended = scan::execute_until(plan, opts, store, &mut io::sink(), report, cancel);
        std::future::ready(ended)
    }
}

struct OnPage(Rc<dyn Page>);

impl Wire for OnPage {
    async fn send(
        &self,
        request: Request,
        cancel: Option<&AtomicBool>,
    ) -> Result<Response, NoAnswer> {
        // It may have cost what it would have: the service can have taken it.
        let cancelled = NoAnswer {
            why: format!("{}: cancelled", request.shown()),
            untracked: false,
            fault: None,
        };
        let sent = self.0.send(request);
        match cancel {
            Some(cancel) => unless(cancel, sent).await.unwrap_or(Err(cancelled)),
            None => sent.await,
        }
    }

    async fn pause(&self, wait: Duration, over: &dyn Fn() -> bool) {
        let mut paused = self.0.pause(wait);
        std::future::poll_fn(|cx| {
            if over() {
                return Poll::Ready(());
            }
            paused.as_mut().poll(cx)
        })
        .await;
    }
}

impl Host for OnPage {
    async fn execute(
        &self,
        plan: Plan,
        opts: &Options,
        store: &mut Store,
        report: &(dyn Fn(scan::Event) + Sync),
        cancel: &AtomicBool,
    ) -> anyhow::Result<ExecuteEnd> {
        scan::execute_over(plan, opts, store, report, cancel, self, async || {
            self.0.rest().await;
        })
        .await
    }
}

/// `work`, unless `cancel` comes first, which is looked at each time this is polled.
async fn unless<T>(cancel: &AtomicBool, work: impl Future<Output = T>) -> Option<T> {
    let mut work = std::pin::pin!(work);
    std::future::poll_fn(|cx| {
        if cancel.load(Ordering::Acquire) {
            return Poll::Ready(None);
        }
        work.as_mut().poll(cx).map(Some)
    })
    .await
}

/// `job` on a thread of its own named `name`; in a browser, which has none for it, here and now.
fn start(name: &str, job: impl FnOnce() + Send + 'static) -> io::Result<()> {
    if cfg!(target_family = "wasm") {
        job();
        return Ok(());
    }
    std::thread::Builder::new().name(name.into()).spawn(job)?;
    Ok(())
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

/// [`recheck()`] in `page`, which runs it.
pub fn recheck_on<T: From<Input> + Send + 'static>(
    page: &Rc<dyn Page>,
    plan: Plan,
    opts: Options,
    mut store: Store,
    tx: Sender<T>,
    cancel: Arc<AtomicBool>,
) {
    let host = OnPage(Rc::clone(page));
    page.run(Box::pin(async move {
        let ended = run_check(&host, plan, opts, &mut store, &tx, true, &cancel).await;
        let _ = tx.send(Input::ScanEnded(ended).into());
    }));
}

/// [`scan()`], or with `ready_first` [`recheck()`].
fn check<T: From<Input> + Send + 'static>(
    plan: Plan,
    opts: Options,
    mut store: Store,
    tx: Sender<T>,
    ready_first: bool,
    cancel: Arc<AtomicBool>,
) -> io::Result<()> {
    start(if ready_first { "recheck" } else { "scan" }, move || {
        let ran = panic::catch_unwind(AssertUnwindSafe(|| {
            now(run_check(
                &Threads,
                plan,
                opts,
                &mut store,
                &tx,
                ready_first,
                &cancel,
            ))
        }));
        let last = match ran {
            Ok(ended) => Input::ScanEnded(ended),
            Err(panic) => {
                Input::Fatal(format!("the scan panicked: {}", panic_text(panic.as_ref())))
            }
        };
        let _ = tx.send(last.into());
    })
}

/// What [`check`] runs, by `host`.
async fn run_check<T: From<Input> + Send + 'static>(
    host: &impl Host,
    plan: Plan,
    mut opts: Options,
    store: &mut Store,
    tx: &Sender<T>,
    ready_first: bool,
    cancel: &AtomicBool,
) -> JobEnd<scan::Summary> {
    let report = |event: scan::Event| {
        let _ = tx.send(Input::Scan(event).into());
    };
    if ready_first && plan.needs_llm() {
        let waits = |wait| report(scan::Event::Waiting(wait));
        // Cancelled on the way, the backend is as it was: nothing is asked of it again. Looked at
        // between the two, since sizing one can load a model.
        let ready = opts.backend.clone().ready_over(host, &waits);
        match unless(cancel, ready).await {
            Some(Ok((backend, _))) => opts.backend = backend,
            Some(Err(e)) => return JobEnd::Failed(e),
            None => {}
        }
        let sized = opts.backend.clone().sized_over(host, &waits);
        match unless(cancel, sized).await {
            Some(Ok(backend)) => opts.backend = backend,
            Some(Err(e)) => return JobEnd::Failed(e),
            None => {}
        }
        if !cancel.load(Ordering::Acquire)
            && let Some(w) = opts.size_warning()
        {
            let _ = tx.send(Input::Warned(format!("warning: {w}")).into());
        }
    }
    if ready_first
        && plan.needs_asr()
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
    match host.execute(plan, &opts, store, &report, cancel).await {
        Ok(ExecuteEnd::Done(s)) => JobEnd::Done(s),
        Ok(ExecuteEnd::Cancelled(s)) => JobEnd::Cancelled(s),
        Ok(ExecuteEnd::Stopped(s, why)) => JobEnd::Failed(why_stopped(&s, why)),
        Err(e) => JobEnd::Failed(format!("{e:#}")),
    }
}

/// What the screens say of a scan the LLM stopped: `why`, and of the calls whose cost the store
/// lacks, since a job that failed ends with no summary to say it.
fn why_stopped(summary: &scan::Summary, why: String) -> String {
    match scan::unrecorded_warning(summary) {
        Some(warning) => format!("{why}; {warning}"),
        None => why,
    }
}

/// Resolve LLM settings, ready the backend, plan a fresh scan (`plan_found_until`), size it if needed,
/// switch into its folder view (`ScanPrepared`), and execute `execute_until` on a worker thread.
pub fn start_scan_until<T: From<Input> + Send + 'static>(
    request: ScanRequest,
    settings_path: Option<PathBuf>,
    mut store: Store,
    tx: Sender<T>,
    cancel: Arc<AtomicBool>,
) -> io::Result<()> {
    start("scan", move || {
        let read = || read_settings(settings_path.as_deref());
        let ran = panic::catch_unwind(AssertUnwindSafe(|| {
            now(run_start_scan(
                &Threads, &request, &read, &mut store, &tx, &cancel,
            ));
        }));
        if let Err(panic) = ran {
            let _ = tx.send(
                Input::Fatal(format!("the scan panicked: {}", panic_text(panic.as_ref()))).into(),
            );
        }
    })
}

/// [`start_scan_until`] in `page`, which runs it, with the page's settings.
pub fn start_scan_on<T: From<Input> + Send + 'static>(
    page: &Rc<dyn Page>,
    request: ScanRequest,
    mut store: Store,
    tx: Sender<T>,
    cancel: Arc<AtomicBool>,
) {
    let host = OnPage(Rc::clone(page));
    page.run(Box::pin(async move {
        let read = || Ok(host.0.settings());
        run_start_scan(&host, &request, &read, &mut store, &tx, &cancel).await;
    }));
}

/// The settings a scan goes by, read when it needs them.
type ReadSettings<'a> = &'a dyn Fn() -> Result<Settings, String>;

fn read_settings(settings_path: Option<&Path>) -> Result<Settings, String> {
    match settings_path {
        Some(path) => Settings::read(path),
        None => Settings::load(),
    }
}

fn resolve_llm_with_settings(llm: Option<&str>, settings: &Settings) -> Result<Backend, String> {
    let explicit = llm.map(str::trim).filter(|s| !s.is_empty());
    match explicit {
        Some(name) => Backend::named(name, settings),
        None => match settings.default.as_deref() {
            Some(name) => Backend::named(name, settings).map_err(|_| {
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

fn resolve_scan_backend(
    llm: Option<&str>,
    read_settings: ReadSettings<'_>,
) -> Result<Backend, String> {
    let explicit = llm.map(str::trim).filter(|s| !s.is_empty());
    // Built-in presets (`claude`, `gpt`, `ollama:<model>`) do not depend on `config.toml`, so they
    // still run when the user's config file has syntax or default-entry errors.
    if let Some(name) = explicit
        && let Ok(preset) = Backend::preset(name)
    {
        return Ok(preset);
    }
    let settings = read_settings()?;
    resolve_llm_with_settings(explicit, &settings)
}

fn resolve_scan_backends(
    request: &ScanRequest,
    read_settings: ReadSettings<'_>,
) -> Result<(Backend, Option<scan::AsrOptions>), String> {
    if !request.asr_only && !request.asr_enabled {
        return Ok((
            resolve_scan_backend(request.llm.as_deref(), read_settings)?,
            None,
        ));
    }
    let settings = read_settings()?;
    let asr_settings = settings.asr.as_ref().ok_or_else(|| {
        format!(
            "{}: ASR requested, but [asr] is not configured",
            settings.path.display()
        )
    })?;
    let (backend, mode) = if request.asr_only {
        (Backend::asr_only(), crate::asr::AsrMode::AsrOnly)
    } else {
        (
            resolve_llm_with_settings(request.llm.as_deref(), &settings)?,
            crate::asr::AsrMode::WithLlm,
        )
    };
    let asr = scan::AsrOptions::from_settings(asr_settings, mode, None)?;
    Ok((backend, Some(asr)))
}

struct PreparedScan {
    plan: Plan,
    opts: Options,
    warnings: Vec<String>,
}

async fn preflight_scan_backends<T: From<Input> + Send + 'static>(
    host: &impl Host,
    paths: &[PathBuf],
    mut opts: Options,
    store: &Store,
    tx: &Sender<T>,
    cancel: &AtomicBool,
) -> Option<(Options, Vec<String>, scan::Found)> {
    let send = |input: Input| {
        let _ = tx.send(input.into());
    };
    let send_err = |error: String| {
        if cancel.load(Ordering::Acquire) {
            send(Input::ScanPrepared(ScanPrepared::Cancelled));
        } else {
            send(Input::ScanPrepared(ScanPrepared::Failed(error)));
        }
    };
    // Found once, for both checks here and for the plan: a share is walked once.
    let found = match scan::find_until(paths, cancel) {
        Ok(Some(found)) => found,
        Ok(None) => {
            send(Input::ScanPrepared(ScanPrepared::Cancelled));
            return None;
        }
        Err(error) => {
            send_err(error.to_string());
            return None;
        }
    };
    let needs_llm = match found.needs_llm(&opts, store, cancel) {
        Ok(Some(needs)) => needs,
        Ok(None) => {
            send(Input::ScanPrepared(ScanPrepared::Cancelled));
            return None;
        }
        Err(error) => {
            send_err(format!("{error:#}"));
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
        let ready = opts.backend.clone().ready_over(host, &waits);
        let (backend, ready_warnings) = match unless(cancel, ready).await {
            Some(Ok(res)) => res,
            Some(Err(error)) => {
                send_err(error);
                return None;
            }
            None => {
                send(Input::ScanPrepared(ScanPrepared::Cancelled));
                return None;
            }
        };
        opts.backend = backend;
        warnings.extend(ready_warnings.into_iter().map(|w| format!("warning: {w}")));
    }
    if opts.asr.is_some() {
        let needs_asr = match found.needs_asr(&opts, store, cancel) {
            Ok(Some(needs)) => needs,
            Ok(None) => {
                send(Input::ScanPrepared(ScanPrepared::Cancelled));
                return None;
            }
            Err(error) => {
                send_err(format!("{error:#}"));
                return None;
            }
        };
        if needs_asr
            && let Some(asr) = &opts.asr
            && let Err(error) = crate::audio::decode::check(asr.ffmpeg.as_os_str())
                .and_then(|()| asr.provider.ready())
        {
            send_err(error);
            return None;
        }
    }
    Some((opts, warnings, found))
}

async fn prepare_scan<T: From<Input> + Send + 'static>(
    host: &impl Host,
    request: &ScanRequest,
    read_settings: ReadSettings<'_>,
    store: &mut Store,
    tx: &Sender<T>,
    cancel: &AtomicBool,
) -> Option<PreparedScan> {
    let send = |input: Input| {
        let _ = tx.send(input.into());
    };
    let (backend, asr) = match resolve_scan_backends(request, read_settings) {
        Ok(resolved) => resolved,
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
    let opts = Options {
        chunk_lines: None,
        jobs: backend.jobs,
        backend,
        langs,
        force: request.force,
        verbose: false,
        into: None,
        asr,
    };
    let (opts, mut warnings, found) =
        preflight_scan_backends(host, &request.paths, opts, store, tx, cancel).await?;
    if cancel.load(Ordering::Acquire) {
        send(Input::ScanPrepared(ScanPrepared::Cancelled));
        return None;
    }
    send(Input::ScanPreparing(PrepareStage::ScanningFolders));
    let mut warn_buf = Vec::new();
    let planned = scan::plan_found_until(&found, &opts, store, &mut warn_buf, cancel);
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

async fn size_scan<T: From<Input> + Send + 'static>(
    host: &impl Host,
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
        let sized = prepared.opts.backend.clone().sized_over(host, &waits);
        prepared.opts.backend = match unless(cancel, sized).await {
            Some(Ok(backend)) => backend,
            None => {
                let _ = store.delete_empty_scan(scan_id);
                send(Input::ScanPrepared(ScanPrepared::Cancelled));
                return None;
            }
            Some(Err(error)) => {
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

async fn run_start_scan<T: From<Input> + Send + 'static>(
    host: &impl Host,
    request: &ScanRequest,
    read_settings: ReadSettings<'_>,
    store: &mut Store,
    tx: &Sender<T>,
    cancel: &AtomicBool,
) {
    let Some(prepared) = prepare_scan(host, request, read_settings, store, tx, cancel).await else {
        return;
    };
    let Some(prepared) = size_scan(host, prepared, store, tx, cancel).await else {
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
        fresh: request.clone(),
        warnings,
    }));
    let report = |event: scan::Event| {
        send(Input::Scan(event));
    };
    let ended = match host.execute(plan, &opts, store, &report, cancel).await {
        Ok(ExecuteEnd::Done(s)) => {
            if s.checked == 0 {
                let _ = store.delete_empty_scan(scan_id);
            }
            JobEnd::Done(s)
        }
        // A scan that did not finish and recorded nothing leaves no run: review is told, so that
        // what it says of the scan names none.
        Ok(ExecuteEnd::Cancelled(s)) => {
            if store.delete_empty_scan(scan_id).unwrap_or(false) {
                send(Input::ScanRunDeleted);
            }
            JobEnd::Cancelled(s)
        }
        Ok(ExecuteEnd::Stopped(s, why)) => {
            let _ = store.delete_empty_scan(scan_id);
            JobEnd::Failed(why_stopped(&s, why))
        }
        Err(e) => {
            if store.delete_empty_scan(scan_id).unwrap_or(false) {
                send(Input::ScanRunDeleted);
            }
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
    let mode = if dry_run {
        Mode::DryRun
    } else {
        Mode::Apply {
            backup: true,
            full: false,
        }
    };
    apply_until(
        run,
        mode,
        karaoke,
        store,
        state,
        tx,
        Arc::new(AtomicBool::new(false)),
    )
}

/// Run apply in `mode` as [`apply()`] does, stopping cooperatively between episodes when `cancel`
/// becomes `true`.
pub fn apply_until<T: From<Input> + Send + 'static>(
    run: Run,
    mode: apply::Mode,
    karaoke: bool,
    mut store: Store,
    state: PathBuf,
    tx: Sender<T>,
    cancel: Arc<AtomicBool>,
) -> io::Result<()> {
    start("apply", move || {
        let ran = panic::catch_unwind(AssertUnwindSafe(|| {
            run_apply_until(&run, &mode, karaoke, &mut store, &state, &tx, &cancel)
        }));
        let last = match ran {
            Ok(ended) => ended,
            Err(panic) => Input::Fatal(format!("apply panicked: {}", panic_text(panic.as_ref()))),
        };
        let _ = tx.send(last.into());
    })
}

/// Load `target`'s view on a worker thread, verify accepted fixes exist, emit
/// [`Input::ApplyPrepared`], and run [`apply::run_until`] when ready.
pub fn start_apply_target_until<T: From<Input> + Send + 'static>(
    target: ApplyTarget,
    mode: apply::Mode,
    karaoke: bool,
    mut store: Store,
    state: PathBuf,
    tx: Sender<T>,
    cancel: Arc<AtomicBool>,
) -> io::Result<()> {
    start("apply", move || {
        let ran = panic::catch_unwind(AssertUnwindSafe(|| {
            run_start_apply_target(&target, &mode, karaoke, &mut store, &state, &tx, &cancel);
        }));
        if let Err(panic) = ran {
            let _ = tx.send(
                Input::Fatal(format!("apply panicked: {}", panic_text(panic.as_ref()))).into(),
            );
        }
    })
}

fn run_apply_until<T: From<Input> + Send + 'static>(
    run: &Run,
    mode: &Mode,
    karaoke: bool,
    store: &mut Store,
    state: &Path,
    tx: &Sender<T>,
    cancel: &AtomicBool,
) -> Input {
    let report = |event: apply::Event| {
        let _ = tx.send(Input::Apply(event).into());
    };
    match apply::run_until(
        run,
        store,
        state,
        mode,
        karaoke,
        OsStr::new("mkvmerge"),
        &mut io::sink(),
        &report,
        cancel,
    ) {
        Ok(ApplyEnd::Done(s)) => Input::ApplyEnded(JobEnd::Done(s)),
        Ok(ApplyEnd::Cancelled(s)) => Input::ApplyEnded(JobEnd::Cancelled(s)),
        Err(e) => Input::ApplyEnded(JobEnd::Failed(format!("{e:#}"))),
    }
}

fn load_apply_target(store: &Store, target: &ApplyTarget) -> Result<Run, String> {
    match target {
        ApplyTarget::Current => Err("no target path selected".into()),
        ApplyTarget::Folder(folder) => store
            .folder_view(Path::new(folder))
            .map_err(|e| format!("{e:#}")),
        ApplyTarget::Paths(paths) => {
            if paths.is_empty() {
                return Err("no files or folders selected".into());
            }
            let mut abs = Vec::with_capacity(paths.len());
            for path in paths {
                if !disk::is_there(path) {
                    return Err(format!("{}: no such file or directory", path.display()));
                }
                abs.push(store::absolute(path).map_err(|e| format!("{}: {e}", path.display()))?);
            }
            store.paths_view(&abs).map_err(|e| format!("{e:#}"))
        }
    }
}

fn run_start_apply_target<T: From<Input> + Send + 'static>(
    target: &ApplyTarget,
    mode: &Mode,
    karaoke: bool,
    store: &mut Store,
    state: &Path,
    tx: &Sender<T>,
    cancel: &AtomicBool,
) {
    let send = |input: Input| {
        let _ = tx.send(input.into());
    };
    if cancel.load(Ordering::Acquire) {
        send(Input::ApplyPrepared(ApplyPrepared::Cancelled));
        return;
    }
    let loaded = load_apply_target(store, target);
    if cancel.load(Ordering::Acquire) {
        send(Input::ApplyPrepared(ApplyPrepared::Cancelled));
        return;
    }
    let run = match loaded {
        Ok(run) => run,
        Err(error) => {
            send(Input::ApplyPrepared(ApplyPrepared::Failed(error)));
            return;
        }
    };
    if !run
        .findings
        .iter()
        .any(|f| run.state_of(f.id) == State::Accepted)
    {
        send(Input::ApplyPrepared(ApplyPrepared::NoAcceptedFixes(run)));
        return;
    }
    send(Input::ApplyPrepared(ApplyPrepared::Run {
        run: run.clone(),
        mode: mode.clone(),
        karaoke,
    }));
    let ended = run_apply_until(&run, mode, karaoke, store, state, tx, cancel);
    send(ended);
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
    fn a_scan_the_llm_stopped_says_what_calls_the_store_lacks() {
        let mut summary = scan::Summary::default();
        assert_eq!(why_stopped(&summary, "down".into()), "down");
        summary.unrecorded = 2;
        assert_eq!(
            why_stopped(&summary, "down".into()),
            "down; warning: the database stayed busy: what 2 LLM calls used is not recorded"
        );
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
            asr_enabled: false,
            asr_only: false,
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

    fn seed_show_with_decision(dir: &Path, accept: bool) -> (Store, PathBuf, PathBuf) {
        let mut store = Store::open_at(&dir.join("subcheck.db")).unwrap();
        let show = dir.join("Show");
        std::fs::create_dir_all(&show).unwrap();
        let file = show.join("E01.mkv");
        std::fs::copy(crate::test_support::fixture("typos.mkv"), &file).unwrap();
        let path_str = file.to_string_lossy().into_owned();
        let header = crate::test_support::scan_row("claude", &["eng"]).header;
        let scan = store
            .begin_scan(&header, std::slice::from_ref(&file))
            .unwrap();
        let checked_with = crate::store::CheckedWith::new("claude", &["eng".into()], 1);
        let finding = crate::store::Finding {
            id: 0,
            file: path_str.clone(),
            style: "Default".into(),
            original: "We should leave befor it rains.".into(),
            suggestion: "We should leave before it rains.".into(),
            reason: "typo".into(),
            source: "llm".into(),
            occurrences: vec![crate::text::Occurrence {
                track: 0,
                start_ms: 1000,
                end_ms: 3000,
            }],
            before: vec![],
            after: vec![],
            timing: None,
            retime: None,
        };
        let saved = store
            .save(
                &crate::store::Attempt {
                    scan: scan.id,
                    path: &path_str,
                    size: 1,
                    mtime: jiff::Timestamp::UNIX_EPOCH,
                    tracks: &[],
                    truncated: None,
                    at: jiff::Timestamp::UNIX_EPOCH,
                },
                vec![crate::store::Made {
                    with: checked_with,
                    lines: 4,
                    findings: vec![finding],
                }],
            )
            .unwrap();
        if accept {
            store
                .decide(&[crate::store::Decision {
                    finding: saved.findings[0].id,
                    state: crate::store::State::Accepted,
                    edited: None,
                    layout: None,
                    at: jiff::Timestamp::UNIX_EPOCH,
                    retime_skipped: Vec::new(),
                }])
                .unwrap();
        }
        (store, show, file)
    }

    #[test]
    fn start_apply_target_canonicalizes_symlink_or_dotdot_paths() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("x")).unwrap();
        let (store, _, _) = seed_show_with_decision(dir.path(), true);
        let (tx, rx) = mpsc::channel::<Input>();
        let cancel = Arc::new(AtomicBool::new(false));
        start_apply_target_until(
            super::super::update::ApplyTarget::Paths(vec![dir.path().join("x/../Show")]),
            Mode::DryRun,
            false,
            store,
            dir.path().join("state"),
            tx,
            cancel,
        )
        .unwrap();

        let first = rx.recv_timeout(std::time::Duration::from_secs(30)).unwrap();
        assert!(matches!(
            first,
            Input::ApplyPrepared(super::super::update::ApplyPrepared::Run { .. })
        ));
        let ended = loop {
            if let Input::ApplyEnded(ended) =
                rx.recv_timeout(std::time::Duration::from_secs(30)).unwrap()
            {
                break ended;
            }
        };
        assert!(matches!(ended, JobEnd::Done(_)), "{ended:?}");
    }

    #[test]
    fn start_apply_target_returns_no_accepted_fixes_cancelled_and_missing_error() {
        use super::super::update::{ApplyPrepared, ApplyTarget};

        // 0 accepted fixes -> ApplyPrepared::NoAcceptedFixes (no ApplyEnded).
        let dir1 = tempfile::tempdir().unwrap();
        let (store1, show1, _) = seed_show_with_decision(dir1.path(), false);
        let (tx1, rx1) = mpsc::channel::<Input>();
        start_apply_target_until(
            ApplyTarget::Folder(show1.to_string_lossy().into_owned()),
            Mode::DryRun,
            false,
            store1,
            dir1.path().join("state"),
            tx1,
            Arc::new(AtomicBool::new(false)),
        )
        .unwrap();
        assert!(matches!(
            rx1.recv_timeout(std::time::Duration::from_secs(30))
                .unwrap(),
            Input::ApplyPrepared(ApplyPrepared::NoAcceptedFixes(_))
        ));
        assert!(rx1.recv().is_err());

        // Pre-cancelled -> ApplyPrepared::Cancelled (no ApplyEnded).
        let dir2 = tempfile::tempdir().unwrap();
        let (store2, show2, _) = seed_show_with_decision(dir2.path(), true);
        let (tx2, rx2) = mpsc::channel::<Input>();
        start_apply_target_until(
            ApplyTarget::Folder(show2.to_string_lossy().into_owned()),
            Mode::DryRun,
            false,
            store2,
            dir2.path().join("state"),
            tx2,
            Arc::new(AtomicBool::new(true)),
        )
        .unwrap();
        assert!(matches!(
            rx2.recv_timeout(std::time::Duration::from_secs(30))
                .unwrap(),
            Input::ApplyPrepared(ApplyPrepared::Cancelled)
        ));
        assert!(rx2.recv().is_err());

        // Missing path -> ApplyPrepared::Failed (no ApplyEnded).
        let dir3 = tempfile::tempdir().unwrap();
        let store3 = Store::open_at(&dir3.path().join("subcheck.db")).unwrap();
        let (tx3, rx3) = mpsc::channel::<Input>();
        start_apply_target_until(
            ApplyTarget::Paths(vec![dir3.path().join("missing")]),
            Mode::DryRun,
            false,
            store3,
            dir3.path().join("state"),
            tx3,
            Arc::new(AtomicBool::new(false)),
        )
        .unwrap();
        assert!(matches!(
            rx3.recv_timeout(std::time::Duration::from_secs(30))
                .unwrap(),
            Input::ApplyPrepared(ApplyPrepared::Failed(_))
        ));
        assert!(rx3.recv().is_err());
    }

    fn run_prepared(db_path: &Path, cfg: PathBuf, request: ScanRequest) -> ScanPrepared {
        let store = Store::open_at(db_path).unwrap();
        let (tx, rx) = mpsc::channel::<Input>();
        let cancel = Arc::new(AtomicBool::new(false));
        start_scan_until(request, Some(cfg), store, tx, cancel).unwrap();
        loop {
            match rx.recv().unwrap() {
                Input::ScanPreparing(_) => {}
                Input::ScanPrepared(p) => return p,
                other => panic!("unexpected input: {other:?}"),
            }
        }
    }

    fn run_scan_to_end(
        db_path: &Path,
        cfg: PathBuf,
        request: ScanRequest,
    ) -> JobEnd<scan::Summary> {
        let store = Store::open_at(db_path).unwrap();
        let (tx, rx) = mpsc::channel::<Input>();
        let cancel = Arc::new(AtomicBool::new(false));
        start_scan_until(request, Some(cfg), store, tx, cancel).unwrap();
        let mut saw_scan = false;
        let ended = loop {
            match rx.recv().unwrap() {
                Input::ScanPreparing(_) | Input::Scan(_) | Input::ScanRunDeleted => {}
                Input::ScanPrepared(ScanPrepared::Scan { .. }) => saw_scan = true,
                Input::ScanPrepared(other) => panic!("expected ScanPrepared::Scan, got {other:?}"),
                Input::ScanEnded(end) => break end,
                other => panic!("unexpected input: {other:?}"),
            }
        };
        assert!(saw_scan);
        ended
    }

    fn write_asr_config(dir: &Path, name: &str, closed: &str, asr_body: &str) -> PathBuf {
        let path = dir.join(name);
        std::fs::write(
            &path,
            format!("default = \"srv\"\n\n[llm.srv]\nurl = \"{closed}\"\nmodel = \"m\"\n\n[asr]\n{asr_body}\n"),
        )
        .unwrap();
        path
    }

    #[test]
    fn prepare_scan_supports_asr_only_without_llm_and_cleans_up_on_preflight_error() {
        let dir = tempfile::tempdir().unwrap();
        let media = dir.path().join("E01.mkv");
        std::fs::copy(crate::test_support::fixture("typos.mkv"), &media).unwrap();
        let closed = crate::test_support::closed_port_url();
        let fake_ffmpeg = crate::test_support::script(dir.path(), "fake-ffmpeg", "exit 0\n");
        let fake_asr = crate::test_support::script(
            dir.path(),
            "fake-asr",
            "printf '{\"words\":[],\"speech\":[]}\\n'\n",
        );
        let missing_ffmpeg = dir.path().join("no-such-ffmpeg");
        let db_path = dir.path().join("subcheck.db");
        let asr_only_req = || ScanRequest {
            paths: vec![media.clone()],
            llm: None,
            langs: vec!["eng".into()],
            force: false,
            asr_enabled: true,
            asr_only: true,
        };

        // Subcase 1a: missing ffmpeg fails audio::decode::check before plan_until (0 scans).
        let bad_ffmpeg_cfg = write_asr_config(
            dir.path(),
            "bad-ffmpeg.toml",
            &closed,
            &format!(
                "command = \"{}\"\nffmpeg = \"{}\"",
                fake_asr.display(),
                missing_ffmpeg.display(),
            ),
        );
        let prepared = run_prepared(&db_path, bad_ffmpeg_cfg, asr_only_req());
        assert!(matches!(prepared, ScanPrepared::Failed(_)), "{prepared:?}");
        let observe = Store::open_at(&db_path).unwrap();
        assert_eq!(observe.newest_scan().unwrap(), None);

        // Subcase 1b: valid ffmpeg + failing provider.ready() fails preflight with 0 scans.
        let bad_provider_cfg = write_asr_config(
            dir.path(),
            "bad-provider.toml",
            &closed,
            &format!(
                "url = \"{closed}\"\nmodel = \"m\"\napi_key_cmd = \"exit 1\"\nffmpeg = \"{}\"",
                fake_ffmpeg.display(),
            ),
        );
        let prepared = run_prepared(&db_path, bad_provider_cfg, asr_only_req());
        assert!(
            matches!(prepared, ScanPrepared::Failed(ref msg) if !msg.contains("ffmpeg")),
            "{prepared:?}"
        );
        assert_eq!(observe.newest_scan().unwrap(), None);

        // Subcase 2: valid stub [asr] runs ASR-only without contacting offline default LLM.
        let good_cfg = write_asr_config(
            dir.path(),
            "good-asr.toml",
            &closed,
            &format!(
                "command = \"{}\"\nffmpeg = \"{}\"",
                fake_asr.display(),
                fake_ffmpeg.display(),
            ),
        );
        let ended = run_scan_to_end(&db_path, good_cfg, asr_only_req());
        assert!(
            matches!(ended, JobEnd::Done(ref s) if s.checked == 1 && s.failed == 0),
            "{ended:?}"
        );
        let row = observe.newest_scan().unwrap().expect("scan row");
        assert_eq!(row.header.backend, "asr");
        assert!(row.header.asr_backend.is_some());
        let view = observe.run_view(&row).unwrap();
        assert!(view.files[0].checks.contains(&crate::store::Check::Asr));

        // Subcase 3: syntax-broken config.toml + explicit "claude" preset with ASR off still works.
        let broken_cfg = dir.path().join("broken.toml");
        std::fs::write(&broken_cfg, "not = [valid toml").unwrap();
        let empty = dir.path().join("empty");
        std::fs::create_dir(&empty).unwrap();
        let prepared = run_prepared(
            &db_path,
            broken_cfg,
            ScanRequest {
                paths: vec![empty],
                llm: Some("claude".into()),
                langs: vec!["eng".into()],
                force: false,
                asr_enabled: false,
                asr_only: false,
            },
        );
        assert!(
            matches!(
                prepared,
                ScanPrepared::Nothing {
                    files: 0,
                    cached: 0,
                    ..
                }
            ),
            "{prepared:?}"
        );
    }
}
