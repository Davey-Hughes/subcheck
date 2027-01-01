//! `subcheck scan`: find MKVs, read their text subtitle tracks, send the lines to the LLM in
//! chunks, and record every suggested fix in the store.
//!
//! One reader thread reads files in order (the array's disks are the bottleneck, so never two at
//! once), `-j` workers run the LLM, and the calling thread collects: it saves a file, in one
//! transaction, the moment every one of its lines has an answer, and each LLM call's usage as it
//! comes. A file fails for the chunks made for it alone: the lines it shares with another
//! file's chunk that failed are sent again for it.

use std::collections::{HashMap, HashSet, VecDeque};
use std::io::{self, Write};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::task::Poll;
use std::thread;
use std::time::Duration;

use jiff::Timestamp;

use crate::asr::provider::{self, AsrProvider};
use crate::asr::{self, AsrMode, AsrToggle, PlaceConfig};
use crate::blocks::{self, ReadPath};
use crate::disk;
use crate::ebml::Reader;
use crate::list::shell_quote;
use crate::llm::wire::{Blocking, Wire, now};
use crate::llm::{self, Answer, Backend, Spent, Suggestion, TooBig, Usage, Used, Via, Waits};
use crate::mkv::{self, Layout, TRACK_TYPE_SUBTITLE, Track, Truncated};
use crate::settings::{AsrSettings, Settings};
use crate::store::{
    self, Attempt, Check, CheckedWith, FileRecord, Finding, LlmCall, Made, Record, RunHeader,
    Saved, ScanRow, Store, TrackRecord,
};
use crate::subs::Kind;
use crate::text::{self, Line};
use crate::timing::{self, record, shared};

/// The subtitle languages a scan checks unless told otherwise.
pub const DEFAULT_LANG: &str = "eng";

/// Subtitle languages normalized for scan options: trimmed, empty entries dropped, defaulting to
/// [`DEFAULT_LANG`].
pub fn normalize_langs(langs: &[String]) -> Vec<String> {
    let normalized: Vec<String> = langs
        .iter()
        .map(|l| l.trim())
        .filter(|l| !l.is_empty())
        .map(ToString::to_string)
        .collect();
    if normalized.is_empty() {
        vec![DEFAULT_LANG.to_string()]
    } else {
        normalized
    }
}

/// Available LLM backends, ASR toggle state, and any configuration problem read from `config.toml`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScanConfig {
    pub entries: Vec<String>,
    pub default_llm: String,
    pub presets: Vec<String>,
    pub config_error: Option<String>,
    pub asr_configured: bool,
    pub asr_enabled: bool,
}

/// Read [`ScanConfig`] from `settings_path`, or from the process's default config path when `None`.
/// Falls back to `"claude"` with `config_error` populated if the file or its `default` is invalid.
pub fn load_config(settings_path: Option<&Path>) -> ScanConfig {
    let presets = vec!["claude".to_string(), "gpt".to_string()];
    let settings = match settings_path {
        Some(path) => Settings::read(path),
        None => Settings::load(),
    };
    let settings = match settings {
        Ok(settings) => settings,
        Err(err) => {
            return ScanConfig {
                entries: Vec::new(),
                default_llm: "claude".to_string(),
                presets,
                config_error: Some(err),
                asr_configured: false,
                asr_enabled: false,
            };
        }
    };
    let entries = settings.entries.keys().cloned().collect();
    let asr_configured = settings.asr.is_some();
    let asr_enabled = settings.asr.as_ref().is_some_and(|a| a.enabled);
    let (default_llm, config_error) = match settings.default.as_deref() {
        Some(name) => match Backend::named(name, &settings) {
            Ok(_) => (name.to_string(), None),
            Err(_) => (
                "claude".to_string(),
                Some(format!(
                    "{}: default {name:?} names no LLM: use claude, gpt, ollama:<model>, \
                     or an entry in the file",
                    settings.path.display()
                )),
            ),
        },
        None => ("claude".to_string(), None),
    };
    ScanConfig {
        entries,
        default_llm,
        presets,
        config_error,
        asr_configured,
        asr_enabled,
    }
}

/// Read [`ScanConfig`] from the process's default config path.
pub fn config() -> ScanConfig {
    load_config(None)
}

/// Resolved ASR retiming configuration for a scan.
pub struct AsrOptions {
    pub mode: AsrMode,
    pub backend_label: String,
    pub provider: Arc<dyn AsrProvider>,
    pub place: PlaceConfig,
    pub ffmpeg: PathBuf,
}

impl AsrOptions {
    /// Construct [`AsrOptions`] from `[asr]` settings without loading model weights.
    pub fn from_settings(
        settings: &AsrSettings,
        mode: AsrMode,
        ffmpeg_override: Option<PathBuf>,
    ) -> Result<Self, String> {
        let provider = provider::from_settings(settings)?;
        let backend_label = settings.backend_label();
        let ffmpeg = ffmpeg_override
            .or_else(|| settings.ffmpeg.clone())
            .unwrap_or_else(|| PathBuf::from("ffmpeg"));
        Ok(Self {
            mode,
            backend_label,
            provider: Arc::from(provider),
            place: settings.place_config(),
            ffmpeg,
        })
    }
}

pub struct Options {
    pub backend: Backend,
    /// `--chunk-lines`: the lines in a chunk, at most as many as fit the context the server
    /// reports, with no limit of 400, and exactly these with no size known
    /// ([`Options::lines_per_chunk`]). `None` when it is not given, and for a recheck, so the
    /// entry's `chunk_lines` or the backend sizes the chunks.
    pub chunk_lines: Option<usize>,
    pub jobs: usize,
    /// ISO 639-2 codes; a track matches by `Language` or by its BCP 47 primary subtag.
    pub langs: Vec<String>,
    pub force: bool,
    pub verbose: bool,
    /// The run to add to (`--run`), by name, instead of starting a run.
    pub into: Option<String>,
    /// Active ASR retiming options when ASR is enabled for this scan.
    pub asr: Option<AsrOptions>,
}

impl Options {
    /// Lines per chunk: `--chunk-lines`, else the entry's `chunk_lines`, cut to what fits, else
    /// fitted, for [`Options::jobs`] calls at once ([`Backend::lines_per_chunk`]).
    pub fn lines_per_chunk(&self) -> usize {
        self.backend.lines_per_chunk(self.jobs, self.chunk_lines)
    }

    /// The backend's warning of its context: that it did not say its size
    /// ([`Backend::size_warning`]), unless `--chunk-lines` sets the size; or that the entry's own
    /// cap on its replies leaves a call no room for a line ([`Backend::room_warning`]), which no
    /// chunk size changes.
    pub fn size_warning(&self) -> Option<String> {
        let unknown = match self.chunk_lines {
            Some(_) => None,
            None => self.backend.size_warning(self.jobs),
        };
        unknown.or_else(|| self.backend.room_warning(self.jobs))
    }
}

#[derive(Debug, Default, Clone, PartialEq)]
pub struct Summary {
    pub run: String,
    pub files: usize,
    pub checked: usize,
    pub failed: usize,
    pub cached: usize,
    pub findings: usize,
    /// Of the findings, those of the timing check.
    pub timing: usize,
    /// Of the findings, those of the ASR retime check.
    pub asr: usize,
    /// Of the files checked, those whose ASR check failed, which the next scan makes again.
    pub asr_failed: usize,
    /// What this scan's LLM calls used.
    pub spent: Spent,
    /// Of those calls, how many the store lacks: the database was too busy to take what they used.
    pub unrecorded: usize,
    /// The paths the scan was given, absolute: what `subcheck review` takes to show their files.
    pub paths: Vec<PathBuf>,
}

/// How [`execute_until`] ended: every planned file finished, cancellation stopped it early, or an
/// LLM taken to be down did ([`llm::Outage`]), with why. What was checked by then is saved, so
/// each has its summary.
#[derive(Debug, Clone, PartialEq)]
pub enum ExecuteEnd {
    Done(Summary),
    Cancelled(Summary),
    Stopped(Summary, String),
}

/// What a scan tells the hook [`execute`] is given, as it goes: enough for review's screen to show
/// each file's progress, and to take each record as the store shows it.
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    /// The files to check, in the order they are read: once, first.
    Queued(Vec<PathBuf>),
    /// The reader has started on a file.
    Reading(PathBuf),
    /// Of the LLM chunks that answer a file's lines, how many have answered: said once the file is
    /// read, then as each answers. A line already sent for an earlier file counts that file's
    /// chunk, and when that chunk fails, the one the line is sent again in, which has yet to
    /// answer. Not said of a file with no lines for the LLM.
    Asking {
        path: PathBuf,
        answered: usize,
        chunks: usize,
    },
    /// Records just saved, in order: an LLM call's usage, or a file's record (of the checks this
    /// scan made, or of its failure), its findings, and the decisions carried over to them.
    Appended(Vec<Record>),
    /// A file done, after its records: why it failed, if it did; its findings; and the lines just
    /// written to the log for it.
    Finished {
        path: PathBuf,
        error: Option<String>,
        findings: usize,
        lines: Vec<String>,
    },
    /// What the LLM's calls wait on now: of the waits still under way, a key command's or else the
    /// newest, or `None` once no call waits. In a scan, the key command a 401 runs again, which
    /// every call waits on, or a worker's wait before it asks a busy server again, each said from a
    /// worker's thread; a recheck also sends its start-up waits (the key command, the server check,
    /// a model's load) through this event before the scan's first step.
    Waiting(Option<llm::Wait>),
}

/// How [`plan_until`] ended: planning finished with [`Planned`], or cancellation stopped it early.
#[allow(clippy::large_enum_variant)] // returned once per scan plan; boxing adds indirection for callers
pub enum PlanEnd {
    Planned(Planned),
    Cancelled,
}

/// What [`plan`] found.
pub enum Planned {
    /// Nothing to check; the summary says why (no files, every one unchanged since an earlier
    /// scan, or with `--run`, nothing the run needs).
    Nothing(Summary),
    Scan(Plan),
}

/// A scan ready to run: its run made (or, with `--run`, found), with every file it names.
pub struct Plan {
    start: Start,
    summary: Summary,
}

impl Plan {
    /// The run the scan records under.
    pub fn scan(&self) -> &ScanRow {
        &self.start.scan
    }

    /// The files the scan checks, in the order it reads them, each with the checks it makes.
    pub fn todo(&self) -> &[(PathBuf, Vec<Check>)] {
        &self.start.todo
    }

    /// Whether some file the scan checks needs the LLM's check.
    pub fn needs_llm(&self) -> bool {
        needs_llm(&self.start.todo)
    }

    /// Whether some file the scan checks needs the ASR retime check.
    pub fn needs_asr(&self) -> bool {
        self.start
            .todo
            .iter()
            .any(|(_, checks)| checks.contains(&Check::Asr))
    }
}

/// `paths` expanded to MKV files: files as given, directories walked recursively for `*.mkv`
/// (any case), skipping hidden entries (`.Recycle.Bin`, `.Trash-1000`, ...). Sorted, absolute.
/// Also returns a warning for each directory or entry that could not be read: it is skipped, so
/// one locked directory cannot stop a scan of a whole share.
pub fn mkv_files(paths: &[PathBuf]) -> io::Result<(Vec<PathBuf>, Vec<String>)> {
    Ok(mkv_files_until(paths, &AtomicBool::new(false))?.expect("uncancelled"))
}

/// `paths` expanded to MKV files as [`mkv_files`] does, returning `Ok(None)` when `cancel`
/// becomes `true`.
pub fn mkv_files_until(
    paths: &[PathBuf],
    cancel: &AtomicBool,
) -> io::Result<Option<(Vec<PathBuf>, Vec<String>)>> {
    let mut out = Vec::new();
    let mut warnings = Vec::new();
    for p in paths {
        if cancel.load(Ordering::Acquire) {
            return Ok(None);
        }
        let p = crate::store::absolute(p)?;
        if disk::is_dir(&p) {
            if !walk(&p, &mut out, &mut warnings, cancel) {
                return Ok(None);
            }
        } else if disk::is_file(&p) {
            out.push(p);
        } else {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("{}: no such file or directory", p.display()),
            ));
        }
    }
    if cancel.load(Ordering::Acquire) {
        return Ok(None);
    }
    out.sort();
    out.dedup();
    Ok(Some((out, warnings)))
}

fn walk(
    dir: &Path,
    out: &mut Vec<PathBuf>,
    warnings: &mut Vec<String>,
    cancel: &AtomicBool,
) -> bool {
    if cancel.load(Ordering::Acquire) {
        return false;
    }
    let entries = match disk::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) => {
            warnings.push(format!("{}: skipped: {e}", dir.display()));
            return true;
        }
    };
    for entry in entries {
        if cancel.load(Ordering::Acquire) {
            return false;
        }
        let entry = match entry {
            Ok(entry) => entry,
            Err(e) => {
                warnings.push(format!("{}: skipped an entry: {e}", dir.display()));
                continue;
            }
        };
        if entry.file_name().to_string_lossy().starts_with('.') {
            continue;
        }
        let path = entry.path();
        match entry.file_type() {
            Ok(kind) if kind.is_dir() => {
                if !walk(&path, out, warnings, cancel) {
                    return false;
                }
            }
            Ok(_) => {
                if path
                    .extension()
                    .is_some_and(|e| e.eq_ignore_ascii_case("mkv"))
                {
                    out.push(path);
                }
            }
            Err(e) => warnings.push(format!("{}: skipped: {e}", path.display())),
        }
    }
    true
}

/// The files of [`mkv_files_until`] a scan can record, with a warning more for each it cannot:
/// one whose path is not valid UTF-8. The store names a file by its path as text, and review and
/// apply open the file by that name: such a path would be checked and paid for, then found by
/// neither, and two that differ only in the bytes the text cannot hold would share one record.
/// The files of a folder whose own path is not valid get one warning between them. `timing`,
/// `audio` and `retime` record nothing, and read these files as any other.
fn recordable_files_until(
    paths: &[PathBuf],
    cancel: &AtomicBool,
) -> io::Result<Option<(Vec<PathBuf>, Vec<String>)>> {
    let Some((all, mut warnings)) = mkv_files_until(paths, cancel)? else {
        return Ok(None);
    };
    let (named, unnamed): (Vec<PathBuf>, Vec<PathBuf>) =
        all.into_iter().partition(|p| p.to_str().is_some());
    let mut folders: Vec<(&Path, usize)> = Vec::new();
    for path in &unnamed {
        match path.parent().filter(|dir| dir.to_str().is_none()) {
            None => warnings.push(format!(
                "{}: skipped: its name is not valid UTF-8, so its findings could not be \
                 reviewed or applied; rename it to check it",
                path.display()
            )),
            // Looked for among them all: a subfolder's files sort between the folder's own.
            Some(dir) => match folders.iter_mut().find(|(known, _)| *known == dir) {
                Some((_, n)) => *n += 1,
                None => folders.push((dir, 1)),
            },
        }
    }
    for (dir, n) in folders {
        warnings.push(format!(
            "{}: skipped {}: the folder's path is not valid UTF-8, so their findings could not \
             be reviewed or applied; rename it to check them",
            dir.display(),
            files(n)
        ));
    }
    Ok(Some((named, warnings)))
}

/// A file's size and modification time ([`file_stamp`]).
type Stamp = (u64, Timestamp);

/// The files a scan of some paths can record, found once as the scan starts, each with its
/// size and modification time as they were then. A scan's start asks three things of them:
/// whether any needs the LLM ([`Found::needs_llm`]) or the ASR check ([`Found::needs_asr`]),
/// before it readies either, and then its plan ([`plan_found_until`]). Each asked by the paths
/// walks the folders and asks every file's size and time again, which on a network share with
/// thousands of files is most of the wait before a scan's first line.
pub struct Found {
    /// The paths the scan was given.
    paths: Vec<PathBuf>,
    files: Vec<PathBuf>,
    /// Each of `files`' stamp: `None` for one that could not be read, which no check is fresh
    /// for.
    stamps: Vec<Option<Stamp>>,
    warnings: Vec<String>,
}

/// The files under `paths` that a scan can record ([`Found`]). Fails as [`mkv_files`] does.
pub fn find(paths: &[PathBuf]) -> io::Result<Found> {
    Ok(find_until(paths, &AtomicBool::new(false))?.expect("uncancelled"))
}

/// The files under `paths` as [`find`] finds them, returning `Ok(None)` when `cancel` becomes
/// `true`.
pub fn find_until(paths: &[PathBuf], cancel: &AtomicBool) -> io::Result<Option<Found>> {
    let Some((files, warnings)) = recordable_files_until(paths, cancel)? else {
        return Ok(None);
    };
    let mut stamps = Vec::with_capacity(files.len());
    for path in &files {
        if cancel.load(Ordering::Acquire) {
            return Ok(None);
        }
        stamps.push(file_stamp(path).ok());
    }
    Ok(Some(Found {
        paths: paths.to_vec(),
        files,
        stamps,
        warnings,
    }))
}

impl Found {
    /// Whether any file found needs `Check::Llm` under `opts`, as [`needs_llm_for_paths`] says
    /// of the paths.
    pub fn needs_llm(
        &self,
        opts: &Options,
        store: &Store,
        cancel: &AtomicBool,
    ) -> anyhow::Result<Option<bool>> {
        self.needs(opts, store, Check::Llm, cancel)
    }

    /// Whether any file found needs `Check::Asr` under `opts`, as [`needs_asr_for_paths`] says
    /// of the paths.
    pub fn needs_asr(
        &self,
        opts: &Options,
        store: &Store,
        cancel: &AtomicBool,
    ) -> anyhow::Result<Option<bool>> {
        self.needs(opts, store, Check::Asr, cancel)
    }

    fn needs(
        &self,
        opts: &Options,
        store: &Store,
        check: Check,
        cancel: &AtomicBool,
    ) -> anyhow::Result<Option<bool>> {
        if !active_checks(opts).contains(&check) {
            return Ok(Some(false));
        }
        let stamped = self.files.iter().zip(&self.stamps);
        any_needs(
            stamped.map(|(path, stamp)| (path, *stamp)),
            opts,
            store,
            check,
            cancel,
        )
    }
}

/// Whether a track is in one of `langs`. Matroska's rule: LanguageBCP47, when present, overrides
/// Language, and an absent Language means "eng", so a track tagged only `ja` in BCP 47 is not
/// English.
pub fn wanted_language(track: &Track, langs: &[String]) -> bool {
    langs
        .iter()
        .any(|want| match track.language_bcp47.as_deref() {
            Some(tag) => {
                let primary = tag.split('-').next().unwrap_or(tag);
                primary.eq_ignore_ascii_case(want)
                    || crate::iso639::alpha_2(want)
                        .is_some_and(|code| primary.eq_ignore_ascii_case(code))
            }
            None => track.language == *want,
        })
}

/// A file read and turned into lines, or the reason it could not be.
struct Prepared {
    path: PathBuf,
    size: u64,
    mtime: Timestamp,
    /// The checks made of it.
    checks: Vec<Check>,
    tracks: Vec<TrackRecord>,
    /// For the LLM; empty when it does not check the file.
    lines: Vec<Line>,
    /// The timing check's findings, numbered 0, and its notes (always shown).
    timing: Vec<Finding>,
    timing_notes: Vec<String>,
    /// The ASR retime check's findings, numbered 0, and its notes (always shown).
    asr: Vec<Finding>,
    asr_notes: Vec<String>,
    /// Why the ASR retime check could not be made, when the file's other checks go on without
    /// it: it is not among `checks` then, its notes say so, and the next scan makes it again.
    asr_failed: Option<String>,
    cancelled: bool,
    error: Option<String>,
    /// The file is shorter than its Segment says. Its check is never fresh, so every scan says so
    /// until the copy is replaced; nor is one with a track that could not be read.
    truncated: Option<Truncated>,
    /// Shown with `-v`.
    notes: Vec<String>,
}

impl Prepared {
    fn empty(path: &Path, checks: &[Check]) -> Self {
        Self {
            path: path.to_path_buf(),
            size: 0,
            mtime: Timestamp::UNIX_EPOCH,
            checks: checks.to_vec(),
            tracks: Vec::new(),
            lines: Vec::new(),
            timing: Vec::new(),
            timing_notes: Vec::new(),
            asr: Vec::new(),
            asr_notes: Vec::new(),
            asr_failed: None,
            cancelled: false,
            error: None,
            truncated: None,
            notes: Vec::new(),
        }
    }
}

/// A file's size and modification time: what a check's freshness and review compare.
pub fn file_stamp(path: &Path) -> io::Result<(u64, Timestamp)> {
    let meta = disk::metadata(path)?;
    let mtime = Timestamp::try_from(meta.modified()?).map_err(io::Error::other)?;
    Ok((meta.len(), mtime))
}

fn prepare(
    path: &Path,
    langs: &[String],
    checks: &[Check],
    asr: Option<&AsrOptions>,
    cancel: &AtomicBool,
) -> Prepared {
    let mut p = Prepared::empty(path, checks);
    match file_stamp(path) {
        Ok((size, mtime)) => (p.size, p.mtime) = (size, mtime),
        Err(e) => {
            p.error = Some(e.to_string());
            return p;
        }
    }
    let (r, layout) = match mkv::open(path) {
        Ok(x) => x,
        Err(e) => {
            p.error = Some(e.to_string());
            return p;
        }
    };
    p.truncated = layout.truncated;
    // The wanted tracks, in file order, with mpv's sid for each.
    let mut wanted = Vec::new();
    let mut sid = 0;
    for track in &layout.tracks {
        if track.kind == TRACK_TYPE_SUBTITLE {
            sid += 1;
        }
        if let Some(kind) = Kind::of(track)
            && wanted_language(track, langs)
        {
            wanted.push((track, kind, sid));
        }
    }
    let numbers: Vec<u64> = wanted.iter().map(|(t, _, _)| t.number).collect();
    let before = r.bytes_read();
    let reads = blocks::read_each(&r, &layout, &numbers);
    let mut events: Vec<(usize, Vec<text::Event>)> = Vec::new();
    for ((track, kind, sid), read) in wanted.into_iter().zip(reads) {
        let named = format!("track {} {}", track.id, track.shown_name());
        let read = match read {
            Ok(t) => {
                let path = match t.path {
                    ReadPath::Cues => "cues",
                    ReadPath::Walk => "walk",
                    ReadPath::Empty => "empty",
                };
                p.notes
                    .push(format!("{named}: {} events via {path}", t.blocks.len()));
                let mine = text::events(
                    track.id,
                    kind,
                    &t.blocks,
                    layout.timestamp_scale,
                    track.default_duration,
                );
                events.push((track.id, mine));
                path.to_string()
            }
            // An unsupported encoding loses that track, not the file.
            Err(e) => {
                p.notes.push(format!("{named}: skipped: {e}"));
                format!("skipped: {e}")
            }
        };
        p.tracks.push(TrackRecord {
            id: track.id,
            name: track.name.clone(),
            language: track.language.clone(),
            language_bcp47: track.language_bcp47.clone(),
            sid,
            default: track.default,
            read,
        });
    }
    let timing = (checks.contains(&Check::Timing) && !events.is_empty())
        .then(|| timing_findings(path, &r, &layout, &events));
    p.notes
        .push(format!("{} bytes read", r.bytes_read() - before));
    if let Some(timing) = timing {
        match timing {
            Ok((found, notes)) => (p.timing, p.timing_notes) = (found, notes),
            Err(reason) => p.notes.push(format!("timing: unsupported: {reason}")),
        }
    }
    if checks.contains(&Check::Asr)
        && let Some(asr) = asr
        && !run_asr_check(&mut p, path, &r, &layout, langs, asr, cancel)
    {
        return p;
    }
    if checks.contains(&Check::Llm) {
        p.lines = text::lines(events.into_iter().flat_map(|(_, e)| e).collect());
    }
    p
}

/// The ASR retime check of one file, into `p`: whether the file's checks go on. They do not when
/// the scan is cancelled, nor when the check fails and is the only one made of the file, or the
/// one the scan was asked for (`--asr-only`): the file then fails for it, and the scan's exit
/// status says so. With another check to make, a failure costs the file that check alone: the
/// LLM's answers are paid for, and the timing check is already made.
fn run_asr_check(
    p: &mut Prepared,
    path: &Path,
    r: &Reader,
    layout: &Layout,
    langs: &[String],
    asr: &AsrOptions,
    cancel: &AtomicBool,
) -> bool {
    match asr::run::check_file(
        path,
        r,
        layout,
        langs,
        asr.ffmpeg.as_os_str(),
        asr.provider.as_ref(),
        &asr.place,
        cancel,
    ) {
        Ok(Some((found, notes))) => {
            p.asr = found;
            p.asr_notes = notes;
            true
        }
        Ok(None) => {
            p.cancelled = true;
            false
        }
        Err(err) if asr.mode != AsrMode::AsrOnly && p.checks.iter().any(|&c| c != Check::Asr) => {
            p.checks.retain(|&c| c != Check::Asr);
            p.asr_notes.push(format!(
                "skipped ASR retime: {err}; the next scan makes the check again"
            ));
            p.asr_failed = Some(format!("ASR: {err}"));
            true
        }
        Err(err) => {
            p.error = Some(format!("ASR: {err}"));
            false
        }
    }
}

/// The timing check of one file's tracks (mkvmerge ID and events each): its findings, numbered
/// 0, and a note for each track its shared lines contradict, or whose times point two ways and that
/// follows no other track. Err: why the video cannot stand in for the cuts, which is no failure of
/// the file.
fn timing_findings(
    path: &Path,
    reader: &Reader,
    layout: &Layout,
    tracks: &[(usize, Vec<text::Event>)],
) -> Result<(Vec<Finding>, Vec<String>), String> {
    let video = timing::video(layout)?;
    let measured: Vec<timing::Analysis> = tracks
        .iter()
        .map(|(_, events)| timing::analyse(&video, events))
        .collect();
    let analysed: Vec<(usize, &[text::Event], &timing::Analysis)> = tracks
        .iter()
        .zip(&measured)
        .map(|((id, events), a)| (*id, events.as_slice(), a))
        .collect();
    let said = shared::lines_of(&video, &analysed);
    let views: Vec<record::Track> = analysed
        .iter()
        .zip(&said)
        .map(|(&(id, events, analysis), lines)| record::Track {
            id,
            events,
            analysis,
            lines: lines.as_ref(),
        })
        .collect();
    let file = path.to_string_lossy();
    let mixed = record::mixed(reader, layout, &video, &file, &views);
    Ok(record::findings_with_mixed(&file, &video, &views, &mixed))
}

/// Lines bound for the LLM.
pub struct Chunk {
    pub id: usize,
    pub lines: Vec<Line>,
}

/// Packs lines into chunks of at most `size`, sending each distinct text once per run: a text
/// already queued for an earlier file points at that chunk instead of joining a new one, until
/// that chunk fails ([`Chunker::forget`]).
pub struct Chunker {
    size: usize,
    next_id: usize,
    queued: HashMap<String, (usize, usize)>,
}

impl Chunker {
    pub fn new(size: usize) -> Chunker {
        Chunker {
            size: size.max(1),
            next_id: 0,
            queued: HashMap::new(),
        }
    }

    /// For each line, the (chunk ID, index in chunk) that will answer it, and the new chunks to
    /// send. A file's new lines never share a chunk with another file's. They go in as few
    /// chunks as hold them, of even size, the first ones a line longer when they do not divide:
    /// filling each in turn would leave 401 lines a chunk of 400 and one of a single line, a
    /// call that pays for the whole prompt and shows the model no line around its own.
    pub fn assign(&mut self, lines: &[Line]) -> (Vec<(usize, usize)>, Vec<Chunk>) {
        // A text the file has twice is new once.
        let mut seen = HashSet::new();
        let new = lines
            .iter()
            .filter(|l| !self.queued.contains_key(&l.text) && seen.insert(l.text.as_str()))
            .count();
        let count = new.div_ceil(self.size);
        // Asked only of a chunk there is, so `count` is not 0.
        let holds = |chunk: usize| new / count + usize::from(chunk < new % count);
        let mut refs = Vec::with_capacity(lines.len());
        let mut chunks: Vec<Chunk> = Vec::new();
        for line in lines {
            if let Some(&r) = self.queued.get(&line.text) {
                refs.push(r);
                continue;
            }
            let full = |c: &Chunk| c.lines.len() >= holds(chunks.len() - 1);
            if chunks.last().is_none_or(full) {
                chunks.push(Chunk {
                    id: self.next_id,
                    lines: Vec::new(),
                });
                self.next_id += 1;
            }
            let chunk = chunks.last_mut().expect("pushed above");
            let r = (chunk.id, chunk.lines.len());
            chunk.lines.push(line.clone());
            self.queued.insert(line.text.clone(), r);
            refs.push(r);
        }
        (refs, chunks)
    }

    /// Stop pointing at chunk `id`, which failed: the texts queued in it are new again to the
    /// next file that has them, which sends them in a chunk of its own.
    pub fn forget(&mut self, id: usize) {
        self.queued.retain(|_, &mut (chunk, _)| chunk != id);
    }
}

/// "1 file", "3 files".
pub fn files(n: usize) -> String {
    if n == 1 {
        "1 file".into()
    } else {
        format!("{n} files")
    }
}

/// A file to read, and the checks it needs.
type Todo = (PathBuf, Vec<Check>);

/// Whether some file in `todo` needs the LLM's check.
fn needs_llm(todo: &[Todo]) -> bool {
    todo.iter().any(|(_, checks)| checks.contains(&Check::Llm))
}

fn active_checks(opts: &Options) -> Vec<Check> {
    match opts.asr.as_ref().map(|a| a.mode) {
        None | Some(AsrMode::Off) => vec![Check::Llm, Check::Timing],
        Some(AsrMode::WithLlm) => vec![Check::Llm, Check::Timing, Check::Asr],
        Some(AsrMode::AsrOnly) => vec![Check::Timing, Check::Asr],
    }
}

fn needs_check_for_paths(
    paths: &[PathBuf],
    opts: &Options,
    store: &Store,
    check: Check,
    cancel: &AtomicBool,
) -> anyhow::Result<Option<bool>> {
    if !active_checks(opts).contains(&check) {
        return Ok(Some(false));
    }
    let Some((all, _)) = recordable_files_until(paths, cancel)? else {
        return Ok(None);
    };
    // Stamped as they are asked of: none after the first that needs the check.
    let stamped = all.iter().map(|path| (path, file_stamp(path).ok()));
    any_needs(stamped, opts, store, check, cancel)
}

/// Whether any of `files`, each with its stamp, needs `check` under `opts`: with `--force` any
/// file does, and else one whose current check of that kind is not fresh. `None` when `cancel`
/// becomes `true`.
fn any_needs<'a>(
    files: impl ExactSizeIterator<Item = (&'a PathBuf, Option<Stamp>)>,
    opts: &Options,
    store: &Store,
    check: Check,
    cancel: &AtomicBool,
) -> anyhow::Result<Option<bool>> {
    if files.len() == 0 {
        return Ok(Some(false));
    }
    if opts.force {
        return Ok(Some(true));
    }
    let with = checked_with(opts, check);
    for (path, stamp) in files {
        if cancel.load(Ordering::Acquire) {
            return Ok(None);
        }
        let key = path.to_string_lossy();
        let fresh = match stamp {
            Some((size, mtime)) => store.is_fresh(&key, size, mtime, &with)?,
            None => false,
        };
        if !fresh {
            return Ok(Some(true));
        }
    }
    Ok(Some(false))
}

/// Whether any MKV file under `paths` currently needs `Check::Llm` under `opts`.
/// Used to defer `Backend::ready()` when adding `Check::Asr` to already-LLM-scanned folders.
pub fn needs_llm_for_paths(
    paths: &[PathBuf],
    opts: &Options,
    store: &Store,
    cancel: &AtomicBool,
) -> anyhow::Result<Option<bool>> {
    needs_check_for_paths(paths, opts, store, Check::Llm, cancel)
}

/// Whether any MKV file under `paths` currently needs `Check::Asr` under `opts`.
/// Used to run `ffmpeg` and ASR provider preflight before `plan` mutates the store.
pub fn needs_asr_for_paths(
    paths: &[PathBuf],
    opts: &Options,
    store: &Store,
    cancel: &AtomicBool,
) -> anyhow::Result<Option<bool>> {
    needs_check_for_paths(paths, opts, store, Check::Asr, cancel)
}

/// Resolve the ASR mode when resuming or adding to `scan` (`scan --run <name>`).
pub fn resolve_resume_asr(
    scan: &ScanRow,
    toggle: AsrToggle,
    settings: &Settings,
) -> Result<AsrMode, String> {
    let was_asr_only = scan.header.backend == "asr";
    let had_asr = scan.header.asr_backend.is_some() || was_asr_only;
    let require_asr = || {
        if settings.asr.is_none() {
            Err(format!(
                "{}: ASR requested, but [asr] is not configured",
                settings.path.display()
            ))
        } else {
            Ok(())
        }
    };
    match toggle {
        AsrToggle::Default => {
            if was_asr_only {
                require_asr()?;
                Ok(AsrMode::AsrOnly)
            } else if had_asr {
                require_asr()?;
                Ok(AsrMode::WithLlm)
            } else {
                Ok(AsrMode::Off)
            }
        }
        AsrToggle::Off => {
            if was_asr_only {
                Err(format!(
                    "run {} is an ASR-only run; cannot combine --run with --no-asr",
                    scan.name
                ))
            } else {
                Ok(AsrMode::Off)
            }
        }
        AsrToggle::On => {
            require_asr()?;
            Ok(if was_asr_only {
                AsrMode::AsrOnly
            } else {
                AsrMode::WithLlm
            })
        }
        AsrToggle::Only => {
            require_asr()?;
            Ok(AsrMode::AsrOnly)
        }
    }
}

/// Each file with the checks it needs, and how many files need none: each file's current check
/// of each kind is fresh ([`Store::is_fresh`]), the LLM's made with the same backend, languages
/// and prompt, the timing check's with the same languages and rules, and the ASR check's with the
/// same ASR backend, languages and placement rules. `--force` needs them all.
fn to_check(
    found: &Found,
    opts: &Options,
    store: &Store,
    cancel: &AtomicBool,
) -> anyhow::Result<Option<(Vec<Todo>, usize)>> {
    let withs: Vec<(Check, CheckedWith)> = active_checks(opts)
        .into_iter()
        .map(|c| (c, checked_with(opts, c)))
        .collect();
    let mut cached = 0;
    let mut todo = Vec::new();
    for (path, stamp) in found.files.iter().zip(&found.stamps) {
        if cancel.load(Ordering::Acquire) {
            return Ok(None);
        }
        let key = path.to_string_lossy();
        let stamp = stamp.filter(|_| !opts.force);
        let mut needed = Vec::new();
        for (check, with) in &withs {
            let fresh = match stamp {
                Some((size, mtime)) => store.is_fresh(&key, size, mtime, with)?,
                None => false,
            };
            if !fresh {
                needed.push(*check);
            }
        }
        if needed.is_empty() {
            cached += 1;
        } else {
            todo.push((path.clone(), needed));
        }
    }
    Ok(Some((todo, cached)))
}

fn checked_with(opts: &Options, check: Check) -> CheckedWith {
    match check {
        Check::Llm => CheckedWith::new(&opts.backend.label, &opts.langs, llm::PROMPT_VERSION),
        Check::Timing => CheckedWith::timing(&opts.langs, timing::RULES_VERSION),
        Check::Asr => {
            let label = opts.asr.as_ref().map_or("", |a| a.backend_label.as_str());
            CheckedWith::asr(label, &opts.langs, asr::ASR_RULES_VERSION)
        }
    }
}

/// Print every prompt `scan` would send, and run nothing. Files a scan would skip as unchanged are
/// left out here too, unless `--force`.
pub fn dry_run(
    paths: &[PathBuf],
    opts: &Options,
    store: &Store,
    out: &mut dyn Write,
    log: &mut dyn Write,
) -> anyhow::Result<()> {
    let found = find(paths)?;
    for w in &found.warnings {
        writeln!(log, "warning: {w}")?;
    }
    let total = found.files.len();
    let (todo, _) = to_check(&found, opts, store, &AtomicBool::new(false))?.expect("uncancelled");
    let todo: Vec<PathBuf> = todo
        .into_iter()
        .filter(|(_, checks)| checks.contains(&Check::Llm))
        .map(|(path, _)| path)
        .collect();
    let cached = total - todo.len();
    if cached > 0 {
        writeln!(
            log,
            "dry run: {} unchanged since an earlier scan, left out (--force to include)",
            files(cached)
        )?;
    }
    if let Some(w) = opts.size_warning() {
        writeln!(log, "warning: {w}")?;
    }
    // `Backend::ready` sends only GETs, so a dry run never loads a model, and one Ollama has not
    // loaded has no size until a scan loads it.
    if opts.backend.context() == Some(llm::Context::NotLoaded) {
        let size_set = opts.chunk_lines.or(opts.backend.chunk_lines).is_some();
        let (set, then) = if size_set {
            (" as set", "cuts them to what fits")
        } else {
            ("", "fits them to")
        };
        writeln!(
            log,
            "dry run: {}'s model is not loaded, so these chunks are {} lines{set}; a scan loads it \
             and {then} its context",
            opts.backend.label,
            opts.lines_per_chunk()
        )?;
    }
    let mut chunker = Chunker::new(opts.lines_per_chunk());
    let no_cancel = AtomicBool::new(false);
    for path in todo {
        let p = prepare(&path, &opts.langs, &[Check::Llm], None, &no_cancel);
        if let Some(t) = p.truncated {
            writeln!(log, "{}", t.warning(&path))?;
        }
        if let Some(e) = &p.error {
            writeln!(out, "== {}: cannot read: {e}", path.display())?;
            continue;
        }
        let (_, chunks) = chunker.assign(&p.lines);
        for c in chunks {
            writeln!(
                out,
                "== {} (chunk {}, {} lines)",
                path.display(),
                c.id,
                c.lines.len()
            )?;
            let refs: Vec<&Line> = c.lines.iter().collect();
            write!(out, "{}", llm::prompt(&refs))?;
        }
    }
    Ok(())
}

/// A chunk on its way to a worker, with the file whose lines it carries.
struct Queued {
    chunk: Chunk,
    file: Arc<str>,
    /// Its lines failed already as a chunk of another file's, and are sent again as this
    /// file's own ([`Collector::again`]).
    again: bool,
}

impl Queued {
    /// The chunk through the LLM ([`ask`]), as the collector takes it; `None` when `cancel` came
    /// before any call.
    async fn asked(
        self,
        backend: &Backend,
        budget: Option<llm::Budget>,
        wire: &impl Wire,
        waits: Waits<'_>,
        cancel: &AtomicBool,
        outage: &llm::Outage,
    ) -> Option<Msg> {
        let Queued { chunk, file, again } = self;
        let watch = outage.watch(&file, again);
        let asked = ask(backend, &chunk.lines, budget, wire, waits, cancel, &watch);
        let (outcome, made) = asked.await;
        let calls: Vec<LlmCall> = made
            .into_iter()
            .map(|(lines, usage)| LlmCall {
                file: file.to_string(),
                lines,
                usage,
            })
            .collect();
        match outcome {
            Some(result) => Some(Msg::Chunk(ChunkDone {
                id: chunk.id,
                result,
                calls,
            })),
            // Keep partial usage from attempts before cancel, without posting a fake error.
            None => (!calls.is_empty()).then_some(Msg::Usage(calls)),
        }
    }
}

struct ChunkDone {
    id: usize,
    result: Result<Vec<Suggestion>, String>,
    /// Each call made for it to count (see [`ask`]).
    calls: Vec<LlmCall>,
}

struct FileJob {
    prepared: Prepared,
    /// For each line, the (chunk ID, index in chunk) whose answer covers it.
    refs: Vec<(usize, usize)>,
    /// The chunks made for its lines. The others in `refs` are other files', whose lines it
    /// shares.
    own: Vec<usize>,
}

enum Msg {
    File(Box<FileJob>),
    Chunk(ChunkDone),
    Usage(Vec<LlmCall>),
}

/// One chunk through the LLM: its suggestions, and each call made for it to count, in the order
/// they went, with how many lines it sent and what it used when its backend said (a failed call
/// costs too).
///
/// A chunk, or a part of one, has two attempts, where a failed run and an unreadable reply both
/// count as failures. A failure that says the LLM is busy or away, or that the request itself is
/// refused, is not one of the two ([`llm::Fault::again`]): the one waits and is sent again a few
/// times over ([`llm::Pace::SCAN`]), each wait reported through `waits` and ended at once by
/// `cancel`, and the other fails the chunk without a second call. A chunk is sent whole: when it was made, it was cut to the lines whose
/// [`llm::estimate`] fits what `budget`, each call's part of the server's context
/// ([`Backend::budget`]), leaves the prompt, whatever size was set
/// ([`Backend::lines_per_chunk`]). One too big for the server all the same is halved, each half
/// asked in turn, and a half's findings keep their own lines: once the server refuses it or may
/// have cut it ([`TooBig::Prompt`]), down to single lines, which are sent whatever the estimate,
/// since only the server knows what fits. A single line it refuses is a failed attempt like any
/// other: llama-server refuses calls in flight that outgrew the cache they share, and the line can
/// fit once the others are done. Each call's reply is capped at the room `budget` leaves it
/// ([`llm::Budget::cap`]); a reply cut off there, or at the server's own length limit
/// ([`TooBig::Reply`]), halves its chunk once only: a model that loops until the limit is cut off
/// at any size, and halving it down to single lines would cost about two calls a line. A half that
/// fails fails its chunk, and the other half is not sent. Each call reports what it waits on
/// through `waits`.
///
/// `outage` hears of each answer and of how the chunk ended, as one of its file's
/// ([`llm::Watch`]), and once it takes the LLM to be down ([`llm::Outage`]), a chunk makes no
/// further call, nor waits any longer for one, and fails saying so.
async fn ask(
    backend: &Backend,
    lines: &[Line],
    budget: Option<llm::Budget>,
    wire: &impl Wire,
    waits: Waits<'_>,
    cancel: &AtomicBool,
    outage: &llm::Watch<'_>,
) -> (Option<Result<Vec<Suggestion>, String>>, Vec<Call>) {
    let pace = llm::Pace::SCAN;
    ask_at(backend, lines, budget, wire, waits, cancel, outage, pace).await
}

/// [`ask`], its waits for a busy LLM spaced as `pace` says: a scan's own, but in tests, which
/// cannot wait that long.
#[allow(clippy::too_many_arguments)]
async fn ask_at(
    backend: &Backend,
    lines: &[Line],
    budget: Option<llm::Budget>,
    wire: &impl Wire,
    waits: Waits<'_>,
    cancel: &AtomicBool,
    outage: &llm::Watch<'_>,
    pace: llm::Pace,
) -> (Option<Result<Vec<Suggestion>, String>>, Vec<Call>) {
    let mut asker = Asker {
        backend,
        budget,
        wire,
        waits,
        cancel,
        outage,
        pace,
        fault: None,
        answered_since: false,
        calls: Vec::new(),
    };
    let result = asker.chunk(lines).await;
    // A chunk cancelled on the way has no outcome to tell, and one turned away by a server that
    // answered another since says nothing of whether it is down.
    if let Some(result) = &result
        && !(result.is_err() && asker.answered_since)
    {
        outage.chunk(result.as_ref().err().map(|why| (asker.fault, why.as_str())));
    }
    (result, asker.calls)
}

/// A call made for a chunk: how many lines it sent, and what it used when its backend said.
type Call = (usize, Option<Usage>);

/// One chunk's calls ([`ask`]).
struct Asker<'a, W> {
    backend: &'a Backend,
    budget: Option<llm::Budget>,
    /// What carries a server's calls, and the waits between them.
    wire: &'a W,
    /// Where each call reports what it waits on.
    waits: Waits<'a>,
    cancel: &'a AtomicBool,
    /// Whether the scan's chunks have shown the LLM to be down.
    outage: &'a llm::Watch<'a>,
    /// How the calls are spaced while the LLM is busy or away.
    pace: llm::Pace,
    /// What the last call's failure said of the LLM, if it failed and said anything.
    fault: Option<llm::Fault>,
    /// Whether that failure was a busy server's, which has answered another call since it first
    /// turned these lines away ([`llm::Watch::answered_since`]).
    answered_since: bool,
    /// Each call made so far, in the order they went.
    calls: Vec<Call>,
}

/// A chunk, or a part of one, to be asked in one call ([`Asker::chunk`]).
struct Part {
    /// Its lines, of the chunk's.
    lines: Range<usize>,
    /// Whether a reply cut off may still halve it.
    may_split_reply: bool,
}

/// What [`Asker::part`] came to.
enum Asked {
    Found(Vec<Suggestion>),
    /// Too big in one call: it is to be asked as two halves, a reply cut off halving those in
    /// turn only when `may_split_reply`.
    Halve {
        may_split_reply: bool,
    },
    Failed(String),
    /// Cancelled before a call, during one, or during a wait for one.
    Cancelled,
}

impl<W: Wire> Asker<'_, W> {
    /// `lines`, a chunk, through the LLM, in halves where it is too big, the first sent first; the
    /// suggestions keep their lines' indexes in `lines`. A half that fails fails them all, and the
    /// parts after it are not sent. `None` when cancelled.
    async fn chunk(&mut self, lines: &[Line]) -> Option<Result<Vec<Suggestion>, String>> {
        let mut found = Vec::new();
        // What is still to be asked, the next last: a list, since a future cannot hold itself, as
        // one that asked for its own halves would.
        let mut parts = vec![Part {
            lines: 0..lines.len(),
            may_split_reply: true,
        }];
        while let Some(part) = parts.pop() {
            let Range { start, end } = part.lines;
            match self.part(&lines[start..end], part.may_split_reply).await {
                Asked::Found(suggestions) => {
                    found.extend(suggestions.into_iter().map(|s| Suggestion {
                        index: s.index + start,
                        ..s
                    }));
                }
                Asked::Halve { may_split_reply } => {
                    let mid = start + (end - start) / 2;
                    parts.extend([mid..end, start..mid].map(|lines| Part {
                        lines,
                        may_split_reply,
                    }));
                }
                Asked::Failed(why) => return Some(Err(why)),
                Asked::Cancelled => return None,
            }
        }
        Some(Ok(found))
    }

    /// `lines`, a chunk or part of one, through the LLM; a reply cut off halves them only when
    /// `may_split_reply`.
    async fn part(&mut self, lines: &[Line], may_split_reply: bool) -> Asked {
        let several = lines.len() > 1;
        let refs: Vec<&Line> = lines.iter().collect();
        let prompt = llm::prompt(&refs);
        // The attempts that count against the two, and the waits for a busy LLM, which do not.
        let (mut attempts, mut waited) = (0, 0);
        // How many calls the LLM had answered when it first turned these lines away as busy.
        let mut answers = None;
        loop {
            if self.cancel.load(Ordering::Acquire) {
                return Asked::Cancelled;
            }
            if let Some(down) = self.outage.down() {
                return Asked::Failed(down);
            }
            let calling = self.outage.calling();
            let called = self.backend.call_over(
                self.wire,
                &prompt,
                self.backend.timeout,
                self.budget,
                self.waits,
                self.cancel,
            );
            let Answer {
                reply,
                used,
                too_big,
                fault,
            } = called.await;
            match used {
                Used::Reported(usage) => self.calls.push((lines.len(), Some(usage))),
                Used::Unreported => self.calls.push((lines.len(), None)),
                Used::Untracked => {}
            }
            // A reply cut off is an answer too.
            if reply.is_ok() || too_big == Some(TooBig::Reply) {
                self.outage.answered();
            }
            // Only now, with its answer counted: over before that, it would leave a busy server
            // that has just answered looking down at another worker's refusal.
            drop(calling);
            let failed = match (too_big, reply) {
                (Some(TooBig::Prompt), _) if several => return Asked::Halve { may_split_reply },
                (Some(TooBig::Reply), _) if several && may_split_reply => {
                    return Asked::Halve {
                        may_split_reply: false,
                    };
                }
                (_, reply) => match reply.and_then(|reply| llm::parse(&reply, &refs)) {
                    Ok(parsed) => return Asked::Found(parsed.suggestions),
                    Err(e) => e,
                },
            };
            // A call the cancel ended has failed for no reason of the chunk's, so the chunk has
            // no outcome, whichever of its attempts that was: its file is left as cancelled, not
            // recorded as failed.
            if self.cancel.load(Ordering::Acquire) {
                return Asked::Cancelled;
            }
            // A refusal for the chunk's size is the chunk's own, whatever its status: a single
            // line refused that way has its second attempt, as before, and says nothing of the
            // LLM.
            let fault = fault.filter(|_| too_big.is_none());
            self.fault = fault;
            self.answered_since = fault.is_some_and(llm::Fault::busy) && {
                let answers = *answers.get_or_insert_with(|| self.outage.answers());
                self.outage.answered_since(answers)
            };
            let again = fault.map_or(llm::Again::Once, llm::Fault::again);
            match (again, fault) {
                (llm::Again::Later(asked), Some(fault)) if waited < self.pace.tries(fault) => {
                    let Some(wait) = self.pace.wait(waited, asked) else {
                        let asked = asked.map_or(0, |asked| asked.as_secs());
                        return Asked::Failed(format!("{failed}; it said to wait {asked}s"));
                    };
                    waited += 1;
                    if !self.wait(wait, fault).await {
                        return Asked::Cancelled;
                    }
                }
                (llm::Again::Once, _) if attempts == 0 => attempts += 1,
                _ => return Asked::Failed(failed),
            }
        }
    }

    /// Waits `wait` before the chunk is sent again after `fault`, unless cancelled first: `false`
    /// for a wait the cancel ended. One that the LLM being taken to be down ended is over like
    /// one that ran its length: the chunk then fails unsent, without the rest of a wait that can
    /// be minutes. Reported through the waits as it starts and as it ends, like the other things
    /// a call waits on. Only this chunk waits, holding nothing the others need.
    async fn wait(&self, wait: Duration, fault: llm::Fault) -> bool {
        // Rounded up, so a wait under a second is not said as none.
        let secs = wait.as_millis().div_ceil(1000).max(1);
        let line = format!(
            "{}: {}, waiting {secs}s to ask again",
            self.backend.label,
            fault.said()
        );
        let _waiting = llm::Waiting::start(self.waits, llm::Wait::Asking(line));
        let cancelled = || self.cancel.load(Ordering::Acquire);
        let over = || cancelled() || self.outage.is_down();
        self.wire.pause(wait, &over).await;
        !cancelled()
    }
}

/// A worker: runs chunks through the LLM until the queue closes or the collector hangs up. Each
/// call may take `budget` of the server's context ([`ask`]); what it waits on goes to `waits`.
/// Once `outage` takes the LLM to be down, the chunks still queued are answered with that, unsent,
/// so each file already read ends with its reason.
fn work(
    backend: &Backend,
    budget: Option<llm::Budget>,
    queue: &Mutex<mpsc::Receiver<Queued>>,
    out: &mpsc::Sender<Msg>,
    waits: Waits<'_>,
    cancel: &AtomicBool,
    outage: &llm::Outage,
) {
    loop {
        if cancel.load(Ordering::Acquire) {
            return;
        }
        let next = queue.lock().map(|rx| rx.recv());
        let Ok(Ok(queued)) = next else {
            return;
        };
        if cancel.load(Ordering::Acquire) {
            return;
        }
        let asked = queued.asked(backend, budget, &Blocking, waits, cancel, outage);
        let Some(msg) = now(asked) else {
            return;
        };
        if out.send(msg).is_err() {
            return;
        }
    }
}

/// The reader: files in order, each one's new lines queued as chunks, then the file itself. It
/// reads no further file that needs the LLM once `outage` takes that to be down: those left stay
/// unread, as a cancelled scan leaves them, not failed one by one. `sent` counts the files it has
/// sent, which is fewer than `todo` holds when it left some or stopped early.
#[allow(clippy::too_many_arguments)]
fn read(
    todo: &[Todo],
    opts: &Options,
    chunker: &Mutex<Chunker>,
    queue: &mpsc::SyncSender<Queued>,
    out: &mpsc::Sender<Msg>,
    report: &(dyn Fn(Event) + Sync),
    cancel: &AtomicBool,
    outage: &llm::Outage,
    sent: &mut usize,
) {
    for todo in todo {
        if cancel.load(Ordering::Acquire) {
            return;
        }
        if needs_a_down_llm(todo, outage) {
            continue;
        }
        report(Event::Reading(todo.0.clone()));
        let Some((job, chunks)) = read_one(todo, opts, chunker, cancel) else {
            return;
        };
        for chunk in chunks {
            if cancel.load(Ordering::Acquire) {
                return;
            }
            if queue.send(chunk).is_err() {
                return;
            }
        }
        if job.prepared.error.is_some() && cancel.load(Ordering::Acquire) {
            return;
        }
        if out.send(Msg::File(Box::new(job))).is_err() {
            return;
        }
        *sent += 1;
    }
}

/// Whether a file is left unread, since a check it needs is an LLM's that `outage` takes to be
/// down. The timing and the ASR check ask the LLM nothing.
fn needs_a_down_llm((_, checks): &Todo, outage: &llm::Outage) -> bool {
    checks.contains(&Check::Llm) && outage.is_down()
}

/// One file read, with the chunks its new lines make; `None` when `cancel` stopped it.
fn read_one(
    (path, checks): &Todo,
    opts: &Options,
    chunker: &Mutex<Chunker>,
    cancel: &AtomicBool,
) -> Option<(FileJob, Vec<Queued>)> {
    let prepared = prepare(path, &opts.langs, checks, opts.asr.as_ref(), cancel);
    if prepared.cancelled {
        return None;
    }
    let (refs, chunks) = if prepared.error.is_none() {
        // Held for the packing alone: the collector packs with it too ([`Collector::again`]).
        chunker.lock().ok()?.assign(&prepared.lines)
    } else {
        (Vec::new(), Vec::new())
    };
    let own = chunks.iter().map(|c| c.id).collect();
    let file: Arc<str> = path.to_string_lossy().into();
    let queued = chunks
        .into_iter()
        .map(|chunk| Queued {
            chunk,
            file: Arc::clone(&file),
            again: false,
        })
        .collect();
    let job = FileJob {
        prepared,
        refs,
        own,
    };
    Some((job, queued))
}

/// The backend and languages for adding to the run `scan` (`scan --run`): the run's own, which
/// `llm`, `llm_cmd` and `langs`, when given, must match. A run has one backend and one set of
/// languages. An entry's backend is as `settings` has it now, with the model the run recorded. A run
/// that came by import with a command is the exception: its own is never run ([`imported_command`]),
/// so it takes whichever LLM is given.
pub fn resume(
    scan: &ScanRow,
    llm: Option<&str>,
    llm_cmd: Option<&str>,
    langs: &[String],
    settings: &Settings,
) -> Result<(Backend, Vec<String>), String> {
    let header = &scan.header;
    let given = match (llm_cmd, llm) {
        (Some(cmd), _) => Some(Backend::shell(cmd)),
        (None, Some(name)) => Some(Backend::named(name, settings)?),
        (None, None) => None,
    };
    // A server's label waits on the model it settles, so before then it matches a run through its
    // entry with the model the entry asks for as the server named it ([`llm::same_model`]), or with
    // any model when the entry names none.
    let same_llm = |b: &Backend| {
        b.label == header.backend
            || matches!(&b.via, Via::Server(s) if header.backend.split_once('@').is_some_and(
                |(name, model)| name == s.name
                    && s.model.as_deref().is_none_or(|asked| llm::same_model(asked, model))
            ))
    };
    let imported = llm::imported_command(&header.backend).is_some();
    if !imported && given.as_ref().is_some_and(|b| !same_llm(b)) {
        return Err(format!(
            "run {} was scanned with {}; leave out --llm and --llm-cmd to use it",
            scan.name, header.backend
        ));
    }
    let backend = if header.backend == "asr" {
        Backend::asr_only()
    } else if let Some(given) = given.filter(|_| imported) {
        given
    } else {
        // An LLM that cannot be built again is refused when a file needs it: the command the run
        // recorded may not work as it did, and an entry changed since is not what the run called.
        Backend::from_label(&header.backend, settings).unwrap_or_else(|why| Backend {
            label: header.backend.clone(),
            via: Via::Unknown(why),
            chunk_lines: None,
            jobs: llm::JOBS,
            timeout: llm::TIMEOUT,
        })
    };
    let set = |l: &[String]| CheckedWith::new("", l, 0).langs;
    if !langs.is_empty() && set(langs) != set(&header.langs) {
        return Err(format!(
            "run {} checked --lang {}; leave out --lang to use it",
            scan.name,
            header.langs.join(" --lang ")
        ));
    }
    Ok((backend, header.langs.clone()))
}

/// Why run `scan` does not go on with the LLM it records, when that is a command which came by import
/// ([`llm::imported`]): the person has to give one.
pub fn imported_command(scan: &ScanRow) -> Option<String> {
    let command = llm::imported_command(&scan.header.backend)?;
    let name = &scan.name;
    Some(format!(
        "run {name} came by import, so its command is not run: add --llm-cmd or --llm to subcheck \
         scan --run {name} (it was {command})"
    ))
}

/// What a scan records under: the files to read and their checks, and the run.
struct Start {
    todo: Vec<Todo>,
    scan: ScanRow,
}

enum PlanStart {
    Nothing,
    Scan(Start),
    Cancelled,
}

/// A new run for the files that need a check, naming every file found; `Nothing` when none needs
/// one, or `Cancelled` if `cancel` is set before creating the scan row.
fn start_new(
    found: &Found,
    opts: &Options,
    store: &mut Store,
    summary: &mut Summary,
    cancel: &AtomicBool,
) -> anyhow::Result<PlanStart> {
    let Some((todo, cached)) = to_check(found, opts, store, cancel)? else {
        return Ok(PlanStart::Cancelled);
    };
    summary.cached = cached;
    // No run for a scan with nothing to check: an empty run would become the newest and hide the
    // last real one from a plain `subcheck list`.
    if todo.is_empty() {
        return Ok(PlanStart::Nothing);
    }
    if cancel.load(Ordering::Acquire) {
        return Ok(PlanStart::Cancelled);
    }
    let asr_only = opts
        .asr
        .as_ref()
        .is_some_and(|a| a.mode == AsrMode::AsrOnly);
    let header = RunHeader {
        started: Timestamp::now(),
        backend: if asr_only {
            "asr".to_string()
        } else {
            opts.backend.label.clone()
        },
        command: if asr_only {
            Vec::new()
        } else {
            opts.backend.command_line()
        },
        prompt_version: llm::PROMPT_VERSION,
        version: env!("CARGO_PKG_VERSION").to_string(),
        langs: opts.langs.clone(),
        asr_backend: opts.asr.as_ref().map(|a| a.backend_label.clone()),
    };
    let scan = store.begin_scan(&header, &found.files)?;
    Ok(PlanStart::Scan(Start { todo, scan }))
}

/// Adding to the run `name` (`--run`): every file found joins it, and the checks they need are
/// made under it; `Nothing` when none needs one, or `Cancelled` if `cancel` is set before
/// mutating `scan_files`.
fn start_adding(
    name: &str,
    found: &Found,
    opts: &Options,
    store: &mut Store,
    summary: &mut Summary,
    cancel: &AtomicBool,
) -> anyhow::Result<PlanStart> {
    if cancel.load(Ordering::Acquire) {
        return Ok(PlanStart::Cancelled);
    }
    let mut scan = store
        .scan_named(name)?
        .ok_or_else(|| anyhow::anyhow!("no run named {name}"))?;
    summary.run.clone_from(&scan.name);
    let Some((todo, cached)) = to_check(found, opts, store, cancel)? else {
        return Ok(PlanStart::Cancelled);
    };
    summary.cached = cached;
    if needs_llm(&todo) {
        let prompt = scan.header.prompt_version;
        if prompt != llm::PROMPT_VERSION {
            anyhow::bail!(
                "run {} was made with prompt version {prompt}, this subcheck has {}: scan the \
                 files it lacks into a new run",
                scan.name,
                llm::PROMPT_VERSION
            );
        }
        if let Via::Unknown(why) = &opts.backend.via {
            if let Some(why) = imported_command(&scan) {
                anyhow::bail!(why);
            }
            anyhow::bail!(
                "run {} was scanned with {why}: scan the files it lacks into a new run",
                scan.name
            );
        }
    }
    if cancel.load(Ordering::Acquire) {
        return Ok(PlanStart::Cancelled);
    }
    store.add_files(scan.id, &found.files)?;
    if let Some(asr) = &opts.asr
        && scan.header.asr_backend.is_none()
    {
        store.set_asr_backend(scan.id, &asr.backend_label)?;
        scan.header.asr_backend = Some(asr.backend_label.clone());
    }
    if todo.is_empty() {
        return Ok(PlanStart::Nothing);
    }
    Ok(PlanStart::Scan(Start { todo, scan }))
}

/// The files under `paths` and what each needs, and the run they go under: a new one, or with
/// `--run` (`opts.into`) the run named. Every file found is the run's, skipped ones too, before
/// checking starts. Warnings go to `log`.
pub fn plan(
    paths: &[PathBuf],
    opts: &Options,
    store: &mut Store,
    log: &mut dyn Write,
) -> anyhow::Result<Planned> {
    match plan_until(paths, opts, store, log, &AtomicBool::new(false))? {
        PlanEnd::Planned(planned) => Ok(planned),
        PlanEnd::Cancelled => unreachable!("uncancelled plan_until cannot cancel"),
    }
}

/// Plan a scan as [`plan`] does, stopping before creating or mutating any scan row if `cancel`
/// becomes `true`.
pub fn plan_until(
    paths: &[PathBuf],
    opts: &Options,
    store: &mut Store,
    log: &mut dyn Write,
    cancel: &AtomicBool,
) -> anyhow::Result<PlanEnd> {
    if cancel.load(Ordering::Acquire) {
        return Ok(PlanEnd::Cancelled);
    }
    let Some(found) = find_until(paths, cancel)? else {
        return Ok(PlanEnd::Cancelled);
    };
    plan_found_until(&found, opts, store, log, cancel)
}

/// Plan a scan of the files `found` as [`plan`] does of the paths they were found under.
pub fn plan_found(
    found: &Found,
    opts: &Options,
    store: &mut Store,
    log: &mut dyn Write,
) -> anyhow::Result<Planned> {
    match plan_found_until(found, opts, store, log, &AtomicBool::new(false))? {
        PlanEnd::Planned(planned) => Ok(planned),
        PlanEnd::Cancelled => unreachable!("uncancelled plan_found_until cannot cancel"),
    }
}

/// Plan a scan of the files `found` as [`plan_until`] does of the paths they were found under,
/// without walking the paths or asking the files' sizes and times again: a file that changed
/// since it was found is judged as it was then, and read as it is when the scan comes to it.
pub fn plan_found_until(
    found: &Found,
    opts: &Options,
    store: &mut Store,
    log: &mut dyn Write,
    cancel: &AtomicBool,
) -> anyhow::Result<PlanEnd> {
    if cancel.load(Ordering::Acquire) {
        return Ok(PlanEnd::Cancelled);
    }
    for w in &found.warnings {
        writeln!(log, "warning: {w}")?;
    }
    let mut summary = Summary {
        files: found.files.len(),
        paths: found
            .paths
            .iter()
            .map(|p| store::absolute(p))
            .collect::<io::Result<_>>()?,
        ..Summary::default()
    };
    let start = match &opts.into {
        None => start_new(found, opts, store, &mut summary, cancel)?,
        Some(name) => start_adding(name, found, opts, store, &mut summary, cancel)?,
    };
    Ok(match start {
        PlanStart::Cancelled => PlanEnd::Cancelled,
        PlanStart::Nothing => PlanEnd::Planned(Planned::Nothing(summary)),
        PlanStart::Scan(start) => {
            summary.run.clone_from(&start.scan.name);
            PlanEnd::Planned(Planned::Scan(Plan { start, summary }))
        }
    })
}

/// Run `plan`: one reader thread, `-j` workers, and the collector on this thread, which saves
/// each file the moment its lines are all answered. `report` hears each step (see [`Event`]),
/// from the reader's thread, the workers' and this one. An LLM taken to be down is an error, which
/// has no summary: [`execute_until`] gives both.
pub fn execute(
    plan: Plan,
    opts: &Options,
    store: &mut Store,
    log: &mut dyn Write,
    report: &(dyn Fn(Event) + Sync),
) -> anyhow::Result<Summary> {
    match execute_until(plan, opts, store, log, report, &AtomicBool::new(false))? {
        ExecuteEnd::Done(summary) | ExecuteEnd::Cancelled(summary) => Ok(summary),
        ExecuteEnd::Stopped(_, why) => Err(anyhow::anyhow!(why)),
    }
}

/// Run `plan` as [`execute`] does, stopping early when `cancel` becomes `true`. Finished files
/// stay saved; unfinished files are dropped without marking them failed while keeping completed
/// LLM call usage.
///
/// It stops early too once chunks or files in a row show the LLM to be down ([`llm::Outage`]): the
/// files already read are saved as they ended, those that need no LLM are checked, and the rest
/// are left unread.
pub fn execute_until(
    plan: Plan,
    opts: &Options,
    store: &mut Store,
    log: &mut dyn Write,
    report: &(dyn Fn(Event) + Sync),
    cancel: &AtomicBool,
) -> anyhow::Result<ExecuteEnd> {
    let Plan {
        start: Start { todo, scan },
        summary,
    } = plan;
    if cancel.load(Ordering::Acquire) && !todo.is_empty() {
        return Ok(ExecuteEnd::Cancelled(summary));
    }
    report(Event::Queued(todo.iter().map(|(p, _)| p.clone()).collect()));
    // The reader's, and the collector's for the lines it sends again.
    let chunker = Mutex::new(Chunker::new(opts.lines_per_chunk()));
    let mut collector = Collector {
        store,
        scan,
        opts,
        report,
        summary,
        total: todo.len(),
        done: 0,
        answers: HashMap::new(),
        waiting: Vec::new(),
        follow: None,
        unsaved: Vec::new(),
    };
    let outage = llm::Outage::new();
    let waiting = |wait| report(Event::Waiting(wait));
    let waits = llm::CallWaits::new(&waiting);
    // How many files the reader sends: every one, until it stops early and says how many it
    // sent.
    let coming = AtomicUsize::new(todo.len());
    thread::scope(|scope| -> anyhow::Result<()> {
        // Created inside the scope so an early return drops the receivers: workers and the
        // reader then fail their next send and stop, instead of running the rest of the queue.
        let (queue_tx, queue_rx) = mpsc::sync_channel::<Queued>(opts.jobs.max(1) * 2);
        let queue_rx = Arc::new(Mutex::new(queue_rx));
        let (msg_tx, msg_rx) = mpsc::channel::<Msg>();
        let budget = opts.backend.budget(opts.jobs);
        let outage = &outage;
        let waits = &waits;
        let workers: Vec<_> = (0..opts.jobs.max(1))
            .map(|_| {
                let queue_rx = Arc::clone(&queue_rx);
                let msg_tx = msg_tx.clone();
                scope.spawn(move || {
                    work(
                        &opts.backend,
                        budget,
                        &queue_rx,
                        &msg_tx,
                        &waits.call(),
                        cancel,
                        outage,
                    );
                })
            })
            .collect();
        // Drop the caller's queue handle so all workers exiting on cancel closes queue_rx
        // and unblocks a reader waiting on a full channel.
        drop(queue_rx);
        // Lines sent again wait for a place in the queue on a thread of their own: the reader
        // keeps the queue full, and a collector waiting on it would save and report nothing until
        // a call ended. The wait is a blocking send, as the reader's is, so that they take turns;
        // a collector trying now and then would find the reader had taken every place.
        let (again_tx, again_rx) = mpsc::channel::<Queued>();
        let again_queue = queue_tx.clone();
        scope.spawn(move || {
            for queued in again_rx {
                if again_queue.send(queued).is_err() {
                    return;
                }
            }
        });
        collector.follow = Some(Follow {
            chunker: &chunker,
            queue: again_tx,
        });
        let (todo, chunker, coming) = (&todo, &chunker, &coming);
        scope.spawn(move || {
            // Told after its last file is sent, and if it panics: the collector counts on no
            // more than these.
            let mut sent = Sent { files: 0, coming };
            read(
                todo,
                opts,
                chunker,
                &queue_tx,
                &msg_tx,
                report,
                cancel,
                outage,
                &mut sent.files,
            );
        });
        // The workers run until the queue closes, so one that has ended while the collector
        // still holds the queue open was cancelled, or panicked.
        let stopped = || workers.iter().any(thread::ScopedJoinHandle::is_finished);
        // However it ends, a panic too: the scope waits for the workers, and they for the
        // queue to close.
        let collector = LetGo(&mut collector);
        collector.0.collect(&msg_rx, log, cancel, &stopped, coming)
    })?;
    Ok(collector.ended(cancel, &outage))
}

/// Run `plan` as [`execute_until`] does, on the one thread a browser has: a file is read whenever
/// fewer than `-j` calls are out, each sent over `wire`, and `rest` is awaited before each, so
/// that what else the thread does gets its turn. `cancel` is looked at each time this is polled:
/// the calls still out are then given up, each counted as one that did not say what it used.
pub async fn execute_over(
    plan: Plan,
    opts: &Options,
    store: &mut Store,
    report: &(dyn Fn(Event) + Sync),
    cancel: &AtomicBool,
    wire: &impl Wire,
    rest: impl AsyncFn(),
) -> anyhow::Result<ExecuteEnd> {
    let Plan {
        start: Start { todo, scan },
        summary,
    } = plan;
    if cancel.load(Ordering::Acquire) && !todo.is_empty() {
        return Ok(ExecuteEnd::Cancelled(summary));
    }
    report(Event::Queued(todo.iter().map(|(p, _)| p.clone()).collect()));
    // The collector's for the lines it sends again, which wait here for a call to be over.
    let (again_tx, again_rx) = mpsc::channel::<Queued>();
    let chunker = Mutex::new(Chunker::new(opts.lines_per_chunk()));
    let mut collector = Collector {
        store,
        scan,
        opts,
        report,
        summary,
        total: todo.len(),
        done: 0,
        answers: HashMap::new(),
        waiting: Vec::new(),
        follow: Some(Follow {
            chunker: &chunker,
            queue: again_tx,
        }),
        unsaved: Vec::new(),
    };
    let log = &mut io::sink();
    let budget = opts.backend.budget(opts.jobs);
    let jobs = opts.jobs.max(1);
    let waiting = |wait| report(Event::Waiting(wait));
    let waits = llm::CallWaits::new(&waiting);
    let outage = llm::Outage::new();
    let mut unread = todo.iter();
    let mut queue: VecDeque<Queued> = VecDeque::new();
    let mut calls = Vec::new();
    while !cancel.load(Ordering::Acquire) {
        queue.extend(again_rx.try_iter());
        while calls.len() < jobs
            && let Some(queued) = queue.pop_front()
        {
            let (waits, outage) = (waits.call(), &outage);
            calls.push(Box::pin(async move {
                let asked = queued.asked(&opts.backend, budget, wire, &waits, cancel, outage);
                asked.await
            }));
        }
        // Polled even with a file to read, since a call goes out when it is first polled.
        let wait = calls.len() == jobs || unread.len() == 0;
        match first(&mut calls, wait, cancel).await {
            Some(Some(msg)) => collector.take(msg, log, cancel)?,
            Some(None) => {}
            None if cancel.load(Ordering::Acquire) => {}
            None => {
                let Some(todo) = unread.next() else {
                    break;
                };
                if needs_a_down_llm(todo, &outage) {
                    continue;
                }
                report(Event::Reading(todo.0.clone()));
                rest().await;
                // The cancel may have come during the rest, and a file that cannot be read by then
                // has not failed its check.
                if cancel.load(Ordering::Acquire) {
                    break;
                }
                let Some((job, chunks)) = read_one(todo, opts, &chunker, cancel) else {
                    break;
                };
                queue.extend(chunks);
                collector.take(Msg::File(Box::new(job)), log, cancel)?;
            }
        }
    }
    // Left only by a cancel, which each call ends by.
    while let Some(done) = first(&mut calls, false, cancel).await {
        if let Some(msg) = done {
            collector.take(msg, log, cancel)?;
        }
    }
    collector.end(log, cancel)?;
    Ok(collector.ended(cancel, &outage))
}

/// Polls each of `calls`, and takes out the first that is done. `None` when there is none to wait
/// for, or none is done and `wait` is off or `cancel` came.
async fn first<T, F: Future<Output = T>>(
    calls: &mut Vec<Pin<Box<F>>>,
    wait: bool,
    cancel: &AtomicBool,
) -> Option<T> {
    std::future::poll_fn(|cx| {
        for i in 0..calls.len() {
            if let Poll::Ready(done) = calls[i].as_mut().poll(cx) {
                drop(calls.remove(i));
                return Poll::Ready(Some(done));
            }
        }
        if wait && !calls.is_empty() && !cancel.load(Ordering::Acquire) {
            Poll::Pending
        } else {
            Poll::Ready(None)
        }
    })
    .await
}

/// What `scan` says when it is done, line by line (each to stderr): of a new run, or with
/// `adding` of what it added to one (`--run`).
pub fn summary_lines(s: &Summary, adding: bool) -> Vec<String> {
    if adding {
        return added_lines(s);
    }
    if s.run.is_empty() {
        return vec![if s.files == 0 {
            "Nothing to check: no MKV files found".to_string()
        } else {
            let paths: Vec<String> = s
                .paths
                .iter()
                .map(|p| shell_quote(&p.to_string_lossy()))
                .collect();
            format!(
                "Nothing to check: {} unchanged (subcheck review {})",
                s.cached,
                paths.join(" ")
            )
        }];
    }
    let mut lines = vec![format!(
        "run {}: {} files, {} checked, {} failed{}, {} unchanged since an earlier scan; {} \
         findings{}",
        s.run,
        s.files,
        s.checked,
        s.failed,
        without_asr(s.asr_failed),
        s.cached,
        s.findings,
        of_checks(s.timing, s.asr)
    )];
    lines.extend(s.spent.line(", "));
    lines.extend(unrecorded_warning(s));
    lines.push(review_hint(&s.run));
    lines
}

/// The warning that the store lacks what some of a scan's LLM calls used, so `list` and review
/// show less than its summary counts. `None` when it has them all.
pub fn unrecorded_warning(s: &Summary) -> Option<String> {
    let calls = match s.unrecorded {
        0 => return None,
        1 => "1 LLM call".to_string(),
        n => format!("{n} LLM calls"),
    };
    Some(format!(
        "warning: the database stayed busy: what {calls} used is not recorded"
    ))
}

/// What `scan --run` says it did.
fn added_lines(s: &Summary) -> Vec<String> {
    let mut left = Vec::new();
    if s.cached > 0 {
        left.push(format!("{} with every check already", files(s.cached)));
    }
    if s.checked + s.failed == 0 {
        return vec![format!(
            "Nothing to add to run {}: {}",
            s.run,
            left.join(", ")
        )];
    }
    let left = if left.is_empty() {
        String::new()
    } else {
        format!(" ({} left out)", left.join(", "))
    };
    let mut lines = vec![format!(
        "run {}: added to {}{left}, {} failed{}; {} findings{}",
        s.run,
        files(s.checked + s.failed),
        s.failed,
        without_asr(s.asr_failed),
        s.findings,
        of_checks(s.timing, s.asr)
    )];
    lines.extend(s.spent.line(", "));
    lines.extend(unrecorded_warning(s));
    lines.push(review_hint(&s.run));
    lines
}

/// `, 2 without an ASR check`: nothing when no file's failed.
fn without_asr(files: usize) -> String {
    match files {
        0 => String::new(),
        n => format!(", {n} without an ASR check"),
    }
}

/// ` (3 timing)`, ` (1 ASR)`, or ` (3 timing, 1 ASR)`: nothing when neither has findings.
fn of_checks(timing: usize, asr: usize) -> String {
    match (timing, asr) {
        (0, 0) => String::new(),
        (t, 0) => format!(" ({t} timing)"),
        (0, a) => format!(" ({a} ASR)"),
        (t, a) => format!(" ({t} timing, {a} ASR)"),
    }
}

fn review_hint(run: &str) -> String {
    format!("Review them with: subcheck review {run} (or print them: subcheck list {run})")
}

/// How many files the reader has sent, told to the collector as the reader ends: when it has
/// read them all, when it stops early, and when it panics, which would otherwise leave the
/// collector waiting for the rest.
struct Sent<'a> {
    files: usize,
    coming: &'a AtomicUsize,
}

impl Drop for Sent<'_> {
    fn drop(&mut self) {
        self.coming.store(self.files, Ordering::Release);
    }
}

/// The collector while it collects, closing its end of the workers' queue as it is done:
/// however that is, since a collector that panicked with the queue open would leave the scan
/// waiting on workers that wait on the queue.
struct LetGo<'a, 'b>(&'a mut Collector<'b>);

impl Drop for LetGo<'_, '_> {
    fn drop(&mut self) {
        self.0.follow = None;
    }
}

/// Where the collector sends lines again ([`Collector::again`]): the chunker the reader packs
/// with, and the way to the workers' queue, which never makes the collector wait.
struct Follow<'a> {
    chunker: &'a Mutex<Chunker>,
    queue: mpsc::Sender<Queued>,
}

/// How long the collector waits for a message before it looks whether the scan is being stopped.
const POLL: Duration = Duration::from_millis(100);

/// Saves each file the moment every one of its lines has an answer.
struct Collector<'a> {
    store: &'a mut Store,
    scan: ScanRow,
    opts: &'a Options,
    /// Told of each file's progress and of every record saved.
    report: &'a (dyn Fn(Event) + Sync),
    summary: Summary,
    total: usize,
    done: usize,
    answers: HashMap<usize, Result<Vec<Suggestion>, String>>,
    waiting: Vec<FileJob>,
    /// `None` once no file can have lines sent again, which closes the collector's end of the
    /// queue.
    follow: Option<Follow<'a>>,
    /// The LLM calls whose usage the database was too busy to take: saved with the next.
    unsaved: Vec<LlmCall>,
}

impl Collector<'_> {
    /// Runs until the reader and every worker have hung up. `stopped` says whether a worker has
    /// ended, and `coming` how many files the reader sends: all of them, until a reader that
    /// stops early (an LLM that is down, [`read`]) says how many it sent.
    fn collect(
        &mut self,
        rx: &mpsc::Receiver<Msg>,
        log: &mut dyn Write,
        cancel: &AtomicBool,
        stopped: &dyn Fn() -> bool,
        coming: &AtomicUsize,
    ) -> anyhow::Result<()> {
        let mut received = 0;
        loop {
            // The workers end when the queue closes, and the collector holds it open to send
            // lines again. It lets go once every file has come and none waits, and when the scan
            // is being stopped, which no message need tell it: so it looks between messages.
            let settled = received == coming.load(Ordering::Acquire) && self.waiting.is_empty();
            if self.follow.is_some() && (settled || cancel.load(Ordering::Acquire) || stopped()) {
                self.follow = None;
            }
            let msg = match rx.recv_timeout(POLL) {
                Ok(msg) => msg,
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            };
            received += usize::from(matches!(msg, Msg::File(_)));
            self.take(msg, log, cancel)?;
        }
        self.end(log, cancel)
    }

    /// Takes what the reader or a worker did, and saves each file that has its last answer by it.
    fn take(&mut self, msg: Msg, log: &mut dyn Write, cancel: &AtomicBool) -> anyhow::Result<()> {
        match msg {
            Msg::File(job) => {
                let at = self.waiting.len();
                self.waiting.push(*job);
                if !cancel.load(Ordering::Acquire) {
                    // A chunk it shares may have failed before the file came.
                    self.again(at);
                    let job = &self.waiting[at];
                    let (answered, chunks) = self.asked(&job.refs);
                    if chunks > 0 {
                        (self.report)(Event::Asking {
                            path: job.prepared.path.clone(),
                            answered,
                            chunks,
                        });
                    }
                }
            }
            Msg::Usage(calls) => self.record_calls(calls)?,
            Msg::Chunk(c) => {
                // Saved as they come, so a scan cut short still says what it used.
                self.record_calls(c.calls)?;
                let id = c.id;
                if c.result.is_err()
                    && let Some(follow) = &self.follow
                    && let Ok(mut chunker) = follow.chunker.lock()
                {
                    chunker.forget(id);
                }
                self.answers.insert(id, c.result);
                if !cancel.load(Ordering::Acquire) {
                    for at in 0..self.waiting.len() {
                        if !self.waiting[at].refs.iter().any(|&(chunk, _)| chunk == id) {
                            continue;
                        }
                        self.again(at);
                        let job = &self.waiting[at];
                        let (answered, chunks) = self.asked(&job.refs);
                        (self.report)(Event::Asking {
                            path: job.prepared.path.clone(),
                            answered,
                            chunks,
                        });
                    }
                }
            }
        }
        while let Some(i) = self.waiting.iter().position(|j| self.ready(j)) {
            let job = self.waiting.remove(i);
            let done = self.finish(job, log)?;
            (self.report)(done);
        }
        Ok(())
    }

    /// How the scan ended, once all is taken and saved.
    fn ended(self, cancel: &AtomicBool, outage: &llm::Outage) -> ExecuteEnd {
        let unread = self.total - self.done;
        if cancel.load(Ordering::Acquire) && unread > 0 {
            ExecuteEnd::Cancelled(self.summary)
        } else if unread > 0
            && let Some(stopped) = outage.stopped(unread, self.total)
        {
            ExecuteEnd::Stopped(self.summary, stopped)
        } else {
            ExecuteEnd::Done(self.summary)
        }
    }

    /// Once nothing more comes: fails the files left without an answer, unless `cancel` came.
    fn end(&mut self, log: &mut dyn Write, cancel: &AtomicBool) -> anyhow::Result<()> {
        // The last try for usage the database was too busy to take. The summary counts it either
        // way; only the store, and so `list` and review, would not.
        if !self.save_usage()? {
            self.summary.unrecorded = self.unsaved.len();
        }
        if cancel.load(Ordering::Acquire) {
            self.waiting.clear();
            return Ok(());
        }
        for job in std::mem::take(&mut self.waiting) {
            let p = job.prepared;
            let mut said = Vec::new();
            if let Some(t) = p.truncated {
                say(log, &mut said, t.warning(&p.path))?;
            }
            self.summary.failed += 1;
            let error = "no answer for some lines".to_string();
            let path = p.path.to_string_lossy().into_owned();
            self.failed(&p, &path, &error)?;
            say(
                log,
                &mut said,
                format!("{}: FAILED: {error}", p.path.display()),
            )?;
            (self.report)(Event::Finished {
                path: p.path,
                error: Some(error),
                findings: 0,
                lines: said,
            });
        }
        Ok(())
    }

    /// Count `calls`, and save what they used with any the database was too busy for before.
    fn record_calls(&mut self, calls: Vec<LlmCall>) -> anyhow::Result<()> {
        if calls.is_empty() {
            return Ok(());
        }
        for call in calls {
            let call = storable(call);
            self.summary.spent.add(call.usage.as_ref());
            self.unsaved.push(call);
        }
        self.save_usage()?;
        Ok(())
    }

    /// Save the usage not yet saved, and tell the hook: whether it is saved. A database that
    /// stays too busy for it is no error, as for a file's save, and loses no answer: the calls
    /// wait for the next to come, or for the scan's end.
    fn save_usage(&mut self) -> anyhow::Result<bool> {
        if self.unsaved.is_empty() {
            return Ok(true);
        }
        match self.store.add_usage(self.scan.id, &self.unsaved) {
            Ok(()) => {
                let saved = std::mem::take(&mut self.unsaved);
                (self.report)(Event::Appended(
                    saved.into_iter().map(Record::Usage).collect(),
                ));
                Ok(true)
            }
            Err(e) if store::is_busy(&e) => Ok(false),
            Err(e) => Err(e.into()),
        }
    }

    /// A file whose lines all have their answers: saved in one transaction (its checks, or its
    /// failed attempt), its lines logged, and what it came to, for the hook. A save the database
    /// stays too busy for fails the file: nothing of it is saved, so the next scan checks it again.
    #[allow(clippy::too_many_lines)] // one file's save, then its log, in the order written
    fn finish(&mut self, job: FileJob, log: &mut dyn Write) -> anyhow::Result<Event> {
        let FileJob {
            prepared: mut p,
            refs,
            own,
        } = job;
        self.done += 1;
        let name = p
            .path
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        let progress = format!("[{}/{}] {name}", self.done, self.total);
        let path = p.path.to_string_lossy().into_owned();
        let mut said = Vec::new();
        if let Some(t) = p.truncated {
            say(log, &mut said, t.warning(&p.path))?;
        }
        // The failure of a chunk of its own first: `ready` lets through no file whose only failed
        // chunk is another file's, and the rest guards that.
        let llm_error = own
            .iter()
            .chain(refs.iter().map(|(chunk, _)| chunk))
            .find_map(|chunk| self.answers[chunk].as_ref().err())
            .map(|e| format!("LLM: {e}"));
        let mut error = p.error.clone().or(llm_error);
        let timing = p.timing.len();
        let asr_count = p.asr.len();
        let mut found = 0;
        if let Some(e) = &error {
            self.failed(&p, &path, e)?;
        } else {
            let mut made = Vec::new();
            for &check in &p.checks {
                let findings = match check {
                    Check::Llm => findings(&self.answers, &p.lines, &refs, &path),
                    Check::Timing => std::mem::take(&mut p.timing),
                    Check::Asr => std::mem::take(&mut p.asr),
                };
                made.push(Made {
                    with: checked_with(self.opts, check),
                    lines: p.lines.len(),
                    findings,
                });
            }
            // The failed attempt at the ASR check makes the file's earlier one stale
            // ([`Store::is_fresh`]), so the next scan makes that check again, and no other. The
            // hook is not told of it: the file has not failed.
            let asr = checked_with(self.opts, Check::Asr);
            let failed = p.asr_failed.as_ref();
            let failed = failed.map(|e| (&asr, p.lines.len(), e.as_str()));
            let attempt = self.attempt(&p, &path);
            match self.store.save_beside(&attempt, failed, made) {
                Ok(Saved { findings, carried }) => {
                    found = findings.len();
                    let mut records = vec![Record::File(record(&p, &path, None))];
                    records.extend(findings.into_iter().map(Record::Finding));
                    records.extend(carried.into_iter().map(Record::Decision));
                    (self.report)(Event::Appended(records));
                }
                Err(e) if store::is_busy(&e) => error = Some(format!("not saved: {e}")),
                Err(e) => return Err(e.into()),
            }
        }
        if let Some(e) = &error {
            self.summary.failed += 1;
            say(log, &mut said, format!("{progress}: FAILED: {e}"))?;
        } else {
            self.summary.checked += 1;
            self.summary.findings += found;
            self.summary.timing += timing;
            self.summary.asr += asr_count;
            self.summary.asr_failed += usize::from(p.asr_failed.is_some());
            let line = if p.checks.contains(&Check::Llm) {
                format!(
                    "{progress}: {} lines, {found} findings{}",
                    p.lines.len(),
                    of_checks(timing, asr_count)
                )
            } else if p.checks.contains(&Check::Asr) && p.checks.contains(&Check::Timing) {
                format!(
                    "{progress}: ASR + timing, {found} findings{}",
                    of_checks(timing, asr_count)
                )
            } else if p.checks.contains(&Check::Asr) {
                format!("{progress}: ASR only, {found} findings")
            } else {
                format!("{progress}: timing only, {found} findings")
            };
            say(log, &mut said, line)?;
        }
        for note in &p.timing_notes {
            say(log, &mut said, format!("    {note}"))?;
        }
        for note in &p.asr_notes {
            say(log, &mut said, format!("    {note}"))?;
        }
        if self.opts.verbose {
            for note in &p.notes {
                say(log, &mut said, format!("    {note}"))?;
            }
        }
        Ok(Event::Finished {
            path: p.path,
            error,
            findings: found,
            lines: said,
        })
    }
}

impl Collector<'_> {
    /// What the scan read of the file, for its save.
    fn attempt<'p>(&self, p: &'p Prepared, path: &'p str) -> Attempt<'p> {
        Attempt {
            scan: self.scan.id,
            path,
            size: p.size,
            mtime: p.mtime,
            tracks: &p.tracks,
            truncated: p.truncated,
            at: Timestamp::now(),
        }
    }

    /// Save a failed attempt at the file's checks, and tell the hook. It replaces nothing: the
    /// file's earlier findings stay current. A database too busy to take it is no further error,
    /// as the file has failed already.
    fn failed(&mut self, p: &Prepared, path: &str, error: &str) -> anyhow::Result<()> {
        // With the ASR check, when it was tried and failed first.
        let tried: Vec<(CheckedWith, usize)> = p
            .checks
            .iter()
            .chain(p.asr_failed.as_ref().map(|_| &Check::Asr))
            .map(|&c| (checked_with(self.opts, c), p.lines.len()))
            .collect();
        match self.store.fail(&self.attempt(p, path), &tried, error) {
            Ok(()) => {
                let failed = record(p, path, Some(error));
                (self.report)(Event::Appended(vec![Record::File(failed)]));
                Ok(())
            }
            Err(e) if store::is_busy(&e) => Ok(()),
            Err(e) => Err(e.into()),
        }
    }

    /// Whether chunk `id` has answered, and failed.
    fn lost(&self, id: usize) -> bool {
        matches!(self.answers.get(&id), Some(Err(_)))
    }

    /// Whether `job` has lines that went unchecked in another file's chunk, which failed, and
    /// no failed chunk of its own: a file fails for its own chunks alone, and one that has failed
    /// has no use for the other lines.
    fn owed(&self, job: &FileJob) -> bool {
        !job.own.iter().any(|&id| self.lost(id))
            && job
                .refs
                .iter()
                .any(|&(id, _)| self.lost(id) && !job.own.contains(&id))
    }

    /// Whether every one of `job`'s lines has its answer, or a chunk of the file's own failed
    /// for it. Lines owed to it ([`Collector::owed`]) keep it waiting, so it is never saved as
    /// checked with a line no answer covers: until they are sent again, and with no queue left
    /// to send them on, to the end, where the file fails or a cancelled scan drops it.
    fn ready(&self, job: &FileJob) -> bool {
        job.refs
            .iter()
            .all(|(chunk, _)| self.answers.contains_key(chunk))
            && !self.owed(job)
    }

    /// Send again, in chunks of the waiting file `at`'s own, the lines it shares with another
    /// file whose chunk failed, so that the failure costs it nothing but the wait. A line some
    /// file has sent again already points at that chunk instead, as a line is sent once
    /// ([`Chunker`]). Does nothing for a file that is owed no lines.
    fn again(&mut self, at: usize) {
        let job = &self.waiting[at];
        if !self.owed(job) {
            return;
        }
        let Some(follow) = &self.follow else {
            return;
        };
        let owed: Vec<usize> = (0..job.refs.len())
            .filter(|&i| self.lost(job.refs[i].0) && !job.own.contains(&job.refs[i].0))
            .collect();
        let lines: Vec<Line> = owed
            .iter()
            .map(|&i| job.prepared.lines[i].clone())
            .collect();
        // Every chunk that failed is forgotten as its answer comes, so these point at none.
        let Ok((refs, chunks)) = follow.chunker.lock().map(|mut c| c.assign(&lines)) else {
            self.follow = None;
            return;
        };
        let file: Arc<str> = job.prepared.path.to_string_lossy().into();
        let job = &mut self.waiting[at];
        for (i, r) in owed.into_iter().zip(refs) {
            job.refs[i] = r;
        }
        job.own.extend(chunks.iter().map(|c| c.id));
        for chunk in chunks {
            let file = Arc::clone(&file);
            let queued = Queued {
                chunk,
                file,
                again: true,
            };
            // Only with every worker gone: the file then waits to the end.
            if follow.queue.send(queued).is_err() {
                self.follow = None;
                return;
            }
        }
    }

    /// Of the chunks that answer a file's lines (`refs`), how many have answered, and how many
    /// there are.
    fn asked(&self, refs: &[(usize, usize)]) -> (usize, usize) {
        let mut ids: Vec<usize> = refs.iter().map(|&(chunk, _)| chunk).collect();
        ids.sort_unstable();
        ids.dedup();
        let answered = ids
            .iter()
            .filter(|id| self.answers.contains_key(id))
            .count();
        (answered, ids.len())
    }
}

/// `call` as the store can hold it. SQLite's integers are signed, and the store refuses a count
/// past them, which would end the scan: a count that large is a backend's nonsense, cut here to
/// the largest the store holds.
fn storable(mut call: LlmCall) -> LlmCall {
    if let Some(usage) = &mut call.usage {
        let counts = [
            Some(&mut usage.input_tokens),
            Some(&mut usage.output_tokens),
            usage.cache_read_tokens.as_mut(),
            usage.cache_write_tokens.as_mut(),
        ];
        for tokens in counts.into_iter().flatten() {
            *tokens = (*tokens).min(i64::MAX.unsigned_abs());
        }
    }
    call
}

/// The file's record of what this scan made of it, for the hook: the checks it made, or none for a
/// failed attempt, which makes none. Review's model merges it into the file's record as a view
/// would ([`FileRecord::merge`]).
fn record(p: &Prepared, path: &str, error: Option<&str>) -> FileRecord {
    FileRecord {
        path: path.to_string(),
        size: p.size,
        mtime: p.mtime,
        error: error.map(Into::into),
        tracks: p.tracks.clone(),
        lines: p.lines.len(),
        truncated: p.truncated,
        checks: if error.is_some() {
            Vec::new()
        } else {
            p.checks.clone()
        },
    }
}

/// Write `line` to the log, and keep it for the file's [`Event::Finished`].
fn say(log: &mut dyn Write, said: &mut Vec<String>, line: String) -> io::Result<()> {
    writeln!(log, "{line}")?;
    said.push(line);
    Ok(())
}

/// One finding per distinct suggestion for each line, with up to two lines of context either side.
/// Numbered 0: the store gives each its ID as it saves it.
fn findings(
    answers: &HashMap<usize, Result<Vec<Suggestion>, String>>,
    lines: &[Line],
    refs: &[(usize, usize)],
    path: &str,
) -> Vec<Finding> {
    let context = |from: usize, to: usize| -> Vec<String> {
        let to = to.min(lines.len());
        lines[from.min(to)..to]
            .iter()
            .map(|l| l.text.clone())
            .collect()
    };
    let mut out = Vec::new();
    for (i, (line, (chunk, index))) in lines.iter().zip(refs).enumerate() {
        let Some(Ok(suggestions)) = answers.get(chunk) else {
            continue;
        };
        let mut seen: Vec<&str> = Vec::new();
        for s in suggestions.iter().filter(|s| s.index == *index) {
            if seen.contains(&s.corrected.as_str()) {
                continue;
            }
            seen.push(&s.corrected);
            out.push(Finding {
                id: 0,
                file: path.to_string(),
                style: line.style.clone(),
                original: line.text.clone(),
                suggestion: s.corrected.clone(),
                reason: s.reason.clone(),
                source: "llm".into(),
                occurrences: line.occurrences.clone(),
                before: context(i.saturating_sub(2), i),
                after: context(i + 1, i + 3),
                timing: None,
                retime: None,
            });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::*;
    use crate::asr::run::tests::english_mkv;
    use crate::llm::Context;
    use crate::test_support::{
        FakeServer, Reply, Request, TYPOS_LINES, answered, copied, fitting_lines, fixture,
        models_reply, prompt_lines, scan_row,
    };
    use crate::text::Occurrence;

    fn ask(
        backend: &Backend,
        lines: &[Line],
        budget: Option<llm::Budget>,
        waits: Waits<'_>,
    ) -> (Result<Vec<Suggestion>, String>, Vec<Call>) {
        let (result, calls) = asked_until(
            backend,
            lines,
            budget,
            waits,
            &AtomicBool::new(false),
            &llm::Outage::new().watch("ep01.mkv", false),
        );
        (result.expect("not cancelled"), calls)
    }

    /// [`super::ask`] over a real connection, until `cancel`.
    fn asked_until(
        backend: &Backend,
        lines: &[Line],
        budget: Option<llm::Budget>,
        waits: Waits<'_>,
        cancel: &AtomicBool,
        outage: &llm::Watch<'_>,
    ) -> Asked {
        asked_at(
            backend,
            lines,
            budget,
            waits,
            cancel,
            outage,
            llm::Pace::SCAN,
        )
    }

    /// [`super::ask_at`] over a real connection.
    fn asked_at(
        backend: &Backend,
        lines: &[Line],
        budget: Option<llm::Budget>,
        waits: Waits<'_>,
        cancel: &AtomicBool,
        outage: &llm::Watch<'_>,
        pace: llm::Pace,
    ) -> Asked {
        now(super::ask_at(
            backend, lines, budget, &Blocking, waits, cancel, outage, pace,
        ))
    }

    fn line(text: &str) -> Line {
        Line {
            style: "D".into(),
            text: text.into(),
            occurrences: vec![Occurrence {
                track: 0,
                start_ms: 0,
                end_ms: 1,
            }],
        }
    }

    fn langs(l: &[&str]) -> Vec<String> {
        l.iter().map(|l| (*l).to_string()).collect()
    }

    #[test]
    fn adding_to_a_run_takes_its_backend_and_languages_unless_they_are_given_alike() {
        let none = Settings::parse(Path::new("/c/config.toml"), "").unwrap();
        let resume = |run: &ScanRow, llm, llm_cmd, langs: &[String]| {
            super::resume(run, llm, llm_cmd, langs, &none)
        };
        let run = scan_row("claude", &["eng", "und"]);
        let (b, l) = resume(&run, None, None, &[]).unwrap();
        assert_eq!((b.label.as_str(), l), ("claude", langs(&["eng", "und"])));
        // The same, given again (in another order).
        let (b, _) = resume(&run, Some("claude"), None, &langs(&["und", "eng"])).unwrap();
        assert_eq!(b.label, "claude");
        assert_eq!(
            resume(&run, Some("gpt"), None, &[]).unwrap_err(),
            "run r was scanned with claude; leave out --llm and --llm-cmd to use it"
        );
        assert_eq!(
            resume(&run, None, None, &langs(&["eng"])).unwrap_err(),
            "run r checked --lang eng --lang und; leave out --lang to use it"
        );
        // A command LLM comes back from its label.
        let cmd = scan_row("cmd:my-llm --x", &["eng"]);
        let (b, _) = resume(&cmd, None, None, &[]).unwrap();
        assert_eq!(b.command_line(), ["sh", "-c", "my-llm --x"]);
        // One that came by import does not, and the run goes on with the LLM given, whichever.
        let imported = scan_row(&llm::imported("cmd:my-llm --x"), &["eng"]);
        let (b, _) = resume(&imported, None, None, &[]).unwrap();
        assert!(matches!(b.via, Via::Unknown(_)));
        assert_eq!(b.command_line(), Vec::<String>::new());
        let (b, _) = resume(&imported, None, Some("mine"), &[]).unwrap();
        assert_eq!(b.command_line(), ["sh", "-c", "mine"]);
        let (b, _) = resume(&imported, Some("claude"), None, &[]).unwrap();
        assert_eq!(b.label, "claude");
        // A backend this subcheck does not know: unknown, refused later if a file needs it,
        // whatever command the run recorded.
        let mut gone = scan_row("gemini", &["eng"]);
        gone.header.command = vec!["gemini".into(), "-p".into()];
        let (b, _) = resume(&gone, None, None, &[]).unwrap();
        assert_eq!(
            (b.label.as_str(), matches!(b.via, Via::Unknown(_))),
            ("gemini", true)
        );
    }

    #[test]
    fn a_run_scanned_with_an_entry_resumes_with_it_while_the_file_has_it() {
        let s = Settings::parse(
            Path::new("/c/config.toml"),
            "[llm.mine]\ncommand = \"x\"\njobs = 3\n",
        )
        .unwrap();
        let run = scan_row("mine", &["eng"]);
        let (b, _) = resume(&run, None, None, &[], &s).unwrap();
        assert_eq!((b.label.as_str(), b.jobs), ("mine", 3));
        assert_eq!(
            resume(&run, Some("mine"), None, &[], &s).unwrap().0.label,
            "mine"
        );
        assert_eq!(
            resume(&run, Some("claude"), None, &[], &s).unwrap_err(),
            "run r was scanned with mine; leave out --llm and --llm-cmd to use it"
        );
        let none = Settings::parse(Path::new("/c/config.toml"), "").unwrap();
        let (b, _) = resume(&run, None, None, &[], &none).unwrap();
        assert_eq!(
            (b.label.as_str(), matches!(b.via, Via::Unknown(_))),
            ("mine", true)
        );
    }

    #[test]
    fn a_run_through_a_server_resumes_by_the_entrys_name_with_the_runs_model() {
        let s = Settings::parse(
            Path::new("/c/config.toml"),
            "[llm.srv]\nurl = \"http://127.0.0.1:1/v1\"\n",
        )
        .unwrap();
        let run = scan_row("srv@a", &["eng"]);
        for llm in [None, Some("srv")] {
            let (b, _) = resume(&run, llm, None, &[], &s).unwrap();
            assert_eq!(b.label, "srv@a", "{llm:?}");
        }
        let pinned = Settings::parse(
            Path::new("/c/config.toml"),
            "[llm.srv]\nurl = \"http://127.0.0.1:1/v1\"\nmodel = \"b\"\n",
        )
        .unwrap();
        assert_eq!(
            resume(&run, Some("srv"), None, &[], &pinned).unwrap_err(),
            "run r was scanned with srv@a; leave out --llm and --llm-cmd to use it"
        );
        let (b, _) = resume(&run, None, None, &[], &pinned).unwrap();
        assert_eq!(
            b.via,
            Via::Unknown("srv@a, but /c/config.toml now has srv ask for \"b\"".into())
        );
    }

    #[test]
    fn an_entrys_untagged_model_settles_to_latest_and_its_run_resumes() {
        let fake = FakeServer::start(|r| match r.path.as_str() {
            "/v1/models" => models_reply(&["gemma4:latest", "x"]),
            _ => Reply::status(404, "{}"),
        });
        let s = Settings::parse(
            Path::new("/c/config.toml"),
            &format!("[llm.srv]\nurl = \"{}\"\nmodel = \"gemma4\"\n", fake.url),
        )
        .unwrap();
        let (b, _) = Backend::named("srv", &s).unwrap().ready(&|_| {}).unwrap();
        assert_eq!(b.label, "srv@gemma4:latest");
        assert_eq!(
            Backend::from_label("srv@gemma4:latest", &s).map(|b| b.label),
            Ok("srv@gemma4:latest".into())
        );
        assert_eq!(
            Backend::from_label("srv@gemma4:12b", &s),
            Err("srv@gemma4:12b, but /c/config.toml now has srv ask for \"gemma4\"".into())
        );
        let run = scan_row("srv@gemma4:latest", &["eng"]);
        for llm in [None, Some("srv")] {
            let (b, _) = resume(&run, llm, None, &[], &s).unwrap();
            assert_eq!(b.label, "srv@gemma4:latest", "{llm:?}");
            assert!(
                matches!(&b.via, Via::Server(s) if s.model.as_deref() == Some("gemma4:latest")),
                "{llm:?}"
            );
        }
        assert_eq!(
            resume(
                &scan_row("srv@gemma4:12b", &["eng"]),
                Some("srv"),
                None,
                &[],
                &s
            )
            .unwrap_err(),
            "run r was scanned with srv@gemma4:12b; leave out --llm and --llm-cmd to use it"
        );
    }

    /// Options for a scan through `[llm.srv]` on `server`, `extra` in its table, readied, with
    /// `jobs` calls at once and `flag` as `--chunk-lines`.
    fn through(server: &FakeServer, extra: &str, jobs: usize, flag: Option<usize>) -> Options {
        let text = format!("[llm.srv]\nurl = \"{}\"\n{extra}", server.url);
        let s = Settings::parse(Path::new("/c/config.toml"), &text).unwrap();
        let (backend, _) = Backend::named("srv", &s).unwrap().ready(&|_| {}).unwrap();
        with(backend, jobs, flag)
    }

    /// Options for a scan through `backend`, with `jobs` calls at once and `flag` as
    /// `--chunk-lines`.
    fn with(backend: Backend, jobs: usize, flag: Option<usize>) -> Options {
        Options {
            backend,
            chunk_lines: flag,
            jobs,
            langs: langs(&["eng"]),
            force: false,
            verbose: false,
            into: None,
            asr: None,
        }
    }

    /// A command entry, `[llm.mine]`.
    fn command_entry() -> Backend {
        let s = Settings::parse(Path::new("/c/config.toml"), "[llm.mine]\ncommand = \"x\"\n");
        Backend::named("mine", &s.unwrap()).unwrap()
    }

    #[test]
    fn chunk_size_is_the_flag_else_the_entrys_at_most_what_fits_else_fitted_else_400() {
        // 4096 tokens shared by 2 jobs: 2048 a call, which fits 30 lines.
        let sized = FakeServer::llm_sized(&["m"], 4096);
        // 16384 tokens shared by 2 jobs: 8192 a call, which fits 155 lines.
        let large = FakeServer::llm_sized(&["m"], 16384);
        // 131072 tokens, each call's whole: 3420 lines fit.
        let huge = FakeServer::llm_sized(&["m"], 131_072);
        let silent = FakeServer::llm(&["m"]);
        let whole = "shared_context = false\n";
        for (server, extra, jobs, flag, lines) in [
            (&sized, "", 1, None, fitting_lines(4096)),
            (&sized, "", 0, None, fitting_lines(4096)),
            (&sized, "", 2, None, fitting_lines(2048)),
            (&sized, whole, 2, None, fitting_lines(4096)),
            // A size set above what fits is cut to it; one below it is kept.
            (&sized, "chunk_lines = 50\n", 2, None, 30),
            (&sized, "chunk_lines = 20\n", 2, None, 20),
            (&sized, "chunk_lines = 50\n", 2, Some(7), 7),
            (&sized, "chunk_lines = 7\n", 2, Some(50), 30),
            (&large, "", 2, Some(2000), 155),
            (&large, "", 2, Some(7), 7),
            // With no limit of 400 on what fits.
            (&huge, whole, 2, Some(600), 600),
            (&huge, whole, 2, None, llm::CHUNK_LINES),
            // With no size known, as set.
            (&silent, "", 2, None, llm::CHUNK_LINES),
            (&silent, "", 2, Some(7), 7),
            (&silent, "", 2, Some(2000), 2000),
            (&silent, "chunk_lines = 2000\n", 2, None, 2000),
        ] {
            assert_eq!(
                through(server, extra, jobs, flag).lines_per_chunk(),
                lines,
                "{extra:?} -j {jobs} --chunk-lines {flag:?}"
            );
        }
        for backend in [
            command_entry(),
            Backend::preset("claude").unwrap(),
            Backend::shell("x"),
        ] {
            let label = backend.label.clone();
            assert_eq!(
                with(backend, 2, None).lines_per_chunk(),
                llm::CHUNK_LINES,
                "{label}"
            );
        }
    }

    #[test]
    fn only_a_server_that_did_not_say_its_size_warns_and_only_when_nothing_sets_the_size() {
        let silent = FakeServer::llm(&["m"]);
        let said = |k: u64| {
            Some(format!(
                "srv did not say its context size; set chunk_lines if it holds under {k}k tokens"
            ))
        };
        for (extra, jobs, flag, warning) in [
            ("", 1, None, said(19)),
            ("", 2, None, said(38)),
            ("shared_context = false\n", 2, None, said(19)),
            ("chunk_lines = 50\n", 2, None, None),
            ("", 2, Some(7), None),
        ] {
            assert_eq!(
                through(&silent, extra, jobs, flag).size_warning(),
                warning,
                "{extra:?} -j {jobs} --chunk-lines {flag:?}"
            );
        }
        // An entry's own max_tokens is the reply's room beside a full chunk: 400 lines' estimate
        // and 8192 come to just under 23k.
        for own in [
            "[llm.srv.request]\nmax_tokens = 8192\n",
            "[llm.srv.request]\nmax_completion_tokens = 8192\n",
        ] {
            assert_eq!(
                through(&silent, own, 1, None).size_warning(),
                said(23),
                "{own:?}"
            );
        }
        let sized = FakeServer::llm_sized(&["m"], 4096);
        assert_eq!(through(&sized, "", 2, None).size_warning(), None);
        let unloaded = FakeServer::ollama("m", 2048);
        let opts = through(&unloaded, "", 2, None);
        assert_eq!(
            (opts.backend.context(), opts.size_warning()),
            (Some(Context::NotLoaded), None)
        );
        assert_eq!(with(command_entry(), 2, None).size_warning(), None);
    }

    #[test]
    fn an_entrys_cap_that_leaves_no_room_for_a_line_warns_whatever_sets_the_chunks() {
        // 16384 tokens shared by 2 jobs: 8192 a call, all of it the reply's under a cap of 8192.
        let server = FakeServer::llm_sized(&["m"], 16384);
        let said = |field: &str, cap: u64, share: u64, fix: &str| {
            Some(format!(
                "srv's request.{field} ({cap}) leaves no room for lines in a call's {share} \
                 tokens, so each line is sent alone; {fix}"
            ))
        };
        let shared = "lower it, or set shared_context = false or fewer jobs";
        let cap = |request: &str| format!("[llm.srv.request]\n{request}\n");
        let whole = |request: &str| format!("shared_context = false\n{}", cap(request));
        // The largest cap that leaves the prompt one line's estimate.
        let fits = 8192 - llm::estimate(1);
        let over = fits + 1;
        for (extra, jobs, flag, warning) in [
            (
                cap("max_tokens = 8192"),
                2,
                None,
                said("max_tokens", 8192, 8192, shared),
            ),
            (
                cap("max_tokens = 8192"),
                2,
                Some(7),
                said("max_tokens", 8192, 8192, shared),
            ),
            (
                cap("max_completion_tokens = 9000"),
                2,
                None,
                said("max_completion_tokens", 9000, 8192, shared),
            ),
            (
                cap(&format!("max_tokens = {over}")),
                2,
                None,
                said("max_tokens", over, 8192, shared),
            ),
            (cap(&format!("max_tokens = {fits}")), 2, None, None),
            (cap("max_tokens = 8192"), 1, None, None),
            (whole("max_tokens = 8192"), 2, None, None),
            (
                whole("max_tokens = 16384"),
                2,
                None,
                said("max_tokens", 16384, 16384, "lower it"),
            ),
            (
                cap("max_tokens = 16384"),
                1,
                None,
                said("max_tokens", 16384, 16384, "lower it"),
            ),
            (String::new(), 2, None, None),
        ] {
            assert_eq!(
                through(&server, &extra, jobs, flag).size_warning(),
                warning,
                "{extra:?} -j {jobs} --chunk-lines {flag:?}"
            );
        }
        // Each line alone, as the warning says, whatever sets the size.
        for flag in [None, Some(7)] {
            let opts = through(&server, &cap("max_tokens = 8192"), 2, flag);
            assert_eq!(opts.lines_per_chunk(), 1, "--chunk-lines {flag:?}");
        }
        // A server that did not say its size gives no share to warn of.
        let silent = FakeServer::llm(&["m"]);
        let opts = through(&silent, &cap("max_tokens = 100000"), 2, Some(7));
        assert_eq!(opts.size_warning(), None);
    }

    /// What `dry_run` writes over a copy of typos.mkv with `opts`: its output, then its log.
    fn dry_run_of_typos(opts: &Options) -> (String, String) {
        let (dir, file) = copied("typos.mkv");
        let store = Store::open_at(&dir.path().join("subcheck.db")).unwrap();
        let (mut out, mut log) = (Vec::new(), Vec::new());
        dry_run(&[file], opts, &store, &mut out, &mut log).unwrap();
        (
            String::from_utf8(out).unwrap(),
            String::from_utf8(log).unwrap(),
        )
    }

    #[test]
    fn a_dry_run_through_an_unloaded_ollama_model_says_its_chunks_are_400_lines() {
        let server = FakeServer::ollama("m", 2048);
        let opts = through(&server, "", 2, None);
        let (out, log) = dry_run_of_typos(&opts);
        assert!(
            log.contains(
                "dry run: srv@m's model is not loaded, so these chunks are 400 lines; a scan \
                 loads it and fits them to its context"
            ),
            "{log}"
        );
        assert!(!log.contains("warning: "), "{log}");
        assert!(
            out.contains(&format!("(chunk 0, {TYPOS_LINES} lines)")),
            "{out}"
        );
        let requests = server.requests();
        assert!(requests.iter().all(|r| r.method == "GET"), "{requests:?}");
    }

    #[test]
    fn a_dry_run_through_an_unloaded_ollama_model_with_a_size_set_says_a_scan_cuts_it() {
        let server = FakeServer::ollama("m", 2048);
        for (extra, flag) in [("chunk_lines = 3\n", None), ("", Some(3))] {
            let opts = through(&server, extra, 2, flag);
            let (out, log) = dry_run_of_typos(&opts);
            assert!(
                log.contains(
                    "dry run: srv@m's model is not loaded, so these chunks are 3 lines as set; a \
                     scan loads it and cuts them to what fits its context"
                ),
                "{extra:?} {flag:?}: {log}"
            );
            // typos.mkv's 4 lines, at most 3 to a chunk: two chunks, of even size.
            assert!(out.contains("(chunk 0, 2 lines)"), "{out}");
        }
        let requests = server.requests();
        assert!(requests.iter().all(|r| r.method == "GET"), "{requests:?}");
    }

    #[test]
    fn a_dry_run_prints_the_chunks_a_scan_would_send() {
        let n = fitting_lines(1024 / 2);
        assert!(n < TYPOS_LINES);
        let server = FakeServer::llm_sized(&["m"], 1024);
        let (out, log) = dry_run_of_typos(&through(&server, "", 2, None));
        assert!(out.contains(&format!("(chunk 0, {n} lines)")), "{out}");
        let chunks = out.lines().filter(|l| l.starts_with("== ")).count();
        assert_eq!(chunks, TYPOS_LINES.div_ceil(n), "{out}");
        assert!(!log.contains("dry run: "), "{log}");
    }

    /// What a dry run printed: each chunk's header after the path, `(chunk <id>, <n> lines)`, and
    /// its prompt.
    fn printed(out: &str) -> Vec<(String, String)> {
        let mut chunks: Vec<(String, String)> = Vec::new();
        for l in out.split_inclusive('\n') {
            if l.starts_with("== ") {
                let (_, header) = l.trim_end().rsplit_once(" (").expect("a chunk's header");
                chunks.push((format!("({header}"), String::new()));
            } else {
                chunks.last_mut().expect("a header first").1.push_str(l);
            }
        }
        chunks
    }

    #[test]
    fn a_dry_run_prints_a_forced_size_cut_to_what_fits_as_the_scan_sends_it() {
        // 1400 tokens shared by 2 jobs: 700 a call, whose prompt holds fewer than all of
        // typos.mkv's lines, which the chunks are forced to.
        let fits = fitting_lines(1400 / 2);
        assert!(fits < TYPOS_LINES);
        let server = FakeServer::llm_sized(&["m"], 1400);
        let opts = through(&server, "", 2, Some(TYPOS_LINES));
        assert_eq!(opts.lines_per_chunk(), fits);
        let (out, _) = dry_run_of_typos(&opts);
        let chunks = printed(&out);
        // Two chunks hold the lines, so each has half of them.
        assert_eq!(TYPOS_LINES.div_ceil(fits), 2);
        let headers = [
            format!("(chunk 0, {} lines)", TYPOS_LINES.div_ceil(2)),
            format!("(chunk 1, {} lines)", TYPOS_LINES / 2),
        ];
        assert_eq!(
            chunks.iter().map(|(h, _)| h.as_str()).collect::<Vec<_>>(),
            headers,
            "{out}"
        );
        // The prompts the scan sends for the same chunks.
        let lines = prepare(
            &fixture("typos.mkv"),
            &opts.langs,
            &[Check::Llm],
            None,
            &AtomicBool::new(false),
        )
        .lines;
        let (_, queued) = Chunker::new(opts.lines_per_chunk()).assign(&lines);
        for chunk in &queued {
            let (result, _) = ask(
                &opts.backend,
                &chunk.lines,
                opts.backend.budget(opts.jobs),
                &|_| {},
            );
            assert!(result.is_ok(), "{result:?}");
        }
        let sent: Vec<String> = server.completions().iter().map(prompt_of).collect();
        assert_eq!(chunks.into_iter().map(|(_, p)| p).collect::<Vec<_>>(), sent);
    }

    #[test]
    fn a_dry_run_through_a_server_that_did_not_say_its_size_warns_before_the_chunks() {
        let server = FakeServer::llm(&["m"]);
        let (out, log) = dry_run_of_typos(&through(&server, "", 1, None));
        assert_eq!(
            log,
            "warning: srv did not say its context size; set chunk_lines if it holds under 19k \
             tokens\n"
        );
        assert!(
            out.contains(&format!("(chunk 0, {TYPOS_LINES} lines)")),
            "{out}"
        );
    }

    #[test]
    fn a_plan_needs_the_llm_only_when_a_file_needs_its_check() {
        let plan = |checks: Vec<Check>| Plan {
            start: Start {
                todo: vec![(PathBuf::from("/m/a.mkv"), checks)],
                scan: scan_row("claude", &["eng"]),
            },
            summary: Summary::default(),
        };
        assert!(!plan(vec![Check::Timing]).needs_llm());
        assert!(plan(vec![Check::Llm, Check::Timing]).needs_llm());
    }

    /// A file as `finish` gets it when only the timing check is made of it and found nothing.
    fn timing_only(path: &str) -> FileJob {
        FileJob {
            prepared: Prepared {
                path: PathBuf::from(path),
                size: 10,
                mtime: Timestamp::UNIX_EPOCH,
                checks: vec![Check::Timing],
                tracks: Vec::new(),
                lines: Vec::new(),
                timing: Vec::new(),
                timing_notes: Vec::new(),
                asr: Vec::new(),
                asr_notes: Vec::new(),
                asr_failed: None,
                cancelled: false,
                error: None,
                truncated: None,
                notes: Vec::new(),
            },
            refs: Vec::new(),
            own: Vec::new(),
        }
    }

    #[test]
    fn a_save_that_stays_busy_fails_that_file_alone_and_the_scan_goes_on() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::open_at(&dir.path().join("subcheck.db")).unwrap();
        store
            .set_busy_timeout(std::time::Duration::from_millis(50))
            .unwrap();
        let files = [PathBuf::from("/m/a.mkv"), PathBuf::from("/m/b.mkv")];
        let header = scan_row("claude", &["eng"]).header;
        let scan = store.begin_scan(&header, &files).unwrap();
        let opts = Options {
            backend: Backend::shell("true"),
            chunk_lines: Some(10),
            jobs: 1,
            langs: langs(&["eng"]),
            force: false,
            verbose: false,
            into: None,
            asr: None,
        };
        let events = Mutex::new(Vec::new());
        let report = |e: Event| events.lock().unwrap().push(e);
        let mut collector = Collector {
            store: &mut store,
            scan,
            opts: &opts,
            report: &report,
            summary: Summary::default(),
            total: 2,
            done: 0,
            answers: HashMap::new(),
            waiting: Vec::new(),
            follow: None,
            unsaved: Vec::new(),
        };
        let mut log = Vec::new();

        // Another connection holds the write lock while the first file is saved.
        let other = rusqlite::Connection::open(dir.path().join("subcheck.db")).unwrap();
        other.execute_batch("BEGIN EXCLUSIVE").unwrap();
        let first = collector.finish(timing_only("/m/a.mkv"), &mut log).unwrap();
        other.execute_batch("ROLLBACK").unwrap();
        let Event::Finished {
            error, findings, ..
        } = first
        else {
            panic!("not a Finished event");
        };
        assert!(error.unwrap().starts_with("not saved: "));
        assert_eq!(findings, 0);

        // The lock is gone: the next file is saved.
        collector.finish(timing_only("/m/b.mkv"), &mut log).unwrap();
        assert_eq!(
            (collector.summary.failed, collector.summary.checked),
            (1, 1)
        );
        let log = String::from_utf8(log).unwrap();
        assert!(log.contains("[1/2] a.mkv: FAILED: not saved: "), "{log}");
        assert!(
            log.contains("[2/2] b.mkv: timing only, 0 findings"),
            "{log}"
        );

        let timing = checked_with(&opts, Check::Timing);
        let mtime = Timestamp::UNIX_EPOCH;
        assert!(!store.is_fresh("/m/a.mkv", 10, mtime, &timing).unwrap());
        assert!(store.is_fresh("/m/b.mkv", 10, mtime, &timing).unwrap());
        let rows: i64 = other
            .query_row(
                "SELECT COUNT(*) FROM checks WHERE path = '/m/a.mkv'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(rows, 0, "a busy save leaves no attempt behind either");
    }

    /// Scan `media` through `server` into `store`, one call at a time: its events, and its summary.
    fn scanned(media: &Path, server: &FakeServer, store: &mut Store) -> (Vec<Event>, Summary) {
        let opts = through(server, "", 1, None);
        let Planned::Scan(ready) =
            plan(&[media.to_path_buf()], &opts, store, &mut io::sink()).unwrap()
        else {
            panic!("nothing to check");
        };
        let events = Mutex::new(Vec::new());
        let report = |e: Event| events.lock().unwrap().push(e);
        let summary = execute(ready, &opts, store, &mut io::sink(), &report).unwrap();
        (events.into_inner().unwrap(), summary)
    }

    /// The line typos.mkv and apply.mkv share, with its typo.
    const SHARED: &str = "We should leave befor it rains.";

    /// The line only typos.mkv has.
    const TYPOS_ONLY: &str = "The last line.";

    #[test]
    fn a_failed_chunk_fails_its_file_alone_and_the_lines_others_share_are_sent_again_once() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::open_at(&dir.path().join("subcheck.db")).unwrap();
        let media = dir.path().join("show");
        std::fs::create_dir(&media).unwrap();
        // The first episode's one chunk carries the line the next two share with it.
        let [ep1, ep2, ep3] = ["ep01.mkv", "ep02.mkv", "ep03.mkv"].map(|name| media.join(name));
        std::fs::copy(fixture("typos.mkv"), &ep1).unwrap();
        std::fs::copy(fixture("apply.mkv"), &ep2).unwrap();
        std::fs::copy(fixture("apply.mkv"), &ep3).unwrap();
        // Every call with the first episode's own line fails, however often it is tried: with a
        // status that is not waited out.
        let server = FakeServer::start(|r| match (r.method.as_str(), r.path.as_str()) {
            ("GET", "/v1/models") => models_reply(&["m"]),
            ("POST", "/v1/chat/completions") if prompt_of(r).contains(TYPOS_ONLY) => {
                Reply::status(400, "{}")
            }
            ("POST", "/v1/chat/completions") => answered(r),
            _ => Reply::status(404, "{}"),
        });

        let (events, summary) = scanned(&media, &server, &mut store);

        assert_eq!((summary.failed, summary.checked), (1, 2), "{events:?}");
        let run = store
            .view(&crate::store::Selector::Run(summary.run))
            .unwrap();
        let errors: Vec<Option<&str>> = run.files.iter().map(|f| f.error.as_deref()).collect();
        assert!(
            matches!(errors[..], [Some(e), None, None] if e.starts_with("LLM: ")),
            "{errors:?}"
        );
        // The shared line was checked for both, though the chunk it first went in failed.
        for ep in [&ep2, &ep3] {
            let found = run
                .findings
                .iter()
                .filter(|f| f.file == ep.to_string_lossy() && f.original == SHARED)
                .count();
            assert_eq!(found, 1, "{}: {:?}", ep.display(), run.findings);
        }
        // And answered in one call, which both took it from.
        let answered: Vec<String> = server
            .completions()
            .iter()
            .map(prompt_of)
            .filter(|p| p.contains(SHARED) && !p.contains(TYPOS_ONLY))
            .collect();
        assert_eq!(answered.len(), 1, "{answered:?}");
        // The next scan has only the failed file to check.
        let opts = through(&server, "", 1, None);
        let Planned::Scan(next) = plan(&[media], &opts, &mut store, &mut io::sink()).unwrap()
        else {
            panic!("nothing to check");
        };
        let again: Vec<&PathBuf> = next.todo().iter().map(|(path, _)| path).collect();
        assert_eq!(again, [&ep1]);
    }

    /// A file as the reader hands it to the collector: `lines` packed by `chunker`, with the
    /// chunks made for it.
    fn read_as(chunker: &Mutex<Chunker>, path: &Path, lines: &[&str]) -> (Msg, Vec<Chunk>) {
        let mut prepared = Prepared::empty(path, &[Check::Llm]);
        prepared.lines = lines.iter().map(|l| line(l)).collect();
        let (refs, chunks) = chunker.lock().unwrap().assign(&prepared.lines);
        let own = chunks.iter().map(|c| c.id).collect();
        let job = FileJob {
            prepared,
            refs,
            own,
        };
        (Msg::File(Box::new(job)), chunks)
    }

    /// Chunk `id`'s answer as a worker sends it: a failure, or a fix for each of `fixed`, its
    /// lines by index.
    fn chunk_done(id: usize, fixed: Result<&[usize], &str>) -> Msg {
        let result = match fixed {
            Ok(fixed) => Ok(fixed
                .iter()
                .map(|&index| Suggestion {
                    index,
                    corrected: "fixed".into(),
                    reason: "planted".into(),
                })
                .collect()),
            Err(e) => Err(e.to_string()),
        };
        Msg::Chunk(ChunkDone {
            id,
            result,
            calls: Vec::new(),
        })
    }

    /// What a collector makes of `msgs`, in a store under `dir`, for the files `paths`: its
    /// summary, its log, the store, and with `follow` the chunks it queued to send lines again
    /// (each with its file); without, it has no queue to send them on. The scan is cancelled, or
    /// a worker has stopped, as the two flags say.
    fn collected(
        dir: &Path,
        paths: &[PathBuf],
        msgs: Vec<Msg>,
        follow: Option<&Mutex<Chunker>>,
        (cancel, stopped): (bool, bool),
    ) -> (Summary, String, Store, Vec<(String, Vec<String>)>) {
        let mut store = Store::open_at(&dir.join("subcheck.db")).unwrap();
        let header = scan_row("claude", &["eng"]).header;
        let scan = store.begin_scan(&header, paths).unwrap();
        let opts = with(Backend::shell("true"), 1, None);
        let (queue_tx, queue_rx) = mpsc::channel();
        let mut collector = Collector {
            store: &mut store,
            scan,
            opts: &opts,
            report: &|_| {},
            summary: Summary::default(),
            total: paths.len(),
            done: 0,
            answers: HashMap::new(),
            waiting: Vec::new(),
            follow: follow.map(|chunker| Follow {
                chunker,
                queue: queue_tx,
            }),
            unsaved: Vec::new(),
        };
        let (tx, rx) = mpsc::channel();
        for msg in msgs {
            tx.send(msg).unwrap();
        }
        drop(tx);
        let mut log = Vec::new();
        collector
            .collect(
                &rx,
                &mut log,
                &AtomicBool::new(cancel),
                &|| stopped,
                &AtomicUsize::new(paths.len()),
            )
            .unwrap();
        assert!(collector.follow.is_none(), "the queue is left open");
        let summary = collector.summary;
        let queued = queue_rx
            .try_iter()
            .map(|q| {
                let lines = q.chunk.lines.into_iter().map(|l| l.text).collect();
                (q.file.to_string(), lines)
            })
            .collect();
        (summary, String::from_utf8(log).unwrap(), store, queued)
    }

    /// The originals of the findings `store` has for `path`.
    fn found_in(store: &Store, path: &Path) -> Vec<String> {
        let view = store.file_view(&path.to_string_lossy()).unwrap();
        view.findings.into_iter().map(|f| f.original).collect()
    }

    #[test]
    fn lines_shared_with_a_failed_chunk_go_again_in_one_chunk_for_every_file_that_waits_on_them() {
        let dir = tempfile::tempdir().unwrap();
        let [a, b, c] = ["a.mkv", "b.mkv", "c.mkv"].map(|name| dir.path().join(name));
        let chunker = Mutex::new(Chunker::new(10));
        // Chunk 0 is a's, 1 is b's own line, and c has none of its own.
        let (file_a, chunks_a) = read_as(&chunker, &a, &["Only in a.", "In all three."]);
        let (file_b, chunks_b) = read_as(&chunker, &b, &["In all three.", "Only in b."]);
        let (file_c, chunks_c) = read_as(&chunker, &c, &["In all three."]);
        assert_eq!(
            [chunks_a.len(), chunks_b.len(), chunks_c.len()],
            [1, 1, 0],
            "chunks made as they are read"
        );
        // a's chunk fails with b waiting on it and before c comes; the shared line goes again
        // as chunk 2, which finds a fix for it.
        let msgs = vec![
            file_a,
            file_b,
            chunk_done(0, Err("boom")),
            file_c,
            chunk_done(1, Ok(&[])),
            chunk_done(2, Ok(&[0])),
        ];
        let paths = [a.clone(), b.clone(), c.clone()];
        let (summary, log, store, queued) =
            collected(dir.path(), &paths, msgs, Some(&chunker), (false, false));
        assert_eq!(
            queued,
            [(
                b.to_string_lossy().into_owned(),
                vec!["In all three.".to_string()]
            )]
        );
        assert_eq!((summary.failed, summary.checked), (1, 2), "{log}");
        assert!(log.contains("a.mkv: FAILED: LLM: boom"), "{log}");
        assert_eq!(found_in(&store, &b), ["In all three."]);
        assert_eq!(found_in(&store, &c), ["In all three."]);
        // A file read from here on takes the line from the chunk that answered it.
        let (_, chunks) = read_as(&chunker, &dir.path().join("d.mkv"), &["In all three."]);
        assert!(chunks.is_empty());
    }

    #[test]
    fn lines_sent_again_in_a_chunk_that_fails_fail_its_file_and_go_again_for_the_next() {
        let dir = tempfile::tempdir().unwrap();
        let [a, b, c] = ["a.mkv", "b.mkv", "c.mkv"].map(|name| dir.path().join(name));
        let chunker = Mutex::new(Chunker::new(10));
        let (file_a, _) = read_as(&chunker, &a, &["In all three."]);
        let (file_b, _) = read_as(&chunker, &b, &["In all three."]);
        let (file_c, _) = read_as(&chunker, &c, &["In all three."]);
        // Chunk 1 is b's, sent for a's failed chunk 0; when it fails too, chunk 2 is c's.
        let msgs = vec![
            file_a,
            file_b,
            file_c,
            chunk_done(0, Err("boom")),
            chunk_done(1, Err("again")),
            chunk_done(2, Ok(&[0])),
        ];
        let paths = [a.clone(), b.clone(), c.clone()];
        let (summary, log, store, queued) =
            collected(dir.path(), &paths, msgs, Some(&chunker), (false, false));
        let sent: Vec<&str> = queued.iter().map(|(file, _)| file.as_str()).collect();
        assert_eq!(sent, [b.to_string_lossy(), c.to_string_lossy()]);
        assert_eq!((summary.failed, summary.checked), (2, 1), "{log}");
        assert!(log.contains("a.mkv: FAILED: LLM: boom"), "{log}");
        assert!(log.contains("b.mkv: FAILED: LLM: again"), "{log}");
        assert_eq!(found_in(&store, &c), ["In all three."]);
    }

    #[test]
    fn a_file_owed_lines_that_cannot_be_sent_again_is_never_saved_as_checked() {
        // With no queue to send them on; cancelled; and with a worker gone, as after a panic.
        for (queue, cancel, stopped) in [
            (false, false, false),
            (true, true, false),
            (true, false, true),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let [a, b] = ["a.mkv", "b.mkv"].map(|name| dir.path().join(name));
            let chunker = Mutex::new(Chunker::new(10));
            let (file_a, _) = read_as(&chunker, &a, &["Only in a.", "In both."]);
            let (file_b, _) = read_as(&chunker, &b, &["In both.", "Only in b."]);
            // Every chunk b waits on has answered, its own with nothing to fix.
            let msgs = vec![
                file_a,
                file_b,
                chunk_done(0, Err("boom")),
                chunk_done(1, Ok(&[])),
            ];
            let paths = [a.clone(), b.clone()];
            let follow = queue.then_some(&chunker);
            let (summary, log, store, queued) =
                collected(dir.path(), &paths, msgs, follow, (cancel, stopped));
            let case = format!("queue: {queue}, cancelled: {cancel}, stopped: {stopped}: {log}");
            assert!(queued.is_empty(), "{case}: {queued:?}");
            assert_eq!(summary.checked, 0, "{case}");
            let saved = store.file_view(&b.to_string_lossy()).unwrap().files;
            if cancel {
                // Dropped as any unfinished file is, for the next scan.
                assert_eq!(summary.failed, 1, "{case}");
                assert_eq!(saved, [], "{case}");
            } else {
                assert_eq!(summary.failed, 2, "{case}");
                assert!(
                    log.contains("b.mkv: FAILED: no answer for some lines"),
                    "{case}"
                );
                assert!(
                    saved[0].error.is_some() && saved[0].checks.is_empty(),
                    "{case}"
                );
            }
        }
    }

    /// A call for `path` that sent one line and says it used `tokens` in and out.
    fn call_using(path: &Path, tokens: u64) -> LlmCall {
        LlmCall {
            file: path.to_string_lossy().into_owned(),
            lines: 1,
            usage: Some(Usage {
                input_tokens: tokens,
                output_tokens: tokens,
                cache_read_tokens: Some(tokens),
                cache_write_tokens: Some(tokens),
                cost_usd: None,
            }),
        }
    }

    #[test]
    fn usage_the_database_is_too_busy_for_waits_for_the_next_and_the_scan_goes_on() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::open_at(&dir.path().join("subcheck.db")).unwrap();
        store
            .set_busy_timeout(std::time::Duration::from_millis(50))
            .unwrap();
        let file = dir.path().join("a.mkv");
        let header = scan_row("claude", &["eng"]).header;
        let scan = store
            .begin_scan(&header, std::slice::from_ref(&file))
            .unwrap();
        let id = scan.id;
        let opts = with(Backend::shell("true"), 1, None);
        let events = Mutex::new(Vec::new());
        let report = |e: Event| events.lock().unwrap().push(e);
        let mut collector = Collector {
            store: &mut store,
            scan,
            opts: &opts,
            report: &report,
            summary: Summary::default(),
            total: 1,
            done: 0,
            answers: HashMap::new(),
            waiting: Vec::new(),
            follow: None,
            unsaved: Vec::new(),
        };
        let (first, second) = (call_using(&file, 10), call_using(&file, 20));

        // Another connection holds the write lock as the first call's usage comes.
        let other = rusqlite::Connection::open(dir.path().join("subcheck.db")).unwrap();
        other.execute_batch("BEGIN EXCLUSIVE").unwrap();
        collector.record_calls(vec![first.clone()]).unwrap();
        other.execute_batch("ROLLBACK").unwrap();
        assert_eq!(collector.summary.spent.calls, 1);
        assert!(events.lock().unwrap().is_empty(), "nothing is saved yet");

        // The lock is gone: the next call's usage is saved after it, and both are told.
        collector.record_calls(vec![second.clone()]).unwrap();
        assert_eq!(collector.summary.spent.calls, 2);
        let both = vec![first, second];
        assert_eq!(
            events.into_inner().unwrap(),
            [Event::Appended(
                both.iter().cloned().map(Record::Usage).collect()
            )]
        );
        assert_eq!(store.usage(id).unwrap(), both);
    }

    #[test]
    fn usage_the_database_stays_too_busy_for_is_warned_of_as_the_scan_ends() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::open_at(&dir.path().join("subcheck.db")).unwrap();
        store
            .set_busy_timeout(std::time::Duration::from_millis(50))
            .unwrap();
        let file = dir.path().join("a.mkv");
        let header = scan_row("claude", &["eng"]).header;
        let scan = store
            .begin_scan(&header, std::slice::from_ref(&file))
            .unwrap();
        let id = scan.id;
        let opts = with(Backend::shell("true"), 1, None);
        let mut collector = Collector {
            store: &mut store,
            scan,
            opts: &opts,
            report: &|_| {},
            summary: Summary::default(),
            total: 0,
            done: 0,
            answers: HashMap::new(),
            waiting: Vec::new(),
            follow: None,
            unsaved: Vec::new(),
        };
        let (tx, rx) = mpsc::channel();
        tx.send(Msg::Usage(vec![
            call_using(&file, 10),
            call_using(&file, 20),
        ]))
        .unwrap();
        drop(tx);
        let other = rusqlite::Connection::open(dir.path().join("subcheck.db")).unwrap();
        other.execute_batch("BEGIN EXCLUSIVE").unwrap();
        let mut log = Vec::new();
        collector
            .collect(
                &rx,
                &mut log,
                &AtomicBool::new(false),
                &|| false,
                &AtomicUsize::new(0),
            )
            .unwrap();
        other.execute_batch("ROLLBACK").unwrap();
        assert_eq!(collector.summary.spent.calls, 2);
        assert_eq!(log, b"", "said with the summary, wherever that shows");
        let warning = "warning: the database stayed busy: what 2 LLM calls used is not recorded";
        for adding in [false, true] {
            let mut summary = collector.summary.clone();
            (summary.run, summary.checked) = ("r".into(), 1);
            let lines = summary_lines(&summary, adding);
            assert!(lines.contains(&warning.to_string()), "{adding}: {lines:?}");
            summary.unrecorded = 0;
            let lines = summary_lines(&summary, adding);
            assert!(!lines.iter().any(|l| l.contains("warning")), "{lines:?}");
        }
        assert_eq!(store.usage(id).unwrap(), []);
    }

    #[test]
    fn token_counts_past_the_stores_integers_are_cut_to_the_largest_it_holds() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.mkv");
        let msgs = vec![Msg::Usage(vec![call_using(&file, u64::MAX)])];
        let (summary, log, store, _) = collected(dir.path(), &[], msgs, None, (false, false));
        assert_eq!(log, "");
        let largest = i64::MAX.unsigned_abs();
        assert_eq!(summary.spent.input_tokens, largest);
        let scan = store.newest_scan().unwrap().unwrap();
        assert_eq!(store.usage(scan.id).unwrap(), [call_using(&file, largest)]);
    }

    #[test]
    fn lines_sent_again_do_not_hold_up_the_collector_while_the_queue_is_full() {
        let dir = tempfile::tempdir().unwrap();
        let media = dir.path().join("show");
        std::fs::create_dir(&media).unwrap();
        // The second episode shares its line with the first, whose one chunk fails. The third has
        // chunks enough to keep the queue full.
        std::fs::copy(fixture("typos.mkv"), media.join("ep01.mkv")).unwrap();
        std::fs::copy(fixture("apply.mkv"), media.join("ep02.mkv")).unwrap();
        let many: Vec<String> = (0..40).map(|i| format!("Filler line {i}.")).collect();
        std::fs::write(media.join("ep03.mkv"), english_mkv(&many)).unwrap();
        let mut store = Store::open_at(&dir.path().join("subcheck.db")).unwrap();

        let first_done = Arc::new(AtomicBool::new(false));
        let held_out = Arc::new(AtomicBool::new(false));
        let (done, out) = (Arc::clone(&first_done), Arc::clone(&held_out));
        let server = FakeServer::start(move |r| match (r.method.as_str(), r.path.as_str()) {
            ("GET", "/v1/models") => models_reply(&["m"]),
            // Late enough for the reader to have filled the queue.
            ("POST", _) if prompt_of(r).contains(TYPOS_ONLY) => {
                Reply::status(400, "{}").after(Duration::from_millis(300))
            }
            ("POST", _) => {
                // The one worker is busy until the first episode is said to be finished.
                let began = Instant::now();
                while !done.load(Ordering::Acquire) {
                    if began.elapsed() > Duration::from_secs(5) {
                        out.store(true, Ordering::Release);
                        break;
                    }
                    thread::sleep(Duration::from_millis(5));
                }
                answered(r)
            }
            _ => Reply::status(404, "{}"),
        });
        let opts = through(&server, "", 1, Some(4));
        let Planned::Scan(ready) = plan(&[media], &opts, &mut store, &mut io::sink()).unwrap()
        else {
            panic!("nothing to check");
        };
        let report = |event: Event| {
            if matches!(&event, Event::Finished { path, .. } if path.ends_with("ep01.mkv")) {
                first_done.store(true, Ordering::Release);
            }
        };
        let summary = execute(ready, &opts, &mut store, &mut io::sink(), &report).unwrap();
        assert_eq!((summary.failed, summary.checked), (1, 2));
        assert!(
            !held_out.load(Ordering::Acquire),
            "the first episode's failure waited for another call to end"
        );
    }

    /// Whether a scan of two files ends with the panic that `report` makes, on whichever thread
    /// that is. The scan runs on a thread of its own, so that one left waiting fails the test, not
    /// hangs it.
    fn ends_with_the_panic(report: fn(&Event)) -> bool {
        let (ended_tx, ended_rx) = mpsc::channel();
        thread::spawn(move || {
            let dir = tempfile::tempdir().unwrap();
            let media = dir.path().join("show");
            std::fs::create_dir(&media).unwrap();
            std::fs::copy(fixture("typos.mkv"), media.join("ep01.mkv")).unwrap();
            std::fs::copy(fixture("srt.mkv"), media.join("ep02.mkv")).unwrap();
            let mut store = Store::open_at(&dir.path().join("subcheck.db")).unwrap();
            let server = FakeServer::llm(&["m"]);
            let opts = through(&server, "", 1, None);
            let Planned::Scan(ready) = plan(&[media], &opts, &mut store, &mut io::sink()).unwrap()
            else {
                panic!("nothing to check");
            };
            let ended = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                execute(ready, &opts, &mut store, &mut io::sink(), &|e| report(&e)).map(|_| ())
            }));
            let _ = ended_tx.send(ended.is_err());
        });
        ended_rx
            .recv_timeout(Duration::from_secs(30))
            .expect("the scan is left waiting after the panic")
    }

    #[test]
    fn a_reader_that_panics_ends_the_scan_with_its_panic() {
        // Only the reader says what it reads.
        assert!(ends_with_the_panic(|event| {
            if matches!(event, Event::Reading(path) if path.ends_with("ep02.mkv")) {
                panic!("the reader panics at its second file");
            }
        }));
    }

    #[test]
    fn a_collector_that_panics_ends_the_scan_with_its_panic() {
        // Only the collector says a file is finished. At the last one the worker has no answer left
        // to send, whose failure would end it.
        assert!(ends_with_the_panic(|event| {
            if matches!(event, Event::Finished { path, .. } if path.ends_with("ep02.mkv")) {
                panic!("the collector panics at its last file");
            }
        }));
    }

    #[test]
    fn chunker_splits_by_size_and_sends_each_text_once() {
        let mut c = Chunker::new(2);
        let (refs, chunks) = c.assign(&[line("a"), line("b"), line("c")]);
        assert_eq!(refs, [(0, 0), (0, 1), (1, 0)]);
        assert_eq!(
            chunks.iter().map(|c| c.lines.len()).collect::<Vec<_>>(),
            [2, 1]
        );
        // A second file: "b" was already sent, "d" is new and starts a chunk of its own.
        let (refs, chunks) = c.assign(&[line("b"), line("d")]);
        assert_eq!(refs, [(0, 1), (2, 0)]);
        assert_eq!(chunks.len(), 1);
        assert_eq!(chunks[0].lines[0].text, "d");
        // Chunk 0 failed: its texts are new to a third file, and chunk 1's are not.
        c.forget(0);
        let (refs, chunks) = c.assign(&[line("a"), line("c"), line("b")]);
        assert_eq!(refs, [(3, 0), (1, 0), (3, 1)]);
        assert_eq!(chunks.len(), 1);
    }

    #[test]
    fn chunker_splits_a_files_new_lines_into_the_fewest_chunks_of_even_size() {
        let numbered = |n: usize| -> Vec<Line> { (0..n).map(|i| line(&format!("{i}"))).collect() };
        let sizes = |size: usize, lines: &[Line]| -> Vec<usize> {
            let (_, chunks) = Chunker::new(size).assign(lines);
            chunks.iter().map(|c| c.lines.len()).collect()
        };
        // No chunk of one line after a full one.
        assert_eq!(sizes(400, &numbered(401)), [201, 200]);
        assert_eq!(sizes(400, &numbered(400)), [400]);
        assert_eq!(sizes(400, &numbered(1200)), [400, 400, 400]);
        assert_eq!(sizes(400, &numbered(1201)), [301, 300, 300, 300]);
        assert_eq!(sizes(2, &numbered(5)), [2, 2, 1]);
        assert_eq!(sizes(1, &numbered(3)), [1, 1, 1]);
        assert_eq!(sizes(400, &[]), [] as [usize; 0]);
        // Only the lines no chunk carries count: not one an earlier file sent, nor a text the
        // file has again.
        let mut c = Chunker::new(2);
        c.assign(&[line("sent")]);
        let again = [line("a"), line("sent"), line("b"), line("a"), line("c")];
        let (refs, chunks) = c.assign(&again);
        assert_eq!(refs, [(1, 0), (0, 0), (1, 1), (1, 0), (2, 0)]);
        assert_eq!(
            chunks.iter().map(|c| c.lines.len()).collect::<Vec<_>>(),
            [2, 1]
        );
    }

    /// llama-server's refusal of a prompt over its context.
    const OVERFLOW: &str = include_str!("../tests/fixtures/llm/llama-server-overflow.json");

    /// llama-server's refusal of calls in flight that outgrew the cache they share.
    const SHARED_CACHE: &str = include_str!("../tests/fixtures/llm/llama-server-shared-cache.json");

    /// Ten lines, the eighth (index 7) with a typo.
    fn ten_lines() -> Vec<Line> {
        (0..10)
            .map(|i| {
                if i == 7 {
                    line("We should leave befor it rains.")
                } else {
                    line(&format!("Line {i}."))
                }
            })
            .collect()
    }

    /// The prompt `r` sent: its last message's text.
    fn prompt_of(r: &Request) -> String {
        r.json()["messages"]
            .as_array()
            .and_then(|m| m.last())
            .and_then(|m| m["content"].as_str())
            .expect("the last message has text content")
            .to_string()
    }

    /// What a model that finds the one typo replies to `r`'s prompt: the `befor` line by the ID
    /// that prompt gives it, corrected, else NONE.
    fn finding(r: &Request) -> String {
        prompt_of(r)
            .lines()
            .filter_map(|l| l.strip_prefix('L'))
            .filter(|l| l.starts_with(|c: char| c.is_ascii_digit()) && l.contains("befor"))
            .find_map(|l| l.split_once(' '))
            .map_or_else(
                || "NONE".to_string(),
                |(id, _)| format!("L{id}\tWe should leave before it rains.\tbefor"),
            )
    }

    /// An OpenAI chat completion of `content`, stopped for `finish`, its prompt `prompt_tokens`
    /// long.
    fn completion(content: &str, finish: &str, prompt_tokens: u64) -> Reply {
        let body = serde_json::json!({
            "object": "chat.completion",
            "choices": [{
                "index": 0,
                "message": {"role": "assistant", "content": content},
                "finish_reason": finish,
            }],
            "usage": {
                "prompt_tokens": prompt_tokens,
                "completion_tokens": 20,
                "total_tokens": prompt_tokens + 20,
            },
        });
        Reply::ok(body.to_string())
    }

    /// A readied backend for a server that lists `m`, with a context of `n_ctx` tokens when given,
    /// and answers each chat completion with `answer` of the lines its prompt sent and the request.
    fn serving(
        n_ctx: Option<u64>,
        answer: impl Fn(usize, &Request) -> Reply + Send + Sync + 'static,
    ) -> Backend {
        let model = match n_ctx {
            Some(n) => serde_json::json!({"id": "m", "object": "model", "meta": {"n_ctx": n}}),
            None => serde_json::json!({"id": "m", "object": "model"}),
        };
        let listed = serde_json::json!({"object": "list", "data": [model]}).to_string();
        let server = FakeServer::start(move |r| match (r.method.as_str(), r.path.as_str()) {
            ("GET", "/v1/models") => Reply::ok(listed.clone()),
            ("POST", "/v1/chat/completions") => answer(prompt_lines(r), r),
            _ => Reply::status(404, "{}"),
        });
        through(&server, "", 1, None).backend
    }

    /// How many lines each call sent, in the order they went.
    fn sent(calls: &[Call]) -> Vec<usize> {
        calls.iter().map(|c| c.0).collect()
    }

    /// The lines a chunk's suggestions are for.
    fn found_at(result: Result<Vec<Suggestion>, String>) -> Vec<usize> {
        result.unwrap().iter().map(|s| s.index).collect()
    }

    #[test]
    fn each_call_gets_the_backends_limit() {
        let backend = Backend {
            timeout: Duration::from_secs(1),
            ..Backend::shell("sleep 20")
        };
        let began = Instant::now();
        let (result, _) = ask(&backend, &[line("One.")], None, &|_| {});
        assert_eq!(result, Err("sh timed out after 1s".to_string()));
        assert!(began.elapsed() < Duration::from_secs(10));
    }

    #[test]
    fn a_chunk_refused_for_the_context_is_halved_until_it_fits_and_its_findings_keep_their_lines() {
        let backend = serving(None, |lines, r| {
            if lines > 4 {
                Reply::status(400, OVERFLOW)
            } else {
                completion(&finding(r), "stop", 600)
            }
        });
        let (result, calls) = ask(&backend, &ten_lines(), None, &|_| {});
        assert_eq!(sent(&calls), [10, 5, 2, 3, 5, 2, 3]);
        let found = result.unwrap();
        assert_eq!(found.iter().map(|s| s.index).collect::<Vec<_>>(), [7]);
        assert_eq!(found[0].corrected, "We should leave before it rains.");
    }

    #[test]
    fn a_line_that_never_fits_fails_its_chunk_after_its_second_attempt() {
        let backend = serving(None, |_, _| Reply::status(400, OVERFLOW));
        let (result, calls) = ask(&backend, &[line("One."), line("Two.")], None, &|_| {});
        // Halved, then the first half's line refused twice; the second half is not sent.
        assert_eq!(sent(&calls), [2, 1, 1]);
        let error = result.unwrap_err();
        assert!(error.contains("HTTP 400"), "{error}");
    }

    #[test]
    fn a_refused_key_fails_a_chunk_without_a_second_request() {
        let fake = FakeServer::start(|r| match (r.method.as_str(), r.path.as_str()) {
            ("GET", "/v1/models") => models_reply(&["m"]),
            _ => Reply::status(401, r#"{"error":{"message":"bad key"}}"#),
        });
        let backend = through(&fake, "api_key_env = \"HOME\"\n", 1, None).backend;
        let (result, calls) = ask(&backend, &ten_lines(), None, &|_| {});
        let error = result.unwrap_err();
        assert!(error.contains("HTTP 401"), "{error}");
        // The chunk's second try sends nothing, so it counts as no call.
        assert_eq!(sent(&calls), [10]);
        assert_eq!(fake.completions().len(), 1);
        let (again, calls) = ask(&backend, &ten_lines(), None, &|_| {});
        assert_eq!(again, Err(error));
        assert_eq!(sent(&calls), Vec::<usize>::new());
        assert_eq!(fake.completions().len(), 1);
    }

    /// Waits short enough for a test: up to 40 ms, then twice that, and at most a second when
    /// the server says how long.
    const QUICK: llm::Pace = llm::Pace {
        first: Duration::from_millis(40),
        waits: 2,
        limited: 2,
        longest: Duration::from_secs(1),
    };

    /// [`ask`] of `lines` with waits spaced as [`QUICK`], and each wait it reported.
    #[allow(clippy::type_complexity)] // a test's three results, named where they are taken
    fn ask_quickly(
        backend: &Backend,
        lines: &[Line],
    ) -> (
        Result<Vec<Suggestion>, String>,
        Vec<Call>,
        Vec<Option<llm::Wait>>,
    ) {
        let heard = Mutex::new(Vec::new());
        let waits: Waits = &|wait| heard.lock().unwrap().push(wait);
        let (result, calls) = asked_at(
            backend,
            lines,
            None,
            waits,
            &AtomicBool::new(false),
            &llm::Outage::new().watch("ep01.mkv", false),
            QUICK,
        );
        (
            result.expect("not cancelled"),
            calls,
            heard.into_inner().unwrap(),
        )
    }

    /// A backend whose server answers its first `busy` chats with `turned_away`, then as a model
    /// that finds the one typo.
    fn busy_for(busy: usize, turned_away: Reply) -> Backend {
        let seen = std::sync::atomic::AtomicUsize::new(0);
        serving(None, move |_, r| {
            if seen.fetch_add(1, Ordering::SeqCst) < busy {
                turned_away.clone()
            } else {
                completion(&finding(r), "stop", 600)
            }
        })
    }

    #[test]
    fn a_busy_server_is_waited_for_and_asked_again_and_each_wait_is_reported() {
        for status in [429, 500, 503, 529, 408] {
            let backend = busy_for(2, Reply::status(status, "{}"));
            let began = Instant::now();
            let (result, calls, waits) = ask_quickly(&backend, &ten_lines());
            assert_eq!(found_at(result), [7], "{status}");
            // Both waits of the pace, each at least half its most: 20 ms, then 40.
            assert_eq!(sent(&calls), [10, 10, 10], "{status}");
            assert!(began.elapsed() >= Duration::from_millis(60), "{status}");
            let wait = Some(llm::Wait::Asking(format!(
                "srv@m: HTTP {status}, waiting 1s to ask again"
            )));
            assert_eq!(waits, [wait.clone(), None, wait, None], "{status}");
        }
    }

    #[test]
    fn a_server_busy_for_longer_than_the_waits_fails_its_chunk() {
        let backend = busy_for(usize::MAX, Reply::status(503, r#"{"error":"overloaded"}"#));
        let (result, calls, waits) = ask_quickly(&backend, &ten_lines());
        assert_eq!(result, Err("HTTP 503: overloaded".to_string()));
        // The first call, then one after each of the pace's two waits.
        assert_eq!(sent(&calls), [10, 10, 10]);
        assert_eq!(waits.len(), 4);
    }

    #[test]
    fn a_server_that_says_how_long_to_wait_is_asked_again_after_that() {
        let turned_away = Reply::status(429, "{}").with_header("Retry-After", "1");
        let backend = busy_for(1, turned_away);
        let began = Instant::now();
        let (result, calls, waits) = ask_quickly(&backend, &ten_lines());
        assert_eq!(found_at(result), [7]);
        assert_eq!(sent(&calls), [10, 10]);
        // The second it asked for, not the pace's 40 ms.
        assert!(began.elapsed() >= Duration::from_secs(1));
        assert_eq!(
            waits[0],
            Some(llm::Wait::Asking(
                "srv@m: HTTP 429, waiting 1s to ask again".into()
            ))
        );
    }

    #[test]
    fn a_server_that_asks_for_a_longer_wait_than_the_pace_allows_fails_its_chunk_now() {
        let turned_away =
            Reply::status(429, r#"{"error":"quota"}"#).with_header("Retry-After", "3600");
        let backend = busy_for(usize::MAX, turned_away);
        let began = Instant::now();
        let (result, calls, waits) = ask_quickly(&backend, &ten_lines());
        assert_eq!(
            result,
            Err("HTTP 429: quota; it said to wait 3600s".to_string())
        );
        assert_eq!(sent(&calls), [10]);
        assert_eq!(waits, []);
        assert!(began.elapsed() < Duration::from_secs(30));
    }

    #[test]
    fn an_answered_half_of_a_chunk_starts_the_count_of_refused_files_again() {
        // Too big whole; then the first half answered and the second refused.
        let calls = AtomicUsize::new(0);
        let backend = serving(None, move |_, _| {
            match calls.fetch_add(1, Ordering::SeqCst) {
                0 => Reply::status(400, r#"{"error":{"code":"context_length_exceeded"}}"#),
                1 => completion("NONE", "stop", 600),
                _ => Reply::status(400, r#"{"error":{"message":"refused"}}"#),
            }
        });
        let refused = llm::Fault::Status {
            status: 400,
            retry_after: None,
        };
        let outage = llm::Outage::new();
        for file in ["ep01.mkv", "ep02.mkv"] {
            outage
                .watch(file, false)
                .chunk(Some((Some(refused), "refused")));
        }
        let chunk = outage.watch("ep03.mkv", false);
        let no_cancel = AtomicBool::new(false);
        let (result, calls) =
            asked_until(&backend, &ten_lines(), None, &|_| {}, &no_cancel, &chunk);
        assert_eq!(result, Some(Err("HTTP 400: refused".into())));
        assert_eq!(sent(&calls), [10, 5, 5]);
        assert_eq!(outage.down(), None);
        // The refusal after the answer is the first of a new count.
        outage
            .watch("ep04.mkv", false)
            .chunk(Some((Some(refused), "refused")));
        assert!(!outage.is_down());
        outage
            .watch("ep05.mkv", false)
            .chunk(Some((Some(refused), "refused")));
        assert!(outage.is_down());
    }

    #[test]
    fn a_proxys_timeout_is_sent_once_more_and_not_waited_for() {
        for status in [504, 524] {
            let backend = busy_for(usize::MAX, Reply::status(status, r#"{"error":"gave up"}"#));
            let (result, calls, waits) = ask_quickly(&backend, &ten_lines());
            assert_eq!(result, Err(format!("HTTP {status}: gave up")));
            assert_eq!(sent(&calls), [10, 10], "{status}");
            assert_eq!(waits, [], "{status}");
        }
    }

    /// Chunks of `backend`'s, each asked for through `waits` and failed, until `outage` takes the
    /// LLM to be down or `most` have: how many it took.
    fn chunks_until_down(
        backend: &Backend,
        outage: &llm::Outage,
        waits: Waits<'_>,
        most: usize,
    ) -> usize {
        let no_cancel = AtomicBool::new(false);
        for n in 0..most {
            if outage.is_down() {
                return n;
            }
            let chunk = outage.watch("ep01.mkv", false);
            let (result, _) = asked_at(
                backend,
                &ten_lines(),
                None,
                waits,
                &no_cancel,
                &chunk,
                QUICK,
            );
            assert!(matches!(result, Some(Err(_))), "{result:?}");
        }
        most
    }

    #[test]
    fn a_busy_server_with_a_call_under_way_is_not_taken_to_be_down() {
        for status in [429, 503, 504, 524, 529] {
            let backend = busy_for(usize::MAX, Reply::status(status, "{}"));
            let outage = llm::Outage::new();
            let other = outage.watch("ep02.mkv", false);
            let under_way = other.calling();
            assert_eq!(chunks_until_down(&backend, &outage, &|_| {}, 5), 5);
            assert!(!outage.is_down(), "{status}");
            // The five count once that call is over with no answer.
            drop(under_way);
            assert_eq!(chunks_until_down(&backend, &outage, &|_| {}, 5), 1);
        }
        // A server that is not there is, whatever the other call waits for.
        let away = busy_for(usize::MAX, Reply::status(500, "{}"));
        let outage = llm::Outage::new();
        let other = outage.watch("ep02.mkv", false);
        let _under_way = other.calling();
        assert_eq!(chunks_until_down(&away, &outage, &|_| {}, 5), 3);
    }

    #[test]
    fn a_call_begun_once_a_busy_server_refuses_all_does_not_keep_it_from_being_down() {
        let backend = busy_for(usize::MAX, Reply::status(503, "{}"));
        let outage = llm::Outage::new();
        assert_eq!(chunks_until_down(&backend, &outage, &|_| {}, 1), 1);
        let other = outage.watch("ep02.mkv", false);
        let _under_way = other.calling();
        assert_eq!(chunks_until_down(&backend, &outage, &|_| {}, 5), 2);
    }

    #[test]
    fn a_busy_chunk_that_fails_after_another_is_answered_is_not_counted() {
        let backend = busy_for(usize::MAX, Reply::status(503, "{}"));
        let outage = llm::Outage::new();
        // Another chunk's call is answered during this one's waits.
        let other = outage.watch("ep02.mkv", false);
        let answered: Waits = &|wait| {
            if wait.is_some() {
                other.answered();
            }
        };
        assert_eq!(chunks_until_down(&backend, &outage, answered, 1), 1);
        // So it takes three more, not two.
        assert_eq!(chunks_until_down(&backend, &outage, &|_| {}, 5), 3);
    }

    #[test]
    fn a_request_the_server_refuses_is_not_sent_again() {
        for status in [400, 403, 404, 422] {
            let backend = busy_for(usize::MAX, Reply::status(status, r#"{"error":"no"}"#));
            let (result, calls, waits) = ask_quickly(&backend, &ten_lines());
            assert_eq!(result, Err(format!("HTTP {status}: no")), "{status}");
            assert_eq!(sent(&calls), [10], "{status}");
            assert_eq!(waits, [], "{status}");
        }
    }

    #[test]
    fn a_server_that_went_away_mid_scan_is_waited_for_like_a_busy_one() {
        let closed = crate::test_support::closed_port_url();
        let text = format!("[llm.srv]\nurl = \"{closed}\"\nmodel = \"m\"\n");
        let settings = Settings::parse(Path::new("/c/config.toml"), &text).unwrap();
        // Not readied: nothing answers there, as when a server stops once the scan has begun.
        let backend = Backend::named("srv", &settings).unwrap();
        let (result, calls, waits) = ask_quickly(&backend, &ten_lines());
        assert_eq!(
            result,
            Err(format!(
                "nothing answering at {closed}: is the server running?"
            ))
        );
        // A refused connection cost nothing, so no call is counted; the waits show the tries.
        assert_eq!(sent(&calls), Vec::<usize>::new());
        let wait = Some(llm::Wait::Asking(
            "srv@m: nothing answering, waiting 1s to ask again".into(),
        ));
        assert_eq!(waits, [wait.clone(), None, wait, None]);
    }

    #[test]
    fn a_wait_for_a_busy_server_ends_at_once_when_the_scan_is_cancelled() {
        let backend = busy_for(usize::MAX, Reply::status(503, "{}"));
        let slow = llm::Pace {
            first: Duration::from_mins(2),
            ..QUICK
        };
        let cancel = AtomicBool::new(false);
        let heard = Mutex::new(Vec::new());
        // Cancelled as the wait is reported: the worker is in it, or about to be.
        let waits: Waits = &|wait| {
            cancel.store(true, Ordering::Release);
            heard.lock().unwrap().push(wait);
        };
        let began = Instant::now();
        let outage = llm::Outage::new();
        let chunk = outage.watch("ep01.mkv", false);
        let (result, calls) = asked_at(&backend, &ten_lines(), None, waits, &cancel, &chunk, slow);
        assert_eq!(result, None);
        assert_eq!(sent(&calls), [10]);
        assert!(began.elapsed() < Duration::from_secs(30));
        // The wait is ended for whatever shows it, cancelled or not.
        assert_eq!(heard.into_inner().unwrap().last(), Some(&None));
    }

    #[test]
    fn a_wait_for_a_busy_server_ends_once_the_llm_is_taken_to_be_down() {
        let backend = busy_for(usize::MAX, Reply::status(503, "{}"));
        let slow = llm::Pace {
            first: Duration::from_mins(2),
            ..QUICK
        };
        let outage = llm::Outage::new();
        let heard = Mutex::new(Vec::new());
        // As the wait is reported, three other chunks end their own tries the same way.
        let waits: Waits = &|wait| {
            if wait.is_some() {
                for _ in 0..3 {
                    let away = Some((Some(llm::Fault::NoAnswer), "nothing answering"));
                    outage.watch("ep02.mkv", false).chunk(away);
                }
            }
            heard.lock().unwrap().push(wait);
        };
        let began = Instant::now();
        let chunk = outage.watch("ep01.mkv", false);
        let no_cancel = AtomicBool::new(false);
        let (result, calls) = asked_at(
            &backend,
            &ten_lines(),
            None,
            waits,
            &no_cancel,
            &chunk,
            slow,
        );
        // Failed unsent, not left to the two minutes its wait had to run.
        assert_eq!(
            result,
            Some(Err(
                "the LLM looks to be down: 3 chunks in a row failed with: nothing answering"
                    .to_string()
            ))
        );
        assert_eq!(sent(&calls), [10]);
        assert!(began.elapsed() < Duration::from_secs(30));
        assert_eq!(heard.into_inner().unwrap().last(), Some(&None));
    }

    /// What [`super::ask`] gives back.
    type Asked = (Option<Result<Vec<Suggestion>, String>>, Vec<Call>);

    /// `backend` asked for [`ten_lines`] and cancelled a moment into its first call: what came
    /// back with the calls counted, and how long it took.
    fn cancelled_mid_call(backend: &Backend) -> (Asked, Duration) {
        let cancel = AtomicBool::new(false);
        let began = Instant::now();
        let asked = thread::scope(|scope| {
            scope.spawn(|| {
                thread::sleep(Duration::from_millis(300));
                cancel.store(true, Ordering::Release);
            });
            let outage = llm::Outage::new();
            let chunk = outage.watch("ep01.mkv", false);
            asked_until(backend, &ten_lines(), None, &|_| {}, &cancel, &chunk)
        });
        (asked, began.elapsed())
    }

    #[test]
    fn a_cancel_ends_a_commands_call_under_way_and_asks_no_more() {
        let dir = tempfile::tempdir().unwrap();
        let started = dir.path().join("started");
        // Each call leaves a line, then answers only after a minute.
        let slow = format!("echo call >> '{}'; sleep 60; echo NONE", started.display());
        let ((result, calls), took) = cancelled_mid_call(&Backend::shell(&slow));
        assert_eq!(result, None);
        assert!(took < Duration::from_secs(20), "{took:?}");
        // The one call, not made again once it was killed; a plain command's usage is not counted.
        assert_eq!(std::fs::read_to_string(&started).unwrap(), "call\n");
        assert_eq!(sent(&calls), [] as [usize; 0]);
    }

    #[test]
    fn a_cancel_during_a_chunks_second_try_leaves_it_with_no_outcome() {
        let dir = tempfile::tempdir().unwrap();
        let started = dir.path().join("started");
        // The first call fails at once, so the chunk has its one more try, which answers only
        // after a minute.
        let script = format!(
            "echo call >> '{0}'; [ \"$(wc -l < '{0}')\" -gt 1 ] || exit 1; sleep 60; echo NONE",
            started.display()
        );
        let backend = Backend::shell(&script);
        let cancel = AtomicBool::new(false);
        let began = Instant::now();
        let (result, _) = thread::scope(|scope| {
            scope.spawn(|| {
                // Cancelled once the second call is under way.
                while std::fs::read_to_string(&started).unwrap_or_default() != "call\ncall\n" {
                    assert!(began.elapsed() < Duration::from_secs(30), "no second call");
                    thread::sleep(Duration::from_millis(10));
                }
                cancel.store(true, Ordering::Release);
            });
            let outage = llm::Outage::new();
            let chunk = outage.watch("ep01.mkv", false);
            asked_until(&backend, &ten_lines(), None, &|_| {}, &cancel, &chunk)
        });
        // Not the failure of a call that was killed: the file would be saved as failed for it.
        assert_eq!(result, None);
        assert!(
            began.elapsed() < Duration::from_secs(50),
            "{:?}",
            began.elapsed()
        );
        assert_eq!(std::fs::read_to_string(&started).unwrap(), "call\ncall\n");
    }

    #[test]
    fn a_cancel_ends_the_wait_for_a_servers_answer_and_counts_the_call() {
        let server = FakeServer::start(|r| match (r.method.as_str(), r.path.as_str()) {
            ("GET", "/v1/models") => models_reply(&["m"]),
            ("POST", _) => completion("NONE", "stop", 600).after(Duration::from_secs(8)),
            _ => Reply::status(404, "{}"),
        });
        let opts = through(&server, "", 1, None);
        let ((result, calls), took) = cancelled_mid_call(&opts.backend);
        assert_eq!(result, None);
        assert!(took < Duration::from_secs(5), "{took:?}");
        // Sent once, and counted as a call that may have cost: the server goes on with it.
        assert_eq!(server.completions().len(), 1);
        assert_eq!(calls, [(10, None)]);
    }

    /// A folder of three files for a scan with one line to a chunk and one call at a time:
    /// `ep01.mkv` with four lines, `ep02.mkv` with two others, and `ep03.mkv` with ep01's four.
    fn three_episodes() -> (tempfile::TempDir, [PathBuf; 3]) {
        episodes([
            ("ep01.mkv", "typos.mkv"),
            ("ep02.mkv", "srt.mkv"),
            ("ep03.mkv", "typos.mkv"),
        ])
    }

    /// The scan of `media` through `server`, a line to a chunk and a call at a time: how it
    /// ended, and its store.
    fn scanned_singly(
        media: &Path,
        server: &FakeServer,
    ) -> (anyhow::Result<ExecuteEnd>, tempfile::TempDir, Store) {
        scanned_by(1, media, server, &|_| {})
    }

    /// [`scanned_singly`] with `jobs` calls at a time, each of the scan's events told to
    /// `report`.
    fn scanned_by(
        jobs: usize,
        media: &Path,
        server: &FakeServer,
        report: &(dyn Fn(Event) + Sync),
    ) -> (anyhow::Result<ExecuteEnd>, tempfile::TempDir, Store) {
        scanned_as(jobs, media, server, report, |_| {})
    }

    /// [`scanned_by`], its plan as `change` leaves it.
    fn scanned_as(
        jobs: usize,
        media: &Path,
        server: &FakeServer,
        report: &(dyn Fn(Event) + Sync),
        change: impl FnOnce(&mut Plan),
    ) -> (anyhow::Result<ExecuteEnd>, tempfile::TempDir, Store) {
        let db = tempfile::tempdir().unwrap();
        let mut store = Store::open_at(&db.path().join("subcheck.db")).unwrap();
        let opts = through(server, "", jobs, Some(1));
        let Planned::Scan(mut ready) =
            plan(&[media.to_path_buf()], &opts, &mut store, &mut io::sink()).unwrap()
        else {
            panic!("nothing to check");
        };
        change(&mut ready);
        let no_cancel = AtomicBool::new(false);
        let ended = execute_until(
            ready,
            &opts,
            &mut store,
            &mut io::sink(),
            report,
            &no_cancel,
        );
        (ended, db, store)
    }

    /// What a scan the LLM stopped ended with: its summary, and why.
    fn stopped(ended: anyhow::Result<ExecuteEnd>) -> (Summary, String) {
        match ended {
            Ok(ExecuteEnd::Stopped(summary, why)) => (summary, why),
            other => panic!("the scan was not stopped: {other:?}"),
        }
    }

    /// The error the store has for `path`'s one record.
    fn recorded_error(store: &Store, path: &Path) -> Option<String> {
        let files = store.file_view(&path.to_string_lossy()).unwrap().files;
        assert_eq!(files.len(), 1, "{}", path.display());
        files[0].error.clone()
    }

    /// A folder for [`scanned_singly`], `files` copied into it under the names beside them.
    fn episodes<const N: usize>(files: [(&str, &str); N]) -> (tempfile::TempDir, [PathBuf; N]) {
        let media = tempfile::tempdir().unwrap();
        let episodes = files.map(|(name, from)| {
            let path = media.path().join(name);
            std::fs::copy(fixture(from), &path).unwrap();
            path
        });
        (media, episodes)
    }

    /// Words of each line of three fixtures, by which a call for it is told.
    const TYPOS_TEXTS: [&str; 4] = [
        "befor it rains",
        "Nothing wrong",
        "go trough it",
        "The last line",
    ];
    const SRT_TEXTS: [&str; 2] = ["Hello", "Two"];
    const TIMED_TEXTS: [&str; 2] = ["Over tehre", "And back"];

    /// Whether `r`'s prompt sends a line that holds one of `texts`.
    fn sends(r: &Request, texts: &[&str]) -> bool {
        texts.iter().any(|text| r.body.contains(text))
    }

    /// A server that refuses with a 400 every call for a line that holds one of `texts`, as one
    /// that moderates what it is sent might, and finds nothing in any other.
    fn refusing(texts: &'static [&'static str]) -> FakeServer {
        FakeServer::start(move |r| match (r.method.as_str(), r.path.as_str()) {
            ("GET", "/v1/models") => models_reply(&["m"]),
            _ if sends(r, texts) => Reply::status(400, r#"{"error":{"message":"refused"}}"#),
            _ => completion("NONE", "stop", 600),
        })
    }

    #[test]
    fn a_scan_stops_once_three_files_in_a_row_fail_alike_and_leaves_the_rest_unread() {
        let server = FakeServer::start(|r| match (r.method.as_str(), r.path.as_str()) {
            ("GET", "/v1/models") => models_reply(&["m"]),
            _ => Reply::status(404, r#"{"error":{"message":"no such model"}}"#),
        });
        // Two lines, two lines, then four: the reader is at most two chunks ahead of the worker,
        // so it is still on ep03 when that file's first chunk is answered.
        let (media, [ep1, ep2, ep3, ep4]) = episodes([
            ("ep01.mkv", "srt.mkv"),
            ("ep02.mkv", "timed.mkv"),
            ("ep03.mkv", "typos.mkv"),
            ("ep04.mkv", "multi.mkv"),
        ]);
        let (ended, _db, store) = scanned_singly(media.path(), &server);
        let down = "the LLM looks to be down: 3 files in a row failed with: HTTP 404: no such \
                    model";
        let (summary, why) = stopped(ended);
        assert_eq!((summary.failed, summary.checked), (3, 0));
        assert_eq!(summary.spent.calls, 5);
        assert_eq!(
            why,
            format!(
                "{down}; the scan stopped with 1 of its 4 files unread, which the next scan \
                 checks"
            )
        );
        // Every chunk of the first two files, the third's first, and not one call after it.
        assert_eq!(server.completions().len(), 5);
        // The files already read end with their reason; the one never read has no record, so the
        // next scan checks it as it would after a cancel.
        for failed in [&ep1, &ep2, &ep3] {
            assert_eq!(
                recorded_error(&store, failed).as_deref(),
                Some("LLM: HTTP 404: no such model"),
                "{}",
                failed.display()
            );
        }
        assert_eq!(
            store.file_view(&ep4.to_string_lossy()).unwrap().files,
            [] as [FileRecord; 0]
        );
    }

    #[test]
    fn files_that_need_no_llm_are_checked_once_it_is_down() {
        let server = FakeServer::start(|r| match (r.method.as_str(), r.path.as_str()) {
            ("GET", "/v1/models") => models_reply(&["m"]),
            _ => Reply::status(404, r#"{"error":{"message":"no such model"}}"#),
        });
        let (media, [.., ep4, ep5]) = episodes([
            ("ep01.mkv", "srt.mkv"),
            ("ep02.mkv", "timed.mkv"),
            ("ep03.mkv", "typos.mkv"),
            ("ep04.mkv", "multi.mkv"),
            ("ep05.mkv", "srt.mkv"),
        ]);
        // As after new timing rules: the last file's lines are checked already.
        let timing_alone = |plan: &mut Plan| plan.start.todo[4].1 = vec![Check::Timing];
        let (ended, _db, store) = scanned_as(1, media.path(), &server, &|_| {}, timing_alone);
        let (summary, why) = stopped(ended);
        assert_eq!((summary.failed, summary.checked), (3, 1));
        assert!(why.contains("with 1 of its 5 files unread"), "{why}");
        assert_eq!(
            store.file_view(&ep4.to_string_lossy()).unwrap().files,
            [] as [FileRecord; 0]
        );
        assert_eq!(recorded_error(&store, &ep5), None);
    }

    #[test]
    fn a_file_whose_every_chunk_is_refused_fails_alone_and_the_files_after_it_are_checked() {
        let server = refusing(&TYPOS_TEXTS);
        let (media, [ep1, ep2, ep3]) = episodes([
            ("ep01.mkv", "typos.mkv"),
            ("ep02.mkv", "srt.mkv"),
            ("ep03.mkv", "multi.mkv"),
        ]);
        let (ended, _db, store) = scanned_singly(media.path(), &server);
        // Four chunks of one file refused in a row, with nothing answered between them, are
        // that file's: the scan goes on to the two after it.
        let ExecuteEnd::Done(summary) = ended.unwrap() else {
            panic!("the scan did not run to its end");
        };
        assert_eq!((summary.failed, summary.checked), (1, 2));
        assert_eq!(
            recorded_error(&store, &ep1).as_deref(),
            Some("LLM: HTTP 400: refused")
        );
        assert_eq!(recorded_error(&store, &ep2), None);
        assert_eq!(recorded_error(&store, &ep3), None);
        // A refusal is not sent again: one call for each of ep01's four lines, then ep02's two
        // and ep03's six.
        assert_eq!(server.completions().len(), 4 + 2 + 6);
    }

    #[test]
    fn two_files_refused_at_once_with_their_chunks_mixed_do_not_stop_the_scan() {
        use std::sync::Condvar;

        // Two calls at a time, held so that the two files' refusals come in turns: ep01's first
        // three, ep02's first, ep01's last, ep02's last. ep01's last call is answered once ep02's
        // last is made, so once its first has failed; and ep02's last once a call for ep03 is
        // made, so once ep01's last has.
        let made = Arc::new((Mutex::new([false; 2]), Condvar::new()));
        let server = FakeServer::start(move |r| {
            let (calls, changed) = &*made;
            let mark = |i: usize| {
                calls.lock().unwrap()[i] = true;
                changed.notify_all();
            };
            let after = |i: usize| {
                let calls = calls.lock().unwrap();
                let (_calls, timeout) = changed
                    .wait_timeout_while(calls, Duration::from_secs(30), |calls| !calls[i])
                    .unwrap();
                assert!(!timeout.timed_out(), "the call waited for was never made");
            };
            if r.path == "/v1/models" {
                return models_reply(&["m"]);
            }
            if sends(r, &TYPOS_TEXTS[3..]) {
                after(0);
            } else if sends(r, &SRT_TEXTS[1..]) {
                mark(0);
                after(1);
            } else if !sends(r, &TYPOS_TEXTS) && !sends(r, &SRT_TEXTS) {
                mark(1);
                return completion("NONE", "stop", 600);
            }
            Reply::status(400, r#"{"error":{"message":"refused"}}"#)
        });
        let (media, [ep1, ep2, ep3, ep4]) = episodes([
            ("ep01.mkv", "typos.mkv"),
            ("ep02.mkv", "srt.mkv"),
            ("ep03.mkv", "multi.mkv"),
            ("ep04.mkv", "timed.mkv"),
        ]);
        let (ended, _db, store) = scanned_by(2, media.path(), &server, &|_| {});
        // Two files in turns are still two files, not three in a row.
        let ExecuteEnd::Done(summary) = ended.unwrap() else {
            panic!("the scan did not run to its end");
        };
        assert_eq!((summary.failed, summary.checked), (2, 2));
        for refused in [&ep1, &ep2] {
            assert_eq!(
                recorded_error(&store, refused).as_deref(),
                Some("LLM: HTTP 400: refused")
            );
        }
        assert_eq!(recorded_error(&store, &ep3), None);
        assert_eq!(recorded_error(&store, &ep4), None);
    }

    #[test]
    fn a_file_that_is_answered_between_refused_ones_keeps_the_scan_going() {
        // Every line refused but multi.mkv's: three files refused, with ep03 answered between the
        // second and the third. ep05, whose lines ep03 has, is unread as ep04's first chunk fails.
        const REFUSED: [&str; 8] = [
            SRT_TEXTS[0],
            SRT_TEXTS[1],
            TIMED_TEXTS[0],
            TIMED_TEXTS[1],
            TYPOS_TEXTS[0],
            TYPOS_TEXTS[1],
            TYPOS_TEXTS[2],
            TYPOS_TEXTS[3],
        ];
        let server = refusing(&REFUSED);
        let (media, [.., ep5]) = episodes([
            ("ep01.mkv", "srt.mkv"),
            ("ep02.mkv", "timed.mkv"),
            ("ep03.mkv", "multi.mkv"),
            ("ep04.mkv", "typos.mkv"),
            ("ep05.mkv", "multi.mkv"),
        ]);
        let (ended, _db, store) = scanned_singly(media.path(), &server);
        let ExecuteEnd::Done(summary) = ended.unwrap() else {
            panic!("the scan did not run to its end");
        };
        assert_eq!((summary.failed, summary.checked), (3, 2));
        assert_eq!(recorded_error(&store, &ep5), None);
    }

    #[test]
    fn a_server_that_is_away_stops_the_scan_after_three_chunks_though_one_file_has_them() {
        // It asks for a longer wait than a chunk may take, so each fails at once: the test does
        // not sleep out the waits a scan really makes.
        let server = FakeServer::start(|r| match (r.method.as_str(), r.path.as_str()) {
            ("GET", "/v1/models") => models_reply(&["m"]),
            _ => Reply::status(503, r#"{"error":"overloaded"}"#).with_header("Retry-After", "3600"),
        });
        let (media, [ep1, ep2, ep3]) = three_episodes();
        let (ended, _db, store) = scanned_singly(media.path(), &server);
        let down = "the LLM looks to be down: 3 chunks in a row failed with: HTTP 503: \
                    overloaded; it said to wait 3600s";
        let (_, why) = stopped(ended);
        assert_eq!(
            why,
            format!(
                "{down}; the scan stopped with 1 of its 3 files unread, which the next scan \
                 checks"
            )
        );
        // ep01's first three chunks, and not one call after them.
        assert_eq!(server.completions().len(), 3);
        assert_eq!(
            recorded_error(&store, &ep1).as_deref(),
            Some("LLM: HTTP 503: overloaded; it said to wait 3600s")
        );
        // Read before the stop, and never sent.
        assert_eq!(recorded_error(&store, &ep2), Some(format!("LLM: {down}")));
        assert_eq!(
            store.file_view(&ep3.to_string_lossy()).unwrap().files,
            [] as [FileRecord; 0]
        );
    }

    #[test]
    fn a_busy_server_that_refuses_every_call_stops_a_scan_that_makes_two_at_a_time() {
        use std::sync::Condvar;

        for status in [429, 503, 504] {
            // Each refusal takes a while, so that the other worker's call is under way as it comes.
            let server = FakeServer::start(move |r| match (r.method.as_str(), r.path.as_str()) {
                ("GET", "/v1/models") => models_reply(&["m"]),
                ("GET", _) => Reply::status(404, "{}"),
                _ => {
                    thread::sleep(Duration::from_millis(100));
                    Reply::status(status, "{}").with_header("Retry-After", "3600")
                }
            });
            let (media, files) = episodes([
                ("ep01.mkv", "typos.mkv"),
                ("ep02.mkv", "srt.mkv"),
                ("ep03.mkv", "timed.mkv"),
                ("ep04.mkv", "multi.mkv"),
            ]);
            // The reader is kept from the third file until the second's chunks have failed, the
            // sixth of all, so that a stop leaves the last unread.
            let ended = (Mutex::new(false), Condvar::new());
            let report = |event: Event| {
                let (over, changed) = &ended;
                match event {
                    Event::Finished { path, .. } if path.ends_with("ep02.mkv") => {
                        *over.lock().unwrap() = true;
                        changed.notify_all();
                    }
                    Event::Reading(path) if path.ends_with("ep03.mkv") => {
                        let over = over.lock().unwrap();
                        let _ = changed
                            .wait_timeout_while(over, Duration::from_secs(30), |over| !*over)
                            .unwrap();
                    }
                    _ => {}
                }
            };
            let (ended, _db, store) = scanned_by(2, media.path(), &server, &report);
            let (_, why) = stopped(ended);
            let down =
                format!("the LLM looks to be down: 3 chunks in a row failed with: HTTP {status}");
            assert!(why.starts_with(&down), "{why}");
            assert_eq!(
                store.file_view(&files[3].to_string_lossy()).unwrap().files,
                [] as [FileRecord; 0],
                "{status}"
            );
        }
    }

    #[test]
    fn a_scan_goes_on_while_a_server_that_takes_one_call_at_a_time_answers_it() {
        use std::sync::Condvar;

        // The first call is answered only once four others have been turned away, or not at all
        // before the scan would have stopped: every call after it is answered at once.
        let turned = Arc::new((Mutex::new(0), Condvar::new()));
        let first = AtomicBool::new(true);
        let server = FakeServer::start(move |r| {
            match (r.method.as_str(), r.path.as_str()) {
                ("GET", "/v1/models") => return models_reply(&["m"]),
                ("GET", _) => return Reply::status(404, "{}"),
                _ => {}
            }
            let (count, changed) = &*turned;
            if first.swap(false, Ordering::SeqCst) {
                let count = count.lock().unwrap();
                let _ = changed
                    .wait_timeout_while(count, Duration::from_secs(10), |count| *count < 4)
                    .unwrap();
                return completion("NONE", "stop", 600);
            }
            let mut count = count.lock().unwrap();
            if *count < 4 {
                *count += 1;
                changed.notify_all();
                return Reply::status(429, "{}").with_header("Retry-After", "3600");
            }
            completion("NONE", "stop", 600)
        });
        let (media, files) = episodes([
            ("ep01.mkv", "typos.mkv"),
            ("ep02.mkv", "srt.mkv"),
            ("ep03.mkv", "timed.mkv"),
            ("ep04.mkv", "multi.mkv"),
        ]);
        // The first file's four chunks and the second's first are failed or answered, and the
        // reader kept from the last file until then, so that a stop would leave it unread.
        let report = |event: Event| {
            if matches!(&event, Event::Reading(path) if path.ends_with("ep04.mkv")) {
                thread::sleep(Duration::from_millis(300));
            }
        };
        let (ended, _db, store) = scanned_by(2, media.path(), &server, &report);
        assert!(matches!(ended, Ok(ExecuteEnd::Done(_))), "{ended:?}");
        assert_eq!(recorded_error(&store, &files[3]), None);
    }

    #[test]
    fn refused_lines_sent_again_for_the_files_that_share_them_do_not_stop_the_scan() {
        use std::sync::Condvar;

        // Every call refused, the first only once the reader is on the last file: by then the
        // three files after the first have been read, and wait on its chunks for their lines.
        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        let held = Arc::clone(&gate);
        let server = FakeServer::start(move |r| match (r.method.as_str(), r.path.as_str()) {
            ("GET", "/v1/models") => models_reply(&["m"]),
            ("GET", _) => Reply::status(404, "{}"),
            _ => {
                let (open, opened) = &*held;
                let closed = open.lock().unwrap();
                let _ = opened.wait_timeout_while(closed, Duration::from_secs(30), |open| !*open);
                Reply::status(400, r#"{"error":{"message":"refused"}}"#)
            }
        });
        // Four files of the same two lines, then one of four others. The first's chunks are
        // refused, and the lines go again as the second's own, then the third's, then the
        // fourth's, refused each time: one refusal met four times over. With the last file's
        // own, that is two files whose lines were refused, not the three that stop a scan.
        let (media, files) = episodes([
            ("ep01.mkv", "srt.mkv"),
            ("ep02.mkv", "srt.mkv"),
            ("ep03.mkv", "srt.mkv"),
            ("ep04.mkv", "srt.mkv"),
            ("ep05.mkv", "typos.mkv"),
        ]);
        let report = |event: Event| {
            if matches!(&event, Event::Reading(path) if path.ends_with("ep05.mkv")) {
                let (open, opened) = &*gate;
                *open.lock().unwrap() = true;
                opened.notify_all();
            }
        };
        let (ended, _db, store) = scanned_by(1, media.path(), &server, &report);
        let ExecuteEnd::Done(summary) = ended.unwrap() else {
            panic!("the scan did not run to its end");
        };
        assert_eq!((summary.failed, summary.checked), (5, 0));
        for file in &files {
            assert_eq!(
                recorded_error(&store, file).as_deref(),
                Some("LLM: HTTP 400: refused"),
                "{}",
                file.display()
            );
        }
        // The two lines once for each file that has them, and the last file's four.
        assert_eq!(server.completions().len(), 4 * 2 + 4);
    }

    #[test]
    fn a_reader_that_panics_ends_the_scan_with_its_panic_and_does_not_leave_it_waiting() {
        let (ended_tx, ended_rx) = mpsc::channel();
        // On a thread of its own, so that a scan left waiting fails the test, not hangs it.
        thread::spawn(move || {
            let server = FakeServer::start(|r| match (r.method.as_str(), r.path.as_str()) {
                ("GET", "/v1/models") => models_reply(&["m"]),
                _ => completion("NONE", "stop", 600),
            });
            let (media, _) = three_episodes();
            let db = tempfile::tempdir().unwrap();
            let mut store = Store::open_at(&db.path().join("subcheck.db")).unwrap();
            let opts = through(&server, "", 1, Some(1));
            let Planned::Scan(ready) = plan(
                &[media.path().to_path_buf()],
                &opts,
                &mut store,
                &mut io::sink(),
            )
            .unwrap() else {
                panic!("nothing to check");
            };
            let no_cancel = AtomicBool::new(false);
            // Only the reader says what it reads.
            let report = |event: Event| {
                if matches!(&event, Event::Reading(path) if path.ends_with("ep02.mkv")) {
                    panic!("the reader panics at its second file");
                }
            };
            let ended = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                execute_until(
                    ready,
                    &opts,
                    &mut store,
                    &mut io::sink(),
                    &report,
                    &no_cancel,
                )
                .map(|_| ())
                .map_err(|e| e.to_string())
            }));
            let _ = ended_tx.send(ended.is_err());
        });
        let panicked = ended_rx
            .recv_timeout(Duration::from_secs(60))
            .expect("the scan is left waiting for files its reader never sends");
        assert!(panicked, "the reader's panic is the scan's");
    }

    #[test]
    fn replies_that_cannot_be_read_fail_their_files_and_never_stop_the_scan() {
        let server = FakeServer::start(|r| match (r.method.as_str(), r.path.as_str()) {
            ("GET", "/v1/models") => models_reply(&["m"]),
            _ => completion("I could not find the lines.", "stop", 600),
        });
        let (media, _) = three_episodes();
        let (ended, _db, _store) = scanned_singly(media.path(), &server);
        let ExecuteEnd::Done(summary) = ended.unwrap() else {
            panic!("the scan did not run to its end");
        };
        // Every file read, and failed for its own chunks: two calls for each of ep01's four and
        // ep02's two, and for the four ep03 shares with ep01, which go again in chunks of its own
        // once ep01's have failed.
        assert_eq!((summary.failed, summary.checked), (3, 0));
        assert_eq!(server.completions().len(), 20);
    }

    #[test]
    fn a_scan_whose_last_files_fail_alike_ends_as_any_other_with_its_summary() {
        // Nothing is left to read when the third file's first chunk fails, so there is nothing
        // to stop: the scan ends with its summary, the last file failed for that chunk.
        let server = FakeServer::start(|r| match (r.method.as_str(), r.path.as_str()) {
            ("GET", "/v1/models") => models_reply(&["m"]),
            _ => Reply::status(404, r#"{"error":{"message":"no such model"}}"#),
        });
        let (media, files) = episodes([
            ("ep01.mkv", "srt.mkv"),
            ("ep02.mkv", "timed.mkv"),
            ("ep03.mkv", "typos.mkv"),
        ]);
        let (ended, _db, store) = scanned_singly(media.path(), &server);
        let ExecuteEnd::Done(summary) = ended.unwrap() else {
            panic!("the scan did not run to its end");
        };
        assert_eq!((summary.failed, summary.checked), (3, 0));
        for file in &files {
            assert_eq!(
                recorded_error(&store, file).as_deref(),
                Some("LLM: HTTP 404: no such model"),
                "{}",
                file.display()
            );
        }
        // And one file alone never shows the LLM to be down, however many chunks it has.
        let (_media, file) = copied("typos.mkv");
        let (ended, _db, store) = scanned_singly(&file, &server);
        let ExecuteEnd::Done(summary) = ended.unwrap() else {
            panic!("the scan did not run to its end");
        };
        assert_eq!((summary.failed, summary.checked), (1, 0));
        assert_eq!(
            recorded_error(&store, &file).as_deref(),
            Some("LLM: HTTP 404: no such model")
        );
        assert_eq!(server.completions().len(), 5 + 4);
    }

    #[test]
    fn a_command_that_fails_keeps_its_one_more_try_and_waits_for_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let tries = dir.path().join("tries");
        let backend = Backend::shell(&format!("echo x >> '{}'; exit 3", tries.display()));
        let (result, _, waits) = ask_quickly(&backend, &ten_lines());
        assert_eq!(result, Err("sh exited with exit status: 3".to_string()));
        assert_eq!(std::fs::read_to_string(&tries).unwrap().lines().count(), 2);
        assert_eq!(waits, []);
    }

    /// Each event an `execute` of typos.mkv with `opts` reports, in order, and its summary.
    fn executed(opts: &Options) -> (Vec<Event>, Summary) {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::open_at(&dir.path().join("subcheck.db")).unwrap();
        let Planned::Scan(ready) =
            plan(&[fixture("typos.mkv")], opts, &mut store, &mut io::sink()).unwrap()
        else {
            panic!("nothing to check");
        };
        let heard = Mutex::new(Vec::new());
        let summary = execute(ready, opts, &mut store, &mut io::sink(), &|e| {
            heard.lock().unwrap().push(e);
        })
        .unwrap();
        (heard.into_inner().unwrap(), summary)
    }

    /// The waits among `events`, in the order they were reported.
    fn waits_in(events: &[Event]) -> Vec<Option<llm::Wait>> {
        events
            .iter()
            .filter_map(|e| match e {
                Event::Waiting(wait) => Some(wait.clone()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_key_fetched_again_mid_scan_is_reported_as_a_wait_and_its_end() {
        let dir = tempfile::tempdir().unwrap();
        // The first run leaves the marker, so each run after it prints the second key.
        let ran = dir.path().join("ran");
        let cmd = format!(
            "test -e '{0}' && echo sk-2 || {{ touch '{0}'; echo sk-1; }}",
            ran.display()
        );
        let first = std::sync::atomic::AtomicBool::new(true);
        let server = FakeServer::start(move |r| match (r.method.as_str(), r.path.as_str()) {
            ("GET", "/v1/models") => models_reply(&["m"]),
            ("POST", "/v1/chat/completions") => match r.header("authorization") {
                // An answer marks sk-1 as a key that has worked, which a 401 must find for the
                // key command to run again.
                Some("Bearer sk-1") if first.swap(false, std::sync::atomic::Ordering::SeqCst) => {
                    completion("NONE", "stop", 600)
                }
                Some("Bearer sk-2") => completion("NONE", "stop", 600),
                _ => Reply::status(401, ""),
            },
            _ => Reply::status(404, "{}"),
        });
        let opts = through(&server, &format!("api_key_cmd = \"{cmd}\"\n"), 1, Some(1));
        let (events, summary) = executed(&opts);
        assert_eq!(
            waits_in(&events),
            [
                Some(llm::Wait::KeyCommand(
                    "srv: waiting for its key command".into()
                )),
                None
            ]
        );
        let at = |what: fn(&Event) -> bool| events.iter().rposition(what).unwrap();
        assert!(
            at(|e| matches!(e, Event::Waiting(_))) < at(|e| matches!(e, Event::Finished { .. })),
            "{events:?}"
        );
        assert_eq!(summary.failed, 0);
    }

    #[test]
    fn a_scan_whose_key_is_kept_reports_no_wait() {
        let dir = tempfile::tempdir().unwrap();
        let runs = dir.path().join("runs");
        let cmd = format!("echo x >> '{}'; echo sk-kept", runs.display());
        let server = FakeServer::start(move |r| match (r.method.as_str(), r.path.as_str()) {
            ("GET", "/v1/models") => models_reply(&["m"]),
            ("POST", "/v1/chat/completions") => completion("NONE", "stop", 600),
            _ => Reply::status(404, "{}"),
        });
        let opts = through(&server, &format!("api_key_cmd = \"{cmd}\"\n"), 1, Some(1));
        let (events, summary) = executed(&opts);
        assert_eq!(waits_in(&events), []);
        assert_eq!(summary.failed, 0);
        // Run once, when the entry was readied: the scan kept that key.
        assert_eq!(std::fs::read_to_string(&runs).unwrap().lines().count(), 1);
    }

    #[test]
    fn a_line_refused_once_for_the_context_lands_on_its_second_attempt() {
        // llama-server refuses calls in flight that outgrow the cache they share, which a line
        // sent again once the others are done can fit.
        let refused = std::sync::atomic::AtomicBool::new(false);
        let backend = serving(None, move |_, r| {
            if refused.swap(true, std::sync::atomic::Ordering::SeqCst) {
                completion(&finding(r), "stop", 600)
            } else {
                Reply::status(500, SHARED_CACHE)
            }
        });
        let (result, calls) = ask(&backend, &ten_lines()[7..8], None, &|_| {});
        assert_eq!(sent(&calls), [1, 1]);
        assert_eq!(found_at(result), [0]);
    }

    #[test]
    fn a_reply_cut_off_splits_once_and_a_half_cut_off_again_fails_after_its_retry() {
        let backend = serving(None, |_, r| completion(&finding(r), "length", 600));
        let (result, calls) = ask(&backend, &ten_lines(), None, &|_| {});
        assert_eq!(sent(&calls), [10, 5, 5]);
        assert_eq!(
            result,
            Err("the reply was cut off at the server's length limit".to_string())
        );
    }

    #[test]
    fn a_reply_cut_off_whole_lands_in_halves() {
        let backend = serving(None, |lines, r| {
            let finish = if lines == 10 { "length" } else { "stop" };
            completion(&finding(r), finish, 600)
        });
        let (result, calls) = ask(&backend, &ten_lines(), None, &|_| {});
        assert_eq!(sent(&calls), [10, 5, 5]);
        assert_eq!(found_at(result), [7]);
    }

    /// The smallest share of a context whose budget leaves the prompt room for `lines` lines'
    /// estimate.
    fn holding(lines: usize) -> u64 {
        // The prompt keeps three quarters of a share or more, so twice the estimate holds it.
        (0..=2 * llm::estimate(lines))
            .find(|&share| llm::Budget::new(share, None).prompt() >= llm::estimate(lines))
            .expect("a share that holds them")
    }

    /// Options for a scan through a server whose calls each have `share` tokens, 2 at once, with
    /// `flag` as `--chunk-lines`.
    fn sharing(share: u64, flag: Option<usize>) -> Options {
        through(&FakeServer::llm_sized(&["m"], 2 * share), "", 2, flag)
    }

    #[test]
    fn a_forced_size_is_cut_to_the_lines_whose_estimate_the_prompt_holds() {
        let share = holding(4);
        assert_eq!(sharing(share, Some(4)).lines_per_chunk(), 4);
        // A share a token smaller still holds the estimate, but not with the reply's room beside it.
        assert!(llm::estimate(4) < share);
        assert_eq!(sharing(share - 1, Some(4)).lines_per_chunk(), 3);
    }

    #[test]
    fn a_chunk_forced_over_what_fits_is_cut_when_it_is_made_and_each_cut_goes_whole() {
        let opts = sharing(holding(4), Some(10));
        let (_, chunks) = Chunker::new(opts.lines_per_chunk()).assign(&ten_lines());
        let sizes: Vec<usize> = chunks.iter().map(|c| c.lines.len()).collect();
        assert_eq!(sizes, [4, 3, 3]);
        let budget = opts.backend.budget(opts.jobs);
        let backend = serving(None, |_, r| completion(&finding(r), "stop", 600));
        let found: Vec<Vec<usize>> = chunks
            .iter()
            .map(|chunk| {
                let (result, calls) = ask(&backend, &chunk.lines, budget, &|_| {});
                assert_eq!(sent(&calls), [chunk.lines.len()]);
                found_at(result)
            })
            .collect();
        // The typo on line 7 is found in the third chunk, which starts at line 7.
        assert_eq!(found, [vec![], vec![], vec![0]]);
        // A line over what its budget leaves the prompt, here nothing, is a chunk of its own, sent
        // anyway: only the server can say it does not fit.
        let none = llm::Budget::new(1000, Some(1000));
        assert_eq!(none.fit(), 1);
        let (result, calls) = ask(&backend, &ten_lines()[7..8], Some(none), &|_| {});
        assert_eq!(sent(&calls), [1]);
        assert_eq!(found_at(result), [0]);
    }

    #[test]
    fn a_prompt_the_server_may_have_cut_is_split_like_a_refusal() {
        let backend = serving(Some(1000), |lines, r| {
            let prompt_tokens = if lines > 4 { 990 } else { 600 };
            completion(&finding(r), "stop", prompt_tokens)
        });
        assert_eq!(backend.context(), Some(Context::Tokens(1000)));
        let (result, calls) = ask(&backend, &ten_lines(), None, &|_| {});
        assert_eq!(sent(&calls), [10, 5, 2, 3, 5, 2, 3]);
        assert_eq!(found_at(result), [7]);
        // A prompt the server may have cut still counts what it used.
        assert_eq!(calls[0].1.as_ref().map(|u| u.input_tokens), Some(990));
        // Given a budget, a prompt is measured against the call's share of the context: 8192 of
        // 16384 tokens, with 2 calls at once.
        let backend = serving(Some(16384), |lines, r| {
            let prompt_tokens = if lines > 4 { 8195 } else { 600 };
            completion(&finding(r), "stop", prompt_tokens)
        });
        let (result, calls) = ask(&backend, &ten_lines(), backend.budget(2), &|_| {});
        assert_eq!(sent(&calls), [10, 5, 2, 3, 5, 2, 3]);
        assert_eq!(found_at(result), [7]);
    }

    #[test]
    fn an_entrys_own_max_tokens_is_the_room_its_reply_is_sized_with() {
        // 16384 tokens, each call's whole: the reply's quarter would leave the prompt 12288 of
        // them, and the entry's own max_tokens of 8192 leaves it 8192.
        let server = FakeServer::llm_sized(&["m"], 16384);
        let whole = "shared_context = false\n";
        let own = format!("{whole}[llm.srv.request]\nmax_tokens = 8192\n");
        let quartered = through(&server, whole, 2, None).lines_per_chunk();
        let opts = through(&server, &own, 2, None);
        let n = opts.lines_per_chunk();
        assert!(n < quartered, "{n} of {quartered}");
        assert!(llm::estimate(n) <= 16384 - 8192 && llm::estimate(n + 1) > 16384 - 8192);
        // A max_tokens that is no whole number leaves the reply its quarter.
        let text = format!("{whole}[llm.srv.request]\nmax_tokens = \"8192\"\n");
        assert_eq!(
            through(&server, &text, 2, None).lines_per_chunk(),
            quartered
        );
        // max_completion_tokens, OpenAI's newer name for it, counts the same, and of the two the
        // larger is the room.
        for request in [
            "max_completion_tokens = 8192\n",
            "max_tokens = 4000\nmax_completion_tokens = 8192\n",
            "max_tokens = 8192\nmax_completion_tokens = 4000\n",
        ] {
            let text = format!("{whole}[llm.srv.request]\n{request}");
            assert_eq!(
                through(&server, &text, 2, None).lines_per_chunk(),
                n,
                "{request:?}"
            );
        }
        // A size forced to the lines the quarter would fit is cut to what the entry's own
        // max_tokens leaves, and each call sends that max_tokens.
        let forced = through(&server, &own, 2, Some(quartered));
        assert_eq!(forced.lines_per_chunk(), n);
        let lines: Vec<Line> = (0..quartered)
            .map(|i| line(&format!("Line {i}.")))
            .collect();
        let (_, chunks) = Chunker::new(forced.lines_per_chunk()).assign(&lines);
        let budget = forced.backend.budget(forced.jobs);
        for chunk in &chunks {
            let (result, _) = ask(&forced.backend, &chunk.lines, budget, &|_| {});
            assert!(result.is_ok(), "{result:?}");
        }
        let calls = server.completions();
        // In two chunks, of even size.
        assert_eq!(quartered.div_ceil(n), 2);
        assert_eq!(
            calls.iter().map(prompt_lines).collect::<Vec<_>>(),
            [quartered.div_ceil(2), quartered / 2]
        );
        let caps: Vec<Option<u64>> = calls
            .iter()
            .map(|r| r.json()["max_tokens"].as_u64())
            .collect();
        assert_eq!(caps, [Some(8192), Some(8192)]);
    }

    #[test]
    fn a_call_caps_its_reply_at_the_quarter_of_its_budget_up_to_4096() {
        // 4096 tokens shared by 2 jobs: 2048 a call, the last 512 of them for the reply.
        let sized = FakeServer::llm_sized(&["m"], 4096);
        let silent = FakeServer::llm(&["m"]);
        // 16384 tokens: 8192 a call, 2048 for the reply; with the calls not sharing it, the
        // quarter of the whole is 4096. Of a million tokens, a quarter of a call's share would be
        // over a hundred thousand, more than many hosted APIs let a reply take.
        let large = FakeServer::llm_sized(&["m"], 16384);
        let huge = FakeServer::llm_sized(&["m"], 1 << 20);
        for (server, extra, cap) in [
            (&sized, "", Some(512)),
            (&sized, "[llm.srv.request]\nmax_tokens = 4000\n", Some(4000)),
            (&silent, "", None),
            (&large, "", Some(2048)),
            (&large, "shared_context = false\n", Some(4096)),
            (&huge, "", Some(4096)),
            (&huge, "shared_context = false\n", Some(4096)),
        ] {
            let opts = through(server, extra, 2, None);
            let budget = opts.backend.budget(opts.jobs);
            let (result, _) = ask(&opts.backend, &ten_lines(), budget, &|_| {});
            assert!(result.is_ok(), "{result:?}");
            let body = server.completions().last().expect("a call").json();
            assert_eq!(
                body.get("max_tokens").and_then(serde_json::Value::as_u64),
                cap,
                "{extra:?}"
            );
        }
    }

    fn track(language: &str, bcp47: Option<&str>) -> Track {
        Track {
            id: 0,
            number: 1,
            uid: 1,
            kind: TRACK_TYPE_SUBTITLE,
            codec: "S_TEXT/ASS".into(),
            name: None,
            language: language.into(),
            language_element: true,
            language_bcp47: bcp47.map(Into::into),
            default: true,
            forced: false,
            lacing_allowed: true,
            default_duration: None,
            exact_timing: mkv::ExactTiming::default(),
            codec_private: Vec::new(),
            encodings: Vec::new(),
            flags: crate::mkv::Flags::default(),
            video: None,
            audio: None,
        }
    }

    #[test]
    fn language_matches_by_iso_639_2_or_bcp_47() {
        let eng = ["eng".to_string()];
        assert!(wanted_language(&track("eng", None), &eng));
        assert!(wanted_language(&track("und", Some("en-US")), &eng));
        assert!(wanted_language(&track("und", Some("EN-us")), &eng));
        assert!(!wanted_language(&track("und", Some("und")), &eng));
        assert!(!wanted_language(&track("jpn", Some("ja")), &eng));
        assert!(wanted_language(
            &track("und", Some("und")),
            &["und".to_string()]
        ));
        // LanguageBCP47 overrides Language, which defaults to "eng" when absent.
        assert!(!wanted_language(&track("eng", Some("ja")), &eng));
    }

    #[test]
    fn an_unreadable_directory_is_skipped_with_a_warning() {
        use std::os::unix::fs::PermissionsExt;
        if rustix::process::geteuid().is_root() {
            return; // root reads a 0o000 directory anyway (CI containers run as root)
        }
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        std::fs::create_dir_all(d.join("locked")).unwrap();
        std::fs::write(d.join("a.mkv"), "").unwrap();
        let mode = |m| std::fs::Permissions::from_mode(m);
        std::fs::set_permissions(d.join("locked"), mode(0o000)).unwrap();
        let result = mkv_files(&[d.to_path_buf()]);
        std::fs::set_permissions(d.join("locked"), mode(0o755)).unwrap();
        let (found, warnings) = result.unwrap();
        assert_eq!(found, [d.join("a.mkv")]);
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("locked"), "{warnings:?}");
    }

    #[test]
    fn mkv_files_walks_sorted_skipping_hidden_and_other_files() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        std::fs::create_dir_all(d.join("Show/Specials")).unwrap();
        std::fs::create_dir_all(d.join(".Recycle.Bin")).unwrap();
        for f in [
            "Show/b.mkv",
            "Show/a.MKV",
            "Show/Specials/c.mkv",
            "Show/notes.txt",
            ".Recycle.Bin/x.mkv",
            "Show/.d.mkv",
        ] {
            std::fs::write(d.join(f), "").unwrap();
        }
        let (found, warnings) = mkv_files(&[d.to_path_buf()]).unwrap();
        assert!(warnings.is_empty(), "{warnings:?}");
        let names: Vec<_> = found
            .iter()
            .map(|p| p.strip_prefix(d).unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, ["Show/Specials/c.mkv", "Show/a.MKV", "Show/b.mkv"]);
        assert!(mkv_files(&[d.join("missing")]).is_err());
    }

    #[test]
    fn a_scan_leaves_out_files_whose_paths_are_not_utf_8_with_a_warning_and_the_tools_do_not() {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;

        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        let good = d.join("ep01.mkv");
        let bad = d.join(OsStr::from_bytes(b"ep\xFF02.mkv"));
        let folder = d.join(OsStr::from_bytes(b"season\xFF"));
        std::fs::copy(fixture("typos.mkv"), &good).unwrap();
        // A file system that takes only UTF-8 names (APFS) has no such file to leave out.
        if std::fs::copy(fixture("typos.mkv"), &bad).is_err() {
            return;
        }
        // Its subfolder's file sorts between its own two.
        let sub = folder.join("b");
        std::fs::create_dir_all(&sub).unwrap();
        for name in ["a.mkv", "b/1.mkv", "c.mkv"] {
            std::fs::copy(fixture("typos.mkv"), folder.join(name)).unwrap();
        }
        let named = |what: &Path| what.display().to_string();
        let warnings = format!(
            "warning: {}: skipped: its name is not valid UTF-8, so its findings could not be \
             reviewed or applied; rename it to check it\n\
             warning: {}: skipped 2 files: the folder's path is not valid UTF-8, so their \
             findings could not be reviewed or applied; rename it to check them\n\
             warning: {}: skipped 1 file: the folder's path is not valid UTF-8, so their \
             findings could not be reviewed or applied; rename it to check them\n",
            named(&bad),
            named(&folder),
            named(&sub)
        );
        let mut store = Store::open_at(&d.join("subcheck.db")).unwrap();
        let opts = with(Backend::shell("true"), 1, None);
        let paths = [d.to_path_buf()];

        let mut log = Vec::new();
        let Planned::Scan(planned) = plan(&paths, &opts, &mut store, &mut log).unwrap() else {
            panic!("nothing to check");
        };
        assert_eq!(String::from_utf8(log).unwrap(), warnings);
        assert_eq!(planned.summary.files, 1);
        let todo: Vec<&PathBuf> = planned.todo().iter().map(|(path, _)| path).collect();
        assert_eq!(todo, [&good]);
        // The run names the one file, and none by a name that stands in for the bytes.
        let run_of = |path: &Path| store.newest_scan_naming(&path.to_string_lossy()).unwrap();
        assert!(run_of(&good).is_some());
        assert!(run_of(&bad).is_none() && run_of(&folder.join("a.mkv")).is_none());

        // A dry run prints no prompt for them, and they alone give the LLM nothing to ready for.
        let (mut out, mut log) = (Vec::new(), Vec::new());
        dry_run(&paths, &opts, &store, &mut out, &mut log).unwrap();
        assert_eq!(String::from_utf8(log).unwrap(), warnings);
        let out = String::from_utf8(out).unwrap();
        assert_eq!(out.matches("== ").count(), 1, "{out}");
        let cancel = AtomicBool::new(false);
        let unnamed = [bad.clone(), folder.clone()];
        assert_eq!(
            needs_llm_for_paths(&unnamed, &opts, &store, &cancel).unwrap(),
            Some(false)
        );
        assert_eq!(
            needs_llm_for_paths(&paths, &opts, &store, &cancel).unwrap(),
            Some(true)
        );

        // What records nothing still finds them all.
        let (found, warned) = mkv_files(&paths).unwrap();
        assert_eq!(found.len(), 5, "{found:?}");
        assert_eq!(warned, [] as [String; 0]);
    }

    #[test]
    fn mkv_files_given_a_path_with_dot_or_dotdot_finds_the_same_files() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        std::fs::create_dir_all(d.join("x")).unwrap();
        std::fs::create_dir_all(d.join("Show/Specials")).unwrap();
        for f in ["Show/a.mkv", "Show/Specials/b.mkv"] {
            std::fs::write(d.join(f), "").unwrap();
        }
        let plain = mkv_files(&[d.join("Show")]).unwrap().0;
        assert_eq!(plain, [d.join("Show/Specials/b.mkv"), d.join("Show/a.mkv")]);
        for odd in [d.join("x/../Show"), d.join("Show/.")] {
            assert_eq!(mkv_files(&[odd]).unwrap().0, plain);
        }
        // A file named through `..` is recorded at its clean path.
        let file = mkv_files(&[d.join("x/../Show/a.mkv")]).unwrap().0;
        assert_eq!(file, [d.join("Show/a.mkv")]);
    }

    #[test]
    fn execute_until_stops_between_files_and_leaves_unstarted_files_untouched() {
        use std::sync::Condvar;
        use std::sync::atomic::AtomicUsize;

        use crate::store::Selector;

        let db = tempfile::tempdir().unwrap();
        let mut store = Store::open_at(&db.path().join("subcheck.db")).unwrap();
        let media = tempfile::tempdir().unwrap();
        let ep1 = media.path().join("ep01.mkv");
        let ep2 = media.path().join("ep02.mkv");
        std::fs::copy(fixture("typos.mkv"), &ep1).unwrap();
        // Distinct English subtitle lines so Chunker assigns separate chunks to ep02.
        std::fs::copy(fixture("srt.mkv"), &ep2).unwrap();

        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        let gate_server = Arc::clone(&gate);
        let calls = AtomicUsize::new(0);
        let server = FakeServer::start(move |r| match (r.method.as_str(), r.path.as_str()) {
            ("GET", "/v1/models") => models_reply(&["m"]),
            ("POST", "/v1/chat/completions") => {
                // ep01 (typos.mkv) has 4 chunks at chunk_lines = 1; hold ep02 until ep01 finishes.
                if calls.fetch_add(1, Ordering::SeqCst) >= 4 {
                    let (lock, cvar) = &*gate_server;
                    let guard = lock.lock().unwrap();
                    let _ = cvar.wait_timeout_while(guard, Duration::from_secs(5), |go| !*go);
                }
                completion("NONE", "stop", 600)
            }
            _ => Reply::status(404, "{}"),
        });
        let opts = through(&server, "", 1, Some(1));
        let Planned::Scan(ready) = plan(
            &[media.path().to_path_buf()],
            &opts,
            &mut store,
            &mut io::sink(),
        )
        .unwrap() else {
            panic!("nothing to check");
        };

        let cancel = Arc::new(AtomicBool::new(false));
        let cancel_hook = Arc::clone(&cancel);
        let gate_hook = Arc::clone(&gate);
        let finished = Mutex::new(Vec::new());
        let ended = execute_until(
            ready,
            &opts,
            &mut store,
            &mut io::sink(),
            &|e| {
                if let Event::Finished { path, .. } = &e {
                    finished.lock().unwrap().push(path.clone());
                    cancel_hook.store(true, Ordering::Release);
                    let (lock, cvar) = &*gate_hook;
                    *lock.lock().unwrap() = true;
                    cvar.notify_all();
                }
            },
            &cancel,
        )
        .unwrap();

        let ExecuteEnd::Cancelled(summary) = ended else {
            panic!("expected ExecuteEnd::Cancelled, got {ended:?}");
        };
        assert_eq!(summary.checked, 1);
        assert_eq!(summary.failed, 0);
        assert!(server.completions().len() <= 5);
        assert_eq!(finished.into_inner().unwrap(), vec![ep1.clone()]);
        assert_eq!(
            store.file_view(&ep2.to_string_lossy()).unwrap().files,
            [] as [FileRecord; 0],
            "second file should have no saved or failed record in store"
        );
        let run = store.view(&Selector::Run(summary.run)).unwrap();
        assert_eq!(run.files.len(), 1);
        assert_eq!(run.files[0].path, ep1.to_string_lossy());
        assert_eq!(run.files[0].error, None);
    }

    #[test]
    fn execute_until_drops_unfinished_waiting_file_without_marking_failed_while_keeping_usage() {
        use std::sync::Condvar;
        use std::sync::atomic::AtomicUsize;

        let db = tempfile::tempdir().unwrap();
        let mut store = Store::open_at(&db.path().join("subcheck.db")).unwrap();
        let (_media, file) = copied("typos.mkv");

        let chunk_gate = Arc::new((Mutex::new(false), Condvar::new()));
        let gate_server = Arc::clone(&chunk_gate);
        let calls = AtomicUsize::new(0);
        let server = FakeServer::start(move |r| match (r.method.as_str(), r.path.as_str()) {
            ("GET", "/v1/models") => models_reply(&["m"]),
            ("POST", "/v1/chat/completions") => {
                if calls.fetch_add(1, Ordering::SeqCst) >= 1 {
                    let (lock, cvar) = &*gate_server;
                    let guard = lock.lock().unwrap();
                    let _ = cvar.wait_timeout_while(guard, Duration::from_secs(5), |go| !*go);
                }
                completion("NONE", "stop", 600)
            }
            _ => Reply::status(404, "{}"),
        });
        let opts = through(&server, "", 1, Some(1));
        let Planned::Scan(ready) = plan(
            std::slice::from_ref(&file),
            &opts,
            &mut store,
            &mut io::sink(),
        )
        .unwrap() else {
            panic!("nothing to check");
        };

        let cancel = Arc::new(AtomicBool::new(false));
        let cancel_hook = Arc::clone(&cancel);
        let gate_hook = Arc::clone(&chunk_gate);
        let ended = execute_until(
            ready,
            &opts,
            &mut store,
            &mut io::sink(),
            &|e| {
                if matches!(
                    e,
                    Event::Asking {
                        answered: 1,
                        chunks: 4,
                        ..
                    }
                ) {
                    cancel_hook.store(true, Ordering::Release);
                    let (lock, cvar) = &*gate_hook;
                    *lock.lock().unwrap() = true;
                    cvar.notify_all();
                }
            },
            &cancel,
        )
        .unwrap();

        let ExecuteEnd::Cancelled(summary) = ended else {
            panic!("expected ExecuteEnd::Cancelled, got {ended:?}");
        };
        assert_eq!(summary.checked, 0);
        assert_eq!(summary.failed, 0);
        assert!(
            (1..=2).contains(&summary.spent.calls),
            "{:?}",
            summary.spent
        );
        // A call cancelled on its way counts as one that may have cost, whether the server had it.
        assert!(server.completions().len() <= summary.spent.calls);
        assert_eq!(
            store.file_view(&file.to_string_lossy()).unwrap().files,
            [] as [FileRecord; 0],
            "unfinished waiting file must not be marked failed in store"
        );
    }

    #[test]
    fn execute_until_saves_file_and_returns_done_when_cancelled_as_its_last_answer_comes() {
        let db = tempfile::tempdir().unwrap();
        let mut store = Store::open_at(&db.path().join("subcheck.db")).unwrap();
        let (_media, file) = copied("typos.mkv");

        let server = FakeServer::start(|r| match (r.method.as_str(), r.path.as_str()) {
            ("GET", "/v1/models") => models_reply(&["m"]),
            ("POST", "/v1/chat/completions") => completion("NONE", "stop", 600),
            _ => Reply::status(404, "{}"),
        });
        let opts = through(&server, "", 1, None);
        let Planned::Scan(ready) = plan(
            std::slice::from_ref(&file),
            &opts,
            &mut store,
            &mut io::sink(),
        )
        .unwrap() else {
            panic!("nothing to check");
        };

        // Set once the answer is in, before the file is saved: a cancel any earlier may end the
        // call instead.
        let cancel = AtomicBool::new(false);
        let report = |event: Event| {
            if matches!(event, Event::Asking { answered, chunks, .. } if answered == chunks) {
                cancel.store(true, Ordering::Release);
            }
        };
        let ended =
            execute_until(ready, &opts, &mut store, &mut io::sink(), &report, &cancel).unwrap();
        assert!(cancel.load(Ordering::Acquire));

        let ExecuteEnd::Done(summary) = ended else {
            panic!("expected ExecuteEnd::Done, got {ended:?}");
        };
        assert_eq!(summary.checked, 1);
        assert_eq!(summary.failed, 0);
        assert_eq!(summary.spent.calls, 1);
        let saved = store.file_view(&file.to_string_lossy()).unwrap().files;
        assert_eq!(saved.len(), 1);
        assert_eq!(saved[0].error, None);
    }

    #[test]
    fn execute_until_records_partial_usage_and_drops_file_when_cancelled_before_chunk_retry() {
        use std::sync::Condvar;

        let db = tempfile::tempdir().unwrap();
        let mut store = Store::open_at(&db.path().join("subcheck.db")).unwrap();
        let (_media, file) = copied("typos.mkv");

        let entered = Arc::new((Mutex::new(false), Condvar::new()));
        let allow_reply = Arc::new((Mutex::new(false), Condvar::new()));
        let entered_server = Arc::clone(&entered);
        let allow_server = Arc::clone(&allow_reply);
        let server = FakeServer::start(move |r| match (r.method.as_str(), r.path.as_str()) {
            ("GET", "/v1/models") => models_reply(&["m"]),
            ("POST", "/v1/chat/completions") => {
                {
                    let (lock, cvar) = &*entered_server;
                    *lock.lock().unwrap() = true;
                    cvar.notify_all();
                }
                let (lock, cvar) = &*allow_server;
                let guard = lock.lock().unwrap();
                let _ = cvar.wait_timeout_while(guard, Duration::from_secs(5), |go| !*go);
                Reply::status(500, "{}")
            }
            _ => Reply::status(404, "{}"),
        });
        let opts = through(&server, "", 1, None);
        let Planned::Scan(ready) = plan(
            std::slice::from_ref(&file),
            &opts,
            &mut store,
            &mut io::sink(),
        )
        .unwrap() else {
            panic!("nothing to check");
        };

        let cancel = Arc::new(AtomicBool::new(false));
        let ended = thread::scope(|scope| {
            let cancel_setter = Arc::clone(&cancel);
            scope.spawn(move || {
                let (lock, cvar) = &*entered;
                let guard = lock.lock().unwrap();
                let _ = cvar.wait_timeout_while(guard, Duration::from_secs(5), |hit| !*hit);
                cancel_setter.store(true, Ordering::Release);
                let (lock, cvar) = &*allow_reply;
                *lock.lock().unwrap() = true;
                cvar.notify_all();
            });
            execute_until(ready, &opts, &mut store, &mut io::sink(), &|_| {}, &cancel).unwrap()
        });

        let ExecuteEnd::Cancelled(summary) = ended else {
            panic!("expected ExecuteEnd::Cancelled, got {ended:?}");
        };
        assert_eq!(summary.checked, 0);
        assert_eq!(summary.failed, 0);
        assert_eq!(summary.spent.calls, 1);
        // None when the cancel ended the call before the server had answered it.
        assert!(server.completions().len() <= 1);
        assert_eq!(
            store.file_view(&file.to_string_lossy()).unwrap().files,
            [] as [FileRecord; 0],
            "cancelled retry must not save a failed file record"
        );
    }

    #[test]
    fn execute_until_returns_done_when_cancel_is_set_after_all_files_finish() {
        let db = tempfile::tempdir().unwrap();
        let mut store = Store::open_at(&db.path().join("subcheck.db")).unwrap();
        let (_media, file) = copied("typos.mkv");

        let server = FakeServer::llm(&["m"]);
        let opts = through(&server, "", 1, None);
        let Planned::Scan(ready) = plan(
            std::slice::from_ref(&file),
            &opts,
            &mut store,
            &mut io::sink(),
        )
        .unwrap() else {
            panic!("nothing to check");
        };

        let cancel = Arc::new(AtomicBool::new(false));
        let cancel_hook = Arc::clone(&cancel);
        let ended = execute_until(
            ready,
            &opts,
            &mut store,
            &mut io::sink(),
            &|e| {
                if matches!(e, Event::Finished { .. }) {
                    cancel_hook.store(true, Ordering::Release);
                }
            },
            &cancel,
        )
        .unwrap();

        let ExecuteEnd::Done(summary) = ended else {
            panic!("expected ExecuteEnd::Done, got {ended:?}");
        };
        assert_eq!(summary.checked, 1);
        assert_eq!(summary.failed, 0);
    }

    #[test]
    fn execute_until_returns_cancelled_immediately_if_pre_cancelled() {
        let db = tempfile::tempdir().unwrap();
        let mut store = Store::open_at(&db.path().join("subcheck.db")).unwrap();
        let (_media, file) = copied("typos.mkv");

        let server = FakeServer::llm(&["m"]);
        let opts = through(&server, "", 1, None);
        let Planned::Scan(ready) = plan(
            std::slice::from_ref(&file),
            &opts,
            &mut store,
            &mut io::sink(),
        )
        .unwrap() else {
            panic!("nothing to check");
        };

        let cancel = AtomicBool::new(true);
        let events = Mutex::new(Vec::new());
        let ended = execute_until(
            ready,
            &opts,
            &mut store,
            &mut io::sink(),
            &|e| events.lock().unwrap().push(e),
            &cancel,
        )
        .unwrap();

        let ExecuteEnd::Cancelled(summary) = ended else {
            panic!("expected ExecuteEnd::Cancelled, got {ended:?}");
        };
        assert_eq!(summary.checked, 0);
        assert_eq!(summary.failed, 0);
        assert_eq!(summary.spent.calls, 0);
        assert_eq!(server.completions().len(), 0);
        assert_eq!(events.into_inner().unwrap(), [] as [Event; 0]);
        assert_eq!(
            store.file_view(&file.to_string_lossy()).unwrap().files,
            [] as [FileRecord; 0]
        );
    }

    #[test]
    fn load_config_reads_entries_default_and_reports_errors() {
        let dir = tempfile::tempdir().unwrap();
        let presets = vec!["claude".to_string(), "gpt".to_string()];

        let missing = load_config(Some(&dir.path().join("missing.toml")));
        assert_eq!(
            missing,
            ScanConfig {
                entries: vec![],
                default_llm: "claude".into(),
                presets: presets.clone(),
                config_error: None,
                asr_configured: false,
                asr_enabled: false,
            }
        );

        let valid_path = dir.path().join("valid.toml");
        std::fs::write(
            &valid_path,
            "default = \"local\"\n\n[llm.local]\ncommand = \"echo local\"\n\n[llm.alpha]\ncommand = \"echo alpha\"\n",
        )
        .unwrap();
        let valid = load_config(Some(&valid_path));
        assert_eq!(
            valid,
            ScanConfig {
                entries: vec!["alpha".into(), "local".into()],
                default_llm: "local".into(),
                presets: presets.clone(),
                config_error: None,
                asr_configured: false,
                asr_enabled: false,
            }
        );

        let bad_default_path = dir.path().join("bad-default.toml");
        std::fs::write(&bad_default_path, "default = \"ghost\"\n").unwrap();
        let bad_default = load_config(Some(&bad_default_path));
        assert_eq!(bad_default.entries, Vec::<String>::new());
        assert_eq!(bad_default.default_llm, "claude");
        assert_eq!(bad_default.presets, presets);
        assert!(
            bad_default
                .config_error
                .as_deref()
                .is_some_and(|msg| msg.contains("ghost")),
            "{:?}",
            bad_default.config_error
        );

        let invalid_path = dir.path().join("invalid.toml");
        std::fs::write(&invalid_path, "not = [valid toml").unwrap();
        let invalid = load_config(Some(&invalid_path));
        assert_eq!(invalid.entries, Vec::<String>::new());
        assert_eq!(invalid.default_llm, "claude");
        assert_eq!(invalid.presets, presets);
        assert!(invalid.config_error.is_some());
    }

    #[test]
    fn load_config_reports_asr_configured_and_enabled_flags() {
        let dir = tempfile::tempdir().unwrap();

        let missing = load_config(Some(&dir.path().join("missing.toml")));
        assert!(!missing.asr_configured);
        assert!(!missing.asr_enabled);

        let no_asr_path = dir.path().join("no-asr.toml");
        std::fs::write(&no_asr_path, "[llm.local]\ncommand = \"echo local\"\n").unwrap();
        let no_asr = load_config(Some(&no_asr_path));
        assert!(!no_asr.asr_configured);
        assert!(!no_asr.asr_enabled);
        assert_eq!(no_asr.config_error, None);

        let invalid_path = dir.path().join("invalid.toml");
        std::fs::write(&invalid_path, "not = [valid toml").unwrap();
        let invalid = load_config(Some(&invalid_path));
        assert!(!invalid.asr_configured);
        assert!(!invalid.asr_enabled);
        assert!(invalid.config_error.is_some());

        let disabled_path = dir.path().join("disabled.toml");
        std::fs::write(
            &disabled_path,
            "[asr]\nenabled = false\ncommand = \"stub-asr\"\n",
        )
        .unwrap();
        let disabled = load_config(Some(&disabled_path));
        assert!(disabled.asr_configured);
        assert!(!disabled.asr_enabled);
        assert_eq!(disabled.config_error, None);

        let enabled_path = dir.path().join("enabled.toml");
        std::fs::write(&enabled_path, "[asr]\ncommand = \"stub-asr\"\n").unwrap();
        let enabled = load_config(Some(&enabled_path));
        assert!(enabled.asr_configured);
        assert!(enabled.asr_enabled);
        assert_eq!(enabled.config_error, None);
    }

    #[test]
    fn normalize_langs_trims_drops_empty_and_defaults_to_eng() {
        assert_eq!(normalize_langs(&[]), vec!["eng"]);
        assert_eq!(normalize_langs(&["  ".into(), String::new()]), vec!["eng"]);
        assert_eq!(
            normalize_langs(&[" eng ".into(), String::new(), "und".into()]),
            vec!["eng", "und"]
        );
    }

    #[test]
    fn files_found_once_serve_the_needs_and_the_plan_without_being_read_again() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::open_at(&dir.path().join("subcheck.db")).unwrap();
        let media = dir.path().join("show");
        std::fs::create_dir(&media).unwrap();
        let file = media.join("ep01.mkv");
        std::fs::copy(fixture("typos.mkv"), &file).unwrap();
        let server = FakeServer::llm(&["m"]);
        let opts = through(&server, "", 1, None);
        let cancel = AtomicBool::new(false);
        let paths = [media.clone()];

        // Found, then gone: nothing asked of what was found walks the folder or stamps the file
        // again, or it would find none.
        let found = find(&paths).unwrap();
        let moved = dir.path().join("moved.mkv");
        std::fs::rename(&file, &moved).unwrap();
        assert_eq!(found.needs_llm(&opts, &store, &cancel).unwrap(), Some(true));
        assert_eq!(
            found.needs_asr(&opts, &store, &cancel).unwrap(),
            Some(false)
        );
        let Planned::Scan(planned) =
            plan_found(&found, &opts, &mut store, &mut io::sink()).unwrap()
        else {
            panic!("nothing to check");
        };
        assert_eq!(planned.summary.files, 1);
        assert_eq!(planned.summary.paths, paths);
        assert_eq!(planned.todo(), [(file.clone(), active_checks(&opts))]);

        // Back in its place and scanned, it is found fresh: as the paths say of it too.
        std::fs::rename(&moved, &file).unwrap();
        execute(planned, &opts, &mut store, &mut io::sink(), &|_| {}).unwrap();
        let found = find(&paths).unwrap();
        assert_eq!(
            found.needs_llm(&opts, &store, &cancel).unwrap(),
            Some(false)
        );
        assert_eq!(
            needs_llm_for_paths(&paths, &opts, &store, &cancel).unwrap(),
            Some(false)
        );
        let forced = Options {
            force: true,
            ..through(&server, "", 1, None)
        };
        assert_eq!(
            found.needs_llm(&forced, &store, &cancel).unwrap(),
            Some(true)
        );
        let again = plan_found(&found, &opts, &mut store, &mut io::sink()).unwrap();
        assert!(matches!(again, Planned::Nothing(s) if s.cached == 1 && s.files == 1));

        // Cancelled, nothing is found, and what was found plans nothing.
        let found = find(&paths).unwrap();
        let cancelled = AtomicBool::new(true);
        assert!(find_until(&paths, &cancelled).unwrap().is_none());
        assert_eq!(found.needs_llm(&opts, &store, &cancelled).unwrap(), None);
        let ended = plan_found_until(&found, &forced, &mut store, &mut io::sink(), &cancelled);
        assert!(matches!(ended.unwrap(), PlanEnd::Cancelled));
        // A folder with no MKV file needs nothing; a path that is not there fails as it did.
        let empty = dir.path().join("empty");
        std::fs::create_dir(&empty).unwrap();
        let none = find(&[empty]).unwrap();
        assert_eq!(
            none.needs_llm(&forced, &store, &cancel).unwrap(),
            Some(false)
        );
        assert!(find(&[dir.path().join("missing")]).is_err());
    }

    #[test]
    fn plan_until_returns_cancelled_without_creating_scan_row() {
        let db = tempfile::tempdir().unwrap();
        let mut store = Store::open_at(&db.path().join("subcheck.db")).unwrap();
        let (_media, file) = copied("typos.mkv");
        let folder = file.parent().unwrap().to_path_buf();

        let server = FakeServer::llm(&["m"]);
        let opts = through(&server, "", 1, None);
        let cancel = AtomicBool::new(true);
        let ended = plan_until(&[folder], &opts, &mut store, &mut io::sink(), &cancel).unwrap();
        assert!(matches!(ended, PlanEnd::Cancelled));
        assert!(store.newest_scan().unwrap().is_none());
    }

    struct StubAsrProvider {
        label: String,
        result: Result<crate::asr::AsrOutput, String>,
    }

    impl crate::asr::provider::AsrProvider for StubAsrProvider {
        fn label(&self) -> String {
            self.label.clone()
        }

        fn ready(&self) -> Result<(), String> {
            Ok(())
        }

        fn transcribe(
            &self,
            _audio: &crate::asr::audio::DecodedAudio,
            _language: Option<&str>,
        ) -> Result<crate::asr::AsrOutput, String> {
            self.result.clone()
        }
    }

    fn make_asr_fixture_mkv(dir: &Path) -> (PathBuf, PathBuf, crate::asr::AsrOutput) {
        use crate::asr::{AsrOutput, AsrWord, SpeechSegment};

        let dialogue: [(i64, i64, &str); 6] = [
            (1_000, 2_500, "alpha bravo charlie delta"),
            (4_000, 5_500, "echo foxtrot golf hotel"),
            (7_000, 8_500, "india juliet kilo lima"),
            (10_000, 11_500, "mike november oscar papa"),
            (13_000, 14_500, "quebec romeo sierra tango"),
            (16_000, 17_500, "uniform victor whiskey xray"),
        ];
        let el = |id: &[u8], data: &[u8]| -> Vec<u8> {
            let mut out = id.to_vec();
            let len = data.len();
            if len < 0x7F {
                out.push(0x80 | u8::try_from(len).unwrap());
            } else if len < 0x3FFF {
                out.extend_from_slice(&(0x4000 | u16::try_from(len).unwrap()).to_be_bytes());
            } else {
                out.extend_from_slice(&(0x1000_0000 | u32::try_from(len).unwrap()).to_be_bytes());
            }
            out.extend_from_slice(data);
            out
        };
        let track_entry = |num: u8, kind: u8, codec: &str, name: &str| -> Vec<u8> {
            let mut body = Vec::new();
            body.extend_from_slice(&el(&[0xD7], &[num]));
            body.extend_from_slice(&el(&[0x73, 0xC5], &(u64::from(num) * 100).to_be_bytes()));
            body.extend_from_slice(&el(&[0x83], &[kind]));
            body.extend_from_slice(&el(&[0x86], codec.as_bytes()));
            body.extend_from_slice(&el(&[0x22, 0xB5, 0x9C], b"eng"));
            body.extend_from_slice(&el(&[0x88], &[1]));
            body.extend_from_slice(&el(&[0x53, 0x6E], name.as_bytes()));
            el(&[0xAE], &body)
        };
        let ebml = el(&[0x1A, 0x45, 0xDF, 0xA3], &[]);
        let info = el(
            &[0x15, 0x49, 0xA9, 0x66],
            &el(&[0x2A, 0xD7, 0xB1], &1_000_000u32.to_be_bytes()),
        );
        let tracks = el(
            &[0x16, 0x54, 0xAE, 0x6B],
            &[
                track_entry(1, 2, "A_FLAC", "English"),
                track_entry(2, 17, "S_TEXT/UTF8", "English SRT"),
            ]
            .concat(),
        );
        let mut clusters = Vec::new();
        let mut words = Vec::new();
        let mut speech = Vec::new();
        for &(s, e, text) in &dialogue {
            let mut cb = el(&[0xE7], &s.to_be_bytes());
            let mut bb = vec![0x82];
            bb.extend_from_slice(&0i16.to_be_bytes());
            bb.push(0x00);
            bb.extend_from_slice(text.as_bytes());
            let group = el(
                &[0xA0],
                &[
                    el(&[0xA1], &bb),
                    el(&[0x9B], &u64::try_from(e - s).unwrap().to_be_bytes()),
                ]
                .concat(),
            );
            cb.extend_from_slice(&group);
            clusters.extend_from_slice(&el(&[0x1F, 0x43, 0xB6, 0x75], &cb));
            let onset = s + 400 + 150;
            speech.push(SpeechSegment {
                start_ms: onset,
                end_ms: onset + 1_000,
            });
            for (wi, w) in text.split_whitespace().enumerate() {
                let ws = onset + i64::try_from(wi).unwrap() * 220;
                words.push(AsrWord {
                    start_ms: ws,
                    end_ms: ws + 190,
                    text: w.to_owned(),
                    prob: 0.95,
                });
            }
        }
        let seg = el(
            &[0x18, 0x53, 0x80, 0x67],
            &[info, tracks, clusters].concat(),
        );
        let mkv = dir.join("ep01.mkv");
        std::fs::write(&mkv, [ebml, seg].concat()).unwrap();
        let ffmpeg = crate::test_support::script(dir, "ffmpeg", "printf '\\000\\000\\000\\000'\n");
        (mkv, ffmpeg, AsrOutput { words, speech })
    }

    #[test]
    fn scan_asr_only_records_asr_header_and_skips_llm() {
        let dir = tempfile::tempdir().unwrap();
        let (mkv, ffmpeg, output) = make_asr_fixture_mkv(dir.path());
        let mut store = Store::open_at(&dir.path().join("subcheck.db")).unwrap();

        let opts = Options {
            backend: Backend::asr_only(),
            chunk_lines: None,
            jobs: 1,
            langs: vec!["eng".into()],
            force: false,
            verbose: false,
            into: None,
            asr: Some(AsrOptions {
                mode: crate::asr::AsrMode::AsrOnly,
                backend_label: "mock:asr".into(),
                provider: Arc::new(StubAsrProvider {
                    label: "mock:asr".into(),
                    result: Ok(output),
                }),
                place: crate::asr::PlaceConfig::default(),
                ffmpeg,
            }),
        };

        let Planned::Scan(plan) = plan(
            std::slice::from_ref(&mkv),
            &opts,
            &mut store,
            &mut io::sink(),
        )
        .unwrap() else {
            panic!("expected Planned::Scan");
        };
        assert!(!plan.needs_llm());
        assert!(plan.needs_asr());
        assert_eq!(plan.scan().header.backend, "asr");
        assert_eq!(plan.scan().header.asr_backend.as_deref(), Some("mock:asr"));

        let summary = execute(plan, &opts, &mut store, &mut io::sink(), &|_| {}).unwrap();
        assert_eq!(summary.checked, 1);
        assert_eq!(summary.failed, 0);
        assert_eq!(summary.asr, 1);
        assert_eq!(summary.findings, 1);

        let view = store
            .run_view(&store.newest_scan().unwrap().unwrap())
            .unwrap();
        assert_eq!(view.files[0].checks, vec![Check::Timing, Check::Asr]);
        assert_eq!(view.findings.len(), 1);
        assert_eq!(view.findings[0].source, "asr");
        assert!(view.findings[0].retime.is_some());
    }

    #[test]
    fn scan_asr_caches_until_backend_label_changes() {
        let dir = tempfile::tempdir().unwrap();
        let (mkv, ffmpeg, output) = make_asr_fixture_mkv(dir.path());
        let mut store = Store::open_at(&dir.path().join("subcheck.db")).unwrap();
        let fake = FakeServer::llm(&["m"]);
        let mut opts = through(&fake, "", 1, None);
        opts.asr = Some(AsrOptions {
            mode: crate::asr::AsrMode::WithLlm,
            backend_label: "whisper:small.en".into(),
            provider: Arc::new(StubAsrProvider {
                label: "whisper:small.en".into(),
                result: Ok(output.clone()),
            }),
            place: crate::asr::PlaceConfig::default(),
            ffmpeg: ffmpeg.clone(),
        });

        let Planned::Scan(first) = plan(
            std::slice::from_ref(&mkv),
            &opts,
            &mut store,
            &mut io::sink(),
        )
        .unwrap() else {
            panic!("expected first scan");
        };
        execute(first, &opts, &mut store, &mut io::sink(), &|_| {}).unwrap();

        // Identical backend label -> cached.
        let again = plan(
            std::slice::from_ref(&mkv),
            &opts,
            &mut store,
            &mut io::sink(),
        )
        .unwrap();
        assert!(matches!(again, Planned::Nothing(s) if s.cached == 1));

        // Changed ASR backend label -> needs only Check::Asr, not Check::Llm.
        opts.asr.as_mut().unwrap().backend_label = "whisper:medium.en".into();
        let cancel = AtomicBool::new(false);
        assert_eq!(
            needs_llm_for_paths(std::slice::from_ref(&mkv), &opts, &store, &cancel).unwrap(),
            Some(false)
        );
        let Planned::Scan(changed) = plan(
            std::slice::from_ref(&mkv),
            &opts,
            &mut store,
            &mut io::sink(),
        )
        .unwrap() else {
            panic!("expected rescan for changed ASR label");
        };
        assert!(!changed.needs_llm());
        assert!(changed.needs_asr());
        assert_eq!(changed.todo()[0].1, vec![Check::Asr]);
    }

    #[test]
    fn resolve_resume_asr_follows_run_default_and_handles_overrides() {
        use crate::asr::{AsrMode, AsrToggle};

        let make_row = |backend: &str, asr_backend: Option<&str>| ScanRow {
            id: 1,
            name: "r1".into(),
            header: RunHeader {
                started: Timestamp::UNIX_EPOCH,
                backend: backend.into(),
                command: vec![],
                prompt_version: 1,
                version: "0.1.0".into(),
                langs: vec!["eng".into()],
                asr_backend: asr_backend.map(str::to_owned),
            },
        };
        let configured =
            Settings::parse(Path::new("/c/config.toml"), "[asr]\ncommand = \"asr\"\n").unwrap();
        let unconfigured = Settings::parse(Path::new("/c/config.toml"), "").unwrap();

        let llm_only = make_row("claude", None);
        let llm_asr = make_row("claude", Some("cmd:asr"));
        let asr_only = make_row("asr", Some("cmd:asr"));

        assert_eq!(
            resolve_resume_asr(&llm_only, AsrToggle::Default, &configured),
            Ok(AsrMode::Off)
        );
        assert_eq!(
            resolve_resume_asr(&llm_asr, AsrToggle::Default, &configured),
            Ok(AsrMode::WithLlm)
        );
        assert_eq!(
            resolve_resume_asr(&asr_only, AsrToggle::Default, &configured),
            Ok(AsrMode::AsrOnly)
        );
        assert_eq!(
            resolve_resume_asr(&llm_only, AsrToggle::Only, &configured),
            Ok(AsrMode::AsrOnly)
        );
        assert!(resolve_resume_asr(&asr_only, AsrToggle::Off, &configured).is_err());
        assert!(resolve_resume_asr(&llm_only, AsrToggle::On, &unconfigured).is_err());
    }

    /// ASR with the LLM, by a provider called `label` whose every transcription gives `result`.
    fn asr_with_llm(
        label: &str,
        result: Result<crate::asr::AsrOutput, String>,
        ffmpeg: &Path,
    ) -> AsrOptions {
        AsrOptions {
            mode: crate::asr::AsrMode::WithLlm,
            backend_label: label.into(),
            provider: Arc::new(StubAsrProvider {
                label: label.into(),
                result,
            }),
            place: crate::asr::PlaceConfig::default(),
            ffmpeg: ffmpeg.to_path_buf(),
        }
    }

    /// Scan `mkv` with `opts` into `store`: the scan's summary and its log; `None` with nothing
    /// to check.
    fn scan_of(mkv: &Path, opts: &Options, store: &mut Store) -> Option<(Summary, String)> {
        let paths = [mkv.to_path_buf()];
        let Planned::Scan(p) = plan(&paths, opts, store, &mut io::sink()).unwrap() else {
            return None;
        };
        let mut log = Vec::new();
        let summary = execute(p, opts, store, &mut log, &|_| {}).unwrap();
        Some((summary, String::from_utf8(log).unwrap()))
    }

    /// The checks a scan of `mkv` with `opts` would make of it now.
    fn needed(mkv: &Path, opts: &Options, store: &mut Store) -> Vec<Check> {
        let paths = [mkv.to_path_buf()];
        match plan(&paths, opts, store, &mut io::sink()).unwrap() {
            Planned::Scan(p) => p.todo()[0].1.clone(),
            Planned::Nothing(_) => Vec::new(),
        }
    }

    #[test]
    fn scan_asr_provider_error_is_noted_and_the_files_other_checks_are_made_and_kept() {
        let dir = tempfile::tempdir().unwrap();
        let (mkv, ffmpeg, output) = make_asr_fixture_mkv(dir.path());
        let mut store = Store::open_at(&dir.path().join("subcheck.db")).unwrap();
        let fake = FakeServer::llm(&["m"]);
        let mut opts = through(&fake, "", 1, None);
        opts.asr = Some(asr_with_llm(
            "mock:asr",
            Err("transcribe boom".into()),
            &ffmpeg,
        ));

        let (summary, log) = scan_of(&mkv, &opts, &mut store).unwrap();
        assert_eq!((summary.checked, summary.failed), (1, 0), "{log}");
        assert_eq!(
            summary_lines(&summary, false)[0],
            format!(
                "run {}: 1 files, 1 checked, 0 failed, 1 without an ASR check, 0 unchanged \
                 since an earlier scan; 0 findings",
                summary.run
            )
        );
        assert_eq!(
            summary_lines(&summary, true)[0],
            format!(
                "run {}: added to 1 file, 0 failed, 1 without an ASR check; 0 findings",
                summary.run
            )
        );
        assert_eq!(
            log,
            "[1/1] ep01.mkv: 6 lines, 0 findings\n    skipped ASR retime: transcribe boom; the \
             next scan makes the check again\n"
        );
        assert_eq!(fake.completions().len(), 1);
        // The file is recorded as checked, by the LLM and for timing.
        let view = store.file_view(&mkv.to_string_lossy()).unwrap();
        assert_eq!(view.files[0].error, None);
        assert_eq!(view.files[0].checks, [Check::Llm, Check::Timing]);

        // The next scan makes the ASR check alone, and asks the LLM nothing.
        let cancel = AtomicBool::new(false);
        let paths = [mkv.clone()];
        assert_eq!(
            needs_llm_for_paths(&paths, &opts, &store, &cancel).unwrap(),
            Some(false)
        );
        opts.asr = Some(asr_with_llm("mock:asr", Ok(output), &ffmpeg));
        let (summary, log) = scan_of(&mkv, &opts, &mut store).unwrap();
        assert_eq!((summary.checked, summary.asr), (1, 1), "{log}");
        assert_eq!(fake.completions().len(), 1);
        let view = store.file_view(&mkv.to_string_lossy()).unwrap();
        assert_eq!(
            view.files[0].checks,
            [Check::Llm, Check::Timing, Check::Asr]
        );
        assert_eq!(needed(&mkv, &opts, &mut store), []);
    }

    #[test]
    fn scan_asr_provider_error_fails_a_file_with_no_other_check_to_make() {
        let dir = tempfile::tempdir().unwrap();
        let (mkv, ffmpeg, output) = make_asr_fixture_mkv(dir.path());
        let mut store = Store::open_at(&dir.path().join("subcheck.db")).unwrap();
        let fake = FakeServer::llm(&["m"]);
        let mut opts = through(&fake, "", 1, None);
        opts.asr = Some(asr_with_llm("mock:asr", Ok(output), &ffmpeg));
        scan_of(&mkv, &opts, &mut store).unwrap();

        // Another ASR backend: its check is the only one the file needs, and it fails.
        opts.asr = Some(asr_with_llm(
            "mock:failing",
            Err("transcribe boom".into()),
            &ffmpeg,
        ));
        assert_eq!(needed(&mkv, &opts, &mut store), [Check::Asr]);
        let (summary, log) = scan_of(&mkv, &opts, &mut store).unwrap();
        assert_eq!((summary.checked, summary.failed), (0, 1), "{log}");
        assert_eq!(log, "[1/1] ep01.mkv: FAILED: ASR: transcribe boom\n");
        // The findings of the checks before it stand, and the ASR check is still to make.
        let view = store.file_view(&mkv.to_string_lossy()).unwrap();
        assert_eq!(view.findings.len(), 1);
        assert_eq!(needed(&mkv, &opts, &mut store), [Check::Asr]);
        assert_eq!(fake.completions().len(), 1);
    }

    #[test]
    fn an_asr_only_scan_whose_asr_check_fails_fails_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let (mkv, ffmpeg, _) = make_asr_fixture_mkv(dir.path());
        let mut store = Store::open_at(&dir.path().join("subcheck.db")).unwrap();
        let mut opts = with(Backend::asr_only(), 1, None);
        opts.asr = Some(AsrOptions {
            mode: crate::asr::AsrMode::AsrOnly,
            ..asr_with_llm("mock:asr", Err("transcribe boom".into()), &ffmpeg)
        });
        // The scan was asked for that check: the timing check it also makes is not enough.
        let (summary, log) = scan_of(&mkv, &opts, &mut store).unwrap();
        assert_eq!((summary.checked, summary.failed), (0, 1), "{log}");
        assert_eq!(log, "[1/1] ep01.mkv: FAILED: ASR: transcribe boom\n");
        assert_eq!(needed(&mkv, &opts, &mut store), [Check::Timing, Check::Asr]);
    }

    #[test]
    fn a_forced_scan_whose_asr_check_fails_leaves_that_check_for_the_next_scan() {
        let dir = tempfile::tempdir().unwrap();
        let (mkv, ffmpeg, output) = make_asr_fixture_mkv(dir.path());
        let mut store = Store::open_at(&dir.path().join("subcheck.db")).unwrap();
        let fake = FakeServer::llm(&["m"]);
        let mut opts = through(&fake, "", 1, None);
        opts.asr = Some(asr_with_llm("mock:asr", Ok(output), &ffmpeg));
        scan_of(&mkv, &opts, &mut store).unwrap();
        assert_eq!(needed(&mkv, &opts, &mut store), []);

        // Every check again, and this time the ASR check fails.
        opts.force = true;
        opts.asr = Some(asr_with_llm(
            "mock:asr",
            Err("transcribe boom".into()),
            &ffmpeg,
        ));
        let (summary, log) = scan_of(&mkv, &opts, &mut store).unwrap();
        assert_eq!((summary.checked, summary.failed), (1, 0), "{log}");
        assert_eq!(fake.completions().len(), 2);
        // The earlier ASR check's finding stands, in a file shown as checked, and the next scan
        // makes that check again though the file has not changed: nothing else.
        let view = store.file_view(&mkv.to_string_lossy()).unwrap();
        assert_eq!(view.files[0].error, None);
        assert_eq!(view.findings.len(), 1);
        assert_eq!(view.findings[0].source, "asr");
        opts.force = false;
        assert_eq!(needed(&mkv, &opts, &mut store), [Check::Asr]);
    }

    #[test]
    fn a_failed_asr_check_is_never_left_out_of_a_save_for_a_busy_database() {
        let dir = tempfile::tempdir().unwrap();
        let (mkv, ffmpeg, output) = make_asr_fixture_mkv(dir.path());
        let db = dir.path().join("subcheck.db");
        let mut store = Store::open_at(&db).unwrap();
        let fake = FakeServer::llm(&["m"]);
        let mut opts = through(&fake, "", 1, None);
        opts.asr = Some(asr_with_llm("mock:asr", Ok(output), &ffmpeg));
        scan_of(&mkv, &opts, &mut store).unwrap();

        opts.force = true;
        opts.asr = Some(asr_with_llm(
            "mock:asr",
            Err("transcribe boom".into()),
            &ffmpeg,
        ));
        store
            .set_busy_timeout(std::time::Duration::from_millis(100))
            .unwrap();
        let paths = [mkv.clone()];
        let Planned::Scan(ready) = plan(&paths, &opts, &mut store, &mut io::sink()).unwrap() else {
            panic!("nothing to check");
        };
        // Another connection holds the write lock as the file's save begins, for longer than one
        // write waits and less than two do.
        let report = |event: Event| {
            if matches!(event, Event::Asking { answered, chunks, .. } if answered == chunks) {
                let other = rusqlite::Connection::open(&db).unwrap();
                other.execute_batch("BEGIN IMMEDIATE").unwrap();
                thread::spawn(move || {
                    thread::sleep(Duration::from_millis(150));
                    other.execute_batch("ROLLBACK").unwrap();
                });
            }
        };
        let summary = execute(ready, &opts, &mut store, &mut io::sink(), &report).unwrap();

        // The file is saved with its ASR check left to make, or it fails and nothing is.
        store
            .set_busy_timeout(std::time::Duration::from_secs(5))
            .unwrap();
        opts.force = false;
        let next = needed(&mkv, &opts, &mut store);
        assert!(
            next.contains(&Check::Asr) || summary.failed == 1,
            "{summary:?}: {next:?}"
        );
    }

    #[test]
    fn an_llm_failure_after_an_asr_failure_fails_the_file_and_leaves_every_check_to_make() {
        let dir = tempfile::tempdir().unwrap();
        let (mkv, ffmpeg, _) = make_asr_fixture_mkv(dir.path());
        let mut store = Store::open_at(&dir.path().join("subcheck.db")).unwrap();
        // A refusal, which fails the chunk at its first call: a 5xx would be waited out first.
        let fake = FakeServer::start(|r| match (r.method.as_str(), r.path.as_str()) {
            ("GET", "/v1/models") => models_reply(&["m"]),
            _ => Reply::status(400, "{}"),
        });
        let mut opts = through(&fake, "", 1, None);
        opts.asr = Some(asr_with_llm(
            "mock:asr",
            Err("transcribe boom".into()),
            &ffmpeg,
        ));
        let (summary, log) = scan_of(&mkv, &opts, &mut store).unwrap();
        assert_eq!((summary.checked, summary.failed), (0, 1), "{log}");
        assert!(log.starts_with("[1/1] ep01.mkv: FAILED: LLM: "), "{log}");
        assert!(
            log.contains("    skipped ASR retime: transcribe boom"),
            "{log}"
        );
        assert_eq!(
            needed(&mkv, &opts, &mut store),
            [Check::Llm, Check::Timing, Check::Asr]
        );
    }
}
