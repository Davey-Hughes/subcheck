//! `subcheck apply`: make a run's accepted fixes in the MKV files. Per file: find each fix's
//! events, write the fixed tracks, remux with mkvmerge beside the original, check the remux, and
//! swap it in, keeping the original as `.orig` unless told not to.

pub mod exact;
#[cfg(test)]
mod guard_tests;
pub mod karaoke;
mod line_break;
#[cfg(not(target_family = "wasm"))]
mod lock;
mod mks;
pub mod patch;
pub mod remux;
pub mod retime;
pub mod shift;
pub mod verify;

use std::cell::OnceCell;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::ffi::OsStr;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::SystemTime;

use jiff::Timestamp;
#[cfg(not(target_family = "wasm"))]
use rustix::fs::OFlags;
#[cfg(not(target_family = "wasm"))]
use rustix::io::Errno;

use crate::asr::pair::UNFITTED;
use crate::blocks::{self, Block};
use crate::disk::{self as fs, MetadataExt};
use crate::group;
use crate::list::shell_quote;
use crate::mkv::{self, Layout, Track};
use crate::review::model::changed;
use crate::scan::file_stamp;
use crate::store::{self, Applied, AssLayout, Finding, Run, Store, Swapped};
use crate::subs::{self, Kind};
use crate::text::{timestamp, timestamp_ms};
use exact::Output;
use patch::{Fix, Outcome, RetimeMap, TrackRetimeMap};
use remux::Replacement;
use retime::RetimeEntry;
use shift::{Grid, Lines, Shifts};
use verify::Languages;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Mode {
    /// Remux, check and swap in place.
    Apply { backup: bool, full: bool },
    /// Say what would change, and write nothing.
    DryRun,
    /// Write the fixed tracks to this directory and print the mkvmerge commands.
    TracksOnly(PathBuf),
    /// Check remuxes made elsewhere, found beside their originals.
    Check { full: bool },
}

/// Which mode apply ran in, without its per-run options or paths.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApplyKind {
    Apply,
    DryRun,
    TracksOnly,
    Check,
}

impl Mode {
    /// The kind of apply run, without its options or output path.
    pub fn kind(&self) -> ApplyKind {
        match self {
            Mode::Apply { .. } => ApplyKind::Apply,
            Mode::DryRun => ApplyKind::DryRun,
            Mode::TracksOnly(_) => ApplyKind::TracksOnly,
            Mode::Check { .. } => ApplyKind::Check,
        }
    }
}

/// The CLI command to verify remuxed tracks produced by `TracksOnly`.
pub fn check_hint(run_name: &str, karaoke: bool) -> String {
    let flag = if karaoke { " --karaoke" } else { "" };
    format!("subcheck apply {run_name} --check{flag}")
}

/// What a run of apply came to.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Summary {
    /// Fixes made (in the default mode) or to make (in the others).
    pub fixed: usize,
    pub already: usize,
    pub by_hand: usize,
    pub not_found: usize,
    pub remuxed: usize,
    pub failed: usize,
}

/// How [`run_until`] ended: every file finished, or cancellation stopped it, between files or
/// during one's remux or check (that file is then reported failed, and is as it was).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApplyEnd {
    Done(Summary),
    Cancelled(Summary),
}

/// A step of [`run`], for a caller that shows each file's progress: review's screen. The CLI's
/// hook prints mkvmerge's warnings and lets the rest go.
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    /// The files with fixes, in the order apply does them: once, when the run has fixes, after
    /// mkvmerge is found where the mode needs it.
    Queued(Vec<String>),
    /// A file starts: before its `{path}` line.
    File(String),
    /// A file's next stage.
    Stage(String, Stage),
    /// mkvmerge warned while remuxing the file.
    Warned { path: String, text: String },
    /// A file done: each fix's outcome, by finding; whether it was remuxed; the findings saved as
    /// applied; the size and mtime its checks moved to, when any did ([`Store::mark_applied`]);
    /// its block as `out` got it; and for `TracksOnly`, the `mkvmerge` command emitted.
    Done {
        path: String,
        outcomes: Vec<(u64, Outcome)>,
        remuxed: bool,
        marked: Vec<u64>,
        restamped: Option<(u64, Timestamp)>,
        text: String,
        command: Option<String>,
    },
    /// A file that failed: why, its block, and the findings it was to fix (its accepted fixes and
    /// timing findings, those `Done`'s outcomes would cover).
    Failed {
        path: String,
        error: String,
        text: String,
        findings: Vec<u64>,
    },
}

/// Where apply is with a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    /// Reading its tracks and finding each fix's events.
    Plan,
    /// Writing the fixed tracks and remuxing with mkvmerge.
    Remux,
    /// Checking the remux against the original.
    Check,
    /// Putting the remux in the original's place.
    Swap,
}

impl Stage {
    /// The stage in a word, as review's files view shows it.
    pub fn word(self) -> &'static str {
        match self {
            Stage::Plan => "plan",
            Stage::Remux => "remux",
            Stage::Check => "check",
            Stage::Swap => "swap",
        }
    }
}

/// The line apply ends with: `made`, the fixes made (the default mode), else those to make.
pub fn summary_line(s: &Summary, made: bool) -> String {
    let verb = if made { "applied" } else { "to apply" };
    format!(
        "{verb} {}, already applied {}, by hand {}, not found {}; {} remuxed, {} failed",
        s.fixed, s.already, s.by_hand, s.not_found, s.remuxed, s.failed
    )
}

/// What apply writes, passed on to `inner` as it comes and kept since the last [`Kept::take`]:
/// each file's block, for the hook, while the CLI still prints each line as it is written.
struct Kept<'w, W> {
    inner: &'w mut W,
    kept: Vec<u8>,
}

impl<W> Kept<'_, W> {
    /// What was written since the last take.
    fn take(&mut self) -> String {
        String::from_utf8_lossy(&std::mem::take(&mut self.kept)).into_owned()
    }
}

impl<W: Write> Write for Kept<'_, W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        // Kept as far as `inner` took it, so the two never differ.
        let n = self.inner.write(buf)?;
        self.kept.extend_from_slice(&buf[..n]);
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

/// The remux of `file`, beside it: hidden, and with no video extension, so Plex leaves it alone.
pub fn remux_path(file: &Path) -> PathBuf {
    let mut name = OsStr::new(".").to_owned();
    name.push(file.file_name().unwrap_or_default());
    name.push(".subcheck");
    file.with_file_name(name)
}

/// Where apply links the original for a moment before it remuxes, to see that a backup can be
/// made: hidden, and exactly as long as the backup's own name ([`backup_path`]), so that it asks
/// no more of a long file name than the backup will.
pub fn probe_path(file: &Path) -> PathBuf {
    let mut name = OsStr::new(".").to_owned();
    name.push(file.file_name().unwrap_or_default());
    name.push(".sck");
    file.with_file_name(name)
}

/// Where the original is kept: `<name>.mkv.orig`.
pub fn backup_path(file: &Path) -> PathBuf {
    let mut name = file.as_os_str().to_owned();
    name.push(".orig");
    PathBuf::from(name)
}

/// Make `run`'s accepted fixes, as `mode` says; the default mode marks each one made (or
/// found made) in `store`. `state` is the state directory. `karaoke`: re-space per-letter
/// karaoke rows rather than leave them for a hand fix. Each step is told to `report` as it
/// happens. A file swapped in keeps its checks: they move to the swapped file with its
/// marks ([`Store::mark_applied`]).
#[allow(clippy::too_many_arguments)] // the command's flags, and the screen's hook
pub fn run(
    run: &Run,
    store: &mut Store,
    state: &Path,
    mode: &Mode,
    karaoke: bool,
    mkvmerge: &OsStr,
    out: &mut impl Write,
    report: &dyn Fn(Event),
) -> anyhow::Result<Summary> {
    match run_until(
        run,
        store,
        state,
        mode,
        karaoke,
        mkvmerge,
        out,
        report,
        &AtomicBool::new(false),
    )? {
        ApplyEnd::Done(summary) | ApplyEnd::Cancelled(summary) => Ok(summary),
    }
}

/// Make `run`'s accepted fixes as [`run`] does, stopping when `cancel` becomes `true`: between
/// files, and during a file's remux and its check, which reads both files end to end when it
/// compares frames. A file stopped there is as it was: mkvmerge is killed, its remux removed, and
/// the file reported as failed ([`CANCELLED`]). A swap that has begun is finished.
#[allow(clippy::too_many_arguments)] // the command's flags, the screen's hook, and cancellation
#[allow(clippy::too_many_lines)] // each file's job, its summary, then its event, in order
pub fn run_until(
    run: &Run,
    store: &mut Store,
    state: &Path,
    mode: &Mode,
    karaoke: bool,
    mkvmerge: &OsStr,
    out: &mut impl Write,
    report: &dyn Fn(Event),
    cancel: &AtomicBool,
) -> anyhow::Result<ApplyEnd> {
    let mut summary = Summary::default();
    if cancel.load(Ordering::Acquire) {
        return Ok(ApplyEnd::Cancelled(summary));
    }
    let accepted = patch::fixes(run);
    let timing = shift::fixes(run);
    let retimes = retime::fixes(run);
    let applied_retimes = retime::applied_only(run);
    if accepted.is_empty() && timing.is_empty() && retimes.is_empty() {
        writeln!(out, "No accepted fixes in {}.", run.called())?;
        return Ok(ApplyEnd::Done(summary));
    }
    // The check reads the original's languages as mkvmerge does. One too old for the remux's
    // options is refused here by its version, not at each file by an option it does not know; a
    // check of a remux made elsewhere needs none of them.
    let mut version = None;
    if matches!(mode, Mode::Apply { .. } | Mode::Check { .. }) {
        version = remux::version(mkvmerge).map_err(anyhow::Error::msg)?;
    }
    if matches!(mode, Mode::Apply { .. }) {
        remux::too_old(version, false).map_err(anyhow::Error::msg)?;
    }
    let marking = matches!(mode, Mode::Apply { .. });
    let paths = with_fixes(run, &accepted, &timing, &retimes);
    let names = track_names(&paths);
    report(Event::Queued(
        paths.iter().map(ToString::to_string).collect(),
    ));
    let mut out = Kept {
        inner: out,
        kept: Vec::new(),
    };
    for (path, name) in paths.iter().zip(names) {
        if cancel.load(Ordering::Acquire) {
            return Ok(ApplyEnd::Cancelled(summary));
        }
        let mine: Vec<Fix> = accepted
            .iter()
            .filter(|f| f.finding.file == *path)
            .cloned()
            .collect();
        let shifts: Vec<&Finding> = timing.iter().filter(|f| f.file == *path).copied().collect();
        let my_retimes: Vec<RetimeEntry> = retimes
            .iter()
            .filter(|r| r.finding.file == *path)
            .copied()
            .collect();
        let my_applied_retimes: Vec<RetimeEntry> = applied_retimes
            .iter()
            .filter(|r| r.finding.file == *path)
            .copied()
            .collect();
        report(Event::File((*path).to_string()));
        writeln!(out, "{path}")?;
        let job = Job {
            path: Path::new(path),
            name,
            fixes: &mine,
            timing: &shifts,
            retimes: &my_retimes,
            applied_retimes: &my_applied_retimes,
            mode,
            karaoke,
            state,
            mkvmerge,
            version,
            report,
            cancel,
        };
        let findings: Vec<u64> = mine
            .iter()
            .map(|f| f.finding.id)
            .chain(shifts.iter().map(|f| f.id))
            .chain(my_retimes.iter().map(|r| r.finding.id))
            .collect();
        let (mut cancelled, mut unsaid) = (false, None);
        let event = match job.run(&mut out) {
            Ok(done) => {
                for (_, o) in &done.outcomes {
                    match o {
                        Outcome::Patched
                        | Outcome::Respaced { .. }
                        | Outcome::Shifted { .. }
                        | Outcome::Retimed { .. } => {
                            summary.fixed += 1;
                        }
                        Outcome::AlreadyApplied => summary.already += 1,
                        Outcome::ByHand(_) => summary.by_hand += 1,
                        Outcome::NotFound => summary.not_found += 1,
                    }
                }
                summary.remuxed += usize::from(done.remuxed);
                let (mut marked, mut restamped) = (Vec::new(), None);
                if marking {
                    let at = jiff::Timestamp::now();
                    let applied: Vec<Applied> = done
                        .outcomes
                        .iter()
                        .filter(|(_, o)| {
                            matches!(
                                o,
                                Outcome::AlreadyApplied
                                    | Outcome::Patched
                                    | Outcome::Respaced { .. }
                                    | Outcome::Shifted { .. }
                                    | Outcome::Retimed { .. }
                            )
                        })
                        .map(|&(finding, _)| Applied { finding, at })
                        .collect();
                    let swapped = done.stamps.map(|(from, to)| Swapped {
                        path: (*path).to_string(),
                        from,
                        to,
                    });
                    // The file is swapped in already. If the database stays busy past the timeout,
                    // apply stops here and this file's marks are not saved, nor its checks moved;
                    // the next `apply` finds the fixes already in the file and marks them then,
                    // and the next scan checks the file again.
                    let moved = store.mark_applied(&applied, swapped.as_ref())?;
                    marked = applied.iter().map(|a| a.finding).collect();
                    restamped = swapped.filter(|_| moved).map(|s| s.to);
                }
                // Output that fails once a file is swapped (Rust ignores SIGPIPE, so a pager
                // that quit or `| head` is an error on the next write) is no failure of the
                // file: it is told only here, after the marks, and after the hook has the file.
                unsaid = done
                    .unsaid
                    .or_else(|| writeln!(out).err().map(|e| e.to_string()))
                    .map(|e| (done.remuxed, e));
                Event::Done {
                    path: (*path).to_string(),
                    outcomes: done.outcomes,
                    remuxed: done.remuxed,
                    marked,
                    restamped,
                    text: out.take(),
                    command: done.command,
                }
            }
            Err(e) => {
                writeln!(out, "  failed: {e}")?;
                summary.failed += 1;
                writeln!(out)?;
                cancelled = e == CANCELLED;
                Event::Failed {
                    path: (*path).to_string(),
                    error: e,
                    text: out.take(),
                    findings,
                }
            }
        };
        report(event);
        // Not left to the next file's turn: the last file has none.
        if cancelled {
            return Ok(ApplyEnd::Cancelled(summary));
        }
        // With nowhere to write, the run stops before the next file rather than change files
        // unseen.
        if let Some((remuxed, e)) = unsaid {
            let done = if remuxed {
                "is swapped in and marked"
            } else {
                "is done"
            };
            anyhow::bail!("writing the output: {e} ({path} {done}; stopped before the next file)");
        }
    }
    let s = summary;
    writeln!(out, "{}", summary_line(&s, marking))?;
    // The check plans the fixes again, and must plan them as these tracks were.
    if matches!(mode, Mode::TracksOnly(_)) && s.fixed > 0 {
        writeln!(
            out,
            "Once they are remuxed, check them with: {}",
            check_hint(&run.name, karaoke)
        )?;
    }
    Ok(ApplyEnd::Done(summary))
}

/// The files with fixes, in the order the scan checked them.
fn with_fixes<'r>(
    run: &store::Run,
    accepted: &[Fix<'r>],
    timing: &[&'r Finding],
    retimes: &[RetimeEntry<'r>],
) -> Vec<&'r str> {
    let mut files: Vec<&str> = accepted
        .iter()
        .map(|f| f.finding.file.as_str())
        .chain(timing.iter().map(|f| f.file.as_str()))
        .chain(retimes.iter().map(|r| r.finding.file.as_str()))
        .collect();
    files.sort_by_cached_key(|p| {
        run.files
            .iter()
            .position(|r| r.path == *p)
            .unwrap_or(usize::MAX)
    });
    let mut paths: Vec<&str> = Vec::new();
    for p in files {
        if !paths.contains(&p) {
            paths.push(p);
        }
    }
    paths
}

/// What each file's fixed tracks are named for: its stem, unless another file in the run has the
/// same one (their tracks would overwrite each other's); then its stem and a number that no other
/// file's name is.
fn track_names(paths: &[&str]) -> Vec<String> {
    let stems: Vec<String> = paths
        .iter()
        .map(|p| {
            Path::new(p)
                .file_stem()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    let mut used = std::collections::HashSet::new();
    let mut out = Vec::new();
    for stem in &stems {
        let shared = stems.iter().filter(|s| *s == stem).count() > 1;
        let mut name = stem.clone();
        if shared || used.contains(&name) {
            // At most 2n names are taken (the names given and the stems), so one of the first
            // 2n + 1 numbers is free.
            name = (1..=2 * stems.len() + 1)
                .map(|n| format!("{stem}.{n}"))
                .find(|n| !used.contains(n) && !stems.contains(n))
                .expect("one of 2n + 1 names is free");
        }
        used.insert(name.clone());
        out.push(name);
    }
    out
}

/// For a test's job that nothing cancels.
#[cfg(test)]
static NEVER_CANCELLED: AtomicBool = AtomicBool::new(false);

/// One file's fixes.
struct Job<'a> {
    path: &'a Path,
    /// What its fixed tracks are named for: `<name>.track<ID>.<ext>`.
    name: String,
    fixes: &'a [Fix<'a>],
    /// Its accepted timing findings.
    timing: &'a [&'a Finding],
    /// Its accepted ASR retime findings.
    retimes: &'a [RetimeEntry<'a>],
    /// Already-applied ASR retimes that are no longer accepted, for `Timing::Retimed` lookup.
    applied_retimes: &'a [RetimeEntry<'a>],
    mode: &'a Mode,
    karaoke: bool,
    state: &'a Path,
    mkvmerge: &'a OsStr,
    /// Its version, where the mode runs it and it says one ([`remux::version`]).
    version: Option<remux::Version>,
    /// Where each stage and mkvmerge's warning are told ([`run`]'s `report`).
    report: &'a dyn Fn(Event),
    /// Set to stop the run ([`run_until`]'s `cancel`).
    cancel: &'a AtomicBool,
}

/// A file done: each fix's outcome, whether it was remuxed, for a file swapped in its size and
/// mtime before and after when both could be read, for `TracksOnly` the emitted `mkvmerge`
/// command, and for a file swapped in, why saying so failed, when it did.
struct Done {
    outcomes: Vec<(u64, Outcome)>,
    remuxed: bool,
    stamps: Option<((u64, Timestamp), (u64, Timestamp))>,
    command: Option<String>,
    unsaid: Option<String>,
}

/// What [`Job::act`] did for the file.
struct Acted {
    remuxed: bool,
    command: Option<String>,
    /// Why the swap's line could not be written (the output is a pipe whose reader has gone,
    /// say). The file is swapped all the same, so this is not its failure.
    unsaid: Option<String>,
}

/// How far after its time a video frame may be stored: one shown before a keyframe can come after
/// it, in the next Cluster.
const REORDER_NS: i128 = 1_000_000_000;

/// Frames less than this apart are read in one walk of the video's Clusters.
const SPAN_GAP_NS: i128 = 10_000_000_000;

/// The stored times of `frames`, each exactly between two stored times on `grid`, read from the
/// first video track's Clusters around them: by frame, in frame order. A frame found at neither
/// time is left out, and its moves stay unsure. Clusters that do not read are an error, as in the
/// check's audio spans.
fn stored(
    r: &crate::ebml::Reader,
    layout: &Layout,
    grid: &Grid,
    frames: &BTreeSet<i128>,
) -> Result<Vec<(i128, i128)>, String> {
    let mut found = Vec::new();
    let Some(video) = layout
        .tracks
        .iter()
        .find(|t| t.kind == mkv::TRACK_TYPE_VIDEO)
    else {
        return Ok(found);
    };
    // Each span, its frames with their two times, is walked once.
    let mut spans: Vec<Vec<(i128, [i128; 2])>> = Vec::new();
    for &n in frames {
        let times = grid.either(n);
        match spans.last_mut() {
            Some(span)
                if span
                    .last()
                    .is_some_and(|(_, t)| times[0] - t[1] < SPAN_GAP_NS) =>
            {
                span.push((n, times));
            }
            _ => spans.push(vec![(n, times)]),
        }
    }
    for span in spans {
        let (from, to) = (span[0].1[0], span[span.len() - 1].1[1]);
        let read = blocks::frames_between(r, layout, from, to + REORDER_NS, &[video.number])
            .map_err(|e| {
                let at = timestamp_ms(i64::try_from(from / 1_000_000).unwrap_or(i64::MAX));
                format!("the video's frames from {at}: {e}")
            })?;
        let times: HashSet<i128> = read
            .get(&video.number)
            .into_iter()
            .flatten()
            .filter_map(|f| f.time_ns)
            .collect();
        for (n, [earlier, later]) in span {
            match (times.contains(&earlier), times.contains(&later)) {
                (true, false) => found.push((n, earlier)),
                (false, true) => found.push((n, later)),
                _ => {}
            }
        }
    }
    Ok(found)
}

/// Preview a wording finding from the current file, with timing decisions from its file view.
pub fn preview_layout(run: &Run, finding: &Finding) -> Result<AssLayout, String> {
    let path = Path::new(&finding.file);
    let before = SourceStamp::read(path).map_err(|e| e.to_string())?;
    let mut ids: BTreeSet<_> = finding.occurrences.iter().map(|o| o.track).collect();
    let accepted_retimes: Vec<_> = retime::fixes(run)
        .into_iter()
        .filter(|entry| entry.finding.file == finding.file)
        .collect();
    let counts = retime_track_counts(accepted_retimes.iter());
    let retimes: Vec<_> = accepted_retimes
        .into_iter()
        .chain(retime::applied_only(run))
        .filter(|entry| {
            entry.finding.file == finding.file && entry.track_ids().any(|tid| ids.contains(&tid))
        })
        .collect();
    for entry in &retimes {
        ids.extend(entry.track_ids());
    }
    let timing: Vec<_> = shift::fixes(run)
        .into_iter()
        .filter(|f| f.file == finding.file && ids.contains(&timing_fix(f).track))
        .collect();
    let timing_tracks: BTreeSet<usize> = timing.iter().map(|f| timing_fix(f).track).collect();
    let fix = Fix {
        finding,
        text: patch::wording(finding, run.decisions.get(&finding.id)),
        layout: None,
    };
    let mut file_fixes: Vec<Fix> = patch::fixes(run)
        .into_iter()
        .filter(|f| f.finding.file == finding.file)
        .collect();
    if !file_fixes.iter().any(|f| f.finding.id == finding.id) {
        file_fixes.push(fix.clone());
    }
    let (source, headers) = Source::open(path, Some(before), &ids, &guarded_tracks(&timing))?;
    let chosen = chosen(&source.layout, &source.refused, headers, &ids)?;
    let mut views = source.views(&chosen);
    let mut known = Vec::new();
    let active_timing: Vec<_> = timing
        .into_iter()
        .filter(|f| !counts.contains_key(&timing_fix(f).track))
        .collect();
    prepare_timing(&active_timing, &file_fixes, &mut views, &source, &mut known)?;
    let mut retime_maps = BTreeMap::new();
    for entry in &retimes {
        let accepted = run.state_of(entry.finding.id) == store::State::Accepted;
        if entry.track_ids().any(|tid| {
            timing_tracks.contains(&tid)
                || retime_maps.contains_key(&tid)
                || (accepted && counts.get(&tid).copied().unwrap_or(0) > 1)
        }) {
            continue;
        }
        let p = retime::plan(entry, &views, &file_fixes, false);
        match p.outcome {
            Outcome::AlreadyApplied => retime_maps.extend(p.applied_maps),
            Outcome::Retimed { .. } if accepted => {
                let _ = select_retime_outputs(&mut views, &p, source.writable);
            }
            _ => {}
        }
    }
    for view in &mut views {
        if !timing_tracks.contains(&view.id)
            && let Some(map) = retime_maps.get(&view.id)
        {
            view.timing = patch::Timing::Retimed(RetimeMap {
                pairs: &map.pairs,
                moved_blocks: &map.moved_blocks,
            });
        }
    }
    let offered = patch::offer_layout(&views, finding, &fix.text);
    source.check_stamp(path, Some(before))?;
    offered
}

const SOURCE_CHANGED: &str = "the source changed; make a fresh line-break preview";
/// Why a file failed that was being remuxed or checked when the run was cancelled.
pub const CANCELLED: &str = "cancelled: the file is as it was";
const TIMING_AFTER_TEXT: &str = "recheck timing after text fixes";

/// Only compared within an operation. The recorded scan stamp and the approval's event match
/// serve different purposes: a remux completed before this operation can still match.
#[derive(Clone, Copy, PartialEq, Eq)]
struct SourceStamp {
    inode: (u64, u64),
    size: u64,
    modified: SystemTime,
    changed: (i64, i64),
    links: u64,
}

impl SourceStamp {
    fn read(path: &Path) -> io::Result<Self> {
        Self::from_metadata(&fs::metadata(path)?)
    }

    fn from_metadata(meta: &fs::Metadata) -> io::Result<Self> {
        Ok(Self {
            inode: (meta.dev(), meta.ino()),
            size: meta.len(),
            modified: meta.modified()?,
            changed: (meta.ctime(), meta.ctime_nsec()),
            links: meta.nlink(),
        })
    }

    fn scan_stamp(self) -> Option<(u64, Timestamp)> {
        Some((self.size, Timestamp::try_from(self.modified).ok()?))
    }

    /// Our own link or unlink changes ctime. Require the same inode, size and mtime, and exactly
    /// our link-count change. Resume full comparisons from the new ctime.
    fn after_link_change(self, path: &Path, delta: i64) -> Result<Self, String> {
        let after = Self::read(path).map_err(|_| SOURCE_CHANGED)?;
        let expected = Self {
            changed: if delta == 0 {
                self.changed
            } else {
                after.changed
            },
            links: after.links,
            ..self
        };
        if expected != after || self.links.checked_add_signed(delta) != Some(after.links) {
            return Err(SOURCE_CHANGED.into());
        }
        Ok(after)
    }

    fn linked(self, file: &Path, link: &Path, is_symlink: bool) -> Result<Self, String> {
        // A hard link to a symlink leaves the target's metadata alone.
        let after = self.after_link_change(link, i64::from(!is_symlink))?;
        check_layout_source(file, Some(after))?;
        Ok(after)
    }
}

fn check_layout_source(path: &Path, before: Option<SourceStamp>) -> Result<(), String> {
    if let Some(before) = before
        && SourceStamp::read(path).ok() != Some(before)
    {
        return Err(SOURCE_CHANGED.into());
    }
    Ok(())
}

fn check_layout_reader(r: &crate::ebml::Reader, before: Option<SourceStamp>) -> Result<(), String> {
    if let Some(before) = before
        && r.metadata()
            .and_then(|meta| SourceStamp::from_metadata(&meta))
            .ok()
            != Some(before)
    {
        return Err(SOURCE_CHANGED.into());
    }
    Ok(())
}

/// Subtitle reads for planning and checking a remux, including tracks with no fixes.
struct Source<'a> {
    r: crate::ebml::Reader,
    layout: Layout,
    read: BTreeMap<usize, Vec<Block>>,
    preserve: BTreeSet<usize>,
    writable: Result<(), exact::Unwritable>,
    refused: BTreeSet<usize>,
    guarded: BTreeSet<usize>,
    exact_proofs: BTreeMap<usize, OnceCell<Result<(), exact::Unwritable>>>,
    scopes: OutputScopes<'a>,
}

impl Source<'_> {
    fn check_stamp(&self, path: &Path, stamp: Option<SourceStamp>) -> Result<(), String> {
        check_layout_reader(&self.r, stamp)?;
        check_layout_source(path, stamp)
    }

    /// That `path` still names the file the fixes were planned from, asked once this apply has the
    /// lock: another that had it until then may have swapped that file out, and this one's tracks,
    /// made from the old file, would undo its fixes.
    fn check_unswapped(&self, path: &Path) -> Result<(), String> {
        let read = self.r.metadata().map_err(|e| e.to_string())?;
        let named = fs::metadata(path).map_err(|e| e.to_string())?;
        if (read.dev(), read.ino()) != (named.dev(), named.ino()) {
            return Err("the file was replaced since it was read: run apply again".into());
        }
        Ok(())
    }

    fn open(
        path: &Path,
        stamp: Option<SourceStamp>,
        ids: &BTreeSet<usize>,
        guarded: &BTreeSet<usize>,
    ) -> Result<(Self, BTreeMap<usize, Vec<u8>>), String> {
        let opened = mkv::open(path);
        check_layout_source(path, stamp)?;
        let (r, layout) = opened.map_err(|e| e.to_string())?;
        check_layout_reader(&r, stamp)?;
        if let Some(t) = layout.truncated {
            return Err(format!("{t}: replace this copy first"));
        }
        let wanted: Vec<_> = layout
            .tracks
            .iter()
            .filter(|t| exact::rewritten(t))
            .collect();
        let walk_all = verify::must_walk(&layout, &wanted);
        let targets: Vec<_> = wanted
            .iter()
            .copied()
            .filter(|t| ids.contains(&t.id) && t.is_text_subtitle())
            .collect();
        let guarded_targets: Vec<_> = targets
            .iter()
            .copied()
            .filter(|t| guarded.contains(&t.id))
            .collect();
        let guarded_numbers: Vec<_> = guarded_targets.iter().map(|t| t.number).collect();
        let guarded_packets: BTreeMap<_, _> = if guarded_numbers.is_empty() {
            BTreeMap::new()
        } else {
            blocks::read_complete_subtitles_independently(&r, &layout, &guarded_numbers)
                .unwrap_or_default()
                .into_iter()
                .map(|b| (b.track, b))
                .collect()
        };
        let guarded_headers: BTreeMap<_, _> = guarded_targets
            .iter()
            .filter(|t| guarded_packets.contains_key(&t.number))
            .filter_map(|t| Some((t.id, blocks::decode_codec_private(t, true).ok()?)))
            .collect();
        let refused: BTreeSet<_> = guarded_targets
            .iter()
            .filter(|t| !guarded_headers.contains_key(&t.id))
            .map(|t| t.id)
            .collect();
        let exact_proofs = wanted
            .iter()
            .filter(|t| Kind::of(t) == Some(Kind::Ass) && !refused.contains(&t.id))
            .map(|t| {
                let guarded = guarded_packets.get(&t.number);
                (t.id, exact::source_proof(t, guarded))
            })
            .collect();
        let mut complete: BTreeMap<_, _> = guarded_packets
            .into_iter()
            .map(|(number, b)| (number, b.blocks))
            .collect();
        // When every target was refused, there can be no remux to which sibling reads matter.
        let only_refusals = !refused.is_empty() && refused.len() == targets.len();
        let remaining = wanted.iter().filter(|t| {
            !only_refusals && !refused.contains(&t.id) && !complete.contains_key(&t.number)
        });
        let numbers: Vec<_> = remaining.map(|t| t.number).collect();
        // Selection can use the ordinary index. Exact output additionally proves the complete
        // source and checks it against this read.
        let blocks = blocks::read_tracks(&r, &layout, &numbers, walk_all);
        check_layout_reader(&r, stamp)?;
        check_layout_source(path, stamp)?;
        let blocks = blocks.map_err(|e| e.to_string())?;
        complete.extend(blocks.into_iter().map(|b| (b.track, b.blocks)));
        let mut preserve = BTreeSet::new();
        let read: BTreeMap<_, _> = wanted
            .iter()
            .filter_map(|track| {
                let mut blocks = complete.remove(&track.number)?;
                if exact::preserve_lavf_ass_zeroes(
                    layout.writing_app.as_deref(),
                    track,
                    &mut blocks,
                ) {
                    preserve.insert(track.id);
                }
                Some((track.id, blocks))
            })
            .collect();
        let writable = exact::remuxable(
            wanted
                .iter()
                .filter_map(|t| Some((*t, read.get(&t.id)?.as_slice()))),
        );
        Ok((
            Self {
                r,
                layout,
                read,
                preserve,
                writable,
                refused,
                guarded: guarded.clone(),
                exact_proofs,
                scopes: BTreeMap::new(),
            },
            guarded_headers,
        ))
    }

    fn views<'a>(&'a self, chosen: &'a [(&Track, Vec<u8>)]) -> Vec<patch::Track<'a>> {
        chosen
            .iter()
            .map(|(track, header)| self.view(track, header))
            .collect()
    }

    fn view<'a>(&'a self, track: &'a Track, header: &'a [u8]) -> patch::Track<'a> {
        let original: &[Block] = self.read.get(&track.id).map_or(&[], Vec::as_slice);
        let exact_source = self
            .exact_proofs
            .get(&track.id)
            .map(|proof| exact::AssSource {
                reader: &self.r,
                layout: &self.layout,
                track,
                original,
                proof,
            });
        let mut view = track_view(
            track,
            header,
            original,
            self.layout.timestamp_scale,
            self.writable,
            self.guarded.contains(&track.id),
            exact_source,
        );
        if self.refused.contains(&track.id) {
            view.timing = patch::Timing::Recheck;
        }
        view
    }

    /// An unrelated replacement still needs these reads to check the untouched tracks.
    fn read_refused(&self) -> Result<BTreeMap<usize, Vec<Block>>, String> {
        if self.refused.is_empty() {
            return Ok(BTreeMap::new());
        }
        let wanted: Vec<_> = self
            .layout
            .tracks
            .iter()
            .filter(|t| exact::rewritten(t))
            .collect();
        let refused: Vec<_> = wanted
            .iter()
            .copied()
            .filter(|t| self.refused.contains(&t.id) && !self.read.contains_key(&t.id))
            .collect();
        if refused
            .iter()
            .any(|t| exact::lavf_ass_zeroes(self.layout.writing_app.as_deref(), t))
        {
            return Err("cannot prove the original zero-length ASS events; recheck timing".into());
        }
        let walk = verify::must_walk(&self.layout, &wanted);
        let numbers: Vec<_> = refused.iter().map(|t| t.number).collect();
        let fallback = blocks::read_tracks(&self.r, &self.layout, &numbers, walk)
            .map_err(|e| e.to_string())?;
        exact::remuxable(
            refused
                .iter()
                .zip(&fallback)
                .map(|(t, b)| (*t, b.blocks.as_slice())),
        )
        .map_err(|e| e.to_string())?;
        Ok(refused
            .iter()
            .zip(fallback)
            .map(|(t, b)| (t.id, b.blocks))
            .collect())
    }
}

fn chosen<'a>(
    layout: &'a Layout,
    refused: &BTreeSet<usize>,
    mut guarded_headers: BTreeMap<usize, Vec<u8>>,
    ids: &BTreeSet<usize>,
) -> Result<Vec<(&'a Track, Vec<u8>)>, String> {
    layout
        .tracks
        .iter()
        .filter(|t| ids.contains(&t.id) && t.is_text_subtitle())
        .map(|t| {
            if let Some(header) = guarded_headers.remove(&t.id) {
                Ok((t, header))
            } else if refused.contains(&t.id) {
                Ok((t, Vec::new()))
            } else {
                let header = blocks::decode_codec_private(t, false).map_err(|e| e.to_string())?;
                Ok((t, header))
            }
        })
        .collect()
}

struct OutputScope<'a> {
    fix: &'a store::TimingFix,
    original: &'a store::TimingScope,
    edited: Option<store::TimingScope>,
}

/// Guarded tracks, with a destination proof for each successful timing outcome.
type OutputScopes<'a> = BTreeMap<usize, Option<OutputScope<'a>>>;

fn guarded_tracks(timing: &[&Finding]) -> BTreeSet<usize> {
    timing
        .iter()
        .map(|f| timing_fix(f))
        .filter(|fix| fix.scope.is_some())
        .map(|fix| fix.track)
        .collect()
}

/// A replacement track in its selected output format.
struct Fixed<'a> {
    track: &'a Track,
    header: &'a [u8],
    kind: Kind,
    patched: Vec<Block>,
    output: Output,
    preservation_only: bool,
}

/// The track at its original times, before deciding which edits it can take.
fn track_view<'a>(
    track: &'a Track,
    header: &'a [u8],
    blocks: &'a [Block],
    scale: u64,
    file: Result<(), exact::Unwritable>,
    guarded: bool,
    exact_source: Option<exact::AssSource<'a>>,
) -> patch::Track<'a> {
    let mut view = patch::Track {
        id: track.id,
        kind: Kind::of(track).expect("a text subtitle track"),
        blocks,
        header,
        scale,
        default_duration: track.default_duration,
        encodings: &track.encodings,
        exact_source,
        timing: patch::Timing::AsScanned,
        writable: Ok(Output::Text(exact::Early::NONE)),
    };
    if guarded && !shift::scope_times_valid(blocks, scale, view.default_duration) {
        // Even text planning reads event times on every view.
        view.blocks = &[];
        view.timing = patch::Timing::Recheck;
        return view;
    }
    view.writable = exact::candidate(&view, &BTreeMap::new(), file);
    view
}

/// Fixed-track files written for mkvmerge to read ([`Job::write_tracks`]).
struct Written {
    files: Vec<Replacement>,
    /// Every file written, track and tags, with the guard that has a signal remove it.
    removing: Vec<(PathBuf, group::Removing)>,
}

/// Remove each file, then forget it, with no signal between.
fn remove_written(removing: Vec<(PathBuf, group::Removing)>) {
    for (path, guard) in removing {
        let _ = guard.forget_after(|| fs::remove_file(&path));
    }
}

impl Job<'_> {
    /// Whether the run was cancelled: asked up to the swap, never once it has begun.
    fn cancelled(&self) -> Result<(), String> {
        if self.cancel.load(Ordering::Acquire) {
            return Err(CANCELLED.into());
        }
        Ok(())
    }

    /// Tell the hook the file's next stage.
    fn stage(&self, stage: Stage) {
        (self.report)(Event::Stage(
            self.path.to_string_lossy().into_owned(),
            stage,
        ));
    }

    /// Plan, report, then act as the mode says.
    fn run(&self, out: &mut impl Write) -> Result<Done, String> {
        let has_layout = self.fixes.iter().any(|fix| fix.layout.is_some());
        let guarded = guarded_tracks(self.timing);
        self.run_with_guards(out, has_layout, &guarded)
            .map_err(|e| {
                if !has_layout && !guarded.is_empty() {
                    e.replace(SOURCE_CHANGED, "file changed during apply; recheck timing")
                } else {
                    e
                }
            })
    }

    #[allow(clippy::too_many_lines)] // plan, report, then act, in the order it happens
    fn run_with_guards(
        &self,
        out: &mut impl Write,
        has_layout: bool,
        guarded: &BTreeSet<usize>,
    ) -> Result<Done, String> {
        self.stage(Stage::Plan);
        // The file as apply reads it: a swap moves the checks made of it to the swapped file.
        let (before, candidate_stamp) = if has_layout || !guarded.is_empty() {
            let stamp = SourceStamp::read(self.path).map_err(|e| e.to_string())?;
            (stamp.scan_stamp(), Some(stamp))
        } else {
            (file_stamp(self.path).ok(), None)
        };
        let ids: BTreeSet<usize> = self
            .fixes
            .iter()
            .flat_map(|f| f.finding.occurrences.iter().map(|o| o.track))
            .chain(self.timing.iter().map(|f| timing_fix(f).track))
            .chain(self.retimes.iter().flat_map(RetimeEntry::track_ids))
            .chain(self.applied_retimes.iter().flat_map(RetimeEntry::track_ids))
            .collect();
        let (mut source, headers) = Source::open(self.path, candidate_stamp, &ids, guarded)?;
        let chosen = chosen(&source.layout, &source.refused, headers, &ids)?;
        let mut known = Vec::new();
        let mut retime_maps = BTreeMap::new();
        let mut views = source.views(&chosen);
        let (plan, grid) = self.plan(&mut views, &source, &mut known, &mut retime_maps)?;
        self.report(&plan, &views, grid.as_ref(), out)
            .map_err(|e| e.to_string())?;
        let mut fixed: Vec<Fixed> = chosen
            .iter()
            .zip(&views)
            .filter_map(|((t, header), view)| {
                let edits = plan.edits.get(&t.id)?;
                Some(Fixed {
                    track: t,
                    header,
                    kind: view.kind,
                    patched: patch::edited(view.kind, view.blocks, edits),
                    output: view
                        .writable
                        .expect("a track is edited only where it can be written"),
                    preservation_only: false,
                })
            })
            .collect();
        let preserve_headers: Vec<_>;
        if !fixed.is_empty() {
            // Fallback blocks are for verification, never replacement.
            source.read.extend(source.read_refused()?);
            // The ordinary verifier can compare an unchanged event whose end is unknown.
            if chosen
                .iter()
                .map(|(t, _)| *t)
                .filter(|t| guarded.contains(&t.id))
                .any(|t| {
                    !shift::scope_arithmetic_valid(
                        &source.read[&t.id],
                        source.layout.timestamp_scale,
                        t.default_duration,
                    )
                })
            {
                return Err(shift::RECHECK.into());
            }
            // An unedited track must keep its original times, even if a rejected timing fix
            // would have made it unwritable.
            preserve_headers = source
                .layout
                .tracks
                .iter()
                .filter(|t| source.preserve.contains(&t.id) && !plan.edits.contains_key(&t.id))
                .map(|t| {
                    blocks::decode_codec_private(t, guarded.contains(&t.id))
                        .map(|header| (t, header))
                        .map_err(|e| e.to_string())
                })
                .collect::<Result<_, _>>()?;
            for (t, header) in &preserve_headers {
                let view = source.view(t, header);
                let output = view
                    .writable
                    .and_then(|output| exact::prove_output(&view, output))
                    .map_err(|e| e.to_string())?;
                fixed.push(Fixed {
                    track: t,
                    header,
                    kind: view.kind,
                    patched: view.blocks.to_vec(),
                    output,
                    preservation_only: true,
                });
            }
            fixed.sort_by_key(|f| f.track.id);
        }
        note_tags(&source.r, &source.layout, &fixed, out)?;
        for f in fixed
            .iter()
            .filter(|f| source.preserve.contains(&f.track.id))
        {
            say(
                out,
                &format!("track {}: preserving zero-length ASS events", f.track.id),
            )?;
        }
        source.scopes = self.output_scopes(&plan, &fixed, &source)?;
        check_exact_guarded_sizes(&fixed, &source)?;
        note_outputs(&fixed, out)?;
        // Guard successful marks and every guarded replacement, including preservation-only.
        let stamp = if !source.scopes.is_empty()
            || self
                .fixes
                .iter()
                .zip(&plan.outcomes)
                .any(|(fix, (_, outcome))| {
                    fix.layout.is_some()
                        && matches!(outcome, Outcome::Patched | Outcome::AlreadyApplied)
                }) {
            candidate_stamp
        } else {
            None
        };
        source.check_stamp(self.path, stamp)?;
        let acted = if fixed.is_empty() {
            Acted {
                remuxed: false,
                command: None,
                unsaid: None,
            }
        } else {
            self.act(&source, &fixed, stamp, out)?
        };
        // Only a swap (the default mode's remux) changes the file.
        let stamps = if acted.remuxed {
            before.zip(file_stamp(self.path).ok())
        } else {
            None
        };
        Ok(Done {
            outcomes: plan.outcomes,
            remuxed: acted.remuxed,
            stamps,
            command: acted.command,
            unsaid: acted.unsaid,
        })
    }

    fn output_scopes(
        &self,
        plan: &patch::Plan,
        fixed: &[Fixed],
        source: &Source,
    ) -> Result<OutputScopes<'_>, String> {
        let mut output = BTreeMap::new();
        let timing_end = self.fixes.len() + self.timing.len();
        for (f, (_, outcome)) in self
            .timing
            .iter()
            .zip(&plan.outcomes[self.fixes.len()..timing_end])
        {
            let fix = timing_fix(f);
            let Some(scope) = &fix.scope else { continue };
            if !matches!(outcome, Outcome::Shifted { .. } | Outcome::AlreadyApplied) {
                if !source.refused.contains(&fix.track)
                    && fixed.iter().any(|t| t.track.id == fix.track)
                {
                    output.entry(fix.track).or_insert(None);
                }
                continue;
            }
            let edited_retry = if matches!(outcome, Outcome::AlreadyApplied) {
                fixed
                    .iter()
                    .find(|t| t.track.id == fix.track && !t.preservation_only)
            } else {
                None
            };
            let edited = if let Some(replacement) = edited_retry {
                Some(
                    shift::current_scope(
                        &replacement.patched,
                        replacement.kind,
                        source.layout.timestamp_scale,
                        replacement.track.default_duration,
                    )
                    .ok_or(shift::RECHECK)?,
                )
            } else if plan.layout_retry_tracks.contains(&fix.track) {
                let (track, blocks) = source
                    .layout
                    .tracks
                    .iter()
                    .find(|t| t.id == fix.track)
                    .and_then(|t| Some((t, source.read.get(&t.id)?)))
                    .ok_or(shift::RECHECK)?;
                Some(
                    shift::current_scope(
                        blocks,
                        Kind::Ass,
                        source.layout.timestamp_scale,
                        track.default_duration,
                    )
                    .ok_or(shift::RECHECK)?,
                )
            } else {
                None
            };
            output.insert(
                fix.track,
                Some(OutputScope {
                    fix,
                    original: scope,
                    edited,
                }),
            );
        }
        Ok(output)
    }

    #[allow(clippy::too_many_lines)] // conflict guards, timing, retime, and wording plan in order
    fn plan<'v>(
        &'v self,
        views: &mut [patch::Track<'v>],
        source: &Source,
        known: &'v mut Vec<(i128, i128)>,
        retime_maps: &'v mut BTreeMap<usize, TrackRetimeMap>,
    ) -> Result<(patch::Plan, Option<Grid<'v>>), String> {
        let timing_tracks: BTreeSet<usize> =
            self.timing.iter().map(|f| timing_fix(f).track).collect();
        let retime_track_counts = retime_track_counts(self.retimes.iter());

        let active_timing: Vec<&'v Finding> = self
            .timing
            .iter()
            .copied()
            .filter(|f| !retime_track_counts.contains_key(&timing_fix(f).track))
            .collect();
        let (active_shifted, grid) =
            prepare_timing(&active_timing, self.fixes, views, source, known)?;
        let mut active_iter = active_shifted.into_iter();
        let shifted: Vec<shift::Plan> = self
            .timing
            .iter()
            .map(|f| {
                let tid = timing_fix(f).track;
                if retime_track_counts.contains_key(&tid) {
                    shift::Plan {
                        outcome: Outcome::ByHand(format!(
                            "both frame-shift timing and ASR retime accepted on track {tid}"
                        )),
                        times: Vec::new(),
                        lines: Lines::Unsure,
                        unsure: Vec::new(),
                    }
                } else {
                    active_iter
                        .next()
                        .expect("each non-conflicting timing finding has a plan")
                }
            })
            .collect();

        let planned_retimes = self.plan_retimes(
            views,
            source,
            &timing_tracks,
            &retime_track_counts,
            retime_maps,
        );
        let retime_maps: &'v BTreeMap<usize, TrackRetimeMap> = retime_maps;
        for view in views.iter_mut() {
            if let Some(map) = retime_maps.get(&view.id) {
                view.timing = patch::Timing::Retimed(RetimeMap {
                    pairs: &map.pairs,
                    moved_blocks: &map.moved_blocks,
                });
            }
        }

        let timing_edits = wording_times(self.timing, &shifted, &planned_retimes);
        let mut plan = patch::plan_with_timing(views, self.fixes, self.karaoke, timing_edits);
        let retry_grid = self.layout_retry_grid(source, &shifted);
        let retry_grid = retry_grid.as_ref().map(|(grid, cued)| grid.knowing(cued));
        for (f, mut p) in self.timing.iter().zip(shifted) {
            let fix = timing_fix(f);
            if fix.scope.is_some()
                && !retime_track_counts.contains_key(&fix.track)
                && p.lines == Lines::Unsure
                && !source.refused.contains(&fix.track)
                && let Some(grid) = &retry_grid
                && self
                    .timing
                    .iter()
                    .filter(|f| timing_fix(f).track == fix.track)
                    .count()
                    == 1
                && let Some((moved, layouts)) = layout_retry(fix, views, self.fixes, grid)
            {
                // The restored payloads were proof input. The live track stays closed to edits.
                for (id, outcome) in &mut plan.outcomes {
                    if layouts.contains(id) {
                        *outcome = Outcome::AlreadyApplied;
                    }
                }
                if moved {
                    plan.layout_retry_tracks.insert(fix.track);
                    p.outcome = Outcome::AlreadyApplied;
                } else {
                    p.outcome = Outcome::ByHand(TIMING_AFTER_TEXT.into());
                }
            }
            if fix.scope.is_some() && !p.times.is_empty() {
                if plan.edits.contains_key(&fix.track) {
                    p.outcome = Outcome::ByHand(TIMING_AFTER_TEXT.into());
                } else if let Some(view) = views.iter_mut().find(|v| v.id == fix.track) {
                    let moved = p.times.iter().map(|&(i, t, d)| (i, (t, d))).collect();
                    view.writable = exact::writable_guarded(view, &moved, source.writable);
                    match view.writable {
                        Ok(_) => plan.edits.entry(fix.track).or_default().times = moved,
                        Err(why) => p.outcome = Outcome::ByHand(why.to_string()),
                    }
                }
            }
            plan.outcomes.push((f.id, p.outcome));
        }
        for (entry, p) in self.retimes.iter().zip(planned_retimes) {
            plan.outcomes.push((entry.finding.id, p.outcome));
        }
        Ok((plan, grid))
    }

    fn plan_retimes(
        &self,
        views: &mut [patch::Track<'_>],
        source: &Source,
        timing_tracks: &BTreeSet<usize>,
        retime_track_counts: &BTreeMap<usize, usize>,
        retime_maps: &mut BTreeMap<usize, TrackRetimeMap>,
    ) -> Vec<retime::Plan> {
        let mut planned = Vec::with_capacity(self.retimes.len());
        for entry in self.retimes {
            let mut p = if let Some(tid) = entry.track_ids().find(|tid| timing_tracks.contains(tid))
            {
                retime::Plan {
                    outcome: Outcome::ByHand(format!(
                        "both frame-shift timing and ASR retime accepted on track {tid}"
                    )),
                    times: BTreeMap::new(),
                    applied_maps: BTreeMap::new(),
                }
            } else if let Some(tid) = entry
                .track_ids()
                .find(|tid| retime_track_counts.get(tid).copied().unwrap_or(0) > 1)
            {
                retime::Plan {
                    outcome: Outcome::ByHand(format!("two ASR retimes on track {tid}")),
                    times: BTreeMap::new(),
                    applied_maps: BTreeMap::new(),
                }
            } else {
                retime::plan(entry, views, self.fixes, self.karaoke)
            };

            if matches!(p.outcome, Outcome::Retimed { .. })
                && let Err(why) = select_retime_outputs(views, &p, source.writable)
            {
                p.outcome = Outcome::ByHand(why);
                p.times.clear();
            }

            if matches!(p.outcome, Outcome::AlreadyApplied) {
                retime_maps.extend(std::mem::take(&mut p.applied_maps));
            }
            planned.push(p);
        }

        for entry in self.applied_retimes {
            if entry
                .track_ids()
                .any(|tid| timing_tracks.contains(&tid) || retime_maps.contains_key(&tid))
            {
                continue;
            }
            let p = retime::plan(entry, views, self.fixes, self.karaoke);
            if matches!(p.outcome, Outcome::AlreadyApplied) {
                retime_maps.extend(p.applied_maps);
            }
        }
        planned
    }

    fn layout_retry_grid(
        &self,
        source: &Source,
        plans: &[shift::Plan],
    ) -> Option<(Grid<'static>, Vec<(i128, i128)>)> {
        if !self.fixes.iter().any(|f| f.layout.is_some())
            || !self
                .timing
                .iter()
                .zip(plans)
                .any(|(f, p)| timing_fix(f).scope.is_some() && p.lines == Lines::Unsure)
        {
            return None;
        }
        let video = crate::timing::frames(&source.layout).ok()?;
        let grid = Grid::fit(&video, source.layout.timestamp_scale).ok()?;
        Some((grid, grid.cued(&video)))
    }
}

fn check_exact_guarded_sizes(fixed: &[Fixed], source: &Source) -> Result<(), String> {
    let scoped = |id| source.scopes.get(&id).is_some_and(Option::is_some);
    if !fixed
        .iter()
        .any(|f| f.output == Output::Mks && scoped(f.track.id))
    {
        return Ok(());
    }
    let guarded = source
        .scopes
        .keys()
        .copied()
        .filter(|&id| scoped(id))
        .map(|id| {
            fixed
                .iter()
                .find(|f| f.track.id == id)
                .map_or_else(|| source.read[&id].as_slice(), |f| f.patched.as_slice())
        });
    verify::guarded_packet_sizes(guarded).map_err(|e| e.to_string())
}

fn retime_track_counts<'a>(
    retimes: impl Iterator<Item = &'a RetimeEntry<'a>>,
) -> BTreeMap<usize, usize> {
    let mut counts = BTreeMap::new();
    for tid in retimes.flat_map(RetimeEntry::track_ids) {
        *counts.entry(tid).or_default() += 1;
    }
    counts
}

/// Choose the primary and paired outputs together. One refusal leaves all views unchanged.
fn select_retime_outputs(
    views: &mut [patch::Track<'_>],
    plan: &retime::Plan,
    file: Result<(), exact::Unwritable>,
) -> Result<(), String> {
    let checked = plan
        .times
        .iter()
        .map(|(&id, times)| {
            let index = views
                .iter()
                .position(|view| view.id == id)
                .ok_or(retime::RECHECK)?;
            let moved = times.iter().map(|&(i, t, d)| (i, (t, d))).collect();
            exact::writable(&views[index], &moved, file)
                .map(|output| (index, output))
                .map_err(|why| why.to_string())
        })
        .collect::<Result<Vec<_>, _>>()?;
    for (index, output) in checked {
        views[index].writable = Ok(output);
    }
    Ok(())
}

/// The timing edits that will be combined with wording. Guarded shifts wait on the wording plan.
fn wording_times(
    timing: &[&Finding],
    shifted: &[shift::Plan],
    retimed: &[retime::Plan],
) -> BTreeMap<usize, patch::Edits> {
    let shifted = timing.iter().zip(shifted).filter_map(|(finding, plan)| {
        let fix = timing_fix(finding);
        fix.scope.is_none().then_some((fix.track, &plan.times))
    });
    let retimed = retimed
        .iter()
        .flat_map(|plan| plan.times.iter().map(|(&id, times)| (id, times)));
    shifted
        .chain(retimed)
        .filter(|(_, times)| !times.is_empty())
        .map(|(id, times)| {
            (
                id,
                patch::Edits {
                    times: times.iter().map(|&(i, t, d)| (i, (t, d))).collect(),
                    ..patch::Edits::default()
                },
            )
        })
        .collect()
}

fn layout_retry(
    fix: &store::TimingFix,
    views: &[patch::Track],
    fixes: &[Fix],
    grid: &Grid,
) -> Option<(bool, BTreeSet<u64>)> {
    let index = views
        .iter()
        .position(|v| v.id == fix.track && v.kind == Kind::Ass)?;
    let mut candidates = views.to_vec();
    let mut proved = None;
    for moved in [false, true] {
        candidates[index].timing = if moved {
            patch::Timing::Moved(Shifts::new(fix, *grid, Kind::Ass))
        } else {
            patch::Timing::AsScanned
        };
        let track = candidates[index];
        let Some((blocks, layouts)) = patch::undo_layouts_for_proof(&candidates, fixes, &track)
        else {
            continue;
        };
        let restored = patch::Track {
            blocks: &blocks,
            ..track
        };
        let replay = shift::plan(fix, &restored, grid);
        if matches!(
            (moved, replay.outcome),
            (false, Outcome::Shifted { .. }) | (true, Outcome::AlreadyApplied)
        ) && proved.replace((moved, layouts)).is_some()
        {
            return None;
        }
    }
    proved
}

/// Resolve where wording findings' events are now, and plan any timing edits still to make.
/// `known` combines the stored frame times from the Cues and the frames the fixes turn on.
fn prepare_timing<'v>(
    timing: &[&'v Finding],
    fixes: &[Fix<'_>],
    views: &mut [patch::Track<'v>],
    source: &Source,
    known: &'v mut Vec<(i128, i128)>,
) -> Result<(Vec<shift::Plan>, Option<Grid<'v>>), String> {
    if timing.is_empty() {
        return Ok((Vec::new(), None));
    }
    let layout = &source.layout;
    let video = crate::timing::frames(layout);
    let fit = video
        .as_ref()
        .map_err(String::clone)
        .and_then(|v| Grid::fit(v, layout.timestamp_scale));
    if let (Ok(video), Ok(grid)) = (&video, &fit) {
        *known = grid.cued(video);
    }
    let cued = fit.clone().map(|g| g.knowing(known));
    let mut shifted: Vec<_> = timing
        .iter()
        .map(|f| timing_shift(timing_fix(f), timing, views, &cued))
        .collect();
    let unsure = unsure_frames(timing, fixes, views, &cued, &shifted);
    let read = match &cued {
        Ok(grid) if !unsure.is_empty() => stored(&source.r, layout, grid, &unsure)?,
        _ => Vec::new(),
    };
    let again = !read.is_empty();
    known.extend(read);
    known.sort_unstable();
    let known: &'v Vec<(i128, i128)> = known;
    let grid = fit.map(|g| g.knowing(known));
    if again {
        for (f, plan) in timing.iter().zip(&mut shifted) {
            let fix = timing_fix(f);
            if fix.scope.is_none() {
                *plan = timing_shift(fix, timing, views, &grid);
            }
        }
    }
    // A track its timing fix moves is written at the new times. One that cannot be written out
    // exactly so gets neither the shift nor (as its view says) its typo fixes.
    for (f, p) in timing.iter().zip(&mut shifted) {
        if timing_fix(f).scope.is_some() || p.times.is_empty() {
            continue;
        }
        let Some(view) = views.iter_mut().find(|v| v.id == timing_fix(f).track) else {
            continue;
        };
        let moved = p.times.iter().map(|&(i, t, d)| (i, (t, d))).collect();
        view.writable = exact::writable(view, &moved, source.writable);
        if let (Err(why), Outcome::Shifted { .. }) = (view.writable, &p.outcome) {
            p.outcome = Outcome::ByHand(why.to_string());
            p.times.clear();
        }
    }
    // Where each track's typos are, by where its timing fix's lines are.
    for view in views.iter_mut() {
        if timing.iter().zip(&shifted).any(|(f, p)| {
            let fix = timing_fix(f);
            fix.track == view.id && fix.scope.is_some() && p.lines == Lines::Unsure
        }) {
            view.timing = patch::Timing::Recheck;
            continue;
        }
        let mut mine = timing.iter().zip(&shifted);
        let Some((f, p)) = mine.find(|(f, _)| timing_fix(f).track == view.id) else {
            continue;
        };
        let fix = timing_fix(f);
        if fix.scope.is_some() && p.lines == Lines::Moved {
            view.writable = exact::candidate_guarded(view, &BTreeMap::new(), source.writable);
        }
        view.timing = match (p.lines, &grid) {
            (Lines::AsScanned, _) => patch::Timing::AsScanned,
            (Lines::Moved, Ok(grid)) => patch::Timing::Moved(Shifts::new(fix, *grid, view.kind)),
            _ => patch::Timing::Unsure(fix),
        };
    }
    Ok((shifted, grid.ok()))
}

/// The frames whose stored times, read from the file, may settle the timing fixes: those
/// their plans name, and those of the lines a typo is on, on a track its timing fix moved or
/// may read as moved once they are read, where it is looked for at the line's times shifted.
fn unsure_frames(
    timing: &[&Finding],
    fixes: &[Fix<'_>],
    views: &[patch::Track],
    grid: &Result<Grid, String>,
    shifted: &[shift::Plan],
) -> BTreeSet<i128> {
    let Ok(grid) = grid else {
        return BTreeSet::new();
    };
    let mut frames: BTreeSet<i128> = shifted.iter().flat_map(|p| p.unsure.clone()).collect();
    for (f, p) in timing.iter().zip(shifted) {
        let fix = timing_fix(f);
        if fix.scope.is_some() {
            continue;
        }
        let Some(view) = views.iter().find(|v| v.id == fix.track) else {
            continue;
        };
        let moved = match p.lines {
            Lines::Moved => true,
            Lines::Unsure => !p.unsure.is_empty(),
            Lines::AsScanned => false,
        };
        if !moved {
            continue;
        }
        let shifts = Shifts::new(fix, *grid, view.kind);
        let typos = fixes.iter().flat_map(|x| &x.finding.occurrences);
        for o in typos.filter(|o| o.track == fix.track) {
            frames.extend(shifts.times(o.start_ms, o.end_ms).err().unwrap_or_default());
        }
    }
    frames
}

/// A timing fix's plan on its track, on the file's frame grid (or why it has none).
fn timing_shift(
    fix: &store::TimingFix,
    timing: &[&Finding],
    views: &[patch::Track],
    grid: &Result<Grid, String>,
) -> shift::Plan {
    // Not looked at: where its lines are is not known.
    let none = |outcome| shift::Plan {
        outcome,
        times: Vec::new(),
        lines: Lines::Unsure,
        unsure: Vec::new(),
    };
    let guarded = fix.scope.is_some();
    let Some(view) = views.iter().find(|v| v.id == fix.track) else {
        return if guarded {
            shift::recheck()
        } else {
            none(Outcome::NotFound)
        };
    };
    let on_track = timing.iter().filter(|g| timing_fix(g).track == fix.track);
    if on_track.count() > 1 {
        return if guarded {
            shift::recheck()
        } else {
            none(Outcome::ByHand("two timing fixes on one track".into()))
        };
    }
    if guarded && matches!(view.timing, patch::Timing::Recheck) {
        return shift::recheck();
    }
    match grid {
        Ok(grid) => shift::plan(fix, view, grid),
        Err(_) if guarded => shift::recheck(),
        // Where its lines are needs no grid where they are as the scan found them.
        Err(why) => shift::Plan {
            lines: shift::lines_without_grid(fix, view),
            ..none(Outcome::ByHand(why.clone()))
        },
    }
}

impl Job<'_> {
    /// What the mode does with a file that has fixes to make.
    #[allow(clippy::too_many_lines)] // one arm per mode
    fn act(
        &self,
        o: &Source,
        fixed: &[Fixed],
        stamp: Option<SourceStamp>,
        out: &mut impl Write,
    ) -> Result<Acted, String> {
        match self.mode {
            // What apply checks before it writes, for the apply that keeps a backup: --dry-run does
            // not go with --no-backup, and the screen's apply always keeps one.
            Mode::DryRun => {
                self.preflight(true)?;
                o.check_stamp(self.path, stamp)?;
                if let Some(note) = symlink_note(self.path) {
                    say(out, &note)?;
                }
                Ok(Acted {
                    remuxed: false,
                    command: None,
                    unsaid: None,
                })
            }
            Mode::TracksOnly(dir) => {
                fs::create_dir_all(dir).map_err(|e| format!("creating {}: {e}", dir.display()))?;
                let guarded = stamp.is_some();
                let Written { files, removing } = self.write_tracks(dir, o, fixed, guarded)?;
                let mut report_written = || {
                    for f in &files {
                        for written in std::iter::once(&f.file).chain(&f.tags) {
                            say(out, &format!("wrote {}", written.display()))?;
                        }
                    }
                    Ok::<(), String>(())
                };
                let pending = if guarded {
                    Some(removing)
                } else {
                    drop(removing);
                    report_written()?;
                    None
                };
                // Read as mkvmerge reads them, as `--check` will, where mkvmerge is here to ask;
                // else each goes as the file has it.
                let languages = remux::languages(self.mkvmerge, self.path).unwrap_or_default();
                // Identification opens the source again, so keep the exports tentative until
                // we know the command still refers to the source they were planned from.
                if let Some(removing) = pending {
                    if let Err(e) = o.check_stamp(self.path, stamp) {
                        remove_written(removing);
                        return Err(e);
                    }
                    drop(removing);
                    report_written()?;
                }
                let args = remux::args(
                    self.path,
                    &o.layout,
                    &files,
                    &languages,
                    &remux_path(self.path),
                );
                let line: Vec<String> = args
                    .iter()
                    .map(|a| shell_quote(&a.to_string_lossy()))
                    .collect();
                let cmd = format!("mkvmerge {}", line.join(" "));
                say(out, &cmd)?;
                Ok(Acted {
                    remuxed: false,
                    command: Some(cmd),
                    unsaid: None,
                })
            }
            Mode::Check { full } => {
                let remuxed = remux_path(self.path);
                if !fs::is_there(&remuxed) {
                    return Err(format!("not built yet: {}", remuxed.display()));
                }
                let diffs = remux::languages(self.mkvmerge, self.path).and_then(|languages| {
                    verify(o, &remuxed, fixed, *full, &languages, self.cancel)
                });
                o.check_stamp(self.path, stamp)?;
                self.cancelled()?;
                let diffs = diffs?;
                if !diffs.is_empty() {
                    return Err(differs(&remuxed, &diffs));
                }
                say(
                    out,
                    &format!(
                        "{} checked ({}): OK",
                        remuxed.display(),
                        quick_or_full(*full)
                    ),
                )?;
                Ok(Acted {
                    remuxed: false,
                    command: None,
                    unsaid: None,
                })
            }
            Mode::Apply { backup, full } => {
                let full = *full || !backup;
                // Read before the swap, which leaves a file where the link was.
                let link = symlink_note(self.path);
                let (kept, mut notes) = self.apply(o, fixed, *backup, full, stamp)?;
                notes.extend(link);
                // From here the file is swapped: an error would report it failed and leave its
                // fixes unmarked, for the next scan to send to the LLM again.
                let unsaid = say_swapped(out, full, kept.as_deref(), &notes).err();
                Ok(Acted {
                    remuxed: true,
                    command: None,
                    unsaid,
                })
            }
        }
    }

    /// One line per fix: when, what changes, and what came of it. A karaoke fix of several rows
    /// adds a line for each row. A dry run adds each patched event's text before and after.
    fn report(
        &self,
        plan: &patch::Plan,
        views: &[patch::Track],
        grid: Option<&Grid>,
        out: &mut impl Write,
    ) -> io::Result<()> {
        let (typos, rest) = plan.outcomes.split_at(self.fixes.len());
        let (shifts, retimes) = rest.split_at(self.timing.len());
        for (fix, (_, outcome)) in self.fixes.iter().zip(typos) {
            let f = fix.finding;
            let when = f.occurrences.first().map_or(0, |o| o.start_ms);
            let (a, b) = changed(&f.original, &fix.text);
            let what = format!("{} → {}", &f.original[a], &fix.text[b]);
            writeln!(out, "  {}  {what}  {}", timestamp(when), status(outcome))?;
            // One row's growth and guesses are in its status.
            if let Outcome::Respaced { rows } = outcome
                && rows.len() > 1
            {
                for r in rows {
                    let view = views
                        .iter()
                        .find(|v| v.id == r.track)
                        .expect("a re-spaced track was read");
                    writeln!(out, "    {}", row_respaced(view.kind, r))?;
                }
            }
        }
        for (f, (_, outcome)) in self.timing.iter().zip(shifts) {
            let fix = timing_fix(f);
            let what = format!("{} → {}", f.original, f.suggestion);
            writeln!(out, "  track {}  {what}  {}", fix.track, status(outcome))?;
            let Some(view) = views.iter().find(|v| v.id == fix.track) else {
                continue;
            };
            for l in &fix.unshifted {
                writeln!(out, "    {}", line_said(view.kind, "left where it is", l))?;
            }
            if let Outcome::Shifted { cut, .. } = outcome {
                for l in cut {
                    writeln!(out, "    {}", line_said(view.kind, "cut short at 0:00", l))?;
                }
            }
            // Each moving stretch's first and last line, before and after.
            let shifted = grid
                .filter(|_| matches!(outcome, Outcome::Shifted { .. }))
                .map(|grid| Shifts::new(fix, *grid, view.kind));
            if let (Mode::DryRun, Some(shifts)) = (self.mode, shifted)
                && view.writable != Ok(Output::Mks)
            {
                let ends = fix
                    .stretches
                    .iter()
                    .flat_map(|s| s.first.iter().chain(&s.last));
                for l in ends {
                    let Ok(Some((start, end))) = shifts.times(l.start_ms, l.end_ms) else {
                        continue;
                    };
                    let t = |ms| time(view.kind, ms);
                    writeln!(
                        out,
                        "    track {}: {} – {} → {} – {}  {}",
                        fix.track,
                        t(l.start_ms),
                        t(l.end_ms),
                        t(start),
                        t(end),
                        line_text(view.kind, &l.raw)
                    )?;
                }
            }
        }
        self.report_retimes(retimes, views, out)?;
        if *self.mode == Mode::DryRun {
            for (id, edits) in &plan.edits {
                let view = views
                    .iter()
                    .find(|v| v.id == *id)
                    .expect("an edited track was read");
                if view.writable == Ok(Output::Mks) {
                    report_exact_events(view, edits, out)?;
                    continue;
                }
                let rows: Vec<&patch::KaraokeRow> =
                    plan.rows.iter().filter(|r| r.track == *id).collect();
                // A karaoke row's events are shown as the row, below.
                let in_row = |i: &usize| rows.iter().any(|r| r.blocks.contains(i));
                for (i, new) in edits.changed.iter().filter(|(i, _)| !in_row(i)) {
                    let old = subs::c_string(&view.blocks[*i].payload);
                    writeln!(out, "    track {id}: {}", text_of(view.kind, &old))?;
                    writeln!(
                        out,
                        "         now: {}",
                        text_of(view.kind, &subs::c_string(new))
                    )?;
                }
                for r in rows {
                    writeln!(out, "    track {id}: {}", r.was)?;
                    writeln!(
                        out,
                        "         now: {} (karaoke letters: {})",
                        r.now,
                        letter_counts(r)
                    )?;
                }
            }
        }
        Ok(())
    }

    fn report_retimes(
        &self,
        retimes: &[(u64, Outcome)],
        views: &[patch::Track],
        out: &mut impl Write,
    ) -> io::Result<()> {
        for (entry, (_, outcome)) in self.retimes.iter().zip(retimes) {
            let what = format!("{} → {}", entry.finding.original, entry.finding.suggestion);
            writeln!(
                out,
                "  track {}  {what}  {}",
                entry.fix.track,
                status(outcome)
            )?;
            if !matches!(outcome, Outcome::Retimed { .. }) {
                continue;
            }
            let Ok(resolved) = entry.fix.resolve(entry.skipped) else {
                continue;
            };
            for (paired, (_, times)) in entry.fix.paired.iter().zip(&resolved.paired) {
                if times.is_none() {
                    let of = format!("track {} {}", paired.track, paired.name);
                    writeln!(out, "    {}: {UNFITTED}", of.trim_end())?;
                }
            }
            if *self.mode == Mode::DryRun
                && !views
                    .iter()
                    .any(|view| view.id == entry.fix.track && view.writable == Ok(Output::Mks))
            {
                let kind: Kind = entry.fix.kind.into();
                let mut shown = 0usize;
                for (cue, &(ns, ne)) in entry.fix.cues.iter().zip(&resolved.primary) {
                    if (ns, ne) == (cue.old_start_ms, cue.old_end_ms) {
                        continue;
                    }
                    if shown < 5 {
                        let preview = match kind {
                            Kind::Srt => crate::text::collapse(line_text(Kind::Srt, &cue.raw)),
                            Kind::Ass | Kind::Ssa => {
                                crate::text::cleaned(line_text(kind, &cue.raw), kind).text
                            }
                        };
                        writeln!(
                            out,
                            "    track {}: {} – {} → {} – {}  {}",
                            entry.fix.track,
                            time(kind, cue.old_start_ms),
                            time(kind, cue.old_end_ms),
                            time(kind, ns),
                            time(kind, ne),
                            preview
                        )?;
                    }
                    shown += 1;
                }
                if shown > 5 {
                    writeln!(out, "    ... and {} more moved cues", shown - 5)?;
                }
            }
        }
        Ok(())
    }

    /// Each fixed track written to the existing `dir`, named as `extract` names it, with its own
    /// tags beside it as `<name>.track<ID>.tags.xml` when it has any. Each file is registered with
    /// `group` as it is created, so a signal that ends subcheck removes it until its guard is
    /// dropped. A failure removes what it wrote, a file cut short by it too.
    fn write_tracks(
        &self,
        dir: &Path,
        o: &Source,
        fixed: &[Fixed],
        exclusive: bool,
    ) -> Result<Written, String> {
        let mut removing = Vec::new();
        match self.write_each(dir, o, fixed, exclusive, &mut removing) {
            Ok(files) => Ok(Written { files, removing }),
            Err(e) => {
                remove_written(removing);
                Err(e)
            }
        }
    }

    /// The work of [`Job::write_tracks`], each file added to `written` with its guard once it is
    /// created.
    fn write_each(
        &self,
        dir: &Path,
        o: &Source,
        fixed: &[Fixed],
        exclusive: bool,
        written: &mut Vec<(PathBuf, group::Removing)>,
    ) -> Result<Vec<Replacement>, String> {
        let tags = tags_data(&o.r, &o.layout)?;
        // A file is ours to remove once it is created (a write cut short leaves part of it); one
        // that could not even be created is someone else's, and is not registered.
        let mut write = |path: PathBuf, bytes: &[u8], preservation_only: bool| {
            let fail = |e: io::Error| format!("writing {}: {e}", path.display());
            let mut created = None;
            let guard = group::create_removing(&path, |p| {
                // Guarded exports may still be rolled back after identification.
                created = Some(if exclusive || preservation_only {
                    fs::File::create_new(p)?
                } else {
                    fs::File::create(p)?
                });
                Ok(())
            })
            .map_err(fail)?;
            written.push((path.clone(), guard));
            let mut file = created.expect("created with its guard");
            file.write_all(bytes).map_err(fail)?;
            Ok::<PathBuf, String>(path)
        };
        let mut files = Vec::new();
        // A preservation collision must fail before an edited track overwrites an earlier export.
        let preserving = fixed.iter().filter(|f| f.preservation_only);
        let edited = fixed.iter().filter(|f| !f.preservation_only);
        for f in preserving.chain(edited) {
            let (ext, buf) = match f.output {
                Output::Mks => (
                    "mks",
                    mks::encode(
                        f.header,
                        &f.patched,
                        o.layout.timestamp_scale,
                        f.track.default_duration,
                    )?,
                ),
                Output::Text(_) => {
                    let mut buf = Vec::new();
                    subs::write_track_with(
                        f.track,
                        f.kind,
                        &f.patched,
                        o.layout.timestamp_scale,
                        &mut buf,
                        o.scopes.contains_key(&f.track.id),
                    )
                    .map_err(|e| e.to_string())?;
                    (f.kind.extension(), buf)
                }
            };
            let file = write(
                dir.join(format!("{}.track{}.{ext}", self.name, f.track.id)),
                &buf,
                f.preservation_only,
            )?;
            let xml = match &tags {
                Some((data, base)) => {
                    remux::track_tags_xml(data, *base, f.track.uid)
                        .map_err(|e| format!("reading the tags: {e}"))?
                        .0
                }
                None => None,
            };
            let tags = match xml {
                Some(xml) => Some(write(
                    dir.join(format!("{}.track{}.tags.xml", self.name, f.track.id)),
                    xml.as_bytes(),
                    f.preservation_only,
                )?),
                None => None,
            };
            files.push(Replacement {
                id: f.track.id,
                file,
                tags,
                output: f.output,
            });
        }
        files.sort_by_key(|f| f.id);
        Ok(files)
    }
}

/// Changing a file in place, which a browser cannot do.
#[cfg(not(target_family = "wasm"))]
impl Job<'_> {
    /// What stops apply before it writes anything: with `backup`, an earlier backup where this one
    /// would go; a file name too long for the remux's, which is longer; and too little free space
    /// beside the file for its remux. A dry run checks these too, so that it says a file would
    /// fail where apply will.
    fn preflight(&self, backup: bool) -> Result<(), String> {
        let kept = backup_path(self.path);
        if backup && fs::is_there(&kept) && !second_name(self.path, &kept) {
            return Err(format!(
                "{} exists: an earlier backup is never overwritten",
                kept.display()
            ));
        }
        let size = fs::metadata(self.path).map_err(|e| e.to_string())?.len();
        let dir = dir_of(self.path);
        let remuxed = remux_path(self.path);
        // Asking after a name the filesystem cannot hold fails as making it would.
        if let Err(e) = fs::symlink_metadata(&remuxed)
            && e.raw_os_error() == Some(libc::ENAMETOOLONG)
        {
            return Err(name_too_long(self.path, &remuxed));
        }
        match free_space(dir) {
            Some(free) => too_little_space(dir, size, free, leftover(&remuxed)),
            None => Ok(()),
        }
    }

    /// Remux beside the original, check it, and swap it in. The backup's path when one is kept,
    /// and what the swap has to say of a file it did swap ([`swap`]).
    fn apply(
        &self,
        o: &Source,
        fixed: &[Fixed],
        backup: bool,
        full: bool,
        mut stamp: Option<SourceStamp>,
    ) -> Result<(Option<PathBuf>, Vec<String>), String> {
        remux::too_old(self.version, fixed.iter().any(|f| f.output == Output::Mks))?;
        // One apply of the file at a time, from here to the end of its swap: a second one (the
        // command beside a window) would remove this one's remux for its own. Before the checks,
        // which would take that remux for a leftover.
        let held = lock::hold_for(self.state, self.path)?;
        o.check_unswapped(self.path)?;
        self.preflight(backup)?;
        o.check_stamp(self.path, stamp)?;
        let kept = backup_path(self.path);
        let dir = dir_of(self.path);
        let remuxed = remux_path(self.path);
        // Created here first: an unwritable directory says so before any work. Held through the
        // swap too: once the remux is renamed into place, removing it by its old name finds
        // nothing. And kept open: the swap changes the file made here, not what has its name.
        let mut made = None;
        let created = group::create_removing(&remuxed, |path| {
            made = Some(create_remux(path)?);
            Ok(())
        });
        let (_removing, made) = created
            .and_then(|removing| Ok((removing, made.ok_or(io::ErrorKind::NotFound)?)))
            .map_err(|e| format!("cannot write in {}: {e} (use --tracks-only)", dir.display()))?;
        let made = Made {
            path: &remuxed,
            file: made,
        };
        // And the original can be linked as the backup: a refusal (a filesystem without links,
        // or an original another user owns) says so now, not after the remux.
        if backup {
            let probe = probe_path(self.path);
            stamp = probe_backup(self.path, &probe, stamp, link_source)
                .inspect_err(|_| made.remove())?;
        }
        // mkvmerge's reading of the languages goes into the remux and its check: read before the
        // remux, so a file it cannot read is told before many GB are written, not after.
        self.stage(Stage::Remux);
        let result = check_layout_source(self.path, stamp)
            .and_then(|()| remux::languages(self.mkvmerge, self.path))
            .and_then(|languages| {
                self.remux_and_check(o, fixed, &remuxed, &held, &languages, full, stamp)
            })
            .and_then(|()| {
                self.stage(Stage::Swap);
                swap(
                    self.path,
                    &made,
                    backup.then_some(kept.as_path()),
                    stamp,
                    link_source,
                )
            });
        if result.is_err() {
            made.remove();
        }
        result.map(|notes| (backup.then_some(kept), notes))
    }

    #[allow(clippy::too_many_arguments)]
    fn remux_and_check(
        &self,
        o: &Source,
        fixed: &[Fixed],
        remuxed: &Path,
        held: &lock::Held,
        languages: &Languages,
        full: bool,
        stamp: Option<SourceStamp>,
    ) -> Result<(), String> {
        check_layout_source(self.path, stamp)?;
        let staging = self.state.join("apply");
        let creating = |e: io::Error| format!("creating {}: {e}", staging.display());
        state_folder(&staging).map_err(creating)?;
        // A retry must be able to stage its tracks even if an earlier attempt left files behind.
        let (tracks, removing_dir) =
            group::create_removing_dir(|| own_dir(&staging)).map_err(creating)?;
        let ran = (|| {
            let Written { files, removing } = self.write_tracks(tracks.path(), o, fixed, false)?;
            let args = remux::args(self.path, &o.layout, &files, languages, remuxed);
            // Killed when the run is cancelled: what it wrote of the remux is removed with any
            // other remux that fails.
            let ran = o
                .check_stamp(self.path, stamp)
                .and_then(|()| remux::run_until(self.mkvmerge, &args, Some(held.fd()), self.cancel))
                .and_then(|ran| match ran {
                    remux::Ran::Done(warnings) => Ok(warnings),
                    remux::Ran::Cancelled => Err(CANCELLED.into()),
                });
            remove_written(removing);
            o.check_stamp(self.path, stamp)?;
            ran
        })();
        removing_dir.forget_after(|| drop(tracks));
        // To the hook, not stderr: review's screen draws on the terminal.
        if let Some(warnings) = ran? {
            (self.report)(Event::Warned {
                path: self.path.to_string_lossy().into_owned(),
                text: warnings,
            });
        }
        self.stage(Stage::Check);
        o.check_stamp(self.path, stamp)?;
        let diffs = verify(o, remuxed, fixed, full, languages, self.cancel);
        o.check_stamp(self.path, stamp)?;
        // The last place a cancel is taken: the swap comes next, and is finished once begun.
        self.cancelled()?;
        let diffs = diffs?;
        if !diffs.is_empty() {
            return Err(differs(remuxed, &diffs));
        }
        Ok(())
    }
}

#[cfg(target_family = "wasm")]
#[allow(clippy::unused_self)] // as the ones above are called
impl Job<'_> {
    fn preflight(&self, _backup: bool) -> Result<(), String> {
        Err(fs::ONLY_READ.into())
    }

    fn apply(
        &self,
        _: &Source,
        _: &[Fixed],
        _backup: bool,
        _full: bool,
        _: Option<SourceStamp>,
    ) -> Result<(Option<PathBuf>, Vec<String>), String> {
        Err(fs::ONLY_READ.into())
    }
}

/// Why `file` cannot be applied when the filesystem will not take the name of its remux, which
/// is the file's and some bytes more: said as that, since `--tracks-only` and `--no-backup` write
/// the same name and fail the same way.
fn name_too_long(file: &Path, remuxed: &Path) -> String {
    let bytes = |path: &Path| path.file_name().map_or(0, OsStr::len);
    let (name, longer) = (bytes(file), bytes(remuxed));
    format!(
        "the file's name is too long: apply writes the remux beside it as .<name>.subcheck, and \
         those {longer} bytes are more than a name may have here; rename the file ({} bytes \
         shorter is enough)",
        longer.saturating_sub(name)
    )
}

/// The bytes held by a remux that an apply left at `remuxed` when it was killed (mkvmerge, in a
/// group of its own, writes on to the end): the next apply of the file removes it for its own, so
/// they are that remux's to use. `None` when nothing is there, or something that is no file.
#[cfg(not(target_family = "wasm"))]
fn leftover(remuxed: &Path) -> Option<(&Path, u64)> {
    let meta = fs::symlink_metadata(remuxed).ok()?;
    meta.is_file()
        .then(|| (remuxed, meta.blocks().saturating_mul(512)))
}

/// Why a remux of `size` bytes does not fit in `dir`, with `free` bytes free and a `leftover`
/// remux's bytes, which count as free: named, since nothing else says the hidden file is there.
fn too_little_space(
    dir: &Path,
    size: u64,
    free: u64,
    leftover: Option<(&Path, u64)>,
) -> Result<(), String> {
    let held = leftover.map_or(0, |(_, held)| held);
    if free.saturating_add(held) >= size {
        return Ok(());
    }
    let more = leftover.map_or_else(String::new, |(remuxed, held)| {
        format!(
            ", and writing over {}, an earlier remux left there, frees only {held} more",
            remuxed.display()
        )
    });
    Err(format!(
        "not enough space in {}: the remux needs {size} bytes, {free} are free{more}",
        dir.display()
    ))
}

/// Whether `name` is `file` itself under a second name: one inode, as a hard link makes it, and
/// one that says it has more names than one. Some mounts make inode numbers up, and an earlier
/// backup must not pass for the original for a number the two share.
fn second_name(file: &Path, name: &Path) -> bool {
    let linked = |path: &Path| {
        let meta = fs::symlink_metadata(path).ok()?;
        (meta.nlink() > 1).then(|| (meta.dev(), meta.ino(), meta.is_symlink()))
    };
    linked(file).is_some_and(|file| linked(name) == Some(file))
}

/// Remove `probe` if it is `file` itself under a second name ([`second_name`]): what an apply
/// killed after it linked the original there, and before it removed the link, left. Removing that
/// name loses nothing, the original has its own, and left there it would stop every later apply of
/// the file. Anything else at the name is not ours to judge, and stays. The stamp to go on from,
/// which the removal changes.
fn remove_second_name(
    file: &Path,
    probe: &Path,
    stamp: SourceStamp,
) -> Result<SourceStamp, String> {
    if !second_name(file, probe) {
        return Ok(stamp);
    }
    let removing = |e: io::Error| format!("removing backup probe {}: {e}", probe.display());
    let source = BackupEntry::read(file).map_err(removing)?;
    fs::remove_file(probe).map_err(removing)?;
    stamp.after_link_change(file, -i64::from(!source.is_symlink))
}

/// A new directory in `staging` that only this user can read.
#[cfg(not(target_family = "wasm"))]
fn own_dir(staging: &Path) -> io::Result<tempfile::TempDir> {
    use std::os::unix::fs::PermissionsExt;
    tempfile::Builder::new()
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir_in(staging)
}

fn probe_backup(
    file: &Path,
    probe: &Path,
    stamp: Option<SourceStamp>,
    link: impl FnOnce(&Path, &Path, Option<SourceStamp>) -> io::Result<()>,
) -> Result<Option<SourceStamp>, String> {
    let backup_error = |e: io::Error| {
        if e.kind() == io::ErrorKind::AlreadyExists {
            format!("backup probe {} exists; left untouched", probe.display())
        } else {
            format!(
                "cannot keep the original as a backup: {}: {e} (--no-backup swaps without one)",
                probe.display()
            )
        }
    };
    if let Some(stamp) = stamp {
        // What a run killed between the probe's link and its removal left.
        let stamp = remove_second_name(file, probe, stamp)?;
        let linked = guarded_backup_link(file, probe, stamp, link, backup_error)?;
        fs::remove_file(probe)
            .map_err(|e| format!("removing backup probe {}: {e}", probe.display()))?;
        let link_delta = -i64::from(stamp.links != linked.links);
        return linked.after_link_change(file, link_delta).map(Some);
    }

    // Legacy apply can clear the probe left by an interrupted run.
    let _ = fs::remove_file(probe);
    let removing = group::create_removing(probe, |probe| link(file, probe, None)).map_err(|e| {
        format!("cannot keep the original as a backup: {e} (--no-backup swaps without one)")
    })?;
    removing.forget_after(|| {
        let _ = fs::remove_file(probe);
    });
    Ok(None)
}

fn link_source(file: &Path, link: &Path, stamp: Option<SourceStamp>) -> io::Result<()> {
    check_layout_source(file, stamp).map_err(io::Error::other)?;
    fs::hard_link(file, link)
}

#[derive(PartialEq, Eq)]
struct BackupEntry {
    inode: (u64, u64),
    is_symlink: bool,
}

impl BackupEntry {
    fn read(path: &Path) -> io::Result<Self> {
        let meta = fs::symlink_metadata(path)?;
        Ok(Self {
            inode: (meta.dev(), meta.ino()),
            is_symlink: meta.is_symlink(),
        })
    }

    fn check(&self, path: &Path) -> Result<(), String> {
        if Self::read(path).as_ref().ok() != Some(self) {
            return Err(format!(
                "{SOURCE_CHANGED}; could not verify ownership of {}; left untouched",
                path.display()
            ));
        }
        Ok(())
    }
}

fn guarded_backup_link(
    file: &Path,
    dest: &Path,
    stamp: SourceStamp,
    link: impl FnOnce(&Path, &Path, Option<SourceStamp>) -> io::Result<()>,
    backup_error: impl Fn(io::Error) -> String,
) -> Result<SourceStamp, String> {
    let source = BackupEntry::read(file).map_err(&backup_error)?;
    // A pathname alone isn't safe to register for signal cleanup. A conflict or interruption
    // can leave a link behind; removing an occupant that we did not link would lose peer data.
    link(file, dest, Some(stamp)).map_err(backup_error)?;
    source.check(dest)?;
    let result = stamp.linked(file, dest, source.is_symlink);
    source.check(dest)?;
    result.map_err(|e| format!("{e}; {} left untouched", dest.display()))
}

/// Put `remuxed` in `file`'s place with `file`'s permissions, and its owner and group where they
/// can be set, keeping the original at `kept` when there is one. The original is linked there
/// first and the remux then renamed over it, so `file` is never missing: a backup needs a
/// filesystem with hard links. One that is there already is never replaced, and is the backup
/// only where it is the original itself ([`second_name`]). The stamp check is a checkpoint;
/// `rename` does not lock out other writers.
///
/// The remux is flushed to the disk before it takes the name, and the directory after: mkvmerge
/// flushes nothing, and the check read the remux back from memory, so without it a power cut soon
/// after could leave a file cut short under the original's name. Owner, permissions and flush go
/// to the file apply made, through the descriptor it made it with, and a name that no longer
/// leads to that file is not swapped in ([`Made::check_named`]). Ok with what there is to say of
/// a swap that was made: an owner that could not be kept, a directory that could not be flushed.
#[cfg(not(target_family = "wasm"))]
fn swap(
    file: &Path,
    remuxed: &Made,
    kept: Option<&Path>,
    stamp: Option<SourceStamp>,
    link: impl FnOnce(&Path, &Path, Option<SourceStamp>) -> io::Result<()>,
) -> Result<Vec<String>, String> {
    swap_flushing(file, remuxed, kept, stamp, link, &flush, &flush)
}

/// Flush `file`, a file or a directory, to the disk. `sync_all` is F_FULLFSYNC on macOS, which a
/// network or foreign filesystem can refuse where it takes a plain fsync, so that is tried there.
/// Only then: on Linux a second fsync after one that failed can succeed with the data lost.
#[cfg(not(target_family = "wasm"))]
pub(crate) fn flush(file: &fs::File) -> io::Result<()> {
    match file.sync_all() {
        Err(e) if no_flush(&e) => rustix::fs::fsync(file).map_err(io::Error::from),
        flushed => flushed,
    }
}

/// Whether a flush failed because the filesystem has none to make (some network and FUSE mounts,
/// and many refuse it for a directory), not because the bytes could not be written.
#[cfg(not(target_family = "wasm"))]
fn no_flush(e: &io::Error) -> bool {
    // ENOTSUP and EOPNOTSUPP are one number on Linux and two on macOS, where F_FULLFSYNC also
    // says ENOTTY.
    e.raw_os_error().is_some_and(|code| {
        [
            libc::EINVAL,
            libc::ENOTSUP,
            libc::EOPNOTSUPP,
            libc::ENOSYS,
            libc::ENOTTY,
        ]
        .contains(&code)
    })
}

/// [`swap`], flushing the remux with `flush_file` and the directory with `flush_dir`. Before the
/// rename a remux that cannot be flushed fails the file, with the original untouched; a filesystem
/// with no flush to make goes on, as every one did before. After the rename nothing fails it: the
/// file is swapped, and saying otherwise would lose its marks.
#[cfg(not(target_family = "wasm"))]
fn swap_flushing(
    file: &Path,
    remuxed: &Made,
    kept: Option<&Path>,
    stamp: Option<SourceStamp>,
    link: impl FnOnce(&Path, &Path, Option<SourceStamp>) -> io::Result<()>,
    flush_file: &dyn Fn(&fs::File) -> io::Result<()>,
    flush_dir: &dyn Fn(&fs::File) -> io::Result<()>,
) -> Result<Vec<String>, String> {
    check_layout_source(file, stamp)?;
    let original = fs::metadata(file).map_err(|e| e.to_string())?;
    // All of it through the descriptor the remux was made with, none by its name: whoever may
    // write in the directory can put a link there once the check has read the remux, and apply
    // as root would give the link's target away, with the original's mode.
    let made = remuxed.file.metadata().map_err(|e| e.to_string())?;
    let (unkept, set) = keep_owner_and_mode(&remuxed.file, &made, &original);
    let mut notes = Vec::from_iter(unkept);
    // Flushed after, so that owner and mode are on the disk with its bytes.
    set.map_err(|e| e.to_string())?;
    if let Err(e) = flush_file(&remuxed.file)
        && !no_flush(&e)
    {
        return Err(format!("flushing the remux to the disk: {e}"));
    }
    remuxed.check_named()?;
    replace(file, remuxed.path, kept, stamp, link)?;
    let dir = dir_of(file);
    if let Err(e) = fs::File::open(dir).and_then(|dir| flush_dir(&dir))
        && !no_flush(&e)
    {
        notes.push(format!(
            "{} could not be flushed to the disk ({e}): a power cut now could undo the swap",
            dir.display()
        ));
    }
    Ok(notes)
}

/// The remux: its hidden name, and the descriptor [`create_remux`] made it through.
struct Made<'a> {
    path: &'a Path,
    file: fs::File,
}

impl Made<'_> {
    /// That the remux's name still leads to the file made here, asked last before the swap takes
    /// it by that name: mkvmerge wrote it and the check read it by name, and what they found
    /// there is only this file if this file is still there. (mkvmerge writes its output in
    /// place: it does not make a file of its own and rename it.)
    fn check_named(&self) -> Result<(), String> {
        let made = self.file.metadata().map_err(|e| e.to_string())?;
        let named = fs::symlink_metadata(self.path);
        if named.is_ok_and(|named| (named.dev(), named.ino()) == (made.dev(), made.ino())) {
            return Ok(());
        }
        Err(format!(
            "the remux was replaced while it was checked: {} is not the file apply made",
            self.path.display()
        ))
    }

    /// Remove the remux of an apply that failed: the file made here alone. What someone else put
    /// at its name is not ours to remove.
    fn remove(&self) {
        if self.check_named().is_ok() {
            let _ = fs::remove_file(self.path);
        }
    }
}

/// How many times [`create_remux`] makes the file while something else takes its name.
const CREATE_TRIES: usize = 3;

/// Make the remux's file at `path`, new and empty, and keep it open for the swap ([`Made`]). A
/// file there already is what an apply that was killed left ([`leftover`]): removed, not written
/// over, so that the file is one made here whatever names that one had, and an mkvmerge that
/// outlived its apply writes on into that file and not this one. Anything else at the name, a
/// link or a directory, is no leftover of ours: it stays, and fails the file.
#[cfg(not(target_family = "wasm"))]
fn create_remux(path: &Path) -> io::Result<fs::File> {
    for _ in 0..CREATE_TRIES {
        // `create_new` follows no link at the name.
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)
        {
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            made => return made,
        }
        match fs::symlink_metadata(path) {
            Ok(there) if there.is_file() => match fs::remove_file(path) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
                _ => {}
            },
            Ok(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    format!("{} is in the way, and is no file", path.display()),
                ));
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
    }
    Err(io::ErrorKind::AlreadyExists.into())
}

/// Give `file`, which stands as `made` says, the owner, group and mode of the `original` it is to
/// replace: what there is to say of an owner or a group that could not be kept, and whether the
/// mode could be set. Through the open file, never by its name.
#[cfg(not(target_family = "wasm"))]
pub(crate) fn keep_owner_and_mode(
    file: &fs::File,
    made: &fs::Metadata,
    original: &fs::Metadata,
) -> (Option<String>, io::Result<()>) {
    use std::os::unix::fs::PermissionsExt;
    // The owner before the permissions: giving a file away can clear some of its mode bits.
    let unkept = keep_owner(
        (made.uid(), made.gid()),
        (original.uid(), original.gid()),
        |uid, gid| std::os::unix::fs::fchown(file, uid, gid),
    );
    let (bits, unkept) = kept_mode(original.mode(), unkept);
    (
        unkept,
        file.set_permissions(PermissionsExt::from_mode(bits)),
    )
}

/// The mode the remux takes, the original's `mode`, and what there is to say of its owner. Where
/// the owner or the group could not be kept (`unkept` says which), without the original's setuid
/// and setgid bits: they would make the file run as whoever applied, or in their group.
fn kept_mode(mode: u32, unkept: Option<String>) -> (u32, Option<String>) {
    let mode = mode & 0o7777;
    match unkept {
        Some(unkept) if mode & 0o6000 != 0 => (
            mode & !0o6000,
            Some(format!(
                "{unkept}; the original's setuid and setgid bits are left off it"
            )),
        ),
        unkept => (mode, unkept),
    }
}

/// Give the remux, `made` by this user and group, the `original`'s, with `chown`: mkvmerge writes
/// it as whoever runs apply, so under sudo a library's file would come out root's, and unreadable
/// to a media server its mode shuts out. Both when that is allowed (root); else the group alone,
/// which a file's owner may change to a group of their own. What could not be kept is said, and
/// fails nothing: the file is right, and who owns it is the user's to put right.
fn keep_owner(
    made: (u32, u32),
    original: (u32, u32),
    chown: impl Fn(Option<u32>, Option<u32>) -> io::Result<()>,
) -> Option<String> {
    if made == original {
        return None;
    }
    let (user, group) = original;
    let Err(e) = chown(Some(user), Some(group)) else {
        return None;
    };
    // The owner cannot be given away; the group may still be one of ours.
    let mut now = made;
    if made.1 != group && chown(None, Some(group)).is_ok() {
        if made.0 == user {
            return None;
        }
        now.1 = group;
    }
    Some(format!(
        "the fixed file is owned by {}:{} (user:group), not {user}:{group} as the original \
         was: {e}",
        now.0, now.1
    ))
}

/// The link and the rename of [`swap`].
fn replace(
    file: &Path,
    remuxed: &Path,
    kept: Option<&Path>,
    stamp: Option<SourceStamp>,
    link: impl FnOnce(&Path, &Path, Option<SourceStamp>) -> io::Result<()>,
) -> Result<(), String> {
    let swapped = |e| format!("swapping in the remux: {e}");
    // A swap killed between its link and its rename left the original its backup's name already:
    // no earlier backup, but this one, made. It is used as it is, not removed and linked again: an
    // apply this one does not know of (another user's) could be at its rename, and the name would
    // be the only one its original has left.
    let Some(kept) = kept.filter(|kept| !second_name(file, kept)) else {
        check_layout_source(file, stamp)?;
        return fs::rename(remuxed, file).map_err(swapped);
    };
    let backup_error = |e: io::Error| {
        if e.kind() == io::ErrorKind::AlreadyExists {
            format!(
                "{} exists: an earlier backup is never overwritten",
                kept.display()
            )
        } else {
            format!(
                "keeping the original as {}: {e} (--no-backup swaps without one)",
                kept.display()
            )
        }
    };
    if let Some(stamp) = stamp {
        guarded_backup_link(file, kept, stamp, link, backup_error)?;
        return fs::rename(remuxed, file)
            .map_err(|e| format!("{}; {} left untouched", swapped(e), kept.display()));
    }

    // Until the rename, a signal removes the link too: left behind, it would stop every later run
    // as an earlier backup. Linked and registered as one, and renamed (or, failing that, removed)
    // before it is forgotten, with no signal between: after the rename, the link is the only
    // original.
    let unlinking =
        group::create_removing(kept, |kept| link(file, kept, None)).map_err(backup_error)?;
    unlinking.forget_after(|| {
        fs::rename(remuxed, file)
            .inspect_err(|_| {
                let _ = fs::remove_file(kept);
            })
            .map_err(swapped)
    })
}

/// `remuxed` against the original, with `fixed` in place of its tracks, and the original's
/// `languages` as mkvmerge reads them. An error once `cancel` is true while it reads the frames.
fn verify(
    o: &Source,
    remuxed: &Path,
    fixed: &[Fixed],
    full: bool,
    languages: &Languages,
    cancel: &AtomicBool,
) -> Result<Vec<String>, String> {
    let (r2, layout2) =
        mkv::open(remuxed).map_err(|e| format!("reading {}: {e}", remuxed.display()))?;
    let patched: BTreeMap<usize, &[Block]> = fixed
        .iter()
        .map(|f| (f.track.id, f.patched.as_slice()))
        .collect();
    let read = o
        .read
        .iter()
        .map(|(&id, blocks)| (id, blocks.as_slice()))
        .collect();
    let exact = fixed
        .iter()
        .filter(|f| f.output == Output::Mks)
        .map(|f| f.track.id)
        .collect();
    verify::compare_with_scopes(
        verify::File {
            r: &o.r,
            layout: &o.layout,
        },
        verify::File {
            r: &r2,
            layout: &layout2,
        },
        &verify::Planned {
            fixed: &patched,
            exact: &exact,
            scopes: &o.scopes,
        },
        &read,
        languages,
        full,
        cancel,
    )
    .map_err(|e| e.to_string())
}

/// In every mode, the dry run included: what of each fixed track's own tags may not carry over
/// exactly. Tags that cannot be read are said here too, not made the file's failure: a dry run or
/// a check has no use for them (a remux fails on them when it writes the tracks).
fn note_tags(
    r: &crate::ebml::Reader,
    layout: &Layout,
    fixed: &[Fixed],
    out: &mut impl Write,
) -> Result<(), String> {
    let data = match tags_data(r, layout) {
        Ok(Some(data)) => data,
        Ok(None) => return Ok(()),
        Err(e) => return say(out, &format!("note: the file's tags cannot be read: {e}")),
    };
    let (data, base) = data;
    for f in fixed {
        let t = f.track;
        let odd = match remux::track_tags_xml(&data, base, t.uid) {
            Ok((_, odd)) => odd,
            Err(e) => return say(out, &format!("note: the file's tags cannot be read: {e}")),
        };
        if !odd.is_empty() {
            let odd: Vec<&str> = odd.into_iter().collect();
            say(
                out,
                &format!(
                    "note: track {}'s own tags may not carry over exactly: {}",
                    t.id,
                    odd.join("; ")
                ),
            )?;
        }
    }
    Ok(())
}

fn report_exact_events(
    view: &patch::Track,
    edits: &patch::Edits,
    out: &mut impl Write,
) -> io::Result<()> {
    let span = |block: &Block| {
        let Some((start, end)) = shift::scope_bounds(block, view.scale, view.default_duration)
        else {
            return "unknown times".into();
        };
        format!(
            "{} – {}",
            exact::exact(i128::from(start)),
            end.map_or_else(|| "unknown end".into(), |end| exact::exact(i128::from(end)))
        )
    };
    let text = |payload: &[u8]| text_of(view.kind, &subs::c_string(payload)).to_owned();
    for (i, old) in view.blocks.iter().enumerate() {
        let moved = edits.times.get(&i);
        let changed = edits.changed.get(&i);
        let added = edits.added.get(&i);
        let removed = edits.removed.contains(&i);
        if moved.is_none() && changed.is_none() && added.is_none() && !removed {
            continue;
        }
        let (timestamp, duration) = moved.copied().unwrap_or((old.timestamp, old.duration));
        let new = Block {
            timestamp,
            duration,
            ..old.clone()
        };
        let id = view.id;
        let old_span = span(old);
        let old_text = text(&old.payload);
        if removed {
            writeln!(out, "    track {id}: {old_span}  {old_text} (removed)")?;
        } else if moved.is_some() || changed.is_some() {
            let times = if moved.is_some() {
                format!("{old_span} → {}", span(&new))
            } else {
                old_span
            };
            writeln!(out, "    track {id}: {times}  {old_text}")?;
            if let Some(payload) = changed {
                writeln!(out, "         now: {}", text(payload))?;
            }
        }
        if let Some(added) = added {
            for payload in added.before.iter().chain(&added.after) {
                writeln!(
                    out,
                    "    track {id}: {}  {} (added)",
                    span(&new),
                    text(payload)
                )?;
            }
        }
    }
    Ok(())
}

/// Report each exceptional output choice once, including in a dry run.
fn note_outputs(fixed: &[Fixed], out: &mut impl Write) -> Result<(), String> {
    for f in fixed {
        let id = f.track.id;
        match f.output {
            Output::Text(exact::Early::NONE) => {}
            Output::Text(exact::Early { ms }) => say(
                out,
                &format!(
                    "track {id}: every time is {ms} ms past the centisecond: its .{} is written {ms} ms early and remuxed with --sync 0:{ms}",
                    f.kind.extension()
                ),
            )?,
            Output::Mks => say(
                out,
                &format!("track {id}: writing exact .mks to keep its millisecond ASS times"),
            )?,
        }
    }
    Ok(())
}

/// The data and offset of the file's Tags element, the one its index leads to (mkvmerge writes one).
fn tags_data(r: &crate::ebml::Reader, layout: &Layout) -> Result<Option<(Vec<u8>, u64)>, String> {
    let Some(at) = layout.tags_at else {
        return Ok(None);
    };
    let h = r.header_at(at).map_err(|e| e.to_string())?;
    Ok(Some((r.data(&h).map_err(|e| e.to_string())?, h.data_start)))
}

/// One indented line of a file's report.
fn say(out: &mut impl Write, line: &str) -> Result<(), String> {
    writeln!(out, "  {line}").map_err(|e| e.to_string())
}

/// What a file that is a symlink is told: the swap renames the remux over the link, so the fixed
/// file is a copy in the link's place and the file the link led to is not fixed. Said, since a
/// library of links otherwise fills with copies unannounced; where the fixed file should go
/// instead is not apply's to decide.
fn symlink_note(file: &Path) -> Option<String> {
    let target = fs::read_link(file).ok()?;
    let target = target.display();
    Some(format!(
        "a symlink to {target}: the fixed file takes the link's place, and {target} stays as it is"
    ))
}

/// A file swapped in: how it was checked, where its original is kept, and what the swap had to
/// say ([`swap`]).
fn say_swapped(
    out: &mut impl Write,
    full: bool,
    kept: Option<&Path>,
    notes: &[String],
) -> Result<(), String> {
    let kept = kept.map_or("no backup kept".into(), |b| {
        format!("backup: {}", b.display())
    });
    let how = quick_or_full(full);
    say(out, &format!("remuxed, verified ({how}), swapped; {kept}"))?;
    notes.iter().try_for_each(|note| say(out, note))
}

/// What a re-spaced karaoke row's letters did, the counts that are not zero.
fn letter_counts(r: &patch::KaraokeRow) -> String {
    let counts = [
        (r.changed, "changed"),
        (r.added, "added"),
        (r.removed, "removed"),
        (r.moved, "moved"),
    ];
    let said: Vec<String> = counts
        .iter()
        .filter(|(n, _)| *n > 0)
        .map(|(n, done)| format!("{n} {done}"))
        .collect();
    said.join(", ")
}

/// A karaoke fix's status: for one row, how much it grew and which widths were guesses. Rows of
/// one fix in two tracks can grow by different widths and guess different letters, so a fix of
/// several says only how many, and each row is said under it ([`row_respaced`]).
fn respaced(rows: &[patch::RespacedRow]) -> String {
    match rows {
        [one] => format!("karaoke {}: check it (review, o)", growth_said(one)),
        many => format!(
            "karaoke re-spaced in {} rows: check it (review, o)",
            many.len()
        ),
    }
}

/// One row of a karaoke fix of several, as the report says it under the fix: where the row is, to
/// find it, and its own growth and guesses.
fn row_respaced(kind: Kind, r: &patch::RespacedRow) -> String {
    format!(
        "track {} at {}: {}",
        r.track,
        time(kind, r.start_ms),
        growth_said(r)
    )
}

/// How much a row grew and which of its widths were guesses, one wording for a fix's status and
/// for each row under it, so the two read alike.
fn growth_said(r: &patch::RespacedRow) -> String {
    let quoted: Vec<String> = r.guessed.chars().map(|c| format!("\"{c}\"")).collect();
    let guess = match quoted.as_slice() {
        [] => String::new(),
        [one] => format!(" (width of {one} guessed)"),
        many => format!(" (widths of {} guessed)", many.join(", ")),
    };
    format!("re-spaced by {:+} px{guess}", r.px)
}

/// What a fix came to, as its line ends.
fn status(outcome: &Outcome) -> String {
    match outcome {
        Outcome::Patched => "ok".to_string(),
        Outcome::Respaced { rows } => respaced(rows),
        Outcome::Shifted { events: 1, .. } => "ok (1 event moved)".into(),
        Outcome::Shifted { events, .. } => format!("ok ({events} events moved)"),
        Outcome::Retimed {
            events,
            skipped,
            paired_events,
        } => {
            let mut parts = vec![format!(
                "{events} {}",
                if *events == 1 {
                    "cue moved"
                } else {
                    "cues moved"
                }
            )];
            if *skipped > 0 {
                parts.push(format!("{skipped} skipped"));
            }
            if *paired_events > 0 {
                parts.push(format!("{paired_events} paired"));
            }
            format!("ok ({})", parts.join(", "))
        }
        Outcome::AlreadyApplied => "already applied".into(),
        Outcome::ByHand(why) => format!("by hand: {why}"),
        Outcome::NotFound => "not found: the file changed since the scan".into(),
    }
}

/// A timing finding's fix.
fn timing_fix(f: &Finding) -> &store::TimingFix {
    f.timing.as_ref().expect("a timing finding has its fix")
}

/// A time as the track writes it: centiseconds for ASS and SSA, milliseconds for SRT.
fn time(kind: Kind, ms: i64) -> String {
    match kind {
        Kind::Ass | Kind::Ssa => timestamp(ms),
        Kind::Srt => crate::text::timestamp_ms(ms),
    }
}

/// A recorded line under a timing fix, at its recorded times: `left where it is: 0:01:02.03 –
/// 0:01:04.05  Text`.
fn line_said(kind: Kind, what: &str, l: &store::LineRef) -> String {
    let (start, end) = (time(kind, l.start_ms), time(kind, l.end_ms));
    format!("{what}: {start} – {end}  {}", line_text(kind, &l.raw))
}

/// A recorded line's text.
fn line_text(kind: Kind, raw: &str) -> &str {
    shift::fields_and_text(kind, raw).1
}

fn quick_or_full(full: bool) -> &'static str {
    if full { "full" } else { "quick" }
}

fn differs(remuxed: &Path, diffs: &[String]) -> String {
    format!(
        "{} differs from the original: {}",
        remuxed.display(),
        diffs.join("; ")
    )
}

/// An event's text: its Text field for ASS and SSA.
fn text_of(kind: Kind, payload: &str) -> &str {
    crate::text::text_field(kind, payload).map_or(payload, |at| &payload[at..])
}

/// The directory `file` is in: `.` for a bare file name, whose parent is "" (which statvfs, for
/// one, refuses).
fn dir_of(file: &Path) -> &Path {
    file.parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
}

/// Make `dir`, a folder of subcheck's own in the state directory, and those above it that are
/// missing. One made as root is given the owner of the folder it is in: under sudo the state
/// directory can be the user's own, and a folder of root's there would refuse every later apply of
/// theirs.
#[cfg(not(target_family = "wasm"))]
fn state_folder(dir: &Path) -> io::Result<()> {
    if !rustix::process::geteuid().is_root() {
        return fs::create_dir_all(dir);
    }
    state_folder_with(dir, &|made, uid, gid| {
        std::os::unix::fs::fchown(made, Some(uid), Some(gid))
    })
}

/// How a folder is opened to make another in it, or to give it away.
#[cfg(not(target_family = "wasm"))]
const FOLDER: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::CLOEXEC);

/// [`state_folder`] as root, giving each folder it makes to a user and group with `chown`.
///
/// The user can write in these folders while root works in them, and could swap one between two
/// uses of its path for a folder of root's, to be given that. So the folder above is opened once,
/// and the new one is made and opened in it, and takes its owner, through that descriptor: whatever
/// folder it turns out to be, what is made there goes to no one but its owner.
#[cfg(not(target_family = "wasm"))]
fn state_folder_with(
    dir: &Path,
    chown: &dyn Fn(&fs::File, u32, u32) -> io::Result<()>,
) -> io::Result<()> {
    let missing: Vec<&Path> = dir
        .ancestors()
        .take_while(|d| !d.as_os_str().is_empty() && !d.is_dir())
        .collect();
    for folder in missing.into_iter().rev() {
        // A `..` has none, and is there once the folder before it is.
        let Some(name) = folder.file_name() else {
            continue;
        };
        let none = rustix::fs::Mode::empty();
        let above = fs::File::from(rustix::fs::open(dir_of(folder), FOLDER, none)?);
        match rustix::fs::mkdirat(&above, name, rustix::fs::Mode::from_raw_mode(0o777)) {
            // Another apply made it meanwhile, and gives it its owner.
            Err(Errno::EXIST) if folder.is_dir() => {}
            Err(e) => return Err(e.into()),
            Ok(()) => give_folder(&above, name, chown),
        }
    }
    Ok(())
}

/// Give the folder just made as `name` in `above` to the owner of `above`, if it is still the one
/// at the name: no link is followed, and one that is not this user's, or has something in it, is
/// not the one made. An empty folder of root's put there instead costs nothing: the owner of
/// `above` could remove it and make their own. An owner that cannot be set fails nothing: the
/// folder serves this apply as it is.
#[cfg(not(target_family = "wasm"))]
fn give_folder(
    above: &fs::File,
    name: &OsStr,
    chown: &dyn Fn(&fs::File, u32, u32) -> io::Result<()>,
) {
    let flags = FOLDER | OFlags::NOFOLLOW;
    let made = rustix::fs::openat(above, name, flags, rustix::fs::Mode::empty());
    let (Ok(made), Ok(owner)) = (made.map(fs::File::from), above.metadata()) else {
        return;
    };
    let ours = made
        .metadata()
        .is_ok_and(|m| m.uid() == rustix::process::geteuid().as_raw());
    let empty = || {
        rustix::fs::Dir::read_from(&made).is_ok_and(|mut entries| {
            entries.all(|e| e.is_ok_and(|e| matches!(e.file_name().to_bytes(), b"." | b"..")))
        })
    };
    if ours && empty() {
        let _ = chown(&made, owner.uid(), owner.gid());
    }
}

/// Bytes free to an ordinary user in the filesystem holding `dir`; `None` when it cannot be told.
#[cfg(not(target_family = "wasm"))]
fn free_space(dir: &Path) -> Option<u64> {
    free_blocks(dir).map(|(blocks, size)| blocks.saturating_mul(size))
}

/// The blocks free to an ordinary user in the filesystem holding `dir`, and their size.
///
/// On macOS from statfs: its statvfs casts statfs's 64-bit block counts to 32 bits, so with 2^32
/// blocks or more free (16 TiB at 4 KiB) it tells only the remainder.
#[cfg(not(target_family = "wasm"))]
fn free_blocks(dir: &Path) -> Option<(u64, u64)> {
    #[cfg(target_os = "macos")]
    let free = {
        let s = rustix::fs::statfs(dir).ok()?;
        (s.f_bavail, u64::from(s.f_bsize))
    };
    #[cfg(not(target_os = "macos"))]
    let free = {
        let s = rustix::fs::statvfs(dir).ok()?;
        (s.f_bavail, s.f_frsize)
    };
    Some(free)
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    #[test]
    fn a_bare_file_name_is_in_the_current_directory() {
        assert_eq!(dir_of(Path::new("ep01.mkv")), Path::new("."));
        assert_eq!(dir_of(Path::new("s1/ep01.mkv")), Path::new("s1"));
        assert_eq!(dir_of(Path::new("/m/ep01.mkv")), Path::new("/m"));
        assert!(free_space(dir_of(Path::new("ep01.mkv"))).is_some());
    }

    #[test]
    fn a_folder_made_in_the_state_directory_goes_to_the_owner_of_the_one_it_is_in() {
        let dir = tempfile::tempdir().unwrap();
        let owner = fs::metadata(dir.path()).unwrap();
        let locks = dir.path().join("state/subcheck/locks");
        let given = std::cell::RefCell::new(Vec::new());
        let make = |refused: bool| {
            state_folder_with(&locks, &|made, uid, gid| {
                assert_eq!((uid, gid), (owner.uid(), owner.gid()));
                given.borrow_mut().push(made.metadata().unwrap().ino());
                if refused {
                    return Err(io::ErrorKind::PermissionDenied.into());
                }
                Ok(())
            })
        };
        let ino = |path: &Path| fs::metadata(path).unwrap().ino();
        make(false).unwrap();
        let folders = [
            locks.parent().unwrap().parent().unwrap(),
            locks.parent().unwrap(),
            &locks,
        ];
        assert_eq!(given.take(), folders.map(ino));
        // One that is there keeps the owner it has.
        make(false).unwrap();
        assert_eq!(given.take(), [] as [u64; 0]);
        // An owner that cannot be set is no failure, and something else at the name is one.
        fs::remove_dir(&locks).unwrap();
        make(true).unwrap();
        assert!(locks.is_dir());
        fs::remove_dir(&locks).unwrap();
        fs::write(&locks, "no folder").unwrap();
        assert!(make(false).is_err());
    }

    #[test]
    fn only_the_folder_just_made_is_given_away() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path().join("state");
        fs::create_dir(&state).unwrap();
        let above = fs::File::open(&state).unwrap();
        let ino = |path: &Path| fs::metadata(path).unwrap().ino();
        let given = |name: &str| {
            let to = std::cell::Cell::new(None);
            give_folder(&above, OsStr::new(name), &|made, _, _| {
                to.set(Some(made.metadata().unwrap().ino()));
                Ok(())
            });
            to.get()
        };
        for name in ["made", "used", "target", "theirs"] {
            fs::create_dir(state.join(name)).unwrap();
        }
        assert_eq!(given("made"), Some(ino(&state.join("made"))));
        // What the user can put at the name instead: a folder in use, a link to another, a file.
        fs::write(state.join("used/file"), "").unwrap();
        std::os::unix::fs::symlink(state.join("target"), state.join("link")).unwrap();
        fs::write(state.join("file"), "").unwrap();
        for name in ["used", "link", "file", "missing"] {
            assert_eq!(given(name), None, "{name}");
        }
        if rustix::process::geteuid().is_root() {
            std::os::unix::fs::chown(state.join("theirs"), Some(1234), None).unwrap();
            assert_eq!(given("theirs"), None);
        }
        // Or at the folder above's: the new folder is the one in the folder that was opened.
        let (moved, other) = (dir.path().join("moved"), dir.path().join("other"));
        fs::rename(&state, &moved).unwrap();
        fs::create_dir_all(other.join("made")).unwrap();
        std::os::unix::fs::symlink(&other, &state).unwrap();
        assert_eq!(given("made"), Some(ino(&moved.join("made"))));
    }

    #[test]
    fn free_space_is_told_for_a_directory_and_not_for_a_missing_one() {
        let dir = tempfile::tempdir().unwrap();
        // Some: a full filesystem has 0 bytes free, and that is told too.
        assert!(free_space(dir.path()).is_some());
        assert_eq!(free_space(&dir.path().join("missing")), None);
    }

    // Where rustix has statfs, to read the truth from.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    #[ignore = "needs SUBCHECK_BIG_VOLUME, a volume with 2^32 blocks or more free"]
    fn free_blocks_past_2_to_the_32_are_told_whole() {
        // Past 2^32 blocks free, macOS's statvfs tells only the remainder. No CI runner has such a
        // volume (a sparse disk image tells its host's free space as its own), so run it by hand:
        // SUBCHECK_BIG_VOLUME=<dir> cargo test --lib free_blocks_past -- --ignored
        let dir = std::env::var_os("SUBCHECK_BIG_VOLUME")
            .filter(|v| !v.is_empty())
            .expect("SUBCHECK_BIG_VOLUME names no directory");
        let dir = Path::new(&dir);
        let s = rustix::fs::statfs(dir).unwrap_or_else(|e| panic!("{}: {e}", dir.display()));
        let told = s.f_bavail;
        assert!(
            told >= 1 << 32,
            "{}: statfs tells {told} blocks of {} bytes free, fewer than 2^32",
            dir.display(),
            s.f_bsize
        );
        let (blocks, _) = free_blocks(dir).expect("free blocks");
        assert!(
            blocks >= 1 << 32,
            "{}: {blocks} blocks free against statfs's {told}: truncated to 32 bits",
            dir.display()
        );
    }

    #[test]
    fn files_go_in_the_order_the_scan_checked_them() {
        let finding = |id, file: &str| Finding {
            id,
            file: file.into(),
            style: String::new(),
            original: String::new(),
            suggestion: String::new(),
            reason: String::new(),
            source: "llm".into(),
            occurrences: vec![],
            before: vec![],
            after: vec![],
            timing: None,
            retime: None,
        };
        let record = |path: &str| store::FileRecord {
            path: path.into(),
            size: 0,
            mtime: jiff::Timestamp::UNIX_EPOCH,
            error: None,
            tracks: vec![],
            lines: 0,
            truncated: None,
            checks: vec![],
        };
        // A typo in b found first, then a's timing, added by a later `scan --run`.
        let run = store::Run {
            files: vec![record("a.mkv"), record("b.mkv")],
            findings: vec![
                finding(1, "b.mkv"),
                finding(2, "a.mkv"),
                finding(3, "c.mkv"),
            ],
            ..store::Run::default()
        };
        let typos = [Fix {
            finding: &run.findings[0],
            text: String::new(),
            layout: None,
        }];
        let timing = [&run.findings[1], &run.findings[2]];
        assert_eq!(
            with_fixes(&run, &typos, &timing, &[]),
            ["a.mkv", "b.mkv", "c.mkv"]
        );
    }

    #[test]
    fn a_shift_says_how_many_events_it_moves() {
        let shifted = |events| Outcome::Shifted {
            events,
            cut: vec![],
        };
        assert_eq!(status(&shifted(1)), "ok (1 event moved)");
        assert_eq!(status(&shifted(2)), "ok (2 events moved)");
    }

    #[test]
    fn a_line_cut_short_at_the_start_is_said_at_its_recorded_times() {
        let l = store::LineRef {
            raw: "0,Default,,0,0,0,,Early.".into(),
            start_ms: 2500,
            end_ms: 5000,
        };
        assert_eq!(
            line_said(Kind::Ass, "cut short at 0:00", &l),
            "cut short at 0:00: 0:00:02.50 – 0:00:05.00  Early."
        );
    }

    #[test]
    fn a_karaoke_rows_counts_leave_out_the_zeros() {
        let row = |changed, added, removed, moved| patch::KaraokeRow {
            track: 3,
            blocks: vec![],
            was: String::new(),
            now: String::new(),
            changed,
            added,
            removed,
            moved,
        };
        assert_eq!(letter_counts(&row(1, 0, 0, 0)), "1 changed");
        assert_eq!(letter_counts(&row(0, 1, 0, 12)), "1 added, 12 moved");
        assert_eq!(
            letter_counts(&row(2, 0, 1, 3)),
            "2 changed, 1 removed, 3 moved"
        );
    }

    /// A re-spaced row at 5 s in `track`, `px` wider, the widths of `guessed` guessed.
    fn grown(track: usize, px: i64, guessed: &str) -> patch::RespacedRow {
        patch::RespacedRow {
            track,
            start_ms: 5000,
            px,
            guessed: guessed.into(),
        }
    }

    #[test]
    fn a_karaoke_fix_of_one_row_says_how_much_it_grew_and_what_was_guessed() {
        let one = |px, guessed| {
            status(&Outcome::Respaced {
                rows: vec![grown(3, px, guessed)],
            })
        };
        assert_eq!(
            one(29, ""),
            "karaoke re-spaced by +29 px: check it (review, o)"
        );
        assert_eq!(
            one(20, "h"),
            "karaoke re-spaced by +20 px (width of \"h\" guessed): check it (review, o)"
        );
        assert_eq!(
            one(-24, "qz"),
            "karaoke re-spaced by -24 px (widths of \"q\", \"z\" guessed): check it (review, o)"
        );
    }

    #[test]
    fn a_karaoke_fix_of_several_rows_says_each_rows_growth_and_guesses_under_its_status() {
        // The line in track 2, and on two layers in track 3, whose style shows no h.
        let several = Outcome::Respaced {
            rows: vec![grown(2, 20, ""), grown(3, 26, "h"), grown(3, 26, "h")],
        };
        let one = Outcome::Respaced {
            rows: vec![grown(2, 20, "")],
        };
        let finding = |id, original: &str, track| Finding {
            id,
            file: "a.mkv".into(),
            style: "OP".into(),
            original: original.into(),
            suggestion: String::new(),
            reason: String::new(),
            source: "llm".into(),
            occurrences: vec![crate::text::Occurrence {
                track,
                start_ms: 5000,
                end_ms: 7000,
            }],
            before: vec![],
            after: vec![],
            timing: None,
            retime: None,
        };
        let (two_tracks, one_track) = (finding(1, "go troug", 2), finding(2, "go fa", 2));
        let fixes = [
            Fix {
                finding: &two_tracks,
                text: "go trough".into(),
                layout: None,
            },
            Fix {
                finding: &one_track,
                text: "go far".into(),
                layout: None,
            },
        ];
        let plan = patch::Plan {
            outcomes: vec![(1, several), (2, one)],
            ..patch::Plan::default()
        };
        let view = |id| patch::Track {
            id,
            kind: Kind::Ass,
            blocks: &[],
            header: b"",
            scale: 1_000_000,
            default_duration: None,
            timing: patch::Timing::AsScanned,
            encodings: &[],
            exact_source: None,
            writable: Ok(Output::Text(exact::Early::NONE)),
        };
        let views = [view(2), view(3)];
        // Made or only shown, each row is one to check.
        let modes = [
            Mode::DryRun,
            Mode::Apply {
                backup: true,
                full: false,
            },
        ];
        for mode in &modes {
            let job = Job {
                path: Path::new("a.mkv"),
                name: "a".into(),
                fixes: &fixes,
                timing: &[],
                retimes: &[],
                applied_retimes: &[],
                mode,
                karaoke: true,
                state: Path::new("state"),
                mkvmerge: OsStr::new("mkvmerge"),
                version: None,
                report: &|_| {},
                cancel: &NEVER_CANCELLED,
            };
            let mut out = Vec::new();
            job.report(&plan, &views, None, &mut out).unwrap();
            assert_eq!(
                String::from_utf8(out).unwrap(),
                concat!(
                    "  0:00:05.00  troug → trough  karaoke re-spaced in 3 rows: check it (review, o)\n",
                    "    track 2 at 0:00:05.00: re-spaced by +20 px\n",
                    "    track 3 at 0:00:05.00: re-spaced by +26 px (width of \"h\" guessed)\n",
                    "    track 3 at 0:00:05.00: re-spaced by +26 px (width of \"h\" guessed)\n",
                    "  0:00:05.00  fa → far  karaoke re-spaced by +20 px: check it (review, o)\n",
                ),
                "{mode:?}"
            );
        }
    }

    #[test]
    fn files_of_one_name_get_names_no_other_file_has() {
        assert_eq!(
            track_names(&["/a/E01.mkv", "/b/E01.mkv", "/c/E01.2.mkv", "/d/E02.mkv"]),
            ["E01.1", "E01.3", "E01.2", "E02"]
        );
    }

    #[test]
    fn a_backup_that_turned_up_meanwhile_is_never_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let (file, remuxed, kept) = (
            dir.path().join("a.mkv"),
            dir.path().join(".a.mkv.subcheck"),
            dir.path().join("a.mkv.orig"),
        );
        std::fs::write(&file, "original").unwrap();
        std::fs::write(&remuxed, "remux").unwrap();
        std::fs::write(&kept, "an earlier backup").unwrap();
        let err = swap(&file, &made(&remuxed), Some(&kept), None, link_source).unwrap_err();
        assert!(
            err.ends_with("exists: an earlier backup is never overwritten"),
            "{err}"
        );
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "original");
        assert_eq!(std::fs::read_to_string(&kept).unwrap(), "an earlier backup");
        // Without one there, the original is kept and the remux takes its place.
        std::fs::remove_file(&kept).unwrap();
        swap(&file, &made(&remuxed), Some(&kept), None, link_source).unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "remux");
        assert_eq!(std::fs::read_to_string(&kept).unwrap(), "original");
        assert!(!remuxed.exists());
    }

    /// A folder with an original, its remux, and where its backup goes.
    fn to_swap() -> (tempfile::TempDir, PathBuf, PathBuf, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.mkv");
        let (remuxed, kept) = (remux_path(&file), backup_path(&file));
        fs::write(&file, "original").unwrap();
        fs::write(&remuxed, "remux").unwrap();
        (dir, file, remuxed, kept)
    }

    /// The remux at `path`, as the apply that made it holds it.
    fn made(path: &Path) -> Made<'_> {
        let file = fs::OpenOptions::new().write(true).open(path).unwrap();
        Made { path, file }
    }

    #[test]
    fn the_remux_is_flushed_before_it_takes_the_name_and_the_directory_after() {
        for backup in [true, false] {
            let (_dir, file, remuxed, kept) = to_swap();
            let flushed = std::cell::RefCell::new(Vec::new());
            let notes = swap_flushing(
                &file,
                &made(&remuxed),
                backup.then_some(kept.as_path()),
                None,
                link_source,
                &|f| {
                    // Still beside the original, which has its name and no backup yet.
                    assert!(f.metadata().unwrap().is_file());
                    assert_eq!(fs::read_to_string(&file).unwrap(), "original");
                    assert!(remuxed.exists() && !kept.exists());
                    flushed.borrow_mut().push("file");
                    flush(f)
                },
                &|d| {
                    assert!(d.metadata().unwrap().is_dir());
                    assert_eq!(fs::read_to_string(&file).unwrap(), "remux");
                    assert_eq!(kept.exists(), backup);
                    flushed.borrow_mut().push("directory");
                    flush(d)
                },
            )
            .unwrap();
            assert_eq!(*flushed.borrow(), ["file", "directory"], "backup: {backup}");
            assert_eq!(notes, Vec::<String>::new());
        }
    }

    #[test]
    fn a_remux_that_cannot_be_flushed_is_not_swapped_in() {
        let (_dir, file, remuxed, kept) = to_swap();
        let err = swap_flushing(
            &file,
            &made(&remuxed),
            Some(&kept),
            None,
            link_source,
            &|_| Err(io::Error::from_raw_os_error(libc::EIO)),
            &|_| panic!("the directory is flushed only after a swap"),
        )
        .unwrap_err();
        assert!(err.starts_with("flushing the remux to the disk: "), "{err}");
        assert_eq!(fs::read_to_string(&file).unwrap(), "original");
        assert!(!kept.exists());
        // Left for apply to remove, as after a check that failed.
        assert_eq!(fs::read_to_string(&remuxed).unwrap(), "remux");
    }

    #[test]
    fn a_filesystem_with_no_flush_to_make_still_swaps() {
        let (_dir, file, remuxed, kept) = to_swap();
        let refused = |_: &fs::File| Err(io::Error::from_raw_os_error(libc::EINVAL));
        let notes = swap_flushing(
            &file,
            &made(&remuxed),
            Some(&kept),
            None,
            link_source,
            &refused,
            &refused,
        )
        .unwrap();
        assert_eq!(notes, Vec::<String>::new());
        assert_eq!(fs::read_to_string(&file).unwrap(), "remux");
        assert_eq!(fs::read_to_string(&kept).unwrap(), "original");
    }

    #[test]
    fn a_directory_that_cannot_be_flushed_is_said_of_a_file_that_is_swapped() {
        let (dir, file, remuxed, kept) = to_swap();
        let notes = swap_flushing(
            &file,
            &made(&remuxed),
            Some(&kept),
            None,
            link_source,
            &flush,
            &|_| Err(io::Error::from_raw_os_error(libc::EIO)),
        )
        .unwrap();
        assert_eq!(notes.len(), 1, "{notes:?}");
        assert!(
            notes[0].starts_with(&format!(
                "{} could not be flushed to the disk (",
                dir.path().display()
            )) && notes[0].ends_with("): a power cut now could undo the swap"),
            "{notes:?}"
        );
        assert_eq!(fs::read_to_string(&file).unwrap(), "remux");
        assert_eq!(fs::read_to_string(&kept).unwrap(), "original");
    }

    #[test]
    fn only_a_flush_the_filesystem_cannot_make_is_let_go() {
        for code in [libc::EINVAL, libc::ENOTSUP, libc::ENOSYS, libc::ENOTTY] {
            assert!(no_flush(&io::Error::from_raw_os_error(code)), "{code}");
        }
        for code in [libc::EIO, libc::ENOSPC, libc::EDQUOT, libc::EROFS] {
            assert!(!no_flush(&io::Error::from_raw_os_error(code)), "{code}");
        }
        assert!(!no_flush(&io::Error::other("no code")));
    }

    #[test]
    fn a_remux_keeps_the_originals_permissions_though_they_forbid_writing() {
        let (_dir, file, remuxed, kept) = to_swap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o444)).unwrap();
        swap(&file, &made(&remuxed), Some(&kept), None, link_source).unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), "remux");
        assert_eq!(
            fs::metadata(&file).unwrap().permissions().mode() & 0o777,
            0o444
        );
    }

    #[test]
    fn a_remux_takes_the_originals_owner_and_group_when_root_applies() {
        if !rustix::process::geteuid().is_root() {
            eprintln!("skipped: only root can give a file away");
            return;
        }
        let (_dir, file, remuxed, kept) = to_swap();
        std::os::unix::fs::chown(&file, Some(12_345), Some(23_456)).unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o640)).unwrap();
        let notes = swap(&file, &made(&remuxed), Some(&kept), None, link_source).unwrap();
        assert_eq!(notes, Vec::<String>::new());
        let swapped = fs::metadata(&file).unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), "remux");
        assert_eq!((swapped.uid(), swapped.gid()), (12_345, 23_456));
        assert_eq!(swapped.permissions().mode() & 0o7777, 0o640);
    }

    /// What [`keep_owner`] says and asks of a `chown` that allows what `allowed` does, given the
    /// user it is asked to set.
    #[allow(clippy::type_complexity)] // a call's two arguments, as they are
    fn kept_owner(
        made: (u32, u32),
        original: (u32, u32),
        allowed: fn(Option<u32>) -> bool,
    ) -> (Option<String>, Vec<(Option<u32>, Option<u32>)>) {
        let calls = std::cell::RefCell::new(Vec::new());
        let note = keep_owner(made, original, |uid, gid| {
            calls.borrow_mut().push((uid, gid));
            if allowed(uid) {
                Ok(())
            } else {
                Err(io::Error::from_raw_os_error(libc::EPERM))
            }
        });
        (note, calls.into_inner())
    }

    #[test]
    fn an_owner_that_cannot_be_kept_is_said_and_the_group_kept_where_it_can_be() {
        let root: fn(Option<u32>) -> bool = |_| true;
        let own_group_only: fn(Option<u32>) -> bool = |uid| uid.is_none();
        let nothing: fn(Option<u32>) -> bool = |_| false;

        // The same already: nothing is asked.
        assert_eq!(
            kept_owner((1000, 1000), (1000, 1000), nothing),
            (None, vec![])
        );
        // Root gives it away whole.
        assert_eq!(
            kept_owner((0, 0), (997, 995), root),
            (None, vec![(Some(997), Some(995))])
        );
        // Our own file in another group of ours: the group alone, and nothing to say.
        assert_eq!(
            kept_owner((1000, 1000), (1000, 995), own_group_only),
            (None, vec![(Some(1000), Some(995)), (None, Some(995))])
        );
        // Someone else's file in a group of ours: the group is kept, the owner said.
        let (note, _) = kept_owner((1000, 1000), (997, 995), own_group_only);
        let note = note.unwrap();
        assert!(
            note.starts_with(
                "the fixed file is owned by 1000:995 (user:group), not 997:995 as the original \
                 was: "
            ),
            "{note}"
        );
        // Neither.
        let (note, calls) = kept_owner((1000, 1000), (997, 995), nothing);
        let note = note.unwrap();
        assert!(
            note.starts_with("the fixed file is owned by 1000:1000 (user:group), not 997:995 "),
            "{note}"
        );
        assert_eq!(calls.len(), 2);
        // Only the owner differs: no second try, which could change nothing.
        let (note, calls) = kept_owner((1000, 995), (997, 995), nothing);
        assert!(note.unwrap().contains("owned by 1000:995"));
        assert_eq!(calls, [(Some(997), Some(995))]);
    }

    #[test]
    fn the_setuid_and_setgid_bits_go_only_with_the_owner_and_group_they_were_for() {
        // Kept whole with its owner, or with nothing of them to lose.
        assert_eq!(kept_mode(0o106_755, None), (0o6755, None));
        assert_eq!(
            kept_mode(0o644, Some("unkept".into())),
            (0o644, Some("unkept".into()))
        );
        // Not on a file that is now someone else's.
        for (mode, left) in [(0o4755, 0o755), (0o2664, 0o664), (0o7777, 0o1777)] {
            assert_eq!(
                kept_mode(mode, Some("unkept".into())),
                (
                    left,
                    Some("unkept; the original's setuid and setgid bits are left off it".into())
                )
            );
        }
    }

    /// Who owns `path`, and its mode.
    fn owner_and_mode(path: &Path) -> (u32, u32, u32) {
        let meta = fs::symlink_metadata(path).unwrap();
        (meta.uid(), meta.gid(), meta.mode())
    }

    /// A folder to swap in, the original another user's where the test can make it so (as root:
    /// then the swap gives the remux away), and a file of someone else's that no swap may touch.
    fn to_swap_beside_theirs() -> (tempfile::TempDir, PathBuf, PathBuf, PathBuf, PathBuf) {
        let (dir, file, remuxed, kept) = to_swap();
        if rustix::process::geteuid().is_root() {
            std::os::unix::fs::chown(&file, Some(12_345), Some(23_456)).unwrap();
        }
        fs::set_permissions(&file, fs::Permissions::from_mode(0o664)).unwrap();
        let theirs = dir.path().join("theirs");
        fs::write(&theirs, "theirs").unwrap();
        fs::set_permissions(&theirs, fs::Permissions::from_mode(0o600)).unwrap();
        (dir, file, remuxed, kept, theirs)
    }

    #[test]
    fn a_link_put_at_the_remuxs_name_after_the_check_is_not_followed_by_the_swap() {
        let (_dir, file, remuxed, kept, theirs) = to_swap_beside_theirs();
        let (original, before) = (owner_and_mode(&file), owner_and_mode(&theirs));
        let held = made(&remuxed);
        // Whoever may write in the folder, once the check has read the remux.
        fs::remove_file(&remuxed).unwrap();
        std::os::unix::fs::symlink(&theirs, &remuxed).unwrap();
        let err = swap(&file, &held, Some(&kept), None, link_source).unwrap_err();
        assert_eq!(
            err,
            format!(
                "the remux was replaced while it was checked: {} is not the file apply made",
                remuxed.display()
            )
        );
        // Their file is theirs still, with its mode, and nothing is swapped.
        assert_eq!(owner_and_mode(&theirs), before);
        assert_eq!(fs::read_to_string(&theirs).unwrap(), "theirs");
        assert_eq!(fs::read_to_string(&file).unwrap(), "original");
        assert_eq!(owner_and_mode(&file), original);
        assert!(!kept.exists());
        assert!(remuxed.is_symlink());
    }

    #[test]
    fn a_remux_replaced_by_another_file_is_not_swapped_in_whenever_it_was_replaced() {
        for during_the_flush in [false, true] {
            let (_dir, file, remuxed, kept, theirs) = to_swap_beside_theirs();
            let before = owner_and_mode(&theirs);
            let held = made(&remuxed);
            let replace = || fs::rename(&theirs, &remuxed).unwrap();
            if !during_the_flush {
                replace();
            }
            let err = swap_flushing(
                &file,
                &held,
                Some(&kept),
                None,
                link_source,
                &|_| {
                    // The last of what the swap does to the remux before it takes it by name.
                    if during_the_flush {
                        replace();
                    }
                    Ok(())
                },
                &|_| panic!("the directory is flushed only after a swap"),
            )
            .unwrap_err();
            assert!(
                err.starts_with("the remux was replaced while it was checked: "),
                "{err}"
            );
            assert_eq!(owner_and_mode(&remuxed), before);
            assert_eq!(fs::read_to_string(&remuxed).unwrap(), "theirs");
            assert_eq!(fs::read_to_string(&file).unwrap(), "original");
            assert!(!kept.exists());
        }
    }

    #[test]
    fn an_apply_whose_remux_was_replaced_fails_and_leaves_what_replaced_it() {
        use std::cell::RefCell;

        if !crate::test_support::have_mkvmerge() {
            return;
        }
        let (dir, mut store, run) = accepted_typos_run(&["ep01.mkv"]);
        let file = dir.path().join("ep01.mkv");
        let (original, remuxed) = (fs::read(&file).unwrap(), remux_path(&file));
        // mkvmerge, and then another file at the remux's name: as good a remux, so the check
        // finds nothing wrong with it, but not the file apply made.
        let tool = crate::test_support::script(
            dir.path(),
            "replaced-mkvmerge",
            "mkvmerge \"$@\" || exit $?\nif [ \"$2\" = -o ]; then cp \"$3\" \"$3.new\" && mv \"$3.new\" \
             \"$3\"; fi\n",
        );
        let events = RefCell::new(Vec::new());
        run_until(
            &run,
            &mut store,
            dir.path(),
            &Mode::Apply {
                backup: true,
                full: false,
            },
            false,
            tool.as_os_str(),
            &mut Vec::new(),
            &|e| events.borrow_mut().push(e),
            &AtomicBool::new(false),
        )
        .unwrap();
        let events = events.into_inner();
        let why = events.iter().find_map(|e| match e {
            Event::Failed { error, .. } => Some(error.as_str()),
            _ => None,
        });
        assert!(
            why.is_some_and(|why| why.starts_with("the remux was replaced while it was checked: ")),
            "{why:?}"
        );
        assert_eq!(fs::read(&file).unwrap(), original);
        assert!(!backup_path(&file).exists());
        assert!(remuxed.exists(), "it is not apply's to remove");
    }

    #[test]
    fn the_remux_is_made_anew_where_one_was_left_and_nothing_else_there_is_touched() {
        let dir = tempfile::tempdir().unwrap();
        let (remuxed, other) = (dir.path().join(".a.mkv.subcheck"), dir.path().join("other"));
        // None there: made.
        drop(create_remux(&remuxed).unwrap());
        assert_eq!(fs::read_to_string(&remuxed).unwrap(), "");
        // What a killed apply left, here with a second name: removed, not written over.
        fs::write(&remuxed, "a leftover").unwrap();
        fs::hard_link(&remuxed, &other).unwrap();
        let made = create_remux(&remuxed).unwrap();
        assert_eq!(fs::read_to_string(&other).unwrap(), "a leftover");
        assert_eq!(fs::read_to_string(&remuxed).unwrap(), "");
        let (held, named) = (made.metadata().unwrap(), fs::metadata(&remuxed).unwrap());
        assert_eq!((held.ino(), held.nlink()), (named.ino(), 1));
        // A link at the name is not followed, and a directory is no leftover: both stay.
        fs::remove_file(&remuxed).unwrap();
        std::os::unix::fs::symlink(&other, &remuxed).unwrap();
        let err = create_remux(&remuxed).unwrap_err();
        assert!(
            err.to_string().ends_with("is in the way, and is no file"),
            "{err}"
        );
        assert!(remuxed.is_symlink());
        assert_eq!(fs::read_to_string(&other).unwrap(), "a leftover");
        fs::remove_file(&remuxed).unwrap();
        fs::create_dir(&remuxed).unwrap();
        assert!(create_remux(&remuxed).is_err());
        assert!(remuxed.is_dir());
    }

    #[test]
    fn guarded_backup_keeps_a_peer_replacement_without_swapping() {
        guarded_backup_preserves_substitution(false);
    }

    #[test]
    fn guarded_backup_keeps_a_peer_symlink_to_the_same_source() {
        guarded_backup_preserves_substitution(true);
    }

    fn guarded_backup_preserves_substitution(symlink: bool) {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.mkv");
        let remuxed = remux_path(&file);
        let kept = backup_path(&file);
        fs::write(&file, "original").unwrap();
        fs::write(&remuxed, "remux").unwrap();
        let stamp = SourceStamp::read(&file).unwrap();
        let displaced = dir.path().join("displaced");
        let err = swap(
            &file,
            &made(&remuxed),
            Some(&kept),
            Some(stamp),
            |file, link, stamp| {
                link_source(file, link, stamp)?;
                fs::rename(link, &displaced)?;
                if symlink {
                    std::os::unix::fs::symlink(file, link)
                } else {
                    fs::write(link, "peer backup")
                }
            },
        )
        .unwrap_err();
        assert_eq!(fs::read_to_string(&file).unwrap(), "original", "{err}");
        assert_eq!(fs::read_to_string(&remuxed).unwrap(), "remux", "{err}");
        assert!(err.contains("could not verify ownership"), "{err}");
        if symlink {
            assert_eq!(
                fs::read_link(&kept).expect("peer symlink was removed"),
                file
            );
        } else {
            assert_eq!(
                fs::read_to_string(&kept).expect("peer backup was removed"),
                "peer backup"
            );
        }
    }

    #[test]
    fn guarded_backup_probe_keeps_a_peer_replacement() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.mkv");
        let probe = dir.path().join(".a.mkv.subcheck.link");
        fs::write(&file, "original").unwrap();
        let stamp = SourceStamp::read(&file).unwrap();
        let Err(err) = probe_backup(&file, &probe, Some(stamp), |file, link, stamp| {
            link_source(file, link, stamp)?;
            fs::rename(link, dir.path().join("displaced"))?;
            fs::write(link, "peer probe")
        }) else {
            panic!("expected the substituted probe to be rejected");
        };
        assert_eq!(fs::read_to_string(&file).unwrap(), "original", "{err}");
        assert!(err.contains("could not verify ownership"), "{err}");
        assert_eq!(
            fs::read_to_string(&probe).expect("peer probe was removed"),
            "peer probe"
        );
    }

    #[test]
    fn guarded_backup_probe_refuses_a_preexisting_destination() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.mkv");
        let probe = dir.path().join(".a.mkv.subcheck.link");
        fs::write(&file, "original").unwrap();
        fs::write(&probe, "peer probe").unwrap();
        let stamp = SourceStamp::read(&file).unwrap();
        assert!(
            probe_backup(&file, &probe, Some(stamp), link_source).is_err(),
            "a guarded probe must not take over its occupied destination"
        );
        assert_eq!(fs::read_to_string(&probe).unwrap(), "peer probe");
        assert_eq!(fs::read_to_string(&file).unwrap(), "original");
    }

    #[test]
    fn a_probe_an_interrupted_guarded_run_left_is_cleared_when_it_is_the_original() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.mkv");
        let probe = dir.path().join(".a.mkv.subcheck.link");
        fs::write(&file, "original").unwrap();
        // Killed between the probe's link and its removal: the original has two names.
        fs::hard_link(&file, &probe).unwrap();
        let stamp = SourceStamp::read(&file).unwrap();
        assert_eq!(stamp.links, 2);
        let after = probe_backup(&file, &probe, Some(stamp), link_source)
            .unwrap_or_else(|e| panic!("{e}"))
            .expect("a guarded probe gives the stamp to go on from");
        assert!(!probe.exists());
        assert_eq!(after.links, 1);
        check_layout_source(&file, Some(after)).unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), "original");
    }

    #[test]
    fn a_backup_name_an_interrupted_swap_left_on_the_original_is_the_backup_and_no_other_is() {
        let mode = Mode::Apply {
            backup: true,
            full: false,
        };
        for guarded in [true, false] {
            let (_dir, file, remuxed, kept) = to_swap();
            // Killed between the backup's link and the rename: the original has two names.
            fs::hard_link(&file, &kept).unwrap();
            job_for(&file, &mode).preflight(true).unwrap();
            let stamp = guarded.then(|| SourceStamp::read(&file).unwrap());
            swap(&file, &made(&remuxed), Some(&kept), stamp, |_, _, _| {
                panic!("the backup is there: nothing to link")
            })
            .unwrap_or_else(|e| panic!("{e}"));
            assert_eq!(fs::read_to_string(&file).unwrap(), "remux");
            assert_eq!(fs::read_to_string(&kept).unwrap(), "original");
            assert_eq!(fs::metadata(&kept).unwrap().nlink(), 1);
        }
        // Anything else at the name is an earlier backup, stays, and stops the check and the swap:
        // another file, whatever is in it or however many names it has, and a link to the
        // original, which is no second name of it.
        let other: fn(&Path, &Path) = |_, kept| fs::write(kept, "original").unwrap();
        let linked: fn(&Path, &Path) = |file, kept| {
            fs::write(kept, "original").unwrap();
            fs::hard_link(kept, kept.with_extension("2")).unwrap();
            fs::hard_link(file, file.with_extension("2")).unwrap();
        };
        let symlink: fn(&Path, &Path) =
            |file, kept| std::os::unix::fs::symlink(file, kept).unwrap();
        for earlier in [other, linked, symlink] {
            let (_dir, file, remuxed, kept) = to_swap();
            earlier(&file, &kept);
            let there = fs::symlink_metadata(&kept).unwrap().ino();
            for err in [
                job_for(&file, &mode).preflight(true).unwrap_err(),
                swap(&file, &made(&remuxed), Some(&kept), None, link_source).unwrap_err(),
            ] {
                assert!(
                    err.ends_with("exists: an earlier backup is never overwritten"),
                    "{err}"
                );
            }
            assert_eq!(fs::symlink_metadata(&kept).unwrap().ino(), there);
            assert_eq!(fs::read_to_string(&file).unwrap(), "original");
        }
        // Two names that share a number on a mount that makes them up, each saying it is its
        // file's only one: the file beside itself looks the same.
        let (_dir, file, ..) = to_swap();
        assert_eq!(fs::metadata(&file).unwrap().nlink(), 1);
        assert!(!second_name(&file, &file));
    }

    #[test]
    fn a_file_whose_swap_was_interrupted_after_the_backups_link_is_applied_again() {
        if !crate::test_support::have_mkvmerge() {
            return;
        }
        let (dir, mut store, run) = accepted_typos_run(&["ep01.mkv"]);
        let file = dir.path().join("ep01.mkv");
        let (original, kept) = (fs::read(&file).unwrap(), backup_path(&file));
        fs::hard_link(&file, &kept).unwrap();
        let mut out = Vec::new();
        let ended = run_until(
            &run,
            &mut store,
            dir.path(),
            &Mode::Apply {
                backup: true,
                full: false,
            },
            false,
            OsStr::new("mkvmerge"),
            &mut out,
            &|_| {},
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(
            ended,
            ApplyEnd::Done(Summary {
                fixed: 1,
                remuxed: 1,
                ..Summary::default()
            }),
            "{}",
            String::from_utf8_lossy(&out)
        );
        // The original is the backup again, and the fixed file has the name.
        assert_eq!(fs::read(&kept).unwrap(), original);
        assert_ne!(fs::read(&file).unwrap(), original);
        assert!(!second_name(&file, &kept));
    }

    #[test]
    fn a_leftover_remux_counts_as_free_space_and_is_named_when_that_is_too_little() {
        let (dir, remuxed) = (Path::new("/m"), Path::new("/m/.a.mkv.subcheck"));
        assert_eq!(too_little_space(dir, 100, 100, None), Ok(()));
        assert_eq!(
            too_little_space(dir, 100, 99, None).unwrap_err(),
            "not enough space in /m: the remux needs 100 bytes, 99 are free"
        );
        // What the next apply writes over is its to use.
        assert_eq!(too_little_space(dir, 100, 40, Some((remuxed, 60))), Ok(()));
        assert_eq!(
            too_little_space(dir, 100, 40, Some((remuxed, 59))).unwrap_err(),
            "not enough space in /m: the remux needs 100 bytes, 40 are free, and writing over \
             /m/.a.mkv.subcheck, an earlier remux left there, frees only 59 more"
        );
        assert_eq!(
            too_little_space(dir, 100, u64::MAX, Some((remuxed, 60))),
            Ok(())
        );
    }

    /// 64 KiB at `path`, flushed: a filesystem that allocates late counts no blocks until then.
    fn write_flushed(path: &Path) {
        let mut file = fs::File::create(path).unwrap();
        file.write_all(&vec![1; 1 << 16]).unwrap();
        file.sync_all().unwrap();
    }

    #[test]
    fn only_a_file_where_the_remux_goes_is_a_leftover() {
        let dir = tempfile::tempdir().unwrap();
        let remuxed = dir.path().join(".a.mkv.subcheck");
        assert_eq!(leftover(&remuxed), None);
        write_flushed(&remuxed);
        let (path, held) = leftover(&remuxed).expect("a file there is a leftover");
        assert_eq!(path, remuxed);
        // The bytes it holds on the disk, which a filesystem may round up or compress.
        assert_eq!(held, fs::metadata(&remuxed).unwrap().blocks() * 512);
        fs::remove_file(&remuxed).unwrap();
        fs::create_dir(&remuxed).unwrap();
        assert_eq!(leftover(&remuxed), None);
        fs::remove_dir(&remuxed).unwrap();
        std::os::unix::fs::symlink(dir.path().join("elsewhere"), &remuxed).unwrap();
        assert_eq!(leftover(&remuxed), None);
    }

    /// A job for `path` that does nothing but stand for it.
    fn job_for<'a>(path: &'a Path, mode: &'a Mode) -> Job<'a> {
        Job {
            path,
            name: "a".into(),
            fixes: &[],
            timing: &[],
            retimes: &[],
            applied_retimes: &[],
            mode,
            karaoke: false,
            state: path.parent().unwrap(),
            mkvmerge: OsStr::new("mkvmerge"),
            version: None,
            report: &|_| {},
            cancel: &NEVER_CANCELLED,
        }
    }

    #[test]
    fn too_little_space_names_the_leftover_remux_in_the_way() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.mkv");
        let remuxed = remux_path(&file);
        write_flushed(&remuxed);
        // A sparse original a GiB past what is free, the leftover counted: it holds no space
        // itself, and nothing frees a GiB between here and the check.
        let (_, held) = leftover(&remuxed).unwrap();
        let free = free_space(dir.path()).unwrap();
        let original = fs::File::create(&file).unwrap();
        if original.set_len(free + held + (1 << 30)).is_err() {
            eprintln!("skipped: no file that large here");
            return;
        }
        let err = job_for(&file, &Mode::DryRun).preflight(true).unwrap_err();
        assert!(
            err.starts_with(&format!("not enough space in {}: ", dir.path().display()))
                && err.contains(&format!(
                    ", and writing over {}, an earlier remux left there, frees only {held} more",
                    remuxed.display()
                )),
            "{err}"
        );
        // And without one, as before.
        fs::remove_file(&remuxed).unwrap();
        let err = job_for(&file, &Mode::DryRun).preflight(true).unwrap_err();
        assert!(err.ends_with(" are free"), "{err}");
    }

    #[test]
    fn a_second_apply_of_a_file_fails_it_and_touches_nothing_of_the_firsts() {
        use std::cell::RefCell;

        let (dir, mut store, run) = accepted_typos_run(&["ep01.mkv"]);
        let file = dir.path().join("ep01.mkv");
        let original = fs::read(&file).unwrap();
        let remuxed = remux_path(&file);
        // Another apply has the file, under the same state directory: its remux is half written.
        let lock = lock::path_for(dir.path(), &file).unwrap();
        let theirs = lock::hold(&lock).unwrap().expect("no one has it yet");
        fs::write(&remuxed, "half a remux").unwrap();
        let tool = crate::test_support::script(dir.path(), "any-mkvmerge", "exit 0\n");
        let events = RefCell::new(Vec::new());
        let ended = run_until(
            &run,
            &mut store,
            dir.path(),
            &Mode::Apply {
                backup: true,
                full: false,
            },
            false,
            tool.as_os_str(),
            &mut Vec::new(),
            &|e| events.borrow_mut().push(e),
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(
            ended,
            ApplyEnd::Done(Summary {
                failed: 1,
                ..Summary::default()
            })
        );
        let events = events.into_inner();
        let why = events.iter().find_map(|e| match e {
            Event::Failed { error, .. } => Some(error.as_str()),
            _ => None,
        });
        assert_eq!(why, Some("another apply is working on this file"));
        assert_eq!(fs::read_to_string(&remuxed).unwrap(), "half a remux");
        assert_eq!(fs::read(&file).unwrap(), original);
        assert!(!backup_path(&file).exists());
        // And the lock is the first one's still.
        assert!(lock.exists());
        assert!(lock::hold(&lock).unwrap().is_none());
        drop(theirs);
        assert!(!lock.exists());
    }

    #[test]
    fn a_file_another_apply_swapped_since_it_was_read_is_not_remuxed_over() {
        use std::cell::RefCell;

        /// An output that puts `other` at `file` once it is given a fix's line: after the file is
        /// read, and before this apply asks for its lock.
        struct SwapOnWrite<'a> {
            file: &'a Path,
            other: Option<PathBuf>,
        }

        impl Write for SwapOnWrite<'_> {
            fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
                if String::from_utf8_lossy(buf).contains('→')
                    && let Some(other) = self.other.take()
                {
                    fs::rename(other, self.file)?;
                }
                Ok(buf.len())
            }

            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }

        if !crate::test_support::have_mkvmerge() {
            return;
        }
        let (dir, mut store, run) = accepted_typos_run(&["ep01.mkv"]);
        let file = dir.path().join("ep01.mkv");
        // The other apply's fixed file. A copy will do: this one's check compares its remux with
        // the file it read, and would find nothing wrong with another's fix undone.
        let other = dir.path().join("other");
        fs::copy(&file, &other).unwrap();
        let theirs = fs::metadata(&other).unwrap().ino();
        let events = RefCell::new(Vec::new());
        run_until(
            &run,
            &mut store,
            dir.path(),
            &Mode::Apply {
                backup: false,
                full: false,
            },
            false,
            OsStr::new("mkvmerge"),
            &mut SwapOnWrite {
                file: &file,
                other: Some(other),
            },
            &|e| events.borrow_mut().push(e),
            &AtomicBool::new(false),
        )
        .unwrap();
        let events = events.into_inner();
        let why = events.iter().find_map(|e| match e {
            Event::Failed { error, .. } => Some(error.as_str()),
            _ => None,
        });
        assert_eq!(
            why,
            Some("the file was replaced since it was read: run apply again")
        );
        assert_eq!(fs::metadata(&file).unwrap().ino(), theirs);
        assert!(!remux_path(&file).exists());
        assert!(!lock::path_for(dir.path(), &file).unwrap().exists());
    }

    #[test]
    fn the_remux_is_hidden_beside_the_original_and_the_backup_ends_in_orig() {
        let file = Path::new("/m/K-On!! - E01.mkv");
        assert_eq!(remux_path(file), Path::new("/m/.K-On!! - E01.mkv.subcheck"));
        assert_eq!(backup_path(file), Path::new("/m/K-On!! - E01.mkv.orig"));
        // The probe stands for the backup: hidden, and no longer a name.
        assert_eq!(probe_path(file), Path::new("/m/.K-On!! - E01.mkv.sck"));
        assert_eq!(
            probe_path(file).file_name().unwrap().len(),
            backup_path(file).file_name().unwrap().len()
        );
    }

    /// A file name of `bytes` bytes, the most common limit being 255.
    fn long_name(bytes: usize) -> String {
        format!("{}.mkv", "n".repeat(bytes - 4))
    }

    #[test]
    fn a_name_too_long_for_its_remux_is_said_as_that_before_anything_is_written() {
        let dir = tempfile::tempdir().unwrap();
        // The file's own name fits, and its remux's, 10 bytes longer, does not.
        let file = dir.path().join(long_name(250));
        if fs::write(&file, "original").is_err() {
            eprintln!("skipped: no name of 250 bytes here");
            return;
        }
        if fs::symlink_metadata(remux_path(&file))
            .is_err_and(|e| e.kind() == io::ErrorKind::NotFound)
        {
            eprintln!("skipped: a name of 260 bytes fits here");
            return;
        }
        for mode in [
            Mode::DryRun,
            Mode::Apply {
                backup: false,
                full: false,
            },
        ] {
            let err = job_for(&file, &mode).preflight(false).unwrap_err();
            assert_eq!(
                err,
                "the file's name is too long: apply writes the remux beside it as \
                 .<name>.subcheck, and those 260 bytes are more than a name may have here; \
                 rename the file (10 bytes shorter is enough)"
            );
        }
        let names: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names, [file.file_name().unwrap()]);
    }

    #[test]
    fn a_name_as_long_as_its_remux_allows_is_applied_with_its_backup() {
        if !crate::test_support::have_mkvmerge() {
            return;
        }
        // 245 bytes: the remux's name is 255, and the probe's and the backup's 250.
        let name = long_name(245);
        let (dir, mut store, run) = accepted_typos_run(&[&name]);
        let file = dir.path().join(&name);
        let original = fs::read(&file).unwrap();
        let mut out = Vec::new();
        let ended = run_until(
            &run,
            &mut store,
            dir.path(),
            &Mode::Apply {
                backup: true,
                full: false,
            },
            false,
            OsStr::new("mkvmerge"),
            &mut out,
            &|_| {},
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(
            ended,
            ApplyEnd::Done(Summary {
                fixed: 1,
                remuxed: 1,
                ..Summary::default()
            }),
            "{}",
            String::from_utf8_lossy(&out)
        );
        assert_eq!(fs::read(backup_path(&file)).unwrap(), original);
        assert!(!probe_path(&file).exists() && !remux_path(&file).exists());
    }

    fn accepted_typos_run(files: &[&str]) -> (tempfile::TempDir, Store, Run) {
        let (dir, store, _, run) = accepted_typos_scan(files);
        (dir, store, run)
    }

    fn accepted_typos_scan(files: &[&str]) -> (tempfile::TempDir, Store, store::ScanRow, Run) {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::open_at(&dir.path().join("subcheck.db")).unwrap();
        let langs = vec!["eng".to_string()];
        let mut paths = Vec::new();
        for name in files {
            let path = dir.path().join(name);
            fs::copy(crate::test_support::fixture("typos.mkv"), &path).unwrap();
            paths.push(path);
        }
        let scan = store
            .begin_scan(
                &store::RunHeader {
                    started: Timestamp::now(),
                    backend: "test".into(),
                    command: vec![],
                    prompt_version: 1,
                    version: "0".into(),
                    langs: langs.clone(),
                    asr_backend: None,
                },
                &paths,
            )
            .unwrap();
        let checked_with = store::CheckedWith::new("test", &langs, 1);
        for path in &paths {
            let (size, mtime) = file_stamp(path).unwrap();
            let path_str = path.to_string_lossy().into_owned();
            let attempt = store::Attempt {
                scan: scan.id,
                path: &path_str,
                size,
                mtime,
                tracks: &[],
                truncated: None,
                at: Timestamp::now(),
            };
            let finding = Finding {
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
                    &attempt,
                    vec![store::Made {
                        with: checked_with.clone(),
                        lines: 4,
                        findings: vec![finding],
                    }],
                )
                .unwrap();
            store
                .decide(&[store::Decision {
                    finding: saved.findings[0].id,
                    state: store::State::Accepted,
                    edited: None,
                    layout: None,
                    at: Timestamp::now(),
                    retime_skipped: Vec::new(),
                }])
                .unwrap();
        }
        let run = store.run_view(&scan).unwrap();
        (dir, store, scan, run)
    }

    /// An output whose reader goes away once what it is given has `at` in it: that write and
    /// every one after fail, as a pipe's do.
    struct GoneAt {
        at: &'static str,
        given: String,
    }

    impl Write for GoneAt {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.given += &String::from_utf8_lossy(buf);
            if self.given.contains(self.at) {
                return Err(io::ErrorKind::BrokenPipe.into());
            }
            Ok(buf.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn output_that_fails_after_a_swap_keeps_the_files_marks_and_stops_the_run() {
        use std::cell::RefCell;

        if !crate::test_support::have_mkvmerge() {
            return;
        }
        // The swap's own line, and the blank line after the file's block.
        for at in ["swapped", "\n\n"] {
            let (dir, mut store, scan, run) = accepted_typos_scan(&["ep01.mkv", "ep02.mkv"]);
            let (first, second) = (dir.path().join("ep01.mkv"), dir.path().join("ep02.mkv"));
            let original = fs::read(&first).unwrap();
            let events = RefCell::new(Vec::new());
            let mut out = GoneAt {
                at,
                given: String::new(),
            };
            let err = run_until(
                &run,
                &mut store,
                dir.path(),
                &Mode::Apply {
                    backup: true,
                    full: false,
                },
                false,
                OsStr::new("mkvmerge"),
                &mut out,
                &|e| events.borrow_mut().push(e),
                &AtomicBool::new(false),
            )
            .unwrap_err()
            .to_string();
            assert!(
                err.starts_with("writing the output: ")
                    && err.ends_with(&format!(
                        "({} is swapped in and marked; stopped before the next file)",
                        first.display()
                    )),
                "{at:?}: {err}"
            );
            // The first file is swapped, told to the hook as done, and its fix is marked.
            assert_eq!(fs::read(backup_path(&first)).unwrap(), original, "{at:?}");
            assert_ne!(fs::read(&first).unwrap(), original, "{at:?}");
            let events = events.into_inner();
            let ends: Vec<_> = events
                .iter()
                .filter_map(|e| match e {
                    Event::File(path) => Some((path.as_str(), Vec::new())),
                    Event::Done { path, marked, .. } => Some((path.as_str(), marked.clone())),
                    Event::Failed { path, .. } => Some((path.as_str(), vec![u64::MAX])),
                    _ => None,
                })
                .collect();
            let path = first.to_str().unwrap();
            let fix = run.findings.iter().find(|f| f.file == path).unwrap().id;
            assert_eq!(ends, [(path, vec![]), (path, vec![fix])], "{at:?}");
            assert_eq!(
                store.run_view(&scan).unwrap().applied,
                HashSet::from([fix]),
                "{at:?}"
            );
            // The second is not begun.
            assert!(!backup_path(&second).exists() && !remux_path(&second).exists());
            assert_eq!(fs::read(&second).unwrap(), original, "{at:?}");
        }
    }

    #[test]
    fn an_mkvmerge_too_old_for_the_remux_stops_apply_before_any_file() {
        use std::cell::RefCell;

        let (dir, mut store, run) = accepted_typos_run(&["ep01.mkv"]);
        let old = crate::test_support::script(
            dir.path(),
            "old-mkvmerge",
            "echo \"mkvmerge v52.0.0 ('Secret For The Mad') 64-bit\"\n",
        );
        let mut ran = |mode: &Mode| {
            let events = RefCell::new(Vec::new());
            let ended = run_until(
                &run,
                &mut store,
                dir.path(),
                mode,
                false,
                old.as_os_str(),
                &mut Vec::new(),
                &|e| events.borrow_mut().push(e),
                &AtomicBool::new(false),
            );
            (ended, events.into_inner())
        };
        let (ended, events) = ran(&Mode::Apply {
            backup: true,
            full: false,
        });
        assert_eq!(
            ended.unwrap_err().to_string(),
            "mkvmerge 52.0 is too old: apply needs 65.0 or later (for --default-track-flag)"
        );
        assert_eq!(events, []);
        // A check of a remux made elsewhere only has it read the languages.
        let (ended, events) = ran(&Mode::Check { full: false });
        assert_eq!(
            ended.unwrap(),
            ApplyEnd::Done(Summary {
                failed: 1,
                ..Summary::default()
            })
        );
        assert!(
            events.iter().any(|e| matches!(
                e,
                Event::Failed { error, .. } if error.starts_with("not built yet: ")
            )),
            "{events:?}"
        );
    }

    #[test]
    fn a_symlinked_file_is_told_that_its_fixed_copy_takes_the_links_place() {
        if !crate::test_support::have_mkvmerge() {
            return;
        }
        let (dir, mut store, run) = accepted_typos_run(&["ep01.mkv"]);
        // The library's file is a link into a folder of the files themselves.
        let (link, target) = (dir.path().join("ep01.mkv"), dir.path().join("real.mkv"));
        fs::rename(&link, &target).unwrap();
        std::os::unix::fs::symlink(&target, &link).unwrap();
        let original = fs::read(&target).unwrap();
        let said = format!(
            "  a symlink to {0}: the fixed file takes the link's place, and {0} stays as it is\n",
            target.display()
        );
        for mode in [
            Mode::DryRun,
            Mode::Apply {
                backup: true,
                full: false,
            },
        ] {
            let mut out = Vec::new();
            run_until(
                &run,
                &mut store,
                dir.path(),
                &mode,
                false,
                OsStr::new("mkvmerge"),
                &mut out,
                &|_| {},
                &AtomicBool::new(false),
            )
            .unwrap();
            let out = String::from_utf8(out).unwrap();
            assert!(out.contains(&said), "{mode:?}: {out}");
        }
        // As it says: a fixed file where the link was, the link kept as the backup, and the
        // file it led to untouched.
        assert!(fs::symlink_metadata(&link).unwrap().is_file());
        assert_ne!(fs::read(&link).unwrap(), original);
        assert_eq!(fs::read_link(backup_path(&link)).unwrap(), target);
        assert_eq!(fs::read(&target).unwrap(), original);
        // And a file that is no link is told nothing.
        assert_eq!(symlink_note(&target), None);
    }

    #[test]
    fn run_until_stops_before_next_episode_when_cancelled() {
        use std::cell::RefCell;

        let (dir, mut store, run) = accepted_typos_run(&["ep01.mkv", "ep02.mkv"]);
        let cancel = AtomicBool::new(false);
        let events = RefCell::new(Vec::new());
        let mut out = Vec::new();
        let ended = run_until(
            &run,
            &mut store,
            dir.path(),
            &Mode::DryRun,
            false,
            OsStr::new("mkvmerge"),
            &mut out,
            &|e| {
                if matches!(e, Event::File(_)) {
                    cancel.store(true, Ordering::Release);
                }
                events.borrow_mut().push(e);
            },
            &cancel,
        )
        .unwrap();

        assert_eq!(
            ended,
            ApplyEnd::Cancelled(Summary {
                fixed: 1,
                ..Summary::default()
            })
        );
        let events = events.into_inner();
        let file_events: Vec<&str> = events
            .iter()
            .filter_map(|e| match e {
                Event::File(p) => Some(p.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(file_events.len(), 1);
        assert!(file_events[0].ends_with("ep01.mkv"), "{file_events:?}");
    }

    #[test]
    fn run_until_returns_done_when_last_episode_finishes_before_next_check() {
        let (dir, mut store, run) = accepted_typos_run(&["ep01.mkv"]);
        let cancel = AtomicBool::new(false);
        let mut out = Vec::new();
        let ended = run_until(
            &run,
            &mut store,
            dir.path(),
            &Mode::DryRun,
            false,
            OsStr::new("mkvmerge"),
            &mut out,
            &|e| {
                if matches!(e, Event::File(_)) {
                    cancel.store(true, Ordering::Release);
                }
            },
            &cancel,
        )
        .unwrap();

        assert_eq!(
            ended,
            ApplyEnd::Done(Summary {
                fixed: 1,
                ..Summary::default()
            })
        );
    }

    #[test]
    fn run_until_returns_cancelled_immediately_if_pre_cancelled() {
        use std::cell::RefCell;

        let (dir, mut store, run) = accepted_typos_run(&["ep01.mkv"]);
        for mode in [
            Mode::DryRun,
            Mode::Apply {
                backup: true,
                full: false,
            },
        ] {
            let cancel = AtomicBool::new(true);
            let events = RefCell::new(Vec::new());
            let mut out = Vec::new();
            let ended = run_until(
                &run,
                &mut store,
                dir.path(),
                &mode,
                false,
                OsStr::new("nonexistent-mkvmerge"),
                &mut out,
                &|e| events.borrow_mut().push(e),
                &cancel,
            )
            .unwrap();
            assert_eq!(ended, ApplyEnd::Cancelled(Summary::default()), "{mode:?}");
            assert!(
                !events.borrow().iter().any(|e| matches!(e, Event::File(_))),
                "{mode:?}: {:?}",
                events.borrow()
            );
            assert!(out.is_empty(), "{mode:?}");
        }
    }

    /// What apply left in the folder of `file`, a file it did not swap: nothing.
    fn assert_as_it_was(file: &Path, original: &[u8], state: &Path) {
        assert_eq!(fs::read(file).unwrap(), original);
        assert!(!remux_path(file).exists(), "the remux is still there");
        assert!(!backup_path(file).exists(), "a backup was made");
        let staged: Vec<_> = fs::read_dir(state.join("apply"))
            .map(|d| d.map(|e| e.unwrap().path()).collect())
            .unwrap_or_default();
        assert_eq!(staged, [] as [PathBuf; 0], "fixed tracks are still staged");
    }

    #[test]
    fn a_cancel_during_the_remux_kills_mkvmerge_and_leaves_the_file_as_it_was() {
        use std::cell::RefCell;
        use std::time::{Duration, Instant};

        let (dir, mut store, run) = accepted_typos_run(&["ep01.mkv", "ep02.mkv"]);
        // A remux that has written part of its output and would take a minute more.
        let tool = crate::test_support::script(
            dir.path(),
            "slow-mkvmerge",
            "case \"$1\" in\n  --version) exit 0 ;;\n  -J) printf '%s\\n' '{\"tracks\":[]}' ;;\n  \
             *) echo partial > \"$3\"; echo > \"$(dirname \"$0\")/remuxing\"; exec sleep 60 ;;\nesac\n",
        );
        let remuxing = dir.path().join("remuxing");
        let file = dir.path().join("ep01.mkv");
        let original = fs::read(&file).unwrap();
        let cancel = AtomicBool::new(false);
        let events = RefCell::new(Vec::new());
        let began = Instant::now();
        let ended = std::thread::scope(|s| {
            s.spawn(|| {
                while !remuxing.exists() && began.elapsed() < Duration::from_secs(20) {
                    std::thread::sleep(Duration::from_millis(10));
                }
                cancel.store(true, Ordering::Release);
            });
            run_until(
                &run,
                &mut store,
                dir.path(),
                &Mode::Apply {
                    backup: true,
                    full: false,
                },
                false,
                tool.as_os_str(),
                &mut Vec::new(),
                &|e| events.borrow_mut().push(e),
                &cancel,
            )
        })
        .unwrap();
        assert!(remuxing.exists(), "cancelled before the remux started");
        assert!(began.elapsed() < Duration::from_secs(30), "ran to its end");
        assert_eq!(
            ended,
            ApplyEnd::Cancelled(Summary {
                failed: 1,
                ..Summary::default()
            })
        );
        assert_as_it_was(&file, &original, dir.path());
        let events = events.into_inner();
        let ends: Vec<_> = events
            .iter()
            .filter_map(|e| match e {
                Event::File(path) => Some((path.as_str(), "file")),
                Event::Failed { path, error, .. } => Some((path.as_str(), error.as_str())),
                Event::Done { path, .. } => Some((path.as_str(), "done")),
                _ => None,
            })
            .collect();
        let path = file.to_str().unwrap();
        assert_eq!(ends, [(path, "file"), (path, CANCELLED)]);
    }

    #[test]
    fn a_cancel_during_the_check_swaps_nothing_and_one_during_the_swap_is_too_late() {
        use std::cell::RefCell;

        if !crate::test_support::have_mkvmerge() {
            return;
        }
        for (at, full) in [
            (Stage::Check, true),
            (Stage::Check, false),
            (Stage::Swap, false),
        ] {
            let (dir, mut store, run) = accepted_typos_run(&["ep01.mkv", "ep02.mkv"]);
            let file = dir.path().join("ep01.mkv");
            let original = fs::read(&file).unwrap();
            let cancel = AtomicBool::new(false);
            let events = RefCell::new(Vec::new());
            let ended = run_until(
                &run,
                &mut store,
                dir.path(),
                &Mode::Apply { backup: true, full },
                false,
                OsStr::new("mkvmerge"),
                &mut Vec::new(),
                &|e| {
                    if matches!(e, Event::Stage(_, stage) if stage == at) {
                        cancel.store(true, Ordering::Release);
                    }
                    events.borrow_mut().push(e);
                },
                &cancel,
            )
            .unwrap();
            let events = events.into_inner();
            let files = events.iter().filter(|e| matches!(e, Event::File(_)));
            assert_eq!(files.count(), 1, "{at:?}: the second file was started");
            if at == Stage::Check {
                assert_eq!(
                    ended,
                    ApplyEnd::Cancelled(Summary {
                        failed: 1,
                        ..Summary::default()
                    }),
                    "full: {full}"
                );
                assert_as_it_was(&file, &original, dir.path());
                assert!(
                    events
                        .iter()
                        .any(|e| matches!(e, Event::Failed { error, .. } if error == CANCELLED)),
                    "{events:?}"
                );
            } else {
                // A swap that has begun is finished, and its fix marked.
                assert_eq!(
                    ended,
                    ApplyEnd::Cancelled(Summary {
                        fixed: 1,
                        remuxed: 1,
                        ..Summary::default()
                    })
                );
                assert_eq!(fs::read(backup_path(&file)).unwrap(), original);
                assert_ne!(fs::read(&file).unwrap(), original);
                assert!(!remux_path(&file).exists());
                assert!(
                    events
                        .iter()
                        .any(|e| matches!(e, Event::Done { marked, .. } if marked.len() == 1)),
                    "{events:?}"
                );
            }
        }
    }

    fn test_source() -> Source<'static> {
        let fixture = crate::test_support::fixture("typos.mkv");
        let (r, mut layout) = mkv::open(&fixture).unwrap();
        let mut video = layout.tracks[0].clone();
        video.kind = mkv::TRACK_TYPE_VIDEO;
        video.default_duration = Some(40_000_000);
        video.number = 100;
        layout.tracks = vec![video];
        layout.timestamp_scale = 1_000_000;
        layout.cues = (0..=100)
            .map(|n| mkv::Cue {
                time: n * 2000,
                track: 100,
                cluster: 0,
                relative: None,
            })
            .collect();
        Source {
            r,
            layout,
            read: BTreeMap::new(),
            preserve: BTreeSet::new(),
            writable: Ok(()),
            refused: BTreeSet::new(),
            guarded: BTreeSet::new(),
            exact_proofs: BTreeMap::new(),
            scopes: BTreeMap::new(),
        }
    }

    fn srt_block(start_ms: i64, end_ms: i64, text: &str) -> Block {
        Block {
            track: 1,
            timestamp: start_ms,
            duration: Some(u64::try_from(end_ms - start_ms).unwrap()),
            payload: text.as_bytes().to_vec(),
            position: 0,
        }
    }

    fn srt_view(id: usize, blocks: &[Block]) -> patch::Track<'_> {
        patch::Track {
            id,
            kind: Kind::Srt,
            blocks,
            header: b"",
            scale: 1_000_000,
            default_duration: None,
            timing: patch::Timing::AsScanned,
            encodings: &[],
            exact_source: None,
            writable: Ok(Output::Text(exact::Early::NONE)),
        }
    }

    fn sample_retime_finding(
        id: u64,
        primary_track: usize,
        paired_track: Option<usize>,
    ) -> Finding {
        use crate::asr::place::{PlaceSummary, PlacementClass};
        use crate::store::{PairedCue, PairedRetimeTrack, RetimeCue, RetimeFix, RetimeTrackKind};

        let paired = paired_track
            .map(|tid| {
                vec![PairedRetimeTrack {
                    track: tid,
                    name: "English".into(),
                    block_count: 1,
                    untouched_blocks: 0,
                    cues: vec![PairedCue {
                        block: 0,
                        style: String::new(),
                        raw: "Hello there".into(),
                        old_start_ms: 1_000,
                        old_end_ms: 2_500,
                        before_ns: (1_000_000_000, 2_500_000_000),
                        superset_index: 0,
                        exact_time: true,
                    }],
                }]
            })
            .unwrap_or_default();

        Finding {
            id,
            file: "a.mkv".into(),
            style: String::new(),
            original: "old".into(),
            suggestion: "new".into(),
            reason: "ASR retime".into(),
            source: "asr".into(),
            occurrences: vec![],
            before: vec![],
            after: vec![],
            timing: None,
            retime: Some(Box::new(RetimeFix {
                track: primary_track,
                kind: RetimeTrackKind::Srt,
                block_count: 1,
                phase_ms: 0,
                untouched_blocks: 0,
                audio_track: 1,
                audio_name: "English".into(),
                audio_language: "eng".into(),
                lead_ms: 150,
                cues: vec![RetimeCue {
                    block: 0,
                    style: String::new(),
                    raw: "Hello there".into(),
                    old_start_ms: 1_000,
                    old_end_ms: 2_500,
                    before_ns: (1_000_000_000, 2_500_000_000),
                    after_ns: (1_500_000_000, 3_000_000_000),
                    new_start_ms: 1_500,
                    new_end_ms: 3_000,
                    class: PlacementClass::VadConfirmed,
                    flags: vec![],
                    move_ms: 500,
                    text_preview: String::new(),
                }],
                flagged_order: vec![],
                paired,
                summary: PlaceSummary {
                    total_cues: 1,
                    total_words: 2,
                    matched_words: 2,
                    word_match_pct: 100,
                    has_vad: true,
                    median_move_ms: 500,
                    p90_move_ms: 500,
                    max_move_ms: 500,
                    vad_confirmed: 1,
                    word_only: 0,
                    gap_filled: 0,
                    shifted: 0,
                    sound: 0,
                    flagged: 0,
                },
            })),
        }
    }

    #[test]
    fn conflict_guard_blocks_frame_shift_and_asr_retime_on_same_or_paired_track() {
        let source = test_source();
        let blocks = [srt_block(1_000, 2_500, "Hello there")];
        let retime_finding = sample_retime_finding(20, 2, Some(1));
        let retime_entry = RetimeEntry {
            finding: &retime_finding,
            fix: retime_finding.retime.as_deref().unwrap(),
            skipped: &[],
        };

        for conflict_track in [2usize, 1usize] {
            let timing_finding = Finding {
                id: 10,
                file: "a.mkv".into(),
                style: String::new(),
                original: "0:00:01.00".into(),
                suggestion: "0:00:01.04".into(),
                reason: "frame shift".into(),
                source: "timing".into(),
                occurrences: vec![],
                before: vec![],
                after: vec![],
                timing: Some(store::TimingFix {
                    track: conflict_track,
                    frame_ns: 40_000_000,
                    stretches: vec![store::FixStretch {
                        from_ms: None,
                        to_ms: None,
                        frames: 1,
                        first: Some(store::LineRef {
                            start_ms: 1_000,
                            end_ms: 2_500,
                            raw: "Hello there".into(),
                        }),
                        last: None,
                        frame_ms: None,
                    }],
                    unshifted: vec![],
                    scope: None,
                    basis: store::Basis::Cuts {
                        times: 1,
                        agreeing: 1,
                        windows: 1,
                    },
                }),
                retime: None,
            };

            let timing_slice = [&timing_finding];
            let retime_slice = [retime_entry];
            let job = Job {
                path: Path::new("a.mkv"),
                name: "a".into(),
                fixes: &[],
                timing: &timing_slice,
                retimes: &retime_slice,
                applied_retimes: &[],
                mode: &Mode::DryRun,
                karaoke: false,
                state: Path::new("."),
                mkvmerge: OsStr::new("mkvmerge"),
                version: None,
                report: &|_| {},
                cancel: &NEVER_CANCELLED,
            };
            let mut known = Vec::new();
            let mut retime_maps = BTreeMap::new();
            let mut views = [srt_view(1, &blocks), srt_view(2, &blocks)];
            let (plan, _) = job
                .plan(&mut views, &source, &mut known, &mut retime_maps)
                .unwrap();

            let expected = Outcome::ByHand(format!(
                "both frame-shift timing and ASR retime accepted on track {conflict_track}"
            ));
            assert_eq!(plan.outcomes, vec![(10, expected.clone()), (20, expected)]);
            assert!(plan.edits.is_empty(), "conflict track {conflict_track}");
        }
    }

    #[test]
    fn paired_ass_retime_keeps_mixed_track_and_refuses_unsafe_peer_atomically() {
        let source = test_source();
        let header = b"[Script Info]\nScriptType: v4.00+\n[Events]\n\
            Format: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\n";
        let cue = Block {
            payload: b"2,0,Default,,0,0,0,,Hello there".to_vec(),
            ..srt_block(1_000, 2_500, "")
        };
        let marker = Block {
            payload: b"1,0,Default,,0,0,0,,Marker".to_vec(),
            ..srt_block(252, 292, "")
        };
        let primary = [marker.clone(), cue.clone()];
        let mut finding = sample_retime_finding(20, 2, Some(1));
        let fix = finding.retime.as_deref_mut().unwrap();
        fix.kind = store::RetimeTrackKind::Ass;
        fix.block_count = 2;
        fix.untouched_blocks = 1;
        fix.cues[0].block = 1;
        fix.cues[0].style = "Default".into();
        fix.cues[0].raw = "0,Default,,0,0,0,,Hello there".into();
        fix.paired[0].block_count = 2;
        fix.paired[0].untouched_blocks = 1;
        fix.paired[0].cues[0].block = 1;
        fix.paired[0].cues[0].style = fix.cues[0].style.clone();
        fix.paired[0].cues[0].raw = fix.cues[0].raw.clone();
        let job = Job {
            path: Path::new("a.mkv"),
            name: "a".into(),
            fixes: &[],
            timing: &[],
            retimes: &[RetimeEntry {
                finding: &finding,
                fix: finding.retime.as_deref().unwrap(),
                skipped: &[],
            }],
            applied_retimes: &[],
            mode: &Mode::DryRun,
            karaoke: false,
            state: Path::new("."),
            mkvmerge: OsStr::new("mkvmerge"),
            version: None,
            report: &|_| {},
            cancel: &NEVER_CANCELLED,
        };
        let mut unsafe_marker = marker.clone();
        unsafe_marker.payload[0] = b'2';
        for (peer_marker, supported) in [(marker, true), (unsafe_marker, false)] {
            let peer = [peer_marker, cue.clone()];
            let view = |id, blocks| patch::Track {
                kind: Kind::Ass,
                header,
                ..srt_view(id, blocks)
            };
            let mut views = [view(1, &peer), view(2, &primary)];
            let (plan, _) = job
                .plan(&mut views, &source, &mut Vec::new(), &mut BTreeMap::new())
                .unwrap();
            if supported {
                assert_eq!(
                    plan.outcomes,
                    [(
                        20,
                        Outcome::Retimed {
                            events: 1,
                            skipped: 0,
                            paired_events: 1
                        }
                    )]
                );
                assert_eq!(
                    plan.edits[&1].times,
                    BTreeMap::from([(1, (1500, Some(1500)))])
                );
                assert_eq!(plan.edits[&2].times, plan.edits[&1].times);
            } else {
                assert!(
                    matches!(&plan.outcomes[..], [(20, Outcome::ByHand(why))] if why.contains("duplicate ReadOrder"))
                );
                assert!(plan.edits.is_empty());
            }
        }
    }

    #[test]
    fn a_retime_applied_by_the_first_pairing_rule_is_known_and_a_later_wording_fix_finds_its_line()
    {
        let source = test_source();
        let mut finding = sample_retime_finding(20, 2, Some(1));
        let paired = &mut finding.retime.as_deref_mut().unwrap().paired[0];
        paired.block_count = 2;
        paired.cues.push(store::PairedCue {
            block: 1,
            style: String::new(),
            raw: "Teh end".into(),
            old_start_ms: 8_000,
            old_end_ms: 9_000,
            before_ns: (8_000_000_000, 9_000_000_000),
            superset_index: 0,
            exact_time: false,
        });
        let retimes = [RetimeEntry {
            finding: &finding,
            fix: finding.retime.as_deref().unwrap(),
            skipped: &[],
        }];
        let typo = Finding {
            id: 10,
            file: "a.mkv".into(),
            style: String::new(),
            original: "Teh end".into(),
            suggestion: "The end".into(),
            reason: "typo".into(),
            source: "llm".into(),
            occurrences: vec![crate::text::Occurrence {
                track: 1,
                start_ms: 8_000,
                end_ms: 9_000,
            }],
            before: vec![],
            after: vec![],
            timing: None,
            retime: None,
        };
        let fixes = [Fix {
            finding: &typo,
            text: "The end".into(),
            layout: None,
        }];
        let outcomes =
            |retimes: &[RetimeEntry], applied_retimes: &[RetimeEntry], plain: &[Block]| {
                let primary = [srt_block(1_500, 3_000, "Hello there")];
                let mut views = [srt_view(1, plain), srt_view(2, &primary)];
                let job = Job {
                    path: Path::new("a.mkv"),
                    name: "a".into(),
                    fixes: &fixes,
                    timing: &[],
                    retimes,
                    applied_retimes,
                    mode: &Mode::DryRun,
                    karaoke: false,
                    state: Path::new("."),
                    mkvmerge: OsStr::new("mkvmerge"),
                    version: None,
                    report: &|_| {},
                    cancel: &NEVER_CANCELLED,
                };
                let (mut known, mut retime_maps) = (Vec::new(), BTreeMap::new());
                let (plan, _) = job
                    .plan(&mut views, &source, &mut known, &mut retime_maps)
                    .unwrap();
                assert!(plan.edits.values().all(|e| e.times.is_empty()));
                plan.outcomes
            };

        // That rule put the line without a twin on the start of the twin it fell back to, and then
        // pushed it off the line that has that start: 1.502 s, for a line this rule leaves at 8 s.
        // It is too far from there for a wording fix to find it by its text alone.
        let first_rule = [
            srt_block(1_500, 1_501, "Hello there"),
            srt_block(1_502, 2_502, "Teh end"),
        ];
        assert_eq!(
            outcomes(&retimes, &[], &first_rule),
            [(10, Outcome::Patched), (20, Outcome::AlreadyApplied)]
        );
        // As when the retime is applied and no longer accepted.
        assert_eq!(
            outcomes(&[], &retimes, &first_rule),
            [(10, Outcome::Patched)]
        );

        // Times that neither rule gives are a file that changed.
        let neither = [
            srt_block(1_500, 1_501, "Hello there"),
            srt_block(1_700, 2_700, "Teh end"),
        ];
        assert!(matches!(
            &outcomes(&retimes, &[], &neither)[1],
            (20, Outcome::ByHand(why)) if why == retime::RECHECK
        ));
    }

    #[test]
    fn a_paired_track_whose_cues_do_not_fit_is_left_exactly_as_it_is_and_named() {
        let source = test_source();
        // The one shared line moves to 0.1 s, which leaves no room for the cue before it.
        let mut finding = sample_retime_finding(20, 2, Some(1));
        let fix = finding.retime.as_deref_mut().unwrap();
        (fix.cues[0].new_start_ms, fix.cues[0].new_end_ms) = (100, 1_600);
        let paired = &mut fix.paired[0];
        paired.block_count = 2;
        paired.cues[0].block = 1;
        paired.cues.insert(
            0,
            store::PairedCue {
                block: 0,
                style: String::new(),
                raw: "Aside".into(),
                old_start_ms: 500,
                old_end_ms: 900,
                before_ns: (500_400_000, 900_400_000),
                superset_index: 0,
                exact_time: false,
            },
        );
        let primary = [srt_block(1_000, 2_500, "Hello there")];
        // This track is timed in tenths of a millisecond, which its cues keep.
        let tenths = [
            srt_block(5_004, 9_004, "Aside"),
            srt_block(10_000, 25_000, "Hello there"),
        ];
        let mut views = [
            patch::Track {
                scale: 100_000,
                ..srt_view(1, &tenths)
            },
            srt_view(2, &primary),
        ];
        let job = Job {
            path: Path::new("a.mkv"),
            name: "a".into(),
            fixes: &[],
            timing: &[],
            retimes: &[RetimeEntry {
                finding: &finding,
                fix: finding.retime.as_deref().unwrap(),
                skipped: &[],
            }],
            applied_retimes: &[],
            mode: &Mode::Apply {
                backup: true,
                full: false,
            },
            karaoke: false,
            state: Path::new("."),
            mkvmerge: OsStr::new("mkvmerge"),
            version: None,
            report: &|_| {},
            cancel: &NEVER_CANCELLED,
        };
        let (mut known, mut retime_maps) = (Vec::new(), BTreeMap::new());
        let (plan, _) = job
            .plan(&mut views, &source, &mut known, &mut retime_maps)
            .unwrap();
        assert_eq!(
            plan.outcomes,
            [(
                20,
                Outcome::Retimed {
                    events: 1,
                    skipped: 0,
                    paired_events: 0
                }
            )]
        );
        assert_eq!(plan.edits.keys().collect::<Vec<_>>(), [&2]);

        let mut out = Vec::new();
        job.report(&plan, &views, None, &mut out).unwrap();
        assert_eq!(
            String::from_utf8(out).unwrap(),
            "  track 2  old → new  ok (1 cue moved)\n    track 1 English: left at its original \
             times because its cues would not fit\n"
        );
    }

    #[test]
    fn combined_text_and_retime_edits_merge_on_one_track() {
        let source = test_source();
        let blocks = [srt_block(1_000, 2_500, "<i>Helo there</i>")];
        let mut retime_finding = sample_retime_finding(20, 2, None);
        retime_finding.retime.as_deref_mut().unwrap().cues[0].raw = "<i>Helo there</i>".into();
        let retime_entry = RetimeEntry {
            finding: &retime_finding,
            fix: retime_finding.retime.as_deref().unwrap(),
            skipped: &[],
        };
        let typo_finding = Finding {
            id: 10,
            file: "a.mkv".into(),
            style: String::new(),
            original: "Helo there".into(),
            suggestion: "Hello there".into(),
            reason: "typo".into(),
            source: "llm".into(),
            occurrences: vec![crate::text::Occurrence {
                track: 2,
                start_ms: 1_000,
                end_ms: 2_500,
            }],
            before: vec![],
            after: vec![],
            timing: None,
            retime: None,
        };
        let fixes = [Fix {
            finding: &typo_finding,
            text: "Hello there".into(),
            layout: None,
        }];
        let retimes = [retime_entry];
        let job = Job {
            path: Path::new("a.mkv"),
            name: "a".into(),
            fixes: &fixes,
            timing: &[],
            retimes: &retimes,
            applied_retimes: &[],
            mode: &Mode::DryRun,
            karaoke: false,
            state: Path::new("."),
            mkvmerge: OsStr::new("mkvmerge"),
            version: None,
            report: &|_| {},
            cancel: &NEVER_CANCELLED,
        };

        let mut known = Vec::new();
        let mut retime_maps = BTreeMap::new();
        let mut views = [srt_view(2, &blocks)];
        let (plan, _) = job
            .plan(&mut views, &source, &mut known, &mut retime_maps)
            .unwrap();

        assert_eq!(
            plan.outcomes,
            vec![
                (10, Outcome::Patched),
                (
                    20,
                    Outcome::Retimed {
                        events: 1,
                        skipped: 0,
                        paired_events: 0,
                    }
                )
            ]
        );
        let edits = plan.edits.get(&2).expect("track 2 edits");
        assert!(edits.changed.contains_key(&0));
        assert_eq!(edits.times.get(&0), Some(&(1_500, Some(1_500))));

        let patched = patch::edited(Kind::Srt, &blocks, edits);
        assert_eq!(patched.len(), 1);
        assert_eq!(patched[0].timestamp, 1_500);
        assert_eq!(patched[0].duration, Some(1_500));
        assert_eq!(patched[0].payload, b"<i>Hello there</i>");
    }

    #[test]
    fn mode_kind_and_check_hint_cover_all_modes() {
        assert_eq!(
            Mode::Apply {
                backup: true,
                full: false
            }
            .kind(),
            ApplyKind::Apply
        );
        assert_eq!(Mode::DryRun.kind(), ApplyKind::DryRun);
        assert_eq!(
            Mode::TracksOnly(PathBuf::from("/tmp")).kind(),
            ApplyKind::TracksOnly
        );
        assert_eq!(Mode::Check { full: true }.kind(), ApplyKind::Check);
        assert_eq!(
            check_hint("2026-10-17T10-00-00", false),
            "subcheck apply 2026-10-17T10-00-00 --check"
        );
        assert_eq!(
            check_hint("2026-10-17T10-00-00", true),
            "subcheck apply 2026-10-17T10-00-00 --check --karaoke"
        );
    }

    #[test]
    fn tracks_only_emits_mkvmerge_command_in_done_event_and_dry_run_emits_none() {
        use std::cell::RefCell;

        let (dir, mut store, run) = accepted_typos_run(&["ep01.mkv"]);
        let out_dir = dir.path().join("tracks");
        let events = RefCell::new(Vec::new());
        let mut out = Vec::new();
        run_until(
            &run,
            &mut store,
            dir.path(),
            &Mode::TracksOnly(out_dir),
            false,
            OsStr::new("nonexistent-mkvmerge"),
            &mut out,
            &|e| events.borrow_mut().push(e),
            &AtomicBool::new(false),
        )
        .unwrap();
        let events = events.into_inner();
        let Some(Event::Done { text, command, .. }) =
            events.iter().find(|e| matches!(e, Event::Done { .. }))
        else {
            panic!("expected Done event: {events:?}");
        };
        let cmd = command
            .as_deref()
            .expect("TracksOnly should emit mkvmerge command");
        assert!(cmd.starts_with("mkvmerge "), "{cmd}");
        let line = text
            .lines()
            .find_map(|l| l.strip_prefix("  ").filter(|s| s.starts_with("mkvmerge ")))
            .expect("text should include mkvmerge command line");
        assert_eq!(cmd, line);

        let dry_events = RefCell::new(Vec::new());
        let mut dry_out = Vec::new();
        run_until(
            &run,
            &mut store,
            dir.path(),
            &Mode::DryRun,
            false,
            OsStr::new("nonexistent-mkvmerge"),
            &mut dry_out,
            &|e| dry_events.borrow_mut().push(e),
            &AtomicBool::new(false),
        )
        .unwrap();
        let dry_events = dry_events.into_inner();
        let Some(Event::Done { command, .. }) =
            dry_events.iter().find(|e| matches!(e, Event::Done { .. }))
        else {
            panic!("expected Done event: {dry_events:?}");
        };
        assert!(command.is_none(), "{command:?}");
    }

    fn mux_ass_mkv(dir: &Path, name: &str, ass_body: &str, sync_ms: i64) -> PathBuf {
        let ass_path = dir.join(format!("{name}.ass"));
        let mkv_path = dir.join(format!("{name}.mkv"));
        std::fs::write(&ass_path, ass_body).unwrap();
        let mut cmd = std::process::Command::new("mkvmerge");
        cmd.args([
            "--quiet",
            "--deterministic",
            "2026",
            "--timestamp-scale",
            "1000000",
            "-o",
        ])
        .arg(&mkv_path)
        .args(["--language", "0:eng", "--track-name", "0:English"]);
        if sync_ms != 0 {
            cmd.args(["--sync", &format!("0:{sync_ms}")]);
        }
        cmd.arg(&ass_path);
        let status = cmd.status().unwrap();
        assert!(
            status.success(),
            "mkvmerge failed for {}",
            ass_path.display()
        );
        mkv_path
    }

    fn read_ass_blocks(mkv_path: &Path, track_id: usize) -> Vec<Block> {
        let (r, layout) = mkv::open(mkv_path).unwrap();
        let track = layout.tracks.iter().find(|t| t.id == track_id).unwrap();
        blocks::read_tracks(&r, &layout, &[track.number], true)
            .unwrap()
            .pop()
            .unwrap()
            .blocks
    }

    fn ass_retime_finding_from_blocks(
        file: &Path,
        track_id: usize,
        phase_ms: i64,
        blocks: &[Block],
        moves: &[(usize, i64, i64)],
    ) -> Finding {
        use crate::asr::place::{PlaceSummary, PlacementClass};
        use crate::store::{RetimeCue, RetimeFix, RetimeTrackKind};

        let mut cues = Vec::with_capacity(moves.len());
        for &(block_idx, new_start_ms, new_end_ms) in moves {
            let block = &blocks[block_idx];
            let payload = subs::c_string(&block.payload);
            let raw = crate::text::raw(Kind::Ass, &payload).replace('\r', "");
            let ev = crate::text::event(track_id, Kind::Ass, block, 1_000_000, None).unwrap();
            let before_ns = shift::scope_times(block, 1_000_000, None).unwrap();
            cues.push(RetimeCue {
                block: block_idx,
                style: ev.style,
                raw,
                before_ns,
                after_ns: (new_start_ms * 1_000_000, new_end_ms * 1_000_000),
                old_start_ms: ev.start_ms,
                old_end_ms: ev.end_ms,
                new_start_ms,
                new_end_ms,
                class: PlacementClass::VadConfirmed,
                flags: vec![],
                move_ms: new_start_ms - ev.start_ms,
                text_preview: String::new(),
            });
        }
        let occurrences = vec![crate::text::Occurrence {
            track: track_id,
            start_ms: cues[0].old_start_ms,
            end_ms: cues[0].old_end_ms,
        }];
        let total = cues.len();
        Finding {
            id: 0,
            file: file.to_string_lossy().into_owned(),
            style: String::new(),
            original: "ASR retime".into(),
            suggestion: format!("retime {total} cues"),
            reason: "100% word match".into(),
            source: "asr".into(),
            occurrences,
            before: vec![],
            after: vec![],
            timing: None,
            retime: Some(Box::new(RetimeFix {
                track: track_id,
                kind: RetimeTrackKind::Ass,
                block_count: blocks.len(),
                phase_ms,
                untouched_blocks: blocks.len() - total,
                audio_track: 0,
                audio_name: "English".into(),
                audio_language: "eng".into(),
                lead_ms: 150,
                summary: PlaceSummary {
                    total_cues: total,
                    total_words: total * 2,
                    matched_words: total * 2,
                    word_match_pct: 100,
                    has_vad: true,
                    median_move_ms: 400,
                    p90_move_ms: 400,
                    max_move_ms: 400,
                    vad_confirmed: total,
                    word_only: 0,
                    gap_filled: 0,
                    shifted: 0,
                    sound: 0,
                    flagged: 0,
                },
                cues,
                flagged_order: vec![],
                paired: vec![],
            })),
        }
    }

    fn save_and_decide_run(
        db_dir: &Path,
        mkv_path: &Path,
        findings: Vec<Finding>,
        accept_indices: &[usize],
    ) -> (Store, store::ScanRow, Vec<Finding>, Run) {
        let mut store = Store::open_at(&db_dir.join("subcheck.db")).unwrap();
        let langs = vec!["eng".to_string()];
        let scan = store
            .begin_scan(
                &store::RunHeader {
                    started: Timestamp::now(),
                    backend: "test".into(),
                    command: vec![],
                    prompt_version: 1,
                    version: "0".into(),
                    langs: langs.clone(),
                    asr_backend: None,
                },
                &[mkv_path.to_path_buf()],
            )
            .unwrap();
        let (size, mtime) = file_stamp(mkv_path).unwrap();
        let path_str = mkv_path.to_string_lossy().into_owned();
        let attempt = store::Attempt {
            scan: scan.id,
            path: &path_str,
            size,
            mtime,
            tracks: &[],
            truncated: None,
            at: Timestamp::now(),
        };
        let saved = store
            .save(
                &attempt,
                vec![store::Made {
                    with: store::CheckedWith::new("test", &langs, 1),
                    lines: findings.len(),
                    findings,
                }],
            )
            .unwrap();
        let decisions: Vec<_> = accept_indices
            .iter()
            .map(|&idx| store::Decision {
                finding: saved.findings[idx].id,
                state: store::State::Accepted,
                edited: None,
                layout: None,
                retime_skipped: Vec::new(),
                at: Timestamp::now(),
            })
            .collect();
        if !decisions.is_empty() {
            store.decide(&decisions).unwrap();
        }
        let run = store.run_view(&scan).unwrap();
        (store, scan, saved.findings, run)
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn apply_ass_retime_round_trip_with_signs_overlaps_permutation_and_already_applied() {
        if !crate::test_support::have_mkvmerge() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let ass_script = "\
[Script Info]
ScriptType: v4.00+
PlayResX: 1920
PlayResY: 1080

[V4+ Styles]
Format: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding
Style: Default,Arial,48,&H00FFFFFF,&H000000FF,&H00000000,&H00000000,0,0,0,0,100,100,0,0,1,2,0,2,10,10,10,1
Style: OP,Arial,40,&H00FFFFFF,&H000000FF,&H00000000,&H00000000,0,0,0,0,100,100,0,0,1,2,0,8,10,10,10,1

[Events]
Format: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text
Dialogue: 0,0:00:01.00,0:00:02.50,Default,A,0,0,0,,{\\i1}First line{\\i0}
Dialogue: 0,0:00:03.00,0:00:04.00,Default,,0,0,0,,{\\pos(100,50)}Sign text
Dialogue: 0,0:00:06.00,0:00:07.50,OP,,0,0,0,,Opening lyric
Dialogue: 0,0:00:08.00,0:00:09.80,Default,A,0,0,0,,Speaker one
Dialogue: 0,0:00:08.10,0:00:10.00,Default,B,0,0,0,,Speaker two
";
        let mkv = mux_ass_mkv(dir.path(), "mixed", ass_script, 0);
        let initial_blocks = read_ass_blocks(&mkv, 0);
        assert_eq!(initial_blocks.len(), 5);

        // Move dialogue cue 0 (1_000..2_500) across the untouched sign (3_000..4_000) to 4_200..5_700,
        // and shift simultaneous overlapping speakers 3 and 4 forward by +400 ms keeping overlap.
        let retime_finding = ass_retime_finding_from_blocks(
            &mkv,
            0,
            0,
            &initial_blocks,
            &[(0, 4_200, 5_700), (3, 8_400, 10_200), (4, 8_500, 10_400)],
        );
        let (mut store, scan, _, run) =
            save_and_decide_run(dir.path(), &mkv, vec![retime_finding], &[0]);

        let mut dry_out = Vec::new();
        let dry_summary = run_until(
            &run,
            &mut store,
            dir.path(),
            &Mode::DryRun,
            false,
            OsStr::new("mkvmerge"),
            &mut dry_out,
            &|_| {},
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(
            dry_summary,
            ApplyEnd::Done(Summary {
                fixed: 1,
                ..Summary::default()
            })
        );
        let dry_text = String::from_utf8(dry_out).unwrap();
        assert!(
            dry_text.contains("0:00:01.00 – 0:00:02.50 → 0:00:04.20 – 0:00:05.70  First line"),
            "{dry_text}"
        );

        let mut apply_out = Vec::new();
        let applied_summary = run_until(
            &run,
            &mut store,
            dir.path(),
            &Mode::Apply {
                backup: true,
                full: true,
            },
            false,
            OsStr::new("mkvmerge"),
            &mut apply_out,
            &|_| {},
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(
            applied_summary,
            ApplyEnd::Done(Summary {
                fixed: 1,
                remuxed: 1,
                ..Summary::default()
            })
        );

        let remuxed_blocks = read_ass_blocks(&mkv, 0);
        let events: Vec<_> = remuxed_blocks
            .iter()
            .map(|b| crate::text::event(0, Kind::Ass, b, 1_000_000, None).unwrap())
            .collect();
        // Block order is now Sign (3.00), First line (4.20), OP (6.00), Speaker one (8.40), Speaker two (8.50).
        let summary_rows: Vec<_> = events
            .iter()
            .map(|e| (e.style.as_str(), e.text.as_str(), e.start_ms, e.end_ms))
            .collect();
        assert_eq!(
            summary_rows,
            vec![
                ("Default", "Sign text", 3_000, 4_000),
                ("Default", "First line", 4_200, 5_700),
                ("OP", "Opening lyric", 6_000, 7_500),
                ("Default", "Speaker one", 8_400, 10_200),
                ("Default", "Speaker two", 8_500, 10_400),
            ]
        );

        // Second apply detects AlreadyApplied despite ReadOrder renumbering and block permutation.
        let run2 = store.run_view(&scan).unwrap();
        let mut second_out = Vec::new();
        let second_summary = run_until(
            &run2,
            &mut store,
            dir.path(),
            &Mode::Apply {
                backup: false,
                full: false,
            },
            false,
            OsStr::new("mkvmerge"),
            &mut second_out,
            &|_| {},
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(
            second_summary,
            ApplyEnd::Done(Summary {
                already: 1,
                ..Summary::default()
            })
        );
    }

    #[test]
    fn apply_ass_retime_preserves_early_sync_phase() {
        if !crate::test_support::have_mkvmerge() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let ass_script = "\
[Script Info]
ScriptType: v4.00+
PlayResX: 1920
PlayResY: 1080

[V4+ Styles]
Format: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding
Style: Default,Arial,48,&H00FFFFFF,&H000000FF,&H00000000,&H00000000,0,0,0,0,100,100,0,0,1,2,0,2,10,10,10,1

[Events]
Format: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text
Dialogue: 0,0:00:01.00,0:00:02.50,Default,,0,0,0,,Line one
Dialogue: 0,0:00:03.00,0:00:04.00,Default,,0,0,0,,{\\pos(100,50)}Sign
Dialogue: 0,0:00:05.00,0:00:06.50,Default,,0,0,0,,Line two
";
        let mkv = mux_ass_mkv(dir.path(), "early3", ass_script, 3);
        let initial_blocks = read_ass_blocks(&mkv, 0);
        assert_eq!(initial_blocks[0].timestamp, 1_003);

        let retime_finding = ass_retime_finding_from_blocks(
            &mkv,
            0,
            3,
            &initial_blocks,
            &[(0, 1_403, 2_903), (2, 5_403, 6_903)],
        );
        let (mut store, scan, _, run) =
            save_and_decide_run(dir.path(), &mkv, vec![retime_finding], &[0]);

        let mut out = Vec::new();
        let summary = run_until(
            &run,
            &mut store,
            dir.path(),
            &Mode::Apply {
                backup: true,
                full: true,
            },
            false,
            OsStr::new("mkvmerge"),
            &mut out,
            &|_| {},
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(
            summary,
            ApplyEnd::Done(Summary {
                fixed: 1,
                remuxed: 1,
                ..Summary::default()
            })
        );
        let out_text = String::from_utf8(out).unwrap();
        assert!(out_text.contains("--sync 0:3"), "{out_text}");

        let remuxed = read_ass_blocks(&mkv, 0);
        let times: Vec<_> = remuxed
            .iter()
            .map(|b| {
                (
                    b.timestamp,
                    b.timestamp + i64::try_from(b.duration.unwrap()).unwrap(),
                )
            })
            .collect();
        assert_eq!(times, [(1_403, 2_903), (3_003, 4_003), (5_403, 6_903)]);

        let run2 = store.run_view(&scan).unwrap();
        let mut out2 = Vec::new();
        let summary2 = run_until(
            &run2,
            &mut store,
            dir.path(),
            &Mode::Apply {
                backup: false,
                full: false,
            },
            false,
            OsStr::new("mkvmerge"),
            &mut out2,
            &|_| {},
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(
            summary2,
            ApplyEnd::Done(Summary {
                already: 1,
                ..Summary::default()
            })
        );
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn apply_ass_retime_composes_with_text_layout_untouched_sign_and_preview_layout() {
        if !crate::test_support::have_mkvmerge() {
            return;
        }
        let ass_script = "\
[Script Info]
ScriptType: v4.00+
PlayResX: 1920
PlayResY: 1080

[V4+ Styles]
Format: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding
Style: Default,Arial,48,&H00FFFFFF,&H000000FF,&H00000000,&H00000000,0,0,0,0,100,100,0,0,1,2,0,2,10,10,10,1

[Events]
Format: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text
Dialogue: 0,0:00:01.00,0:00:02.50,Default,,0,0,0,,{\\pos(100,50)}Teh sign
Dialogue: 0,0:00:01.00,0:00:02.50,Default,,0,0,0,,{\\i1}Teh cat{\\i0}.
Dialogue: 0,0:00:03.00,0:00:04.50,Default,,0,0,0,,{\\be2}Grape\\Nfruit\\Nwater
";
        let make_findings = |mkv: &Path, initial_blocks: &[Block]| {
            let sign_fix = Finding {
                id: 0,
                file: mkv.to_string_lossy().into_owned(),
                style: "Default".into(),
                original: "Teh sign".into(),
                suggestion: "The sign".into(),
                reason: "typo".into(),
                source: "llm".into(),
                occurrences: vec![crate::text::Occurrence {
                    track: 0,
                    start_ms: 1_000,
                    end_ms: 2_500,
                }],
                before: vec![],
                after: vec![],
                timing: None,
                retime: None,
            };
            let cat_fix = Finding {
                id: 0,
                file: mkv.to_string_lossy().into_owned(),
                style: "Default".into(),
                original: "Teh cat.".into(),
                suggestion: "The cat.".into(),
                reason: "typo".into(),
                source: "llm".into(),
                occurrences: vec![crate::text::Occurrence {
                    track: 0,
                    start_ms: 1_000,
                    end_ms: 2_500,
                }],
                before: vec![],
                after: vec![],
                timing: None,
                retime: None,
            };
            let layout_fix = Finding {
                id: 0,
                file: mkv.to_string_lossy().into_owned(),
                style: "Default".into(),
                original: "Grape fruit water".into(),
                suggestion: "Grapefruit".into(),
                reason: "typo".into(),
                source: "llm".into(),
                occurrences: vec![crate::text::Occurrence {
                    track: 0,
                    start_ms: 3_000,
                    end_ms: 4_500,
                }],
                before: vec![],
                after: vec![],
                timing: None,
                retime: None,
            };
            // Retime dialogue blocks 1 and 2, leaving sign block 0 untouched at (1_000, 2_500).
            let retime = ass_retime_finding_from_blocks(
                mkv,
                0,
                0,
                initial_blocks,
                &[(1, 5_000, 6_500), (2, 7_000, 8_500)],
            );
            vec![sign_fix, cat_fix, layout_fix, retime]
        };

        // (a) Combined one-pass apply of text + ass_layout + untouched sign + ASR retime.
        {
            let dir = tempfile::tempdir().unwrap();
            let mkv = mux_ass_mkv(dir.path(), "one_pass", ass_script, 0);
            let initial_blocks = read_ass_blocks(&mkv, 0);
            let findings = make_findings(&mkv, &initial_blocks);
            let (mut store, scan, saved, run) =
                save_and_decide_run(dir.path(), &mkv, findings, &[0, 1, 2, 3]);
            let approved = preview_layout(&run, &saved[2]).unwrap();
            store
                .decide(&[store::Decision {
                    finding: saved[2].id,
                    state: store::State::Accepted,
                    edited: None,
                    layout: Some(approved),
                    retime_skipped: Vec::new(),
                    at: Timestamp::now(),
                }])
                .unwrap();
            let run = store.run_view(&scan).unwrap();
            let mut out = Vec::new();
            let summary = run_until(
                &run,
                &mut store,
                dir.path(),
                &Mode::Apply {
                    backup: true,
                    full: true,
                },
                false,
                OsStr::new("mkvmerge"),
                &mut out,
                &|_| {},
                &AtomicBool::new(false),
            )
            .unwrap();
            assert_eq!(
                summary,
                ApplyEnd::Done(Summary {
                    fixed: 4,
                    remuxed: 1,
                    ..Summary::default()
                })
            );
            let events: Vec<_> = read_ass_blocks(&mkv, 0)
                .into_iter()
                .map(|b| crate::text::event(0, Kind::Ass, &b, 1_000_000, None).unwrap())
                .collect();
            let got: Vec<_> = events
                .iter()
                .map(|e| (e.start_ms, e.end_ms, e.raw.as_str()))
                .collect();
            assert_eq!(
                got,
                vec![
                    (1_000, 2_500, r"0,Default,,0,0,0,,{\pos(100,50)}The sign"),
                    (5_000, 6_500, r"0,Default,,0,0,0,,{\i1}The cat{\i0}."),
                    (7_000, 8_500, r"0,Default,,0,0,0,,{\be2}Grape-\Nfruit"),
                ]
            );
            let run2 = store.run_view(&scan).unwrap();
            let mut out2 = Vec::new();
            assert_eq!(
                run_until(
                    &run2,
                    &mut store,
                    dir.path(),
                    &Mode::Apply {
                        backup: false,
                        full: false
                    },
                    false,
                    OsStr::new("mkvmerge"),
                    &mut out2,
                    &|_| {},
                    &AtomicBool::new(false),
                )
                .unwrap(),
                ApplyEnd::Done(Summary {
                    already: 4,
                    ..Summary::default()
                })
            );
        }

        // (b) Separate pass order 1: text + ass_layout first, then ASR retime second.
        {
            let dir = tempfile::tempdir().unwrap();
            let mkv = mux_ass_mkv(dir.path(), "text_first", ass_script, 0);
            let initial_blocks = read_ass_blocks(&mkv, 0);
            let findings = make_findings(&mkv, &initial_blocks);
            let (mut store, scan, saved, run) =
                save_and_decide_run(dir.path(), &mkv, findings, &[0, 1, 2]);
            let approved = preview_layout(&run, &saved[2]).unwrap();
            store
                .decide(&[store::Decision {
                    finding: saved[2].id,
                    state: store::State::Accepted,
                    edited: None,
                    layout: Some(approved),
                    retime_skipped: Vec::new(),
                    at: Timestamp::now(),
                }])
                .unwrap();
            let run = store.run_view(&scan).unwrap();
            let mut out = Vec::new();
            assert_eq!(
                run_until(
                    &run,
                    &mut store,
                    dir.path(),
                    &Mode::Apply {
                        backup: true,
                        full: false
                    },
                    false,
                    OsStr::new("mkvmerge"),
                    &mut out,
                    &|_| {},
                    &AtomicBool::new(false),
                )
                .unwrap(),
                ApplyEnd::Done(Summary {
                    fixed: 3,
                    remuxed: 1,
                    ..Summary::default()
                })
            );

            // Accept ASR retime in pass 2.
            store
                .decide(&[store::Decision {
                    finding: saved[3].id,
                    state: store::State::Accepted,
                    edited: None,
                    layout: None,
                    retime_skipped: Vec::new(),
                    at: Timestamp::now(),
                }])
                .unwrap();
            let run2 = store.run_view(&scan).unwrap();
            let mut out2 = Vec::new();
            assert_eq!(
                run_until(
                    &run2,
                    &mut store,
                    dir.path(),
                    &Mode::Apply {
                        backup: false,
                        full: true
                    },
                    false,
                    OsStr::new("mkvmerge"),
                    &mut out2,
                    &|_| {},
                    &AtomicBool::new(false),
                )
                .unwrap(),
                ApplyEnd::Done(Summary {
                    fixed: 1,
                    already: 3,
                    remuxed: 1,
                    ..Summary::default()
                })
            );
        }

        // (c) Separate pass order 2: ASR retime first, then preview_layout + text + ass_layout + untouched sign text second.
        {
            let dir = tempfile::tempdir().unwrap();
            let mkv = mux_ass_mkv(dir.path(), "retime_first", ass_script, 0);
            let initial_blocks = read_ass_blocks(&mkv, 0);
            let findings = make_findings(&mkv, &initial_blocks);
            let (mut store, scan, saved, run) =
                save_and_decide_run(dir.path(), &mkv, findings, &[3]);
            let mut out = Vec::new();
            assert_eq!(
                run_until(
                    &run,
                    &mut store,
                    dir.path(),
                    &Mode::Apply {
                        backup: true,
                        full: false
                    },
                    false,
                    OsStr::new("mkvmerge"),
                    &mut out,
                    &|_| {},
                    &AtomicBool::new(false),
                )
                .unwrap(),
                ApplyEnd::Done(Summary {
                    fixed: 1,
                    remuxed: 1,
                    ..Summary::default()
                })
            );

            // preview_layout must succeed after ASR retime (both while Accepted and via applied_only).
            let run_after_retime = store.run_view(&scan).unwrap();
            let approved = preview_layout(&run_after_retime, &saved[2]).unwrap();
            assert_eq!(approved.result_rows, ["Grape-", "fruit"]);

            store
                .decide(&[store::Decision {
                    finding: saved[3].id,
                    state: store::State::Rejected,
                    edited: None,
                    layout: None,
                    retime_skipped: Vec::new(),
                    at: Timestamp::now(),
                }])
                .unwrap();
            let run_applied_only = store.run_view(&scan).unwrap();
            assert_eq!(
                preview_layout(&run_applied_only, &saved[2]).unwrap(),
                approved
            );

            // Re-accept retime + accept sign/dialogue wording/layout fixes and apply in pass 2.
            let at = Timestamp::now();
            store
                .decide(&[
                    store::Decision {
                        finding: saved[0].id,
                        state: store::State::Accepted,
                        edited: None,
                        layout: None,
                        retime_skipped: Vec::new(),
                        at,
                    },
                    store::Decision {
                        finding: saved[1].id,
                        state: store::State::Accepted,
                        edited: None,
                        layout: None,
                        retime_skipped: Vec::new(),
                        at,
                    },
                    store::Decision {
                        finding: saved[2].id,
                        state: store::State::Accepted,
                        edited: None,
                        layout: Some(approved),
                        retime_skipped: Vec::new(),
                        at,
                    },
                    store::Decision {
                        finding: saved[3].id,
                        state: store::State::Accepted,
                        edited: None,
                        layout: None,
                        retime_skipped: Vec::new(),
                        at,
                    },
                ])
                .unwrap();
            let run2 = store.run_view(&scan).unwrap();
            let mut out2 = Vec::new();
            assert_eq!(
                run_until(
                    &run2,
                    &mut store,
                    dir.path(),
                    &Mode::Apply {
                        backup: false,
                        full: true
                    },
                    false,
                    OsStr::new("mkvmerge"),
                    &mut out2,
                    &|_| {},
                    &AtomicBool::new(false),
                )
                .unwrap(),
                ApplyEnd::Done(Summary {
                    fixed: 3,
                    already: 1,
                    remuxed: 1,
                    ..Summary::default()
                })
            );
            let events: Vec<_> = read_ass_blocks(&mkv, 0)
                .into_iter()
                .map(|b| crate::text::event(0, Kind::Ass, &b, 1_000_000, None).unwrap())
                .collect();
            let got: Vec<_> = events
                .iter()
                .map(|e| (e.start_ms, e.end_ms, e.raw.as_str()))
                .collect();
            assert_eq!(
                got,
                vec![
                    (1_000, 2_500, r"0,Default,,0,0,0,,{\pos(100,50)}The sign"),
                    (5_000, 6_500, r"0,Default,,0,0,0,,{\i1}The cat{\i0}."),
                    (7_000, 8_500, r"0,Default,,0,0,0,,{\be2}Grape-\Nfruit"),
                ]
            );
        }
    }
}
