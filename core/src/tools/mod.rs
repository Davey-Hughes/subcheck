//! Standalone diagnostic and utility tools shared by the CLI and GUI: MKV discovery and
//! labelling, timing checks, and subtitle extraction.

pub mod audio;
pub mod extract;
pub mod retime;
pub mod timing;

use std::collections::{HashMap, VecDeque};
use std::panic::{self, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError};

use crate::asr::PlaceConfig;
use crate::asr::provider::AsrProvider;
use crate::review::jobs::panic_text;
use crate::{group, scan, store};
#[cfg(test)]
use std::ffi::OsString;

/// One discovered MKV file and its disambiguated display label.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LabelledFile {
    pub path: PathBuf,
    pub label: String,
}

/// Result of expanding input file/directory arguments into MKV files.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DiscoveredFiles {
    pub files: Vec<LabelledFile>,
    pub warnings: Vec<String>,
    pub errors: Vec<String>,
}

/// Discovery stopped early because cancellation was requested.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cancelled;

/// Expand `paths` into sorted, deduplicated MKV files with disambiguated labels, stopping early
/// with `Err(Cancelled)` if `cancel` becomes true.
pub fn discover_mkv_files(
    paths: &[PathBuf],
    cancel: &AtomicBool,
) -> Result<DiscoveredFiles, Cancelled> {
    let mut warnings = Vec::new();
    let mut errors = Vec::new();
    let mut files = Vec::new();
    for p in paths {
        if cancel.load(Ordering::Acquire) {
            return Err(Cancelled);
        }
        match scan::mkv_files_until(std::slice::from_ref(p), cancel) {
            Ok(None) => return Err(Cancelled),
            Ok(Some((found, w))) => {
                warnings.extend(w);
                let root = store::absolute(p).ok().filter(|r| r.is_dir());
                files.extend(found.into_iter().map(|f| {
                    let (short, long) = timing_labels(p, root.as_deref(), &f);
                    (f, short, long)
                }));
            }
            Err(e) => {
                errors.push(e.to_string());
            }
        }
    }
    if cancel.load(Ordering::Acquire) {
        return Err(Cancelled);
    }
    // By path; a file reached through two arguments keeps the same label whatever their order.
    files.sort();
    files.dedup_by(|a, b| a.0 == b.0);
    Ok(DiscoveredFiles {
        files: labelled(files),
        warnings,
        errors,
    })
}

/// Each file under its short label, or under its long one when another file has the same short
/// label. The short labels are counted once: looking through the whole list for each file's
/// namesakes took the square of a library's size.
fn labelled(files: Vec<(PathBuf, String, String)>) -> Vec<LabelledFile> {
    let mut named: HashMap<&str, usize> = HashMap::new();
    for (_, short, _) in &files {
        *named.entry(short).or_default() += 1;
    }
    let alike: Vec<bool> = files
        .iter()
        .map(|(_, short, _)| named[short.as_str()] > 1)
        .collect();
    files
        .into_iter()
        .zip(alike)
        .map(|((path, short, long), alike)| LabelledFile {
            path,
            label: if alike { long } else { short },
        })
        .collect()
}

/// How a file's block is headed: its path below the directory argument it was found under (`root`),
/// so two seasons' `01.mkv` can be told apart, or its name when the argument named the file. Second,
/// its path as given, for when two files in the run would share that.
fn timing_labels(arg: &Path, root: Option<&Path>, file: &Path) -> (String, String) {
    let below = root.and_then(|r| file.strip_prefix(r).ok());
    let short = below.map_or_else(
        || PathBuf::from(file.file_name().unwrap_or(file.as_os_str())),
        Path::to_path_buf,
    );
    let long = below.map_or_else(|| arg.to_path_buf(), |b| arg.join(b));
    (
        short.to_string_lossy().into_owned(),
        long.to_string_lossy().into_owned(),
    )
}

/// What `run` answers, or what its panic said as the error it already has a place for. For the
/// calls a GUI makes straight across the FFI (listing a file's tracks, extracting one): those have
/// no worker to catch a panic, and one that crosses the boundary ends the macOS app, whose
/// wrapper for a call that cannot throw traps on it. `what` names what was being done.
pub fn caught<T>(what: &str, run: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    panic::catch_unwind(AssertUnwindSafe(run))
        .unwrap_or_else(|panic| Err(format!("{what} panicked: {}", panic_text(panic.as_ref()))))
}

/// What a streaming [`ToolRun`] executes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToolRequest {
    Timing {
        paths: Vec<PathBuf>,
        langs: Vec<String>,
    },
    Audio {
        paths: Vec<PathBuf>,
    },
    Retime {
        paths: Vec<PathBuf>,
        langs: Vec<String>,
    },
}

/// Events emitted in order by [`ToolRun::next_event`].
#[derive(Debug, Clone, PartialEq)]
#[allow(clippy::large_enum_variant)]
pub enum ToolEvent {
    Started {
        total: usize,
        warnings: Vec<String>,
        errors: Vec<String>,
    },
    TimingFile {
        done: usize,
        total: usize,
        report: timing::FileTimingReport,
    },
    AudioFile {
        done: usize,
        total: usize,
        report: audio::FileAudioReport,
    },
    RetimeFile {
        done: usize,
        total: usize,
        report: retime::FileRetimeReport,
    },
    Finished {
        cancelled: bool,
        failed: usize,
    },
}

struct EventQueue {
    events: VecDeque<ToolEvent>,
    worker_done: bool,
    closed: bool,
}

/// Cancellable streaming runner for read-only tool jobs.
pub struct ToolRun {
    state: Arc<(Mutex<EventQueue>, Condvar)>,
    scope: Arc<group::CancelScope>,
}

impl ToolRun {
    /// Start executing `req` on a detached background worker thread.
    pub fn start(req: ToolRequest) -> Self {
        Self::start_with(move |scope, state| run_request(&req, &scope, &state))
    }

    #[cfg(test)]
    pub(crate) fn start_audio_with_ffmpeg(paths: Vec<PathBuf>, ffmpeg: OsString) -> Self {
        Self::start_with(move |scope, state| run_audio(&paths, &ffmpeg, &scope, &state))
    }

    #[cfg(test)]
    pub(crate) fn start_retime_with(
        paths: Vec<PathBuf>,
        langs: Vec<String>,
        ffmpeg: OsString,
        provider: Box<dyn AsrProvider>,
        cfg: PlaceConfig,
    ) -> Self {
        Self::start_with(move |scope, state| {
            run_retime_with(
                &paths,
                &langs,
                &ffmpeg,
                provider.as_ref(),
                &cfg,
                &scope,
                &state,
            );
        })
    }

    fn start_with(
        worker: impl FnOnce(Arc<group::CancelScope>, Arc<(Mutex<EventQueue>, Condvar)>) + Send + 'static,
    ) -> Self {
        let state = Arc::new((
            Mutex::new(EventQueue {
                events: VecDeque::new(),
                worker_done: false,
                closed: false,
            }),
            Condvar::new(),
        ));
        let scope = Arc::new(group::CancelScope::new());
        let worker_state = Arc::clone(&state);
        let worker_scope = Arc::clone(&scope);

        // Detached on purpose: MKV reads on a stalled mount cannot be interrupted mid-syscall,
        // so close() / Drop must never join the worker thread.
        let spawned = std::thread::Builder::new()
            .name("subcheck-tool".into())
            .spawn(move || {
                let state_for_panic = Arc::clone(&worker_state);
                // The last resort: a panic while a file is checked is caught in `run_files`, which
                // reports it against the file and goes on. One that reaches here ends the run.
                let panicked = panic::catch_unwind(AssertUnwindSafe(move || {
                    worker(worker_scope, worker_state);
                }))
                .is_err();
                if panicked {
                    push_event(
                        &state_for_panic,
                        ToolEvent::Finished {
                            cancelled: false,
                            failed: 1,
                        },
                    );
                }
                finish_queue(&state_for_panic);
            });

        if let Err(e) = spawned {
            push_event(
                &state,
                ToolEvent::Started {
                    total: 0,
                    warnings: Vec::new(),
                    errors: vec![format!("starting tool thread: {e}")],
                },
            );
            push_event(
                &state,
                ToolEvent::Finished {
                    cancelled: false,
                    failed: 1,
                },
            );
            finish_queue(&state);
        }

        Self { state, scope }
    }

    /// Block until the next event is ready, returning `None` once finished or closed.
    pub fn next_event(&self) -> Option<ToolEvent> {
        let (lock, cv) = &*self.state;
        let mut guard = lock.lock().unwrap_or_else(PoisonError::into_inner);
        loop {
            if guard.closed {
                return None;
            }
            if let Some(event) = guard.events.pop_front() {
                return Some(event);
            }
            if guard.worker_done {
                return None;
            }
            guard = cv.wait(guard).unwrap_or_else(PoisonError::into_inner);
        }
    }

    /// Request cancellation before remaining files or in-flight subprocesses finish.
    pub fn cancel(&self) {
        self.scope.cancel();
    }

    /// Cancel and unblock any waiting `next_event()` immediately without joining the worker.
    pub fn close(&self) {
        self.scope.cancel();
        let (lock, cv) = &*self.state;
        let mut guard = lock.lock().unwrap_or_else(PoisonError::into_inner);
        guard.closed = true;
        cv.notify_all();
    }
}

fn push_event(state: &(Mutex<EventQueue>, Condvar), event: ToolEvent) {
    let (lock, cv) = state;
    let mut guard = lock.lock().unwrap_or_else(PoisonError::into_inner);
    if guard.closed {
        return;
    }
    guard.events.push_back(event);
    cv.notify_all();
}

fn finish_queue(state: &(Mutex<EventQueue>, Condvar)) {
    let (lock, cv) = state;
    let mut guard = lock.lock().unwrap_or_else(PoisonError::into_inner);
    guard.worker_done = true;
    cv.notify_all();
}

fn run_request(
    req: &ToolRequest,
    scope: &group::CancelScope,
    state: &(Mutex<EventQueue>, Condvar),
) {
    match req {
        ToolRequest::Timing { paths, langs } => run_timing(paths, langs, scope, state),
        ToolRequest::Audio { paths } => {
            run_audio(paths, std::ffi::OsStr::new("ffmpeg"), scope, state);
        }
        ToolRequest::Retime { paths, langs } => run_retime(paths, langs, scope, state),
    }
}

fn push_setup_error(state: &(Mutex<EventQueue>, Condvar), err: String) {
    push_event(
        state,
        ToolEvent::Started {
            total: 0,
            warnings: Vec::new(),
            errors: vec![err],
        },
    );
    push_event(
        state,
        ToolEvent::Finished {
            cancelled: false,
            failed: 1,
        },
    );
}

/// Runs `on_file` on each file under `paths` and queues the event it makes. A file whose `on_file`
/// panics counts as one failure and gets the event `on_panic` makes of what the panic said (the
/// file's error report), and the run goes on to the next file: one file that trips a bug must not
/// hide the files after it.
fn run_files(
    paths: &[PathBuf],
    scope: &group::CancelScope,
    state: &(Mutex<EventQueue>, Condvar),
    on_panic: fn(&LabelledFile, usize, usize, String) -> ToolEvent,
    mut on_file: impl FnMut(&LabelledFile, usize, usize, &mut usize) -> Option<ToolEvent>,
) {
    let Ok(discovered) = discover_mkv_files(paths, scope.flag()) else {
        push_event(
            state,
            ToolEvent::Finished {
                cancelled: true,
                failed: 0,
            },
        );
        return;
    };

    let total = discovered.files.len();
    let mut failed = discovered.errors.len();
    push_event(
        state,
        ToolEvent::Started {
            total,
            warnings: discovered.warnings,
            errors: discovered.errors,
        },
    );

    let mut cancelled = false;
    for (idx, item) in discovered.files.iter().enumerate() {
        if scope.is_cancelled() {
            cancelled = true;
            break;
        }
        let failed_before = failed;
        let ran = panic::catch_unwind(AssertUnwindSafe(|| {
            on_file(item, idx + 1, total, &mut failed)
        }));
        let event = match ran {
            Ok(Some(event)) => event,
            Ok(None) => {
                cancelled = true;
                break;
            }
            Err(panic) => {
                // Once, whether or not `on_file` had counted the file before it panicked.
                failed = failed_before + 1;
                let said = format!("the check panicked: {}", panic_text(panic.as_ref()));
                on_panic(item, idx + 1, total, said)
            }
        };
        push_event(state, event);
    }

    push_event(state, ToolEvent::Finished { cancelled, failed });
}

/// A file's event when checking it panicked: its error report, as a failed read gets.
fn audio_panicked(item: &LabelledFile, done: usize, total: usize, error: String) -> ToolEvent {
    ToolEvent::AudioFile {
        done,
        total,
        report: audio::report_from_error(&item.path, &item.label, error),
    }
}

/// [`audio_panicked`], for retime.
fn retime_panicked(item: &LabelledFile, done: usize, total: usize, error: String) -> ToolEvent {
    ToolEvent::RetimeFile {
        done,
        total,
        report: retime::report_from_error(&item.path, &item.label, error),
    }
}

/// [`audio_panicked`], for timing.
fn timing_panicked(item: &LabelledFile, done: usize, total: usize, error: String) -> ToolEvent {
    ToolEvent::TimingFile {
        done,
        total,
        report: timing::report_from_error(&item.path, &item.label, error),
    }
}

fn run_audio(
    paths: &[PathBuf],
    ffmpeg: &std::ffi::OsStr,
    scope: &group::CancelScope,
    state: &(Mutex<EventQueue>, Condvar),
) {
    if scope.is_cancelled() {
        push_event(
            state,
            ToolEvent::Finished {
                cancelled: true,
                failed: 0,
            },
        );
        return;
    }
    if let Err(err) = crate::audio::decode::check(ffmpeg) {
        push_setup_error(state, err);
        return;
    }
    let on_file = |item: &LabelledFile, done, total, failed: &mut usize| {
        let report = match audio::analyze_file_until(&item.path, ffmpeg, scope) {
            Ok(Some(analyzed)) => audio::report_from_analyzed(&item.path, &item.label, &analyzed),
            Ok(None) => return None,
            Err(e) => {
                *failed += 1;
                audio::report_from_error(&item.path, &item.label, format!("{e:#}"))
            }
        };
        Some(ToolEvent::AudioFile {
            done,
            total,
            report,
        })
    };
    run_files(paths, scope, state, audio_panicked, on_file);
}

fn run_retime(
    paths: &[PathBuf],
    langs: &[String],
    scope: &group::CancelScope,
    state: &(Mutex<EventQueue>, Condvar),
) {
    if scope.is_cancelled() {
        push_event(
            state,
            ToolEvent::Finished {
                cancelled: true,
                failed: 0,
            },
        );
        return;
    }
    let prepared = match retime::prepare(None, "preview ASR retiming") {
        Ok(p) => p,
        Err(err) => {
            push_setup_error(state, err);
            return;
        }
    };
    run_retime_with(
        paths,
        langs,
        prepared.ffmpeg.as_os_str(),
        prepared.provider.as_ref(),
        &prepared.cfg,
        scope,
        state,
    );
}

fn run_retime_with(
    paths: &[PathBuf],
    langs: &[String],
    ffmpeg: &std::ffi::OsStr,
    provider: &dyn AsrProvider,
    cfg: &PlaceConfig,
    scope: &group::CancelScope,
    state: &(Mutex<EventQueue>, Condvar),
) {
    let on_file = |item: &LabelledFile, done, total, failed: &mut usize| {
        let report = match crate::asr::run::analyze_file_until(
            &item.path, langs, ffmpeg, provider, cfg, scope,
        ) {
            Ok(Some(analyzed)) => {
                if analyzed
                    .notes
                    .iter()
                    .any(|n| matches!(n, crate::asr::run::TrackNote::ReadFailed { .. }))
                {
                    *failed += 1;
                }
                retime::report_from_analyzed(&item.path, &item.label, &analyzed)
            }
            Ok(None) => return None,
            Err(e) => {
                *failed += 1;
                retime::report_from_error(&item.path, &item.label, e)
            }
        };
        Some(ToolEvent::RetimeFile {
            done,
            total,
            report,
        })
    };
    run_files(paths, scope, state, retime_panicked, on_file);
}

fn run_timing(
    paths: &[PathBuf],
    langs: &[String],
    scope: &group::CancelScope,
    state: &(Mutex<EventQueue>, Condvar),
) {
    let on_file = |item: &LabelledFile, done, total, failed: &mut usize| {
        let report = match timing::analyze_file(&item.path, langs) {
            Ok(analyzed) => {
                if analyzed.unread {
                    *failed += 1;
                }
                timing::report_from_analyzed(&item.path, &item.label, &analyzed)
            }
            Err(e) => {
                *failed += 1;
                timing::report_from_error(&item.path, &item.label, format!("{e:#}"))
            }
        };
        Some(ToolEvent::TimingFile {
            done,
            total,
            report,
        })
    };
    run_files(paths, scope, state, timing_panicked, on_file);
}

impl Drop for ToolRun {
    fn drop(&mut self) {
        self.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::fixture;
    use std::path::Path;
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    fn copy_seasons() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        for (season, episode) in [("Season 1", "01"), ("Season 2", "01"), ("Season 2", "02")] {
            std::fs::create_dir_all(dir.path().join(season)).unwrap();
            let to = dir.path().join(season).join(format!("{episode}.mkv"));
            std::fs::copy(fixture("timing.mkv"), to).unwrap();
        }
        dir
    }

    #[test]
    fn discover_mkv_files_disambiguates_dedups_records_errors_and_cancels() {
        let dir = copy_seasons();
        let p1 = dir.path().join("Season 1/01.mkv");
        let p2 = dir.path().join("Season 2/01.mkv");
        let p3 = dir.path().join("Season 2/02.mkv");
        let missing = dir.path().join("missing.mkv");

        let discovered = discover_mkv_files(
            &[p1.clone(), p2.clone(), p3.clone(), missing.clone()],
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(discovered.warnings, [] as [String; 0]);
        assert_eq!(discovered.errors.len(), 1);
        assert!(
            discovered.errors[0].contains("missing.mkv"),
            "{:?}",
            discovered.errors
        );

        let labels: Vec<&str> = discovered.files.iter().map(|f| f.label.as_str()).collect();
        assert_eq!(labels.len(), 3);
        assert!(
            labels.contains(&p1.to_string_lossy().as_ref()),
            "{labels:?}"
        );
        assert!(
            labels.contains(&p2.to_string_lossy().as_ref()),
            "{labels:?}"
        );
        assert!(labels.contains(&"02.mkv"), "{labels:?}");

        // Overlapping arguments (file + directory) deduplicate and stay order-independent.
        let cwd_a = discover_mkv_files(
            &[p1.clone(), dir.path().to_path_buf()],
            &AtomicBool::new(false),
        )
        .unwrap();
        let cwd_b = discover_mkv_files(
            &[dir.path().to_path_buf(), p1.clone()],
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(cwd_a.files.len(), 3);
        assert_eq!(cwd_a.files, cwd_b.files);

        // Pre-set cancellation flag returns Err(Cancelled).
        let cancelled = discover_mkv_files(&[p1], &AtomicBool::new(true));
        assert_eq!(cancelled, Err(Cancelled));
    }

    #[test]
    fn labels_are_told_apart_across_a_whole_library_at_once() {
        // 40,000 episodes: every season has an `01.mkv`, and only season 0 a `special.mkv`.
        let seasons = 20_000;
        let mut files: Vec<(PathBuf, String, String)> = (0..seasons)
            .flat_map(|season| {
                let dir = PathBuf::from(format!("/library/season {season:05}"));
                let own = format!("{season:05}.mkv");
                [
                    (
                        dir.join("01.mkv"),
                        "01.mkv".to_string(),
                        format!("s{season}/01.mkv"),
                    ),
                    (dir.join(&own), own.clone(), format!("s{season}/{own}")),
                ]
            })
            .collect();
        files.push((
            PathBuf::from("/library/special.mkv"),
            "special.mkv".into(),
            "extras/special.mkv".into(),
        ));

        let labelled = labelled(files.clone());
        assert_eq!(labelled.len(), files.len());
        for (file, (path, short, long)) in labelled.iter().zip(&files) {
            assert_eq!(&file.path, path);
            // In the order given, the long label for the shared name and the short one otherwise.
            let want = if short == "01.mkv" { long } else { short };
            assert_eq!(&file.label, want);
        }
        assert_eq!(labelled.last().unwrap().label, "special.mkv");
    }

    #[test]
    fn tool_run_streams_timing_fixture() {
        let path = fixture("timing.mkv");
        let run = ToolRun::start(ToolRequest::Timing {
            paths: vec![path],
            langs: Vec::new(),
        });

        let started = run.next_event().expect("Started");
        assert_eq!(
            started,
            ToolEvent::Started {
                total: 1,
                warnings: Vec::new(),
                errors: Vec::new(),
            }
        );

        let file_event = run.next_event().expect("TimingFile");
        let ToolEvent::TimingFile {
            done,
            total,
            report,
        } = file_event
        else {
            panic!("expected TimingFile, got {file_event:?}");
        };
        assert_eq!(done, 1);
        assert_eq!(total, 1);
        assert_eq!(report.label, "timing.mkv");
        assert_eq!(report.error, None);
        assert_eq!(report.tracks.len(), 4);

        let track2 = &report.tracks[1];
        assert_eq!(track2.track_id, 2);
        assert_eq!(
            track2.offset_headers,
            ["-3", "-2", "-1", "0", "+1", "+2", "+3"]
        );
        assert_eq!(track2.style_rows.len(), 1);
        assert_eq!(track2.style_rows[0].style, "Default");
        assert!(track2.style_rows[0].used);

        let track4 = &report.tracks[3];
        assert_eq!(track4.track_id, 4);
        assert_eq!(track4.verdict_kind, timing::TimingVerdictKind::Shifted);
        assert_eq!(track4.own_verdict_label.as_deref(), Some("too few lines"));
        assert!(track4.is_issue);
        assert_eq!(
            track4.sync_command.as_deref(),
            Some("mkvmerge --sync 4:-500")
        );
        assert_eq!(track4.offset_headers.len(), 7);

        let analyzed = timing::analyze_file(Path::new(&report.path), &[]).unwrap();
        assert_eq!(
            report.rendered_text,
            crate::timing::render(
                &report.label,
                analyzed.video.as_ref(),
                &analyzed.tracks,
                false,
            )
        );
        assert_eq!(
            report.rendered_verbose_text,
            crate::timing::render(
                &report.label,
                analyzed.video.as_ref(),
                &analyzed.tracks,
                true
            )
        );

        assert_eq!(
            run.next_event(),
            Some(ToolEvent::Finished {
                cancelled: false,
                failed: 0,
            })
        );
        assert_eq!(run.next_event(), None);
    }

    #[test]
    fn tool_run_close_unblocks_next_event_without_joining_stalled_worker() {
        let barrier = Arc::new((Mutex::new(false), Condvar::new()));
        let worker_barrier = Arc::clone(&barrier);
        let (entered_tx, entered_rx) = mpsc::channel();
        let (released_tx, released_rx) = mpsc::channel();

        let run = Arc::new(ToolRun::start_with(move |_cancel, _state| {
            let _ = entered_tx.send(());
            let (lock, cv) = &*worker_barrier;
            let mut held = lock.lock().unwrap();
            while !*held {
                held = cv.wait(held).unwrap();
            }
            let _ = released_tx.send(());
        }));

        entered_rx.recv_timeout(Duration::from_secs(2)).unwrap();

        let consumer = Arc::clone(&run);
        let (event_tx, event_rx) = mpsc::channel();
        let consumer_thread = std::thread::spawn(move || {
            let _ = event_tx.send(consumer.next_event());
        });

        // Give the consumer thread a moment to block inside next_event().
        std::thread::sleep(Duration::from_millis(20));

        let start = Instant::now();
        run.close();
        let event = event_rx.recv_timeout(Duration::from_millis(200)).unwrap();
        assert_eq!(event, None);
        assert!(start.elapsed() < Duration::from_millis(200));

        // Join the consumer so its Arc clone drops before drop(run) runs ToolRun::drop on this
        // thread; the worker is still stalled on the barrier, so Drop must not join it.
        consumer_thread.join().unwrap();
        drop(run);
        assert!(released_rx.try_recv().is_err());

        // Release the stalled worker cleanly.
        let (lock, cv) = &*barrier;
        *lock.lock().unwrap() = true;
        cv.notify_all();
        released_rx.recv_timeout(Duration::from_secs(2)).unwrap();
    }

    #[test]
    fn tool_run_cancel_stops_before_remaining_files() {
        let dir = tempfile::tempdir().unwrap();
        let src = fixture("timing.mkv");
        let mut paths = Vec::new();
        for i in 0..100 {
            let p = dir.path().join(format!("ep_{i:03}.mkv"));
            std::os::unix::fs::symlink(&src, &p).unwrap();
            paths.push(p);
        }

        let run = ToolRun::start(ToolRequest::Timing {
            paths,
            langs: Vec::new(),
        });

        let started = run.next_event().expect("Started");
        assert!(matches!(started, ToolEvent::Started { total: 100, .. }));
        run.cancel();

        let mut file_events = 0usize;
        let mut finished = None;
        while let Some(ev) = run.next_event() {
            match ev {
                ToolEvent::Started { .. } => panic!("unexpected duplicate Started"),
                ToolEvent::TimingFile { .. } => file_events += 1,
                ToolEvent::AudioFile { .. } | ToolEvent::RetimeFile { .. } => {
                    panic!("unexpected tool file event")
                }
                ToolEvent::Finished { cancelled, failed } => {
                    finished = Some((cancelled, failed));
                }
            }
        }
        assert_eq!(finished, Some((true, 0)));
        assert!(file_events < 100, "expected early stop, got {file_events}");
    }

    #[test]
    fn a_file_that_panics_is_reported_and_the_run_goes_on() {
        let dir = copy_seasons();
        let paths = vec![dir.path().to_path_buf()];
        let run = ToolRun::start_with(move |scope, state| {
            run_files(
                &paths,
                &scope,
                &state,
                timing_panicked,
                |item, done, total, failed| {
                    if done == 2 {
                        // Counted before the panic, as a file read in part is: still one failure.
                        *failed += 1;
                        panic!("no cue at {done}");
                    }
                    Some(ToolEvent::TimingFile {
                        done,
                        total,
                        report: timing::report_from_error(&item.path, &item.label, "fine".into()),
                    })
                },
            );
        });

        assert!(matches!(
            run.next_event(),
            Some(ToolEvent::Started { total: 3, .. })
        ));
        let mut seen = Vec::new();
        let finished = loop {
            match run.next_event().expect("an event") {
                ToolEvent::TimingFile {
                    done,
                    total,
                    report,
                } => {
                    assert_eq!(total, 3);
                    seen.push((done, report.label, report.error.unwrap()));
                }
                other => break other,
            }
        };
        let label = |season: &str| {
            Path::new(season)
                .join("01.mkv")
                .to_string_lossy()
                .into_owned()
        };
        assert_eq!(
            seen,
            [
                (1, label("Season 1"), "fine".to_string()),
                (
                    2,
                    label("Season 2"),
                    "the check panicked: no cue at 2".to_string()
                ),
                (
                    3,
                    Path::new("Season 2")
                        .join("02.mkv")
                        .to_string_lossy()
                        .into_owned(),
                    "fine".to_string()
                ),
            ]
        );
        assert_eq!(
            finished,
            ToolEvent::Finished {
                cancelled: false,
                failed: 1,
            }
        );
        assert_eq!(run.next_event(), None);
    }

    #[test]
    fn caught_answers_a_panic_as_the_calls_own_error() {
        assert_eq!(caught("listing", || Ok::<_, String>(3)), Ok(3));
        assert_eq!(
            caught("listing", || Err::<u8, _>("no such file".to_string())),
            Err("no such file".to_string())
        );
        let tracks: [u8; 0] = [];
        assert_eq!(
            caught("listing the tracks", || {
                Ok(*tracks.iter().max().expect("a track"))
            }),
            Err("listing the tracks panicked: a track".to_string())
        );
        let at = 7;
        assert_eq!(
            caught("extracting", || -> Result<u8, String> {
                panic!("no cue at {at}")
            }),
            Err("extracting panicked: no cue at 7".to_string())
        );
    }

    #[test]
    fn tool_run_catches_worker_panic() {
        let run = ToolRun::start_with(|_cancel, _state| {
            panic!("simulated worker panic");
        });

        assert_eq!(
            run.next_event(),
            Some(ToolEvent::Finished {
                cancelled: false,
                failed: 1,
            })
        );
        assert_eq!(run.next_event(), None);
        assert_eq!(run.next_event(), None);
    }
}
