//! What review's tasks do ([`Runner`]): the store's reads and writes; the disk checks, each kind
//! on a lane of its own ([`super::checks`]); and the jobs that check files again and apply fixes,
//! each on a thread of its own ([`super::jobs`]). Nothing here knows the UI: the lanes and the jobs
//! send their inputs to the channel the runner was given, the one `update`'s inputs come in on,
//! the terminal's loop's or a session's.

use std::collections::HashSet;
use std::io;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use anyhow::Context;

use super::checks::{self, Checks, LineBreakOf, SLOW_AFTER, Stat, ViewOf};
use super::jobs::{self, Page};
use super::model;
use super::progress;
use super::update::{
    ApplyPrepared, ApplyTarget, FRESH_LINE_BREAK, Input, Job, LineBreakReadError, ScanPrepared,
    ScanRequest, Switch, Task, WriteFor,
};
use crate::apply;
use crate::disk;
use crate::llm::Via;
use crate::scan;
use crate::settings::Settings;
use crate::store::{Run, ScanRow, Selector, ShowFolder, Store};

/// Runs `update`'s tasks for a UI: through `store`, the connection review writes through; with
/// `state`, the state directory, where apply writes the fixed tracks; and with `tx`, a sender on
/// the channel `update`'s inputs come in on (the terminal's loop's, or a session's), where the
/// jobs it starts send what they do. `T` is what that channel carries: an [`Input`], or a message
/// of that loop's own that one becomes.
pub struct Runner<T> {
    store: Store,
    state: PathBuf,
    tx: Sender<T>,
    /// The settings file a recheck reads; `None` for this process's ([`Settings::load`]).
    settings: Option<PathBuf>,
    /// The browser page its scans and rechecks run in, with the page's settings; `None` where
    /// they run on threads.
    page: Option<Rc<dyn Page>>,
    /// Review's disk checks, off this thread, which a file on a dead share would hold for good.
    checks: Checks<T>,
    /// Cooperative cancel flag for the currently active job, if any.
    active_cancel: Option<Arc<AtomicBool>>,
    /// What `checks` was built with, so that a test's seam replaces one part and keeps the others.
    #[cfg(any(test, feature = "test-support"))]
    built: (Stat, ViewOf, Duration),
}

impl<T: From<Input> + Send + 'static> Runner<T> {
    /// The checks read files' stamps as a scan does, and views through a connection of the
    /// switch lane's own ([`store_view`]), and call `Play`'s check slow after [`SLOW_AFTER`].
    pub fn new(store: Store, state: PathBuf, tx: Sender<T>) -> Runner<T> {
        let view_of = store_view(store.path().to_path_buf(), store.reopen().ok());
        Runner::checking(store, state, tx, checks::disk_stat(), view_of, SLOW_AFTER)
    }

    /// A runner whose checks are made of `stat`, `view_of` and `slow_after` ([`Checks::new`]).
    fn checking(
        store: Store,
        state: PathBuf,
        tx: Sender<T>,
        stat: Stat,
        view_of: ViewOf,
        slow_after: Duration,
    ) -> Runner<T> {
        #[cfg(any(test, feature = "test-support"))]
        let built = (Arc::clone(&stat), Arc::clone(&view_of), slow_after);
        let line_break_of = store_line_break(store.path().to_path_buf());
        Runner {
            checks: Checks::new(stat, view_of, line_break_of, slow_after, tx.clone()),
            #[cfg(any(test, feature = "test-support"))]
            built,
            store,
            state,
            tx,
            settings: None,
            page: None,
            active_cancel: None,
        }
    }

    /// This runner, its scans and rechecks run in `page`.
    #[must_use]
    pub fn on_page(self, page: Rc<dyn Page>) -> Runner<T> {
        Runner {
            page: Some(page),
            ..self
        }
    }

    /// This runner, its checks made again with `stat`, `view_of` and `slow_after`.
    #[cfg(any(test, feature = "test-support"))]
    fn rebuilt(self, stat: Stat, view_of: ViewOf, slow_after: Duration) -> Runner<T> {
        let Runner {
            store,
            state,
            tx,
            settings,
            page,
            active_cancel,
            ..
        } = self;
        Runner {
            settings,
            page,
            active_cancel,
            ..Runner::checking(store, state, tx, stat, view_of, slow_after)
        }
    }

    /// This runner, its checks reading each file's size and mtime with `stat`: a test's, which
    /// blocks the paths it chooses as a dead share would.
    #[must_use]
    #[cfg(any(test, feature = "test-support"))]
    pub fn with_stat(self, stat: Stat) -> Runner<T> {
        let (_, view_of, slow_after) = self.built.clone();
        self.rebuilt(stat, view_of, slow_after)
    }

    /// This runner, its view switches read with `view_of`: a test's, which can block until told.
    #[must_use]
    #[cfg(any(test, feature = "test-support"))]
    pub fn with_view_of(self, view_of: ViewOf) -> Runner<T> {
        let (stat, _, slow_after) = self.built.clone();
        self.rebuilt(stat, view_of, slow_after)
    }

    /// This runner, `Play`'s check called slow after `slow_after`: a test's, short so as not to
    /// wait the real one, or long so that no word comes while it reads other events.
    #[must_use]
    #[cfg(any(test, feature = "test-support"))]
    pub fn with_slow_after(self, slow_after: Duration) -> Runner<T> {
        let (stat, view_of, _) = self.built.clone();
        self.rebuilt(stat, view_of, slow_after)
    }

    /// This runner, its rechecks reading the settings file at `path` rather than this process's.
    /// For tests, which run on threads of one process: `SUBCHECK_CONFIG` set in it would reach
    /// every test beside this one, and left unset lets the developer's own file in.
    #[must_use]
    #[cfg(any(test, feature = "test-support"))]
    pub fn with_settings_at(self, path: PathBuf) -> Runner<T> {
        Runner {
            settings: Some(path),
            ..self
        }
    }

    /// The connection review's tasks write through.
    pub(crate) fn store(&mut self) -> &mut Store {
        &mut self.store
    }

    /// The store's show folders ([`Store::show_folders`]), read through the connection review's
    /// tasks write through.
    pub fn show_folders(&self) -> rusqlite::Result<Vec<ShowFolder>> {
        self.store.show_folders()
    }

    /// The cancel flag of the job this runner last started, as `Task::CancelJob` sets it: for a
    /// session, which stops the job as it ends, from whichever thread ends it. None before the
    /// first job, and after a job that did not start.
    pub fn job_cancel(&self) -> Option<Arc<AtomicBool>> {
        self.active_cancel.clone()
    }

    /// Run `task` and say how it went, or hand a disk check to its lane and say nothing yet: its
    /// answer comes on the channel, as a job's do ([`Checks::take`]). A job it starts (`Recheck`,
    /// `StartApply`) runs on a thread of its own, which sends the rest to the channel.
    #[allow(clippy::too_many_lines)] // one arm a task
    pub fn run(&mut self, task: Task) -> Option<Input> {
        let task = self.checks.take(task)?;
        let Runner {
            store,
            state,
            tx,
            settings,
            page,
            active_cancel,
            ..
        } = self;
        let read = SettingsFrom {
            file: settings.as_deref(),
            page: page.as_ref(),
        };
        Some(match task {
            Task::Write {
                purpose,
                decisions,
                expected,
            } => {
                let result = match expected {
                    Some(expected) => {
                        assert_eq!(decisions.len(), expected.len());
                        let writes = decisions.iter().cloned().zip(expected).collect::<Vec<_>>();
                        store
                            .decide_layout(&writes)
                            .map(|outcome| vec![outcome; decisions.len()])
                    }
                    None if matches!(purpose, WriteFor::Undo { .. }) => {
                        store.undo_without_layout(&decisions)
                    }
                    None if matches!(purpose, WriteFor::Inherit { .. }) => {
                        store.inherit(&decisions)
                    }
                    None => store.decide(&decisions),
                }
                .map_err(|e| e.to_string());
                Input::Written {
                    purpose,
                    decisions,
                    result,
                }
            }
            Task::ReadBack(path) => match store.rechecked_file(&path) {
                Ok((view, layout_replacements)) => Input::ReadBack {
                    path,
                    view: Ok(view),
                    layout_replacements,
                },
                Err(e) => Input::ReadBack {
                    path,
                    view: Err(e.to_string()),
                    layout_replacements: HashSet::new(),
                },
            },
            Task::ReadBackAfterLayoutConflict(path) => {
                let view = store.file_view(&path).map_err(|e| e.to_string());
                Input::LayoutConflictReadBack { path, view }
            }
            Task::FindRun { path, run } => {
                let found = match &run {
                    Some(name) => store.scan_named(name),
                    None => store.newest_scan_naming(&path),
                };
                let found = match found {
                    // Said here, before the question: a yes could only be refused.
                    Ok(Some(scan)) => match scan::imported_command(&scan) {
                        Some(why) => Err(why),
                        None => Ok((scan.name, scan.header.backend)),
                    },
                    Ok(None) => Err(match run {
                        Some(name) => format!("no run named {name}"),
                        None => format!("{}: no run named it", model::episode(&path)),
                    }),
                    Err(e) => Err(e.to_string()),
                };
                Input::RunFound { path, found }
            }
            Task::Recheck { run, paths } => {
                start_recheck(store, tx, &read, active_cancel, &run, paths)
            }
            Task::StartApply { run, mode, karaoke } => {
                start_apply(store, state, tx, active_cancel, run, mode, karaoke)
            }
            Task::StartApplyTarget {
                target,
                mode,
                karaoke,
            } => return start_apply_target(store, state, tx, active_cancel, target, mode, karaoke),
            Task::StartScan(req) => {
                return start_scan(store, tx, &read, active_cancel, req);
            }
            Task::CancelJob => {
                if let Some(flag) = active_cancel {
                    flag.store(true, Ordering::Release);
                }
                return None;
            }
            Task::Stamp(_)
            | Task::Note { .. }
            | Task::Switch { .. }
            | Task::ReadLineBreak { .. } => {
                unreachable!("the check lanes take every disk check")
            }
        })
    }
}

/// Where a scan's settings come from, and what it runs in: see [`Runner`]'s fields.
struct SettingsFrom<'a> {
    file: Option<&'a Path>,
    page: Option<&'a Rc<dyn Page>>,
}

impl SettingsFrom<'_> {
    fn read(&self) -> Result<Settings, String> {
        match (self.page, self.file) {
            (Some(page), _) => Ok(page.settings()),
            (None, Some(path)) => Settings::read(path),
            (None, None) => Settings::load(),
        }
    }
}

fn store_line_break(db: PathBuf) -> LineBreakOf {
    // Opening SQLite and reading the MKV can both wait on disk. Only the layout lane uses
    // this connection, so neither the review loop nor a different check waits for it.
    let reading = Mutex::new(None::<Store>);
    Arc::new(move |finding, decision, approval| {
        let path = Path::new(&finding.file);
        let label = model::episode(&finding.file);
        let stamp = scan::file_stamp(path)
            .map_err(|e| format!("Cannot read {label} for a line-break preview: {e}"))?;
        let mut reading = reading.lock().unwrap_or_else(PoisonError::into_inner);
        let store = match &mut *reading {
            Some(store) => store,
            none => none.insert(
                Store::open_at(&db)
                    .map_err(|e| format!("Cannot read {label} from the review store: {e:#}"))?,
            ),
        };
        let view = store
            .file_view(&finding.file)
            .map_err(|e| format!("Cannot read {label} from the review store: {e}"))?;
        let Some(current) = view.findings.iter().find(|f| *f == finding) else {
            return Err(LineBreakReadError::FindingChanged);
        };
        if view.decisions.get(&current.id) != decision {
            return Err(LineBreakReadError::DecisionChanged);
        }
        let layout = apply::preview_layout(&view, current);
        if scan::file_stamp(path).ok() != Some(stamp) {
            return Err(format!("{label} changed during the read; {FRESH_LINE_BREAK}").into());
        }
        let layout =
            layout.map_err(|e| format!("Cannot preview an ASS line break in {label}: {e}"))?;
        if approval.is_some_and(|approved| *approved != layout) {
            return Err(format!("{label} changed; {FRESH_LINE_BREAK}").into());
        }
        Ok(layout)
    })
}

/// The [`ViewOf`] outside tests: [`other_view`] on a connection of the switch lane's own, as a
/// job has one, so that review's writes never wait behind a read stuck on a dead share. `reading`
/// is that connection, opened with the runner; when it could not be, a switch opens one at `path`,
/// and when that fails too, the switch fails, saying why.
fn store_view(path: PathBuf, reading: Option<Store>) -> ViewOf {
    let reading = Mutex::new(reading);
    Arc::new(move |to| {
        // Only the switch lane reads through it, one switch at a time.
        let mut reading = reading.lock().unwrap_or_else(PoisonError::into_inner);
        let store = match &mut *reading {
            Some(store) => store,
            none => none.insert(
                Store::open_at(&path).with_context(|| format!("opening {}", path.display()))?,
            ),
        };
        other_view(store, to)
    })
}

/// The view [`Task::Switch`] asks for, read from the store: a run's folders, the newest run that
/// named a file, what a selector's words select, as `Session::open` reads its first, or a folder's
/// files. The words are read here, not in `update`: a word that is a path on disk is a path.
fn other_view(store: &Store, to: &Switch) -> anyhow::Result<Run> {
    match to {
        Switch::FoldersOf(name) => {
            let scan = store
                .scan_named(name)?
                .with_context(|| format!("no run named {name}"))?;
            store.folders_view(&scan)
        }
        Switch::RunNaming(path) => {
            let scan = store
                .newest_scan_naming(path)?
                .with_context(|| format!("{}: no run named it", model::episode(path)))?;
            Ok(store.run_view(&scan)?)
        }
        Switch::Selector(words) => store.view(&Selector::parse(words)?),
        Switch::Folder(folder) => store.folder_view(Path::new(folder)),
    }
}

/// Partition `paths` into existing and missing files, launch a recheck job for the existing
/// files, and record its cancel flag on `active_cancel` when started.
fn start_recheck<T: From<Input> + Send + 'static>(
    store: &mut Store,
    tx: &Sender<T>,
    from: &SettingsFrom<'_>,
    active_cancel: &mut Option<Arc<AtomicBool>>,
    run: &str,
    paths: Vec<String>,
) -> Input {
    *active_cancel = None;
    let (here, missing): (Vec<String>, Vec<String>) = paths
        .iter()
        .cloned()
        .partition(|p| disk::is_file(Path::new(p)));
    let cancel = Arc::new(AtomicBool::new(false));
    let job = if here.is_empty() {
        Err("nothing to check".into())
    } else {
        let files: Vec<PathBuf> = here.iter().map(PathBuf::from).collect();
        recheck(store, tx, from, run, &files, Arc::clone(&cancel))
    };
    if job.is_ok() {
        *active_cancel = Some(cancel);
    }
    Input::Started {
        job,
        missing,
        paths,
    }
}

/// Start `apply` in `mode` on a thread of its own, storing its cancel flag on `active_cancel`.
fn start_apply<T: From<Input> + Send + 'static>(
    store: &Store,
    state: &Path,
    tx: &Sender<T>,
    active_cancel: &mut Option<Arc<AtomicBool>>,
    run: Run,
    mode: apply::Mode,
    karaoke: bool,
) -> Input {
    *active_cancel = None;
    let cancel = Arc::new(AtomicBool::new(false));
    let started = store
        .reopen()
        .map_err(|e| e.to_string())
        .and_then(|applying| {
            jobs::apply_until(
                run,
                mode,
                karaoke,
                applying,
                state.to_path_buf(),
                tx.clone(),
                Arc::clone(&cancel),
            )
            .map_err(|e| e.to_string())
        });
    if started.is_ok() {
        *active_cancel = Some(cancel);
    }
    Input::ApplyStarted(started)
}

/// Start background target loading and apply execution on a dedicated store connection.
fn start_apply_target<T: From<Input> + Send + 'static>(
    store: &Store,
    state: &Path,
    tx: &Sender<T>,
    active_cancel: &mut Option<Arc<AtomicBool>>,
    target: ApplyTarget,
    mode: apply::Mode,
    karaoke: bool,
) -> Option<Input> {
    *active_cancel = None;
    let cancel = Arc::new(AtomicBool::new(false));
    let started = store
        .reopen()
        .map_err(|e| e.to_string())
        .and_then(|applying| {
            jobs::start_apply_target_until(
                target,
                mode,
                karaoke,
                applying,
                state.to_path_buf(),
                tx.clone(),
                Arc::clone(&cancel),
            )
            .map_err(|e| e.to_string())
        });
    match started {
        Ok(()) => {
            *active_cancel = Some(cancel);
            None
        }
        Err(error) => Some(Input::ApplyPrepared(ApplyPrepared::Failed(error))),
    }
}

/// Start a fresh background scan on a dedicated store connection and record its cancel flag.
fn start_scan<T: From<Input> + Send + 'static>(
    store: &Store,
    tx: &Sender<T>,
    from: &SettingsFrom<'_>,
    active_cancel: &mut Option<Arc<AtomicBool>>,
    request: ScanRequest,
) -> Option<Input> {
    *active_cancel = None;
    let cancel = Arc::new(AtomicBool::new(false));
    let started = store
        .reopen()
        .map_err(|e| e.to_string())
        .and_then(|scan_store| {
            if let Some(page) = from.page {
                jobs::start_scan_on(page, request, scan_store, tx.clone(), Arc::clone(&cancel));
                return Ok(());
            }
            jobs::start_scan_until(
                request,
                from.file.map(Path::to_path_buf),
                scan_store,
                tx.clone(),
                Arc::clone(&cancel),
            )
            .map_err(|e| e.to_string())
        });
    match started {
        Ok(()) => {
            *active_cancel = Some(cancel);
            None
        }
        Err(error) => Some(Input::ScanPrepared(ScanPrepared::Failed(error))),
    }
}

/// The options to check run `run`'s files again with: its backend and languages, and that
/// backend's jobs and chunk size as `settings` have them now. Re-runs `Check::Asr` only when the
/// original run itself recorded an `asr_backend`.
fn recheck_options(
    scan: &ScanRow,
    run: &str,
    settings: &Settings,
) -> Result<scan::Options, String> {
    let asr_mode = scan::resolve_resume_asr(scan, crate::asr::AsrToggle::Default, settings)?;
    let asr = match asr_mode {
        crate::asr::AsrMode::Off => None,
        mode @ (crate::asr::AsrMode::WithLlm | crate::asr::AsrMode::AsrOnly) => {
            let asr_settings = settings.asr.as_ref().ok_or_else(|| {
                format!(
                    "{}: ASR requested, but [asr] is not configured",
                    settings.path.display()
                )
            })?;
            Some(scan::AsrOptions::from_settings(asr_settings, mode, None)?)
        }
    };
    let (backend, langs) = scan::resume(scan, None, None, &[], settings)?;
    // An LLM that cannot be built again would fail every file at the LLM: refused here instead,
    // except for ASR-only runs that never invoke an LLM.
    if asr_mode != crate::asr::AsrMode::AsrOnly
        && let Via::Unknown(why) = &backend.via
    {
        return Err(scan::imported_command(scan)
            .unwrap_or_else(|| format!("run {run} was scanned with {why}")));
    }
    Ok(scan::Options {
        chunk_lines: None,
        jobs: backend.jobs,
        backend,
        langs,
        force: true,
        verbose: false,
        into: Some(run.to_string()),
        asr,
    })
}

/// Check `files` again into run `run`, as `subcheck scan --run <run> --force <files>` does: with
/// the run's backend and languages, on a thread of its own that sends to `tx`. An entry is as the
/// settings file at `settings` has it now, or this process's file when that is `None`. The server
/// and the key command are asked, and a model loaded, on the job's thread ([`jobs::recheck`]), never
/// here: this runs on the screen's loop or the window's core thread, and a server or a key command
/// that hangs, or a model's load, would freeze the screen or the window.
fn recheck<T: From<Input> + Send + 'static>(
    store: &mut Store,
    tx: &Sender<T>,
    from: &SettingsFrom<'_>,
    run: &str,
    files: &[PathBuf],
    cancel: Arc<AtomicBool>,
) -> Result<Job, String> {
    // Read each time, so an edit to the file reaches the next recheck.
    let settings = from.read()?;
    let scan = store
        .scan_named(run)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("no run named {run}"))?;
    let opts = recheck_options(&scan, run, &settings)?;
    let planned = scan::plan(files, &opts, store, &mut io::sink()).map_err(|e| format!("{e:#}"))?;
    let scan::Planned::Scan(plan) = planned else {
        return Err("nothing to check".into());
    };
    let scans = store.reopen().map_err(|e| e.to_string())?;
    if let Some(page) = from.page {
        jobs::recheck_on(page, plan, opts, scans, tx.clone(), cancel);
    } else {
        jobs::recheck_until(plan, opts, scans, tx.clone(), cancel).map_err(|e| e.to_string())?;
    }
    Ok(Job {
        run: run.to_string(),
        resume: progress::again_command(run, files),
    })
}

/// The run a UI opens on with a scan: the run as the store shows it. A file the scan checks again
/// keeps its findings in the list until the scan saves the new ones (see `Review::refresh`); a file
/// it skips is there from the start.
pub fn opening(store: &Store, plan: &scan::Plan) -> rusqlite::Result<Run> {
    store.run_view(plan.scan())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    use super::super::jobs::JobEnd;
    use crate::apply;
    use crate::llm;
    use crate::test_support::{
        FakeServer, TYPOS_LINES, closed_port_url, copied, fake_llm, fitting_lines, prompt_lines,
        scan_row,
    };

    #[test]
    fn a_recheck_takes_the_entrys_jobs_and_chunk_lines_as_the_settings_have_them_now() {
        let s = Settings::parse(
            Path::new("/c/config.toml"),
            "[llm.mine]\ncommand = \"x\"\njobs = 4\nchunk_lines = 150\n",
        )
        .unwrap();
        let opts = recheck_options(&scan_row("mine", &["eng"]), "r", &s).unwrap();
        assert_eq!(
            (
                opts.backend.label.as_str(),
                opts.jobs,
                opts.chunk_lines,
                opts.lines_per_chunk(),
                opts.force,
                opts.into.as_deref()
            ),
            ("mine", 4, None, 150, true, Some("r"))
        );
        let opts = recheck_options(&scan_row("cmd:my-llm", &["eng"]), "r", &s).unwrap();
        assert_eq!(
            (opts.jobs, opts.lines_per_chunk()),
            (llm::JOBS, llm::CHUNK_LINES)
        );
        let imported = scan_row(&llm::imported("cmd:my-llm"), &["eng"]);
        assert_eq!(
            recheck_options(&imported, "r", &s).err(),
            Some(
                "run r came by import, so its command is not run: add --llm-cmd or --llm to \
                 subcheck scan --run r (it was my-llm)"
                    .into()
            )
        );
        let none = Settings::parse(Path::new("/c/config.toml"), "").unwrap();
        assert_eq!(
            recheck_options(&scan_row("mine", &["eng"]), "r", &none).err(),
            Some("run r was scanned with mine, which this subcheck does not know and /c/config.toml does not name".into())
        );
    }

    #[test]
    fn a_recheck_takes_the_entrys_limit_as_the_settings_have_it_now() {
        let s = Settings::parse(
            Path::new("/c/config.toml"),
            "[llm.mine]\ncommand = \"x\"\ntimeout_minutes = 25\n",
        )
        .unwrap();
        let limit = |label| {
            let opts = recheck_options(&scan_row(label, &["eng"]), "r", &s).unwrap();
            opts.backend.timeout
        };
        assert_eq!(limit("mine"), Duration::from_mins(25));
        assert_eq!(limit("claude"), llm::TIMEOUT);
    }

    /// A store in a temp dir holding a run labelled `label`, begun on a copy of typos.mkv, and
    /// `settings` in config.toml beside it; a runner whose rechecks read that file, the channel its
    /// jobs send to, and the task that checks the copy again into the run.
    fn rechecking(
        label: &str,
        settings: &str,
    ) -> (
        tempfile::TempDir,
        Runner<Input>,
        mpsc::Receiver<Input>,
        Task,
    ) {
        let (dir, file) = copied("typos.mkv");
        let mut store = Store::open_at(&dir.path().join("subcheck.db")).unwrap();
        let header = scan_row(label, &["eng"]).header;
        let run = store
            .begin_scan(&header, std::slice::from_ref(&file))
            .unwrap()
            .name;
        let config = dir.path().join("config.toml");
        std::fs::write(&config, settings).unwrap();
        let (tx, rx) = mpsc::channel::<Input>();
        let runner = Runner::new(store, dir.path().join("state"), tx).with_settings_at(config);
        let task = Task::Recheck {
            run,
            paths: vec![file.to_string_lossy().into_owned()],
        };
        (dir, runner, rx, task)
    }

    // The settings file the runner was given, not this process's: one without the run's entry
    // refuses the recheck, naming that file, and one with it runs the entry's command.
    #[test]
    fn a_recheck_reads_the_settings_file_the_runner_was_given() {
        let entry = format!("[llm.mine]\ncommand = \"'{}'\"\n", fake_llm().display());
        let (dir, runner, rx, task) = rechecking("mine", &entry);
        let Task::Recheck { run, .. } = task.clone() else {
            unreachable!()
        };
        let started = |input: Option<Input>| match input {
            Some(Input::Started { job, .. }) => job.map(|j| j.run),
            other => panic!("{other:?}"),
        };
        let none = dir.path().join("none.toml");
        let mut runner = runner.with_settings_at(none.clone());
        assert_eq!(
            started(runner.run(task.clone())),
            Err(format!(
                "run {run} was scanned with mine, which this subcheck does not know and {} does \
                 not name",
                none.display()
            ))
        );
        let mut runner = runner.with_settings_at(dir.path().join("config.toml"));
        assert_eq!(started(runner.run(task)), Ok(run));
        let ended = loop {
            if let Input::ScanEnded(JobEnd::Done(ended)) =
                rx.recv_timeout(Duration::from_mins(1)).unwrap()
            {
                break ended;
            }
        };
        // The fake LLM, the entry's command, finds the fixture's two typos.
        assert_eq!((ended.checked, ended.failed, ended.findings), (1, 0, 2));
    }

    #[test]
    fn a_recheck_takes_a_server_entrys_jobs_and_chunk_lines_and_the_runs_model() {
        let s = Settings::parse(
            Path::new("/c/config.toml"),
            "[llm.srv]\nurl = \"http://127.0.0.1:1/v1\"\njobs = 5\nchunk_lines = 120\n",
        )
        .unwrap();
        let opts = recheck_options(&scan_row("srv@m", &["eng"]), "r", &s).unwrap();
        assert_eq!(
            (
                opts.backend.label.as_str(),
                opts.jobs,
                opts.lines_per_chunk()
            ),
            ("srv@m", 5, 120)
        );
    }

    // The runner is the screen's loop or the window's core thread: it answers at once, however long
    // the server takes to say what it serves.
    #[test]
    fn a_recheck_asks_the_server_on_its_own_thread() {
        let server = FakeServer::llm_slow(&["m"], Duration::from_secs(3));
        let settings = format!("[llm.srv]\nurl = \"{}\"\nchunk_lines = 1\n", server.url);
        let (_dir, mut runner, rx, recheck_task) = rechecking("srv@m", &settings);
        let started = Instant::now();
        let Some(Input::Started { job, .. }) = runner.run(recheck_task) else {
            panic!()
        };
        assert!(
            job.is_ok() && started.elapsed() < Duration::from_secs(1),
            "{:?}",
            started.elapsed()
        );
        let summary = loop {
            if let Input::ScanEnded(JobEnd::Done(ended)) =
                rx.recv_timeout(Duration::from_secs(60)).unwrap()
            {
                break ended;
            }
        };
        assert_eq!(summary.findings, 2);
        assert!(
            server.requests().iter().any(|r| r.path == "/v1/models"),
            "the start-up check ran"
        );
        assert!(
            server.completions().len() > 2,
            "chunk_lines = 1: a call a line"
        );
    }

    /// The inputs a job sends to `rx`, up to and with `Input::ScanEnded`.
    fn until_ended(rx: &mpsc::Receiver<Input>) -> Vec<Input> {
        let mut inputs = Vec::new();
        loop {
            let input = rx.recv_timeout(Duration::from_mins(1)).unwrap();
            let ended = matches!(input, Input::ScanEnded(_));
            inputs.push(input);
            if ended {
                return inputs;
            }
        }
    }

    #[test]
    fn a_recheck_fits_its_chunks_to_the_servers_context() {
        // 1024 tokens shared by the default 2 jobs.
        let per_call = fitting_lines(1024 / 2);
        assert!(per_call < TYPOS_LINES);
        let server = FakeServer::llm_sized(&["m"], 1024);
        let settings = format!("[llm.srv]\nurl = \"{}\"\n", server.url);
        let (_dir, mut runner, rx, recheck_task) = rechecking("srv@m", &settings);
        let Some(Input::Started { job, .. }) = runner.run(recheck_task) else {
            panic!()
        };
        assert!(job.is_ok(), "{job:?}");
        let inputs = until_ended(&rx);
        let Some(Input::ScanEnded(JobEnd::Done(summary))) = inputs.last() else {
            panic!("{inputs:?}")
        };
        assert_eq!(summary.findings, 2);
        let sent: Vec<usize> = server.completions().iter().map(prompt_lines).collect();
        assert!(
            sent.len() > 1 && sent.iter().all(|&n| n <= per_call),
            "{sent:?}"
        );
    }

    #[test]
    fn a_recheck_cuts_the_entrys_chunk_lines_to_what_fits_the_servers_context() {
        // 1400 tokens shared by the default 2 jobs: 700 a call, which holds fewer lines than the
        // entry's chunk_lines.
        let fits = fitting_lines(1400 / 2);
        assert!(fits < TYPOS_LINES);
        let server = FakeServer::llm_sized(&["m"], 1400);
        let settings = format!(
            "[llm.srv]\nurl = \"{}\"\nchunk_lines = {TYPOS_LINES}\n",
            server.url
        );
        let (_dir, mut runner, rx, recheck_task) = rechecking("srv@m", &settings);
        let Some(Input::Started { job, .. }) = runner.run(recheck_task) else {
            panic!()
        };
        assert!(job.is_ok(), "{job:?}");
        let inputs = until_ended(&rx);
        let Some(Input::ScanEnded(JobEnd::Done(summary))) = inputs.last() else {
            panic!("{inputs:?}")
        };
        assert_eq!(summary.findings, 2);
        let mut sent: Vec<usize> = server.completions().iter().map(prompt_lines).collect();
        sent.sort_unstable();
        // Two chunks hold the lines, so each has half of them.
        assert_eq!(TYPOS_LINES.div_ceil(fits), 2);
        assert_eq!(sent, [TYPOS_LINES / 2, TYPOS_LINES.div_ceil(2)]);
    }

    #[test]
    fn a_recheck_through_a_server_that_does_not_say_its_size_warns_before_it_scans() {
        let server = FakeServer::llm(&["m"]);
        recheck_warns(
            &format!("[llm.srv]\nurl = \"{}\"\n", server.url),
            "warning: srv did not say its context size; set chunk_lines if it holds under 38k \
             tokens",
        );
    }

    #[test]
    fn a_recheck_through_an_entry_whose_cap_leaves_no_room_for_a_line_warns_before_it_scans() {
        // 16384 tokens shared by the default 2 jobs: 8192 a call, all of it the reply's.
        let server = FakeServer::llm_sized(&["m"], 16384);
        recheck_warns(
            &format!(
                "[llm.srv]\nurl = \"{}\"\n[llm.srv.request]\nmax_tokens = 8192\n",
                server.url
            ),
            "warning: srv's request.max_tokens (8192) leaves no room for lines in a call's 8192 \
             tokens, so each line is sent alone; lower it, or set shared_context = false or fewer \
             jobs",
        );
    }

    /// A recheck of typos.mkv's run through `srv@m` with `settings` sends `warning` once, as an
    /// `Input::Warned` before the scan's first step, and ends well.
    fn recheck_warns(settings: &str, warning: &str) {
        let (_dir, mut runner, rx, recheck_task) = rechecking("srv@m", settings);
        let Some(Input::Started { job, .. }) = runner.run(recheck_task) else {
            panic!()
        };
        assert!(job.is_ok(), "{job:?}");
        let inputs = until_ended(&rx);
        let warned = Input::Warned(warning.into());
        let at = |wanted: &dyn Fn(&Input) -> bool| inputs.iter().position(wanted);
        let first_warning = at(&|i| matches!(i, Input::Warned(_)));
        let first_step =
            at(&|i| matches!(i, Input::Scan(e) if !matches!(e, scan::Event::Waiting(_))));
        assert!(
            matches!((first_warning, first_step), (Some(w), Some(s)) if w < s),
            "{inputs:?}"
        );
        let warnings: Vec<&Input> = inputs
            .iter()
            .filter(|i| matches!(i, Input::Warned(_)))
            .collect();
        assert_eq!(warnings, [&warned]);
        assert!(
            matches!(inputs.last(), Some(Input::ScanEnded(JobEnd::Done(_)))),
            "{inputs:?}"
        );
    }

    // The status line names what a recheck waits on before it has a file to count.
    #[test]
    fn a_recheck_names_its_server_check_before_its_first_step() {
        let server = FakeServer::llm(&["m"]);
        let settings = format!("[llm.srv]\nurl = \"{}\"\n", server.url);
        let (_dir, mut runner, rx, recheck_task) = rechecking("srv@m", &settings);
        let Some(Input::Started { job, .. }) = runner.run(recheck_task) else {
            panic!()
        };
        assert!(job.is_ok(), "{job:?}");
        let inputs = until_ended(&rx);
        let queued = inputs
            .iter()
            .position(|i| matches!(i, Input::Scan(scan::Event::Queued(_))))
            .unwrap_or_else(|| panic!("{inputs:?}"));
        let waits: Vec<&Input> = inputs[..queued]
            .iter()
            .filter(|i| matches!(i, Input::Scan(scan::Event::Waiting(_))))
            .collect();
        let asking = Input::Scan(scan::Event::Waiting(Some(llm::Wait::Asking(format!(
            "srv: asking {} what it serves",
            server.url
        )))));
        assert_eq!(waits, [&asking, &Input::Scan(scan::Event::Waiting(None))]);
    }

    #[test]
    fn a_recheck_that_finds_no_server_ends_as_a_failed_scan() {
        let closed = closed_port_url();
        let settings = format!("[llm.srv]\nurl = \"{closed}\"\n");
        let (_dir, mut runner, rx, recheck_task) = rechecking("srv@m", &settings);
        let Some(Input::Started { job, .. }) = runner.run(recheck_task) else {
            panic!()
        };
        assert!(job.is_ok());
        // Nothing was queued or checked before the check failed, and its wait ended before the job.
        assert_eq!(
            until_ended(&rx),
            [
                Input::Scan(scan::Event::Waiting(Some(llm::Wait::Asking(format!(
                    "srv: asking {closed} what it serves"
                ))))),
                Input::Scan(scan::Event::Waiting(None)),
                Input::ScanEnded(JobEnd::Failed(format!(
                    "srv@m: nothing answering at {closed}: is the server running?"
                ))),
            ]
        );
    }

    /// The view `to` asks for, as the switch lane answers it on `rx`: its name and how many
    /// findings it has, or why it could not be read. The runner answers nothing at once.
    fn switched(
        runner: &mut Runner<Input>,
        rx: &mpsc::Receiver<Input>,
        to: Switch,
    ) -> Result<(String, usize), String> {
        assert_eq!(runner.run(Task::Switch { asked: 1, to }), None);
        match rx.recv_timeout(Duration::from_secs(30)).unwrap() {
            Input::Switched { result, .. } => {
                result.map(|run| (run.shown_name(), run.findings.len()))
            }
            other => panic!("{other:?}"),
        }
    }

    // When the runner could not open the switch lane's own connection, the first switch opens it;
    // when that fails too, the switch fails, saying why.
    #[test]
    fn a_switch_opens_its_own_connection_when_the_runner_could_not() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("subcheck.db");
        let mut store = Store::open_at(&db).unwrap();
        let header = scan_row("claude", &["eng"]).header;
        let name = store.begin_scan(&header, &[]).unwrap().name;
        let view_of = store_view(db, None);
        let run = view_of(&Switch::Selector(vec![name.clone()])).unwrap();
        assert_eq!(run.shown_name(), format!("run {name}"));
        let nowhere = dir.path().join("no-such-dir").join("subcheck.db");
        let view_of = store_view(nowhere.clone(), None);
        let said = format!("{:#}", view_of(&Switch::Selector(vec![name])).unwrap_err());
        assert!(
            said.starts_with(&format!("opening {}: ", nowhere.display())),
            "{said}"
        );
    }

    // As `Session::open` reads its selector: a run by its name; a path on disk as a path, with
    // what is recorded under it or, with nothing, why; or why there is no such run.
    #[test]
    fn a_selector_opens_the_view_its_words_select_or_says_why_not() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::open_at(&dir.path().join("subcheck.db")).unwrap();
        let header = crate::store::RunHeader {
            started: jiff::Timestamp::UNIX_EPOCH,
            backend: "claude".into(),
            command: vec![],
            prompt_version: 1,
            version: "0".into(),
            langs: vec!["eng".into()],
            asr_backend: None,
        };
        let name = store.begin_scan(&header, &[]).unwrap().name;
        // A file on disk, a finding recorded in it.
        let file = dir.path().join("E01.mkv");
        std::fs::write(&file, "1").unwrap();
        let path = file.to_string_lossy().into_owned();
        let scan = store
            .begin_scan(&header, std::slice::from_ref(&file))
            .unwrap();
        let record = crate::store::FileRecord {
            path: path.clone(),
            ..model::tests_support::file(1)
        };
        let attempt = crate::store::Attempt {
            scan: scan.id,
            path: &record.path,
            size: record.size,
            mtime: record.mtime,
            tracks: &record.tracks,
            truncated: None,
            at: jiff::Timestamp::UNIX_EPOCH,
        };
        let made = crate::store::Made {
            with: crate::store::CheckedWith::new("claude", &["eng".into()], 1),
            lines: 1,
            findings: vec![crate::store::Finding {
                file: path.clone(),
                ..model::tests_support::finding(0, 1, "a", "b", 0)
            }],
        };
        store.save(&attempt, vec![made]).unwrap();
        let (tx, rx) = mpsc::channel::<Input>();
        let mut runner = Runner::new(store, dir.path().join("state"), tx);
        let mut open = |words: Vec<String>| switched(&mut runner, &rx, Switch::Selector(words));
        assert_eq!(open(vec![name.clone()]), Ok((format!("run {name}"), 0)));
        assert_eq!(open(vec![path]), Ok(("E01.mkv".to_string(), 1)));
        let folder = dir.path().join("empty");
        std::fs::create_dir(&folder).unwrap();
        let folder = folder.to_string_lossy().into_owned();
        let said = open(vec![folder.clone()]).unwrap_err();
        assert!(said.starts_with("nothing recorded under "), "{said}");
        assert!(said.contains(&folder), "{said}");
        assert_eq!(open(vec!["nope".into()]), Err("no run named nope".into()));
    }

    #[test]
    fn a_check_again_into_a_run_that_came_by_import_is_refused_before_it_is_asked() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::open_at(&dir.path().join("subcheck.db")).unwrap();
        let path = "/m/E01.mkv".to_string();
        for (label, refused) in [("cmd:mine", false), ("imported cmd:mine", true)] {
            let header = scan_row(label, &["eng"]).header;
            let scan = store.begin_scan(&header, &[PathBuf::from(&path)]).unwrap();
            let (tx, _rx) = mpsc::channel::<Input>();
            let mut runner = Runner::new(store.reopen().unwrap(), dir.path().join("state"), tx);
            let run = Some(scan.name.clone());
            let found = runner.run(Task::FindRun {
                path: path.clone(),
                run,
            });
            let Some(Input::RunFound { found, .. }) = found else {
                panic!("no answer");
            };
            match found {
                Ok((name, _)) => assert!(!refused && name == scan.name),
                Err(why) => assert!(refused && why.contains("came by import"), "{why}"),
            }
        }
    }

    // A folder not on disk, as a share not mounted is: by its path it opens, and as a selector's
    // word too, a word with a separator in it being a path.
    #[test]
    fn a_folder_opens_by_its_path_whether_or_not_it_is_on_disk() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::open_at(&dir.path().join("subcheck.db")).unwrap();
        let header = crate::store::RunHeader {
            started: jiff::Timestamp::UNIX_EPOCH,
            backend: "claude".into(),
            command: vec![],
            prompt_version: 1,
            version: "0".into(),
            langs: vec!["eng".into()],
            asr_backend: None,
        };
        let record = model::tests_support::file(1);
        let scan = store
            .begin_scan(&header, &[PathBuf::from(&record.path)])
            .unwrap();
        let attempt = crate::store::Attempt {
            scan: scan.id,
            path: &record.path,
            size: record.size,
            mtime: record.mtime,
            tracks: &record.tracks,
            truncated: None,
            at: jiff::Timestamp::UNIX_EPOCH,
        };
        let made = crate::store::Made {
            with: crate::store::CheckedWith::new("claude", &["eng".into()], 1),
            lines: 1,
            findings: vec![model::tests_support::finding(0, 1, "a", "b", 0)],
        };
        store.save(&attempt, vec![made]).unwrap();
        let (tx, rx) = mpsc::channel::<Input>();
        let mut runner = Runner::new(store, dir.path().join("state"), tx);
        let folder = "/m/K-On!".to_string();
        assert!(!Path::new(&folder).exists());
        let mut open = |to: Switch| switched(&mut runner, &rx, to);
        assert_eq!(
            open(Switch::Folder(folder.clone())),
            Ok(("K-On!".to_string(), 1))
        );
        assert_eq!(
            open(Switch::Selector(vec![folder])),
            Ok(("K-On!".to_string(), 1))
        );
        let said = open(Switch::Folder("/m/Nothing".into())).unwrap_err();
        assert_eq!(said, "nothing recorded under '/m/Nothing'");
    }

    #[test]
    fn a_runner_on_a_channel_of_inputs_gets_its_jobs_inputs_there() {
        // As a UI with no messages of its own would have it: inputs alone on the channel.
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open_at(&dir.path().join("subcheck.db")).unwrap();
        let (tx, rx) = mpsc::channel::<Input>();
        let mut runner = Runner::new(store, dir.path().join("state"), tx);
        let task = Task::StartApply {
            run: Run::default(),
            mode: apply::Mode::DryRun,
            karaoke: false,
        };
        assert_eq!(runner.run(task), Some(Input::ApplyStarted(Ok(()))));
        // Apply's thread then holds the channel's last sender, so a lost send fails here at once.
        drop(runner);
        // Nothing accepted: the apply ends at once, and says so from its thread.
        assert_eq!(
            rx.recv_timeout(Duration::from_mins(1)).unwrap(),
            Input::ApplyEnded(JobEnd::Done(apply::Summary::default()))
        );
    }

    #[test]
    fn the_runners_job_flag_is_the_one_its_job_stops_by() {
        let server = FakeServer::llm(&["m"]);
        let settings = format!(
            "[llm.srv]\nurl = \"{}\"\njobs = 1\nchunk_lines = 1\n",
            server.url
        );
        let (_dir, mut runner, rx, recheck_task) = rechecking("srv@m", &settings);
        // No job yet, so no flag.
        assert!(runner.job_cancel().is_none());
        // Set before the job's first step, as a session's end can: the job checks nothing.
        let Some(Input::Started { job, .. }) = runner.run(recheck_task) else {
            panic!()
        };
        assert!(job.is_ok(), "{job:?}");
        runner
            .job_cancel()
            .expect("the recheck's flag")
            .store(true, Ordering::Release);
        let ended = loop {
            if let Input::ScanEnded(ended) = rx.recv_timeout(Duration::from_secs(30)).unwrap() {
                break ended;
            }
        };
        assert!(
            matches!(ended, JobEnd::Cancelled(ref s) if s.checked + s.failed < s.files),
            "{ended:?}"
        );
    }

    #[test]
    fn runner_cancel_job_sets_flag_for_running_recheck_and_apply() {
        use std::sync::Condvar;
        use std::sync::atomic::AtomicUsize;

        use crate::test_support::{Reply, chat_reply, models_reply};

        // 1. Recheck blocked on chunk 2: CancelJob flips flag, unblocks, ends Cancelled.
        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        let gate_server = Arc::clone(&gate);
        let calls = AtomicUsize::new(0);
        let server = FakeServer::start(move |r| match (r.method.as_str(), r.path.as_str()) {
            ("GET", "/v1/models") => models_reply(&["m"]),
            ("POST", "/v1/chat/completions") => {
                if calls.fetch_add(1, Ordering::SeqCst) >= 1 {
                    let (lock, cvar) = &*gate_server;
                    let guard = lock.lock().unwrap();
                    let _ = cvar.wait_timeout_while(guard, Duration::from_secs(5), |go| !*go);
                }
                chat_reply("NONE")
            }
            _ => Reply::status(404, "{}"),
        });
        let settings = format!(
            "[llm.srv]\nurl = \"{}\"\njobs = 1\nchunk_lines = 1\n",
            server.url
        );
        let (_dir, mut runner, rx, recheck_task) = rechecking("srv@m", &settings);
        assert_eq!(runner.run(Task::CancelJob), None);

        let Some(Input::Started { job, .. }) = runner.run(recheck_task) else {
            panic!()
        };
        assert!(job.is_ok(), "{job:?}");
        loop {
            let input = rx.recv_timeout(Duration::from_secs(30)).unwrap();
            if matches!(
                input,
                Input::Scan(scan::Event::Asking {
                    answered: 1,
                    chunks: 4,
                    ..
                })
            ) {
                break;
            }
        }
        assert_eq!(runner.run(Task::CancelJob), None);
        {
            let (lock, cvar) = &*gate;
            *lock.lock().unwrap() = true;
            cvar.notify_all();
        }
        let scan_ended = loop {
            if let Input::ScanEnded(ended) = rx.recv_timeout(Duration::from_secs(30)).unwrap() {
                break ended;
            }
        };
        assert!(
            matches!(scan_ended, JobEnd::Cancelled(ref s) if s.checked == 0 && s.failed == 0),
            "{scan_ended:?}"
        );

        // 2. StartApply + CancelJob flips flag and emits Cancelled or Done (never Failed).
        let apply_dir = tempfile::tempdir().unwrap();
        let run = accepted_apply_run(apply_dir.path(), 6);
        let apply_store = Store::open_at(&apply_dir.path().join("subcheck.db")).unwrap();
        let (tx3, rx3) = mpsc::channel::<Input>();
        let mut runner3 = Runner::new(apply_store, apply_dir.path().join("state"), tx3);
        let started = runner3.run(Task::StartApply {
            run,
            mode: apply::Mode::DryRun,
            karaoke: false,
        });
        assert_eq!(started, Some(Input::ApplyStarted(Ok(()))));
        assert_eq!(runner3.run(Task::CancelJob), None);
        assert!(
            runner3
                .active_cancel
                .as_ref()
                .is_some_and(|f: &Arc<AtomicBool>| f.load(Ordering::Acquire))
        );
        let apply_ended = loop {
            if let Input::ApplyEnded(ended) = rx3.recv_timeout(Duration::from_secs(30)).unwrap() {
                break ended;
            }
        };
        assert!(
            matches!(apply_ended, JobEnd::Cancelled(_) | JobEnd::Done(_)),
            "{apply_ended:?}"
        );
    }

    #[test]
    fn runner_cancel_job_stops_recheck_during_ready_before_completions() {
        use std::sync::Condvar;

        use crate::test_support::{Reply, chat_reply, models_reply};

        let ready_gate = Arc::new((Mutex::new(false), Condvar::new()));
        let ready_server = Arc::clone(&ready_gate);
        let server = FakeServer::start(move |r| match (r.method.as_str(), r.path.as_str()) {
            ("GET", "/v1/models") => {
                let (lock, cvar) = &*ready_server;
                let guard = lock.lock().unwrap();
                let _ = cvar.wait_timeout_while(guard, Duration::from_secs(5), |go| !*go);
                models_reply(&["m"])
            }
            ("POST", "/v1/chat/completions") => chat_reply("NONE"),
            _ => Reply::status(404, "{}"),
        });
        let settings = format!(
            "[llm.srv]\nurl = \"{}\"\njobs = 1\nchunk_lines = 1\n",
            server.url
        );
        let (_dir, mut runner, rx, recheck_task) = rechecking("srv@m", &settings);
        let Some(Input::Started { job, .. }) = runner.run(recheck_task) else {
            panic!()
        };
        assert!(job.is_ok(), "{job:?}");
        loop {
            let input = rx.recv_timeout(Duration::from_secs(30)).unwrap();
            if matches!(input, Input::Scan(scan::Event::Waiting(Some(_)))) {
                break;
            }
        }
        assert_eq!(runner.run(Task::CancelJob), None);
        {
            let (lock, cvar) = &*ready_gate;
            *lock.lock().unwrap() = true;
            cvar.notify_all();
        }
        let scan_ended = loop {
            if let Input::ScanEnded(ended) = rx.recv_timeout(Duration::from_secs(30)).unwrap() {
                break ended;
            }
        };
        assert!(matches!(scan_ended, JobEnd::Cancelled(_)), "{scan_ended:?}");
        assert_eq!(server.completions().len(), 0);
    }

    #[test]
    fn failed_start_recheck_and_apply_clear_stale_active_cancel() {
        let dir = tempfile::tempdir().unwrap();
        let db_dir = dir.path().join("db");
        std::fs::create_dir(&db_dir).unwrap();
        let store = Store::open_at(&db_dir.join("subcheck.db")).unwrap();
        let (tx, _rx) = mpsc::channel::<Input>();
        let mut runner = Runner::new(store, dir.path().join("state"), tx);

        let stale_recheck = Arc::new(AtomicBool::new(false));
        runner.active_cancel = Some(Arc::clone(&stale_recheck));
        let input = runner.run(Task::Recheck {
            run: "r".into(),
            paths: vec![
                dir.path()
                    .join("missing.mkv")
                    .to_string_lossy()
                    .into_owned(),
            ],
        });
        assert!(matches!(input, Some(Input::Started { job: Err(_), .. })));
        assert!(runner.active_cancel.is_none());
        assert_eq!(runner.run(Task::CancelJob), None);
        assert!(!stale_recheck.load(Ordering::Acquire));

        let stale_apply = Arc::new(AtomicBool::new(false));
        runner.active_cancel = Some(Arc::clone(&stale_apply));
        std::fs::remove_dir_all(&db_dir).unwrap();
        let input = runner.run(Task::StartApply {
            run: Run::default(),
            mode: apply::Mode::DryRun,
            karaoke: false,
        });
        assert!(matches!(input, Some(Input::ApplyStarted(Err(_)))));
        assert!(runner.active_cancel.is_none());
        assert_eq!(runner.run(Task::CancelJob), None);
        assert!(!stale_apply.load(Ordering::Acquire));

        let stale_target = Arc::new(AtomicBool::new(false));
        runner.active_cancel = Some(Arc::clone(&stale_target));
        let input = runner.run(Task::StartApplyTarget {
            target: ApplyTarget::Folder("/m/Show".into()),
            mode: apply::Mode::DryRun,
            karaoke: false,
        });
        assert!(matches!(
            input,
            Some(Input::ApplyPrepared(ApplyPrepared::Failed(_)))
        ));
        assert!(runner.active_cancel.is_none());
        assert_eq!(runner.run(Task::CancelJob), None);
        assert!(!stale_target.load(Ordering::Acquire));
    }

    #[test]
    fn runner_start_apply_target_loads_folder_and_supports_cancel_job() {
        let dir = tempfile::tempdir().unwrap();
        let show = dir.path().join("Show");
        std::fs::create_dir_all(&show).unwrap();
        let _ = accepted_apply_run(&show, 4);
        let store = Store::open_at(&show.join("subcheck.db")).unwrap();
        let (tx, rx) = mpsc::channel::<Input>();
        let mut runner = Runner::new(store, dir.path().join("state"), tx);

        let result = runner.run(Task::StartApplyTarget {
            target: ApplyTarget::Folder(show.to_string_lossy().into_owned()),
            mode: apply::Mode::DryRun,
            karaoke: false,
        });
        assert_eq!(result, None);
        assert_eq!(runner.run(Task::CancelJob), None);
        assert!(
            runner
                .active_cancel
                .as_ref()
                .is_some_and(|f: &Arc<AtomicBool>| f.load(Ordering::Acquire))
        );

        let prepared = rx.recv_timeout(Duration::from_secs(30)).unwrap();
        assert!(matches!(
            prepared,
            Input::ApplyPrepared(ApplyPrepared::Run { .. } | ApplyPrepared::Cancelled)
        ));
        if matches!(prepared, Input::ApplyPrepared(ApplyPrepared::Run { .. })) {
            let ended = loop {
                if let Input::ApplyEnded(ended) = rx.recv_timeout(Duration::from_secs(30)).unwrap()
                {
                    break ended;
                }
            };
            assert!(
                matches!(ended, JobEnd::Cancelled(_) | JobEnd::Done(_)),
                "{ended:?}"
            );
        }
    }

    fn accepted_apply_run(dir: &Path, episodes: usize) -> Run {
        let mut store = Store::open_at(&dir.join("subcheck.db")).unwrap();
        let header = scan_row("claude", &["eng"]).header;
        let mut files = Vec::new();
        for i in 1..=episodes {
            let file = dir.join(format!("E{i:02}.mkv"));
            std::fs::copy(crate::test_support::fixture("typos.mkv"), &file).unwrap();
            files.push(file);
        }
        let scan = store.begin_scan(&header, &files).unwrap();
        let checked_with = crate::store::CheckedWith::new("claude", &["eng".into()], 1);
        for file in &files {
            let path = file.to_string_lossy().into_owned();
            let finding = crate::store::Finding {
                file: path.clone(),
                ..model::tests_support::finding(0, 1, "befor", "before", 0)
            };
            let saved = store
                .save(
                    &crate::store::Attempt {
                        scan: scan.id,
                        path: &path,
                        size: 1,
                        mtime: jiff::Timestamp::UNIX_EPOCH,
                        tracks: &[],
                        truncated: None,
                        at: jiff::Timestamp::UNIX_EPOCH,
                    },
                    vec![crate::store::Made {
                        with: checked_with.clone(),
                        lines: 4,
                        findings: vec![finding],
                    }],
                )
                .unwrap();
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
        store.run_view(&scan).unwrap()
    }

    #[test]
    fn recheck_runs_asr_only_when_original_scan_used_asr() {
        let settings = Settings::parse(
            Path::new("/c/config.toml"),
            "[asr]\nenabled = true\ncommand = \"my-asr\"\n",
        )
        .unwrap();
        let make_row = |backend: &str, asr_backend: Option<&str>| ScanRow {
            id: 1,
            name: "r1".into(),
            header: crate::store::RunHeader {
                started: jiff::Timestamp::UNIX_EPOCH,
                backend: backend.into(),
                command: vec![],
                prompt_version: 1,
                version: "0.1.0".into(),
                langs: vec!["eng".into()],
                asr_backend: asr_backend.map(str::to_owned),
            },
        };

        let llm_only = recheck_options(&make_row("claude", None), "r1", &settings).unwrap();
        assert!(llm_only.asr.is_none());

        let llm_asr =
            recheck_options(&make_row("claude", Some("cmd:my-asr")), "r1", &settings).unwrap();
        assert_eq!(
            llm_asr.asr.as_ref().map(|a| a.mode),
            Some(crate::asr::AsrMode::WithLlm)
        );

        let asr_only =
            recheck_options(&make_row("asr", Some("cmd:my-asr")), "r1", &settings).unwrap();
        assert_eq!(
            asr_only.asr.as_ref().map(|a| a.mode),
            Some(crate::asr::AsrMode::AsrOnly)
        );
    }
}
