//! Everything subcheck keeps, in one SQLite database ([`Store`]): each scan, the checks it made of
//! each file, their findings, the decisions on them, apply's marks of the fixes it made or found,
//! and each scan's claude and codex calls ([`LlmCall`]). Findings and decisions belong to files
//! and checks; a run is the record of one scan and a view of its files.
//!
//! The database is `subcheck.db` in the state directory unless `SUBCHECK_DB` names another
//! ([`location`]). Other state, such as mpv's socket, stays in the state directory.
//!
//! The record types here are what the rest of subcheck works with: review's screen keeps a [`Run`]
//! in memory, assembled from the database, and a scan's events carry [`Record`]s to it.

mod db;
mod exchange;
mod view;
mod write;

use std::collections::{HashMap, HashSet};
use std::io;
use std::path::{Path, PathBuf};

use jiff::Timestamp;
use serde::{Deserialize, Serialize};

use crate::apply::shift;
use crate::asr::CueInput;
use crate::asr::pair::{self, TwinMapping};
use crate::asr::place::{self, CueFlag, PlaceSummary, PlacedCue, PlacementClass, SkipConflict};
use crate::disk;
use crate::llm::{Spent, Usage};
use crate::mkv::{self, Truncated};
use crate::text::Occurrence;

pub use db::{BUSY_TIMEOUT, Location, SCHEMA_VERSION, Store, location, location_from};
pub use exchange::{Imported, Known, LeftOut, Missing, same_file, same_time};
pub use view::{DecidedFinding, Selector, ShowFolder};
pub use write::{Attempt, Decided, Made, Saved, ScanRow, Swapped, is_busy};

/// The state directory, from explicit inputs. An empty or relative `XDG_STATE_HOME` is ignored,
/// as the XDG spec says: a relative one would resolve against the cwd.
///
/// An absolute `XDG_STATE_HOME` wins on macOS too: macOS has no such convention, so one that is
/// set was set on purpose (the tests rely on it to keep each run in a temporary directory).
pub fn state_dir_from(home: &Path, xdg_state: Option<&Path>, macos: bool) -> PathBuf {
    match xdg_state.filter(|p| p.is_absolute()) {
        Some(xdg) => xdg.join("subcheck"),
        None if macos => home.join("Library/Application Support/subcheck"),
        None => home.join(".local/state/subcheck"),
    }
}

/// `path` made absolute and lexically clean: `std::path::absolute`, then each `.` dropped and each
/// `..` popping the component before it (at the root it does nothing). A file's identity in the
/// store is its path as written, so `/m/x/../Show` must name the same files as `/m/Show`.
///
/// Lexical, not `canonicalize`, on purpose: stored paths are not symlink-resolved, so resolving
/// symlinks here would change every file's identity. The cost is that a `..` after a symlinked
/// directory goes to the link's parent, not to the target's.
pub fn absolute(path: &Path) -> io::Result<PathBuf> {
    use std::path::Component;
    let mut out = PathBuf::new();
    for c in disk::absolute(path)?.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                if matches!(out.components().next_back(), Some(Component::Normal(_))) {
                    out.pop();
                }
            }
            other => out.push(other),
        }
    }
    Ok(out)
}

/// The state directory for this process.
pub fn state_dir() -> io::Result<PathBuf> {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|h| h.is_absolute())
        .ok_or_else(|| io::Error::other("HOME is not set to an absolute path"))?;
    let xdg = std::env::var_os("XDG_STATE_HOME").map(PathBuf::from);
    Ok(state_dir_from(
        &home,
        xdg.as_deref(),
        cfg!(target_os = "macos"),
    ))
}

/// What a scan saved, as its events carry it to review's model ([`Run::add`]).
#[derive(Debug, Clone, PartialEq)]
#[allow(clippy::large_enum_variant)] // Finding is 8 bytes past the 200-byte delta over FileRecord
pub enum Record {
    File(FileRecord),
    Finding(Finding),
    Decision(Decision),
    Usage(LlmCall),
}

/// What a scan was made with: a `scans` row.
#[derive(Debug, Clone, PartialEq)]
pub struct RunHeader {
    pub started: Timestamp,
    pub backend: String,
    pub command: Vec<String>,
    pub prompt_version: u32,
    pub version: String,
    /// The languages checked, as given (`scan --lang`).
    pub langs: Vec<String>,
    /// The ASR backend label when ASR ran for this scan; `None` when ASR was off.
    pub asr_backend: Option<String>,
}

/// One of the checks `scan` makes of a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub enum Check {
    /// Proofreading by the LLM.
    #[default]
    Llm,
    /// Tracks shifted by whole frames (`timing`).
    Timing,
    /// Subtitle tracks (SRT, ASS, SSA) retimed line by line against speech audio (`asr`).
    Asr,
}

/// A file as a view shows it, put together from its checks ([`FileRecord::merge`]).
#[derive(Debug, Clone, PartialEq)]
pub struct FileRecord {
    pub path: String,
    pub size: u64,
    pub mtime: Timestamp,
    /// `None` when the file was checked; the reason when it failed.
    pub error: Option<String>,
    pub tracks: Vec<TrackRecord>,
    /// Distinct lines checked.
    pub lines: usize,
    /// Set when the file is shorter than its Segment says: the findings cover only what is there.
    pub truncated: Option<Truncated>,
    /// Its current checks; none for a file that only ever failed.
    pub checks: Vec<Check>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TrackRecord {
    /// mkvmerge track ID.
    pub id: usize,
    pub name: Option<String>,
    /// ISO 639-2, as the parser reads it: Matroska's default `eng` when the file gives none.
    pub language: String,
    /// LanguageBCP47, as the parser reads it. Left out of the JSON when absent, so a check from
    /// before it reads the same (and names a track tagged only in BCP 47 `(eng)`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language_bcp47: Option<String>,
    /// mpv's `--sid`: 1-based among the file's subtitle tracks of any codec.
    pub sid: usize,
    pub default: bool,
    /// `cues` or `walk`; for a track that could not be read, why.
    pub read: String,
}

impl TrackRecord {
    /// The track's name in the reports, as [`crate::mkv::shown_name`] gives it.
    pub fn shown_name(&self) -> String {
        let language = mkv::shown_language(&self.language, self.language_bcp47.as_deref());
        mkv::shown_name(self.name.as_deref(), language)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Finding {
    /// Given by the store: unique, never used again.
    pub id: u64,
    pub file: String,
    pub style: String,
    pub original: String,
    pub suggestion: String,
    pub reason: String,
    /// What produced it: `llm`, `timing`, or `asr`.
    pub source: String,
    pub occurrences: Vec<Occurrence>,
    /// Up to two lines on either side, in time order, for context.
    pub before: Vec<String>,
    pub after: Vec<String>,
    /// A timing finding's fix (source `timing`).
    pub timing: Option<TimingFix>,
    /// An ASR retime finding's fix (source `asr`).
    pub retime: Option<Box<RetimeFix>>,
}

/// Canonical per-cue identity for a paired subset track in [`CarryKey::Asr`].
pub type PairedCarryCues = Vec<(usize, i64, i64, usize, bool)>;

/// What makes a finding the same as another of its file, so that a decision on one carries to the
/// other ([`Finding::carry_key`]).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum CarryKey {
    /// A typo: its line and fix.
    Text {
        path: String,
        original: String,
        suggestion: String,
    },
    /// A timing fix: its track and each stretch's move, plus exact membership when guarded.
    Timing {
        path: String,
        track: usize,
        frame_ns: u64,
        /// Each stretch's `from_ms`, `to_ms` and `frames`, in order.
        stretches: Vec<(Option<i64>, Option<i64>, i64)>,
        scope: Option<TimingScope>,
        exclusions: Vec<(i64, i64)>,
    },
    /// An ASR retime fix: primary track, format/phase, planned cue moves, and paired track mappings.
    Asr {
        path: String,
        track: usize,
        kind: RetimeTrackKind,
        phase_ms: i64,
        cues: Vec<(usize, i64, i64, i64, i64)>,
        paired: Vec<(usize, PairedCarryCues)>,
    },
}

impl Finding {
    /// The check that made it, by its source.
    pub fn check(&self) -> Check {
        match self.source.as_str() {
            "timing" => Check::Timing,
            "asr" => Check::Asr,
            _ => Check::Llm,
        }
    }

    /// Its [`CarryKey`].
    pub fn carry_key(&self) -> CarryKey {
        if let Some(t) = &self.timing {
            let scope = t.scope.as_ref().map(TimingScope::canonical);
            let mut exclusions = Vec::new();
            if scope.is_some() {
                exclusions.extend(t.unshifted.iter().map(|l| (l.start_ms, l.end_ms)));
                exclusions.sort_unstable();
                exclusions.dedup();
            }
            return CarryKey::Timing {
                path: self.file.clone(),
                track: t.track,
                frame_ns: t.frame_ns,
                stretches: t
                    .stretches
                    .iter()
                    .map(|s| (s.from_ms, s.to_ms, s.frames))
                    .collect(),
                scope,
                exclusions,
            };
        }
        if let Some(r) = &self.retime {
            return CarryKey::Asr {
                path: self.file.clone(),
                track: r.track,
                kind: r.kind,
                phase_ms: r.phase_ms,
                cues: r
                    .cues
                    .iter()
                    .map(|c| {
                        (
                            c.block,
                            c.old_start_ms,
                            c.old_end_ms,
                            c.new_start_ms,
                            c.new_end_ms,
                        )
                    })
                    .collect(),
                paired: r
                    .paired
                    .iter()
                    .map(|p| {
                        (
                            p.track,
                            p.cues
                                .iter()
                                .map(|c| {
                                    (
                                        c.block,
                                        c.old_start_ms,
                                        c.old_end_ms,
                                        c.superset_index,
                                        c.exact_time,
                                    )
                                })
                                .collect(),
                        )
                    })
                    .collect(),
            };
        }
        CarryKey::Text {
            path: self.file.clone(),
            original: self.original.clone(),
            suggestion: self.suggestion.clone(),
        }
    }
}

/// A track shifted by whole frames, and how to put it back: every stretch moved by its frames.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimingFix {
    /// mkvmerge track ID.
    pub track: usize,
    /// The video's frame duration.
    pub frame_ns: u64,
    /// One for a whole-track shift; a partial track's in time order, in-sync ones included.
    pub stretches: Vec<FixStretch>,
    /// Lines left where they are: a partial track's whose times point both ways, and any track's
    /// in a window the scan puts at a shift the fix does not see.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unshifted: Vec<LineRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<TimingScope>,
    pub basis: Basis,
}

/// Exact membership and destinations of a guarded timing fix.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct TimingScope {
    pub events: Vec<ScopeEvent>,
}

impl TimingScope {
    pub(crate) fn canonical(&self) -> Self {
        let mut sorted = self.clone();
        sorted.events.sort_unstable();
        sorted
    }
}

/// A canonical event payload and its absolute start and end in nanoseconds.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct ScopeEvent {
    pub raw: String,
    pub before_ns: (i64, i64),
    pub after_ns: Option<(i64, i64)>,
}

/// Part of a track at one offset.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FixStretch {
    /// The first line's start; `None` from the start of the track.
    pub from_ms: Option<i64>,
    /// The last line's end; `None` to the end of the track.
    pub to_ms: Option<i64>,
    /// How late (positive) or early its lines are; 0 for a stretch in sync.
    pub frames: i64,
    /// The first and last lines it moves, as the scan read them; `None` in a stretch in sync or
    /// one with no lines of this track.
    pub first: Option<LineRef>,
    pub last: Option<LineRef>,
    /// The time of the frame that shows the error, for `Play`: a cut's first frame for a late
    /// stretch, the frame before the cut for an early one.
    pub frame_ms: Option<i64>,
}

/// One event, by its raw text (all but its ReadOrder) and times.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LineRef {
    pub raw: String,
    pub start_ms: i64,
    pub end_ms: i64,
}

/// What a timing finding rests on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Basis {
    /// The track's own times against the cuts.
    Cuts {
        times: usize,
        /// Windows at the offset (0 when the whole track decided it), of `windows`.
        agreeing: usize,
        windows: usize,
    },
    /// Its lines shared with another track of the file, `gap` frames after it.
    Lines {
        source: usize,
        /// Distinct shared times, and how many of them sit at `gap`.
        shared: usize,
        at_gap: usize,
        gap: i64,
    },
}

/// Subtitle container format persisted on a [`RetimeFix`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RetimeTrackKind {
    #[default]
    Srt,
    Ass,
    Ssa,
}

impl From<crate::subs::Kind> for RetimeTrackKind {
    fn from(kind: crate::subs::Kind) -> Self {
        match kind {
            crate::subs::Kind::Srt => Self::Srt,
            crate::subs::Kind::Ass => Self::Ass,
            crate::subs::Kind::Ssa => Self::Ssa,
        }
    }
}

impl From<RetimeTrackKind> for crate::subs::Kind {
    fn from(kind: RetimeTrackKind) -> Self {
        match kind {
            RetimeTrackKind::Srt => Self::Srt,
            RetimeTrackKind::Ass => Self::Ass,
            RetimeTrackKind::Ssa => Self::Ssa,
        }
    }
}

/// A subtitle track (and any paired subset tracks) retimed line by line against speech audio.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RetimeFix {
    /// Primary mkvmerge track ID.
    pub track: usize,
    #[serde(default)]
    pub kind: RetimeTrackKind,
    #[serde(default)]
    pub block_count: usize,
    #[serde(default)]
    pub phase_ms: i64,
    #[serde(default)]
    pub untouched_blocks: usize,
    /// Audio track mkvmerge ID used for ASR alignment.
    pub audio_track: usize,
    pub audio_name: String,
    pub audio_language: String,
    pub lead_ms: i64,
    pub summary: PlaceSummary,
    pub cues: Vec<RetimeCue>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub flagged_order: Vec<usize>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub paired: Vec<PairedRetimeTrack>,
}

/// One cue of a [`RetimeFix`] on the primary track, with scanned bytes and exact nanosecond times.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RetimeCue {
    pub block: usize,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub style: String,
    pub raw: String,
    pub before_ns: (i64, i64),
    pub after_ns: (i64, i64),
    pub old_start_ms: i64,
    pub old_end_ms: i64,
    pub new_start_ms: i64,
    pub new_end_ms: i64,
    pub class: PlacementClass,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub flags: Vec<CueFlag>,
    pub move_ms: i64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub text_preview: String,
}

/// A paired subset subtitle track whose cue times derive atomically from its superset [`RetimeFix`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairedRetimeTrack {
    pub track: usize,
    pub name: String,
    #[serde(default)]
    pub block_count: usize,
    #[serde(default)]
    pub untouched_blocks: usize,
    pub cues: Vec<PairedCue>,
}

/// One cue of a [`PairedRetimeTrack`], storing its scanned identity and superset twin link.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairedCue {
    pub block: usize,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub style: String,
    pub raw: String,
    pub before_ns: (i64, i64),
    pub old_start_ms: i64,
    pub old_end_ms: i64,
    pub superset_index: usize,
    pub exact_time: bool,
}

/// A track's cue times, `(start_ms, end_ms)` each.
pub type CueTimes = Vec<(i64, i64)>;

/// Resolved `(start_ms, end_ms)` pairs for the primary track and each paired track after applying skips.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedRetime {
    pub primary: CueTimes,
    /// Each paired track's ID and times, `None` where its cues do not fit and it is to be left as
    /// it is ([`pair::UNFITTED`]).
    pub paired: Vec<(usize, Option<CueTimes>)>,
}

impl RetimeFix {
    /// Timestamp grid and overlap policy for this fix's subtitle format.
    pub fn grid(&self) -> place::TrackGrid {
        match self.kind {
            RetimeTrackKind::Srt => place::TrackGrid::SRT,
            RetimeTrackKind::Ass | RetimeTrackKind::Ssa => place::TrackGrid::ass(self.phase_ms),
        }
    }

    /// Convert stored cues to placement-engine cues for skip resolution and conflict checks.
    pub(crate) fn placed_cues(&self) -> Vec<PlacedCue> {
        self.cues
            .iter()
            .enumerate()
            .map(|(index, c)| PlacedCue {
                index,
                old_start_ms: c.old_start_ms,
                old_end_ms: c.old_end_ms,
                new_start_ms: c.new_start_ms,
                new_end_ms: c.new_end_ms,
                class: c.class,
                flags: c.flags.clone(),
                move_ms: c.move_ms,
                text_preview: c.text_preview.clone(),
            })
            .collect()
    }

    /// Resolve primary and paired cue times with `skipped` cue indices reverted and safely clamped.
    pub fn resolve(&self, skipped: &[usize]) -> Result<ResolvedRetime, SkipConflict> {
        let grid = self.grid();
        let placed = self.placed_cues();
        let primary = place::resolve_with_skips_on_grid(&placed, skipped, grid)?;
        // Derivation compares what the lines say, and the fields an ASS or SSA line has before its
        // text would read as words of it.
        let line = |raw: &str| shift::fields_and_text(self.kind.into(), raw).1.to_owned();
        let superset_orig: Vec<CueInput> = self
            .cues
            .iter()
            .enumerate()
            .map(|(index, c)| CueInput {
                index,
                start_ms: c.old_start_ms,
                end_ms: c.old_end_ms,
                text: line(&c.raw),
            })
            .collect();
        let paired = self
            .paired
            .iter()
            .map(|p| {
                let (subset_orig, twins) = p.derived_from(line);
                let times = pair::derive_subset_times_on_grid(
                    &primary,
                    &superset_orig,
                    &subset_orig,
                    &twins,
                    grid,
                );
                (p.track, times)
            })
            .collect();
        Ok(ResolvedRetime { primary, paired })
    }
}

impl PairedRetimeTrack {
    /// Its cues as scanned, each with the text `line` reads from its stored form, and their twins.
    fn derived_from(&self, line: impl Fn(&str) -> String) -> (Vec<CueInput>, Vec<TwinMapping>) {
        self.cues
            .iter()
            .enumerate()
            .map(|(index, c)| {
                let cue = CueInput {
                    index,
                    start_ms: c.old_start_ms,
                    end_ms: c.old_end_ms,
                    text: line(&c.raw),
                };
                let twin = TwinMapping {
                    subset_index: index,
                    superset_index: c.superset_index,
                    exact_time: c.exact_time,
                };
                (cue, twin)
            })
            .unzip()
    }

    /// The times this track has in a file that was retimed by pairing's first rule
    /// ([`pair::first_rule_times_on_grid`]), its superset placed at `primary`.
    pub fn first_rule_times(
        &self,
        primary: &[(i64, i64)],
        grid: place::TrackGrid,
    ) -> Vec<(i64, i64)> {
        let (cues, twins) = self.derived_from(str::to_owned);
        pair::first_rule_times_on_grid(primary, &cues, &twins, grid)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Pending,
    Accepted,
    Rejected,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Decision {
    pub finding: u64,
    pub state: State,
    /// The reviewer's own wording, when it replaces the suggestion.
    pub edited: Option<String>,
    /// Explicit approval of the ASS changes to these events.
    pub layout: Option<AssLayout>,
    /// Sorted skipped cue indices on the primary track of a [`RetimeFix`].
    pub retime_skipped: Vec<usize>,
    pub at: Timestamp,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AssLayout {
    pub source_rows: Vec<String>,
    pub result_rows: Vec<String>,
    pub events: Vec<AssLayoutEvent>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AssLayoutEvent {
    pub occurrence: Occurrence,
    /// The Layer-through-Text fields, independent of remuxed ReadOrder.
    pub source: String,
    pub result: String,
}

/// A finding's fix, made in its file by `apply` (or found there already).
#[derive(Debug, Clone, PartialEq)]
pub struct Applied {
    pub finding: u64,
    pub at: Timestamp,
}

/// One LLM call a scan started, retries and failed ones too, with what its backend says it used: a
/// `usage` row. A backend that never says (`--llm-cmd`), or a call that could not be started,
/// leaves none.
#[derive(Debug, Clone, PartialEq)]
pub struct LlmCall {
    /// The file whose lines it carried: a line other files share is sent once, with the first.
    pub file: String,
    pub lines: usize,
    /// `None`, and no numbers in the row, when its backend said nothing of it: killed at the
    /// timeout, failing with nothing on stdout, printing something other than its JSON, or JSON
    /// with no usage in it.
    pub usage: Option<Usage>,
}

impl FileRecord {
    /// Take a later record of the same file, as a view puts a file's checks together: a failed
    /// attempt marks the file failed and leaves its checks standing; a check adds its kind and
    /// the file as it read it, with the lines it read, but a timing check keeps the LLM's lines.
    pub fn merge(&mut self, later: FileRecord) {
        if later.error.is_some() {
            if self.checks.is_empty() {
                *self = later;
            } else {
                self.error = later.error;
            }
            return;
        }
        let lines = if later.checks.contains(&Check::Llm) || !self.checks.contains(&Check::Llm) {
            later.lines
        } else {
            self.lines
        };
        let mut checks = std::mem::take(&mut self.checks);
        checks.extend(later.checks.iter().copied());
        checks.sort();
        checks.dedup();
        *self = FileRecord {
            lines,
            checks,
            ..later
        };
    }
}

/// What a paths view of `path` alone is called ([`Run::shown_name`]): its last part, or the whole
/// path when it has none, as `/` has not.
pub fn path_name(path: &Path) -> String {
    path.file_name()
        .map_or_else(|| path.to_string_lossy(), |n| n.to_string_lossy())
        .into_owned()
}

/// Some files as a view shows them ([`Store::view`]): a run's, or those under some paths; their
/// current findings with the latest decision for each. Review's screen keeps one in memory.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Run {
    pub name: String,
    pub header: Option<RunHeader>,
    pub files: Vec<FileRecord>,
    pub findings: Vec<Finding>,
    /// The latest decision per finding ID; a finding with none is pending.
    pub decisions: HashMap<u64, Decision>,
    /// Findings whose fix is in their file.
    pub applied: HashSet<u64>,
    /// What its LLM calls used, summed: none recorded in a run from before calls were.
    pub spent: Spent,
    /// The files under some paths, not a run's: `name` is the paths, quoted for the shell.
    pub of_paths: bool,
    /// For a paths view, the paths it shows, as given: review's screen names the view by them.
    pub paths: Vec<PathBuf>,
}

impl Run {
    /// Take one record as a view puts them together: a file's later record merges into its first,
    /// in its place ([`FileRecord::merge`]); the latest decision for a finding wins.
    pub fn add(&mut self, record: Record) {
        match record {
            Record::File(f) => match self.files.iter().position(|r| r.path == f.path) {
                Some(i) => self.files[i].merge(f),
                None => self.files.push(f),
            },
            Record::Finding(f) => self.findings.push(f),
            Record::Decision(d) => {
                self.decisions.insert(d.finding, d);
            }
            Record::Usage(call) => self.spent.add(call.usage.as_ref()),
        }
    }

    /// How messages name it: `run 2026-10-17T14-03-22`, or the paths it shows the files under.
    pub fn called(&self) -> String {
        if self.of_paths {
            self.name.clone()
        } else {
            format!("run {}", self.name)
        }
    }

    /// What review's screen calls the view, on the list pane's top border: `run <name>`; for a
    /// paths view, the last part of its first path, with `+N` for the others.
    pub fn shown_name(&self) -> String {
        if !self.of_paths {
            return format!("run {}", self.name);
        }
        let Some(first) = self.paths.first() else {
            return self.name.clone();
        };
        let name = path_name(first);
        match self.paths.len() {
            1 => name,
            n => format!("{name} +{}", n - 1),
        }
    }

    pub fn state_of(&self, finding: u64) -> State {
        self.decisions
            .get(&finding)
            .map_or(State::Pending, |d| d.state)
    }
}

/// What a file was checked with. A change in any of it is a different check, so the file is
/// checked again: another check, LLM or set of languages, or a new prompt or timing rules.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub struct CheckedWith {
    pub check: Check,
    /// The LLM; empty for the timing check.
    pub backend: String,
    /// Sorted, without repeats: `--lang eng --lang und` and `--lang und --lang eng` are one check.
    pub langs: Vec<String>,
    /// The LLM's prompt version, or the timing rules' version.
    pub prompt_version: u32,
}

impl CheckedWith {
    /// The LLM check.
    pub fn new(backend: &str, langs: &[String], prompt_version: u32) -> CheckedWith {
        let mut langs = langs.to_vec();
        langs.sort();
        langs.dedup();
        CheckedWith {
            check: Check::Llm,
            backend: backend.to_string(),
            langs,
            prompt_version,
        }
    }

    /// The timing check, by the rules of `version`.
    pub fn timing(langs: &[String], version: u32) -> CheckedWith {
        CheckedWith {
            check: Check::Timing,
            ..CheckedWith::new("", langs, version)
        }
    }

    /// The ASR retime check, by `backend` and placement rules of `version`.
    pub fn asr(backend: &str, langs: &[String], version: u32) -> CheckedWith {
        CheckedWith {
            check: Check::Asr,
            ..CheckedWith::new(backend, langs, version)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn absolute_removes_dot_and_dotdot_by_the_text_alone() {
        let abs = |p: &str| absolute(Path::new(p)).unwrap();
        assert_eq!(abs("/m/x/../Show"), Path::new("/m/Show"));
        assert_eq!(abs("/m/Show/."), Path::new("/m/Show"));
        assert_eq!(abs("/m/./Show/./E01.mkv"), Path::new("/m/Show/E01.mkv"));
        assert_eq!(abs("/m/a/b/../../Show"), Path::new("/m/Show"));
        // At the root a `..` has nowhere to go.
        assert_eq!(abs("/.."), Path::new("/"));
        assert_eq!(abs("/../../m"), Path::new("/m"));
        assert_eq!(abs("/m/../.."), Path::new("/"));
        // A trailing slash is not a component.
        assert_eq!(abs("/m/Show/"), Path::new("/m/Show"));
        assert_eq!(abs("/m/x/../Show/"), Path::new("/m/Show"));
        // A relative path starts at the working directory.
        let cwd = std::env::current_dir().unwrap();
        assert_eq!(abs("Show/./E01.mkv"), cwd.join("Show/E01.mkv"));
        assert_eq!(abs("x/../Show"), cwd.join("Show"));
        assert_eq!(abs("."), cwd);
    }

    #[test]
    fn state_dir_prefers_an_absolute_xdg_value() {
        let home = Path::new("/home/u");
        assert_eq!(
            state_dir_from(home, Some(Path::new("/x/state")), false),
            Path::new("/x/state/subcheck")
        );
        assert_eq!(
            state_dir_from(home, None, false),
            Path::new("/home/u/.local/state/subcheck")
        );
        assert_eq!(
            state_dir_from(home, Some(Path::new("relative")), false),
            Path::new("/home/u/.local/state/subcheck")
        );
        assert_eq!(
            state_dir_from(home, Some(Path::new("")), false),
            Path::new("/home/u/.local/state/subcheck")
        );
        assert_eq!(
            state_dir_from(home, None, true),
            Path::new("/home/u/Library/Application Support/subcheck")
        );
        // On macOS too, an XDG_STATE_HOME that is set wins: whoever set it meant it (the tests
        // point it at a temporary directory).
        assert_eq!(
            state_dir_from(home, Some(Path::new("/x/state")), true),
            Path::new("/x/state/subcheck")
        );
        assert_eq!(
            state_dir_from(home, Some(Path::new("relative")), true),
            Path::new("/home/u/Library/Application Support/subcheck")
        );
    }

    #[test]
    fn a_timing_fix_is_kept_as_json_of_its_own_shape() {
        // The `timing` column: what a timing finding's fix was, read back whole.
        let line = |start_ms| LineRef {
            raw: "0,D,,0,0,0,,Line.".into(),
            start_ms,
            end_ms: start_ms + 1000,
        };
        let fix = TimingFix {
            track: 5,
            frame_ns: 41_708_333,
            stretches: vec![FixStretch {
                from_ms: None,
                to_ms: None,
                frames: 1,
                first: Some(line(1000)),
                last: Some(line(9000)),
                frame_ms: Some(1_091_924),
            }],
            unshifted: vec![],
            scope: None,
            basis: Basis::Cuts {
                times: 289,
                agreeing: 7,
                windows: 9,
            },
        };
        let json = serde_json::to_string(&fix).unwrap();
        assert!(
            json.contains(r#""basis":{"kind":"cuts","times":289,"agreeing":7,"windows":9}"#),
            "{json}"
        );
        assert!(!json.contains("unshifted"), "{json}");
        assert!(!json.contains("scope"), "{json}");
        assert_eq!(serde_json::from_str::<TimingFix>(&json).unwrap(), fix);
        let scoped = TimingFix {
            scope: Some(TimingScope {
                events: vec![ScopeEvent {
                    raw: line(1000).raw,
                    before_ns: (1_000_000_000, 2_000_000_000),
                    after_ns: Some((960_000_000, 1_960_000_000)),
                }],
            }),
            ..fix
        };
        let json = serde_json::to_string(&scoped).unwrap();
        assert!(json.contains(r#""scope":{"events":"#), "{json}");
        assert_eq!(serde_json::from_str::<TimingFix>(&json).unwrap(), scoped);
    }

    #[test]
    fn a_files_later_records_merge_as_a_view_puts_its_checks_together() {
        let record = |checks: &[Check], lines, error: Option<&str>| FileRecord {
            path: "/m/a.mkv".into(),
            size: 1,
            mtime: Timestamp::UNIX_EPOCH,
            error: error.map(Into::into),
            tracks: vec![],
            lines,
            truncated: None,
            checks: checks.to_vec(),
        };
        // The timing check added alone keeps the LLM's lines.
        let mut f = record(&[Check::Llm], 412, None);
        f.merge(record(&[Check::Timing], 0, None));
        assert_eq!(f, record(&[Check::Llm, Check::Timing], 412, None));
        // A failed attempt leaves the checks standing.
        f.merge(record(&[], 0, Some("LLM: boom")));
        assert_eq!(
            f,
            record(&[Check::Llm, Check::Timing], 412, Some("LLM: boom"))
        );
        // Both made again: the new lines, and no failure.
        f.merge(record(&[Check::Llm, Check::Timing], 380, None));
        assert_eq!(f, record(&[Check::Llm, Check::Timing], 380, None));
        // A file that only ever failed is its failure, until a check is made.
        let mut failed = record(&[], 0, Some("cannot read"));
        failed.merge(record(&[], 0, Some("still cannot")));
        assert_eq!(failed, record(&[], 0, Some("still cannot")));
        failed.merge(record(&[Check::Timing], 0, None));
        assert_eq!(failed, record(&[Check::Timing], 0, None));
    }

    fn retime_cue(
        block: usize,
        style: &str,
        raw: &str,
        old: (i64, i64),
        new: (i64, i64),
        class: PlacementClass,
        flags: Vec<CueFlag>,
    ) -> RetimeCue {
        let text_preview = if flags.is_empty() {
            String::new()
        } else {
            raw.into()
        };
        RetimeCue {
            block,
            style: style.into(),
            raw: raw.into(),
            before_ns: (old.0 * 1_000_000, old.1 * 1_000_000),
            after_ns: (new.0 * 1_000_000, new.1 * 1_000_000),
            old_start_ms: old.0,
            old_end_ms: old.1,
            new_start_ms: new.0,
            new_end_ms: new.1,
            class,
            flags,
            move_ms: new.0 - old.0,
            text_preview,
        }
    }

    fn paired_cue(
        block: usize,
        style: &str,
        raw: &str,
        old: (i64, i64),
        superset_index: usize,
        exact_time: bool,
    ) -> PairedCue {
        PairedCue {
            block,
            style: style.into(),
            raw: raw.into(),
            before_ns: (old.0 * 1_000_000, old.1 * 1_000_000),
            old_start_ms: old.0,
            old_end_ms: old.1,
            superset_index,
            exact_time,
        }
    }

    fn sample_retime_fix() -> RetimeFix {
        use crate::asr::place::{CueFlag, PlaceSummary, PlacementClass};

        RetimeFix {
            track: 6,
            kind: RetimeTrackKind::Srt,
            block_count: 3,
            phase_ms: 0,
            untouched_blocks: 0,
            audio_track: 1,
            audio_name: "English".into(),
            audio_language: "eng".into(),
            lead_ms: 150,
            summary: PlaceSummary {
                total_cues: 3,
                total_words: 12,
                matched_words: 11,
                word_match_pct: 91,
                has_vad: true,
                median_move_ms: 400,
                p90_move_ms: 500,
                max_move_ms: 500,
                vad_confirmed: 2,
                word_only: 1,
                gap_filled: 0,
                shifted: 0,
                sound: 0,
                flagged: 1,
            },
            cues: vec![
                retime_cue(
                    0,
                    "",
                    "First line.",
                    (1_000, 2_500),
                    (1_400, 2_900),
                    PlacementClass::VadConfirmed,
                    vec![],
                ),
                retime_cue(
                    1,
                    "",
                    "Second line.",
                    (4_000, 5_500),
                    (4_500, 6_000),
                    PlacementClass::WordOnly,
                    vec![CueFlag::LowConfWordOnly],
                ),
                retime_cue(
                    2,
                    "",
                    "[door slams]",
                    (8_000, 9_000),
                    (8_400, 9_400),
                    PlacementClass::Sound,
                    vec![],
                ),
            ],
            flagged_order: vec![1],
            paired: vec![PairedRetimeTrack {
                track: 4,
                name: "English Plain".into(),
                block_count: 2,
                untouched_blocks: 0,
                cues: vec![
                    paired_cue(0, "", "First line.", (1_000, 2_500), 0, true),
                    paired_cue(1, "", "Second line.", (4_000, 5_500), 1, true),
                ],
            }],
        }
    }

    #[test]
    fn retime_fix_json_roundtrip_and_resolve_with_skips() {
        let fix = sample_retime_fix();
        let json = serde_json::to_string(&fix).unwrap();
        assert_eq!(serde_json::from_str::<RetimeFix>(&json).unwrap(), fix);

        let all_applied = fix.resolve(&[]).unwrap();
        assert_eq!(
            all_applied.primary,
            vec![(1_400, 2_900), (4_500, 6_000), (8_400, 9_400)]
        );
        assert_eq!(
            all_applied.paired,
            vec![(4, Some(vec![(1_400, 2_900), (4_500, 6_000)]))]
        );

        let skipped_one = fix.resolve(&[1]).unwrap();
        assert_eq!(
            skipped_one.primary,
            vec![(1_400, 2_900), (4_000, 5_500), (8_400, 9_400)]
        );
        assert_eq!(
            skipped_one.paired,
            vec![(4, Some(vec![(1_400, 2_900), (4_000, 5_500)]))]
        );
    }

    #[test]
    fn finding_check_and_carry_key_for_asr() {
        use crate::asr::place::{PlaceSummary, PlacementClass};

        let make = |new_start_ms: i64, paired_track: usize| Finding {
            id: 1,
            file: "/m/E01.mkv".into(),
            style: String::new(),
            original: "drift".into(),
            suggestion: "retime".into(),
            reason: "91% word match".into(),
            source: "asr".into(),
            occurrences: vec![],
            before: vec![],
            after: vec![],
            timing: None,
            retime: Some(Box::new(RetimeFix {
                track: 6,
                kind: RetimeTrackKind::Srt,
                block_count: 1,
                phase_ms: 0,
                untouched_blocks: 0,
                audio_track: 1,
                audio_name: "English".into(),
                audio_language: "eng".into(),
                lead_ms: 150,
                summary: PlaceSummary {
                    total_cues: 1,
                    total_words: 2,
                    matched_words: 2,
                    word_match_pct: 100,
                    has_vad: true,
                    median_move_ms: 400,
                    p90_move_ms: 400,
                    max_move_ms: 400,
                    vad_confirmed: 1,
                    word_only: 0,
                    gap_filled: 0,
                    shifted: 0,
                    sound: 0,
                    flagged: 0,
                },
                cues: vec![RetimeCue {
                    block: 0,
                    style: String::new(),
                    raw: "Hello there.".into(),
                    before_ns: (1_000_000_000, 2_000_000_000),
                    after_ns: (new_start_ms * 1_000_000, (new_start_ms + 1_000) * 1_000_000),
                    old_start_ms: 1_000,
                    old_end_ms: 2_000,
                    new_start_ms,
                    new_end_ms: new_start_ms + 1_000,
                    class: PlacementClass::VadConfirmed,
                    flags: vec![],
                    move_ms: new_start_ms - 1_000,
                    text_preview: String::new(),
                }],
                flagged_order: vec![],
                paired: vec![PairedRetimeTrack {
                    track: paired_track,
                    name: "Plain".into(),
                    block_count: 1,
                    untouched_blocks: 0,
                    cues: vec![PairedCue {
                        block: 0,
                        style: String::new(),
                        raw: "Hello there.".into(),
                        before_ns: (1_000_000_000, 2_000_000_000),
                        old_start_ms: 1_000,
                        old_end_ms: 2_000,
                        superset_index: 0,
                        exact_time: true,
                    }],
                }],
            })),
        };

        let a = make(1_400, 4);
        assert_eq!(a.check(), Check::Asr);
        assert_eq!(a.carry_key(), make(1_400, 4).carry_key());
        assert_ne!(a.carry_key(), make(1_500, 4).carry_key());
        assert_ne!(a.carry_key(), make(1_400, 5).carry_key());
    }

    #[test]
    fn legacy_v3_srt_retime_fix_json_deserializes_with_srt_defaults() {
        let legacy_json = r#"{
            "track": 6,
            "audio_track": 1,
            "audio_name": "English",
            "audio_language": "eng",
            "lead_ms": 150,
            "summary": {
                "total_cues": 1,
                "total_words": 2,
                "matched_words": 2,
                "word_match_pct": 100,
                "has_vad": true,
                "median_move_ms": 400,
                "p90_move_ms": 400,
                "max_move_ms": 400,
                "vad_confirmed": 1,
                "word_only": 0,
                "gap_filled": 0,
                "shifted": 0,
                "sound": 0,
                "flagged": 0
            },
            "cues": [{
                "block": 0,
                "raw": "Hello.",
                "before_ns": [1000000000, 2000000000],
                "after_ns": [1400000000, 2400000000],
                "old_start_ms": 1000,
                "old_end_ms": 2000,
                "new_start_ms": 1400,
                "new_end_ms": 2400,
                "class": "VadConfirmed",
                "move_ms": 400
            }],
            "paired": [{
                "track": 4,
                "name": "English Plain",
                "cues": [{
                    "block": 0,
                    "raw": "Hello.",
                    "before_ns": [1000000000, 2000000000],
                    "old_start_ms": 1000,
                    "old_end_ms": 2000,
                    "superset_index": 0,
                    "exact_time": true
                }]
            }]
        }"#;

        let fix: RetimeFix =
            serde_json::from_str(legacy_json).expect("legacy v3 JSON should parse");
        assert_eq!(fix.kind, RetimeTrackKind::Srt);
        assert_eq!(fix.block_count, 0);
        assert_eq!(fix.phase_ms, 0);
        assert_eq!(fix.untouched_blocks, 0);
        assert_eq!(fix.grid(), place::TrackGrid::SRT);
        assert_eq!(fix.cues[0].style, "");
        assert_eq!(fix.paired[0].block_count, 0);
        assert_eq!(fix.paired[0].untouched_blocks, 0);
        assert_eq!(fix.paired[0].cues[0].style, "");
    }

    fn ass_retime_finding(kind: RetimeTrackKind, phase_ms: i64) -> Finding {
        let rows = [
            (
                2,
                1,
                "0,Default,,0,0,0,,Speaker A",
                (1_003, 3_003),
                (1_403, 3_403),
                0,
                true,
            ),
            (
                3,
                2,
                "0,Default,,0,0,0,,Speaker B",
                (1_003, 2_503),
                (1_403, 2_903),
                1,
                true,
            ),
            (
                7,
                5,
                "0,Default,,0,0,0,,Next line",
                (4_003, 5_003),
                (4_403, 5_403),
                2,
                false,
            ),
        ];
        let cues = rows
            .iter()
            .map(|&(b, _, raw, old, new, _, _)| {
                retime_cue(
                    b,
                    "Default",
                    raw,
                    old,
                    new,
                    PlacementClass::VadConfirmed,
                    vec![],
                )
            })
            .collect();
        let paired_cues = rows
            .iter()
            .map(|&(_, pb, raw, old, _, sup, exact)| {
                paired_cue(pb, "Default", raw, old, sup, exact)
            })
            .collect();
        Finding {
            id: 1,
            file: "/m/E01.mkv".into(),
            style: String::new(),
            original: "drift".into(),
            suggestion: "retime".into(),
            reason: "95% word match".into(),
            source: "asr".into(),
            occurrences: vec![],
            before: vec![],
            after: vec![],
            timing: None,
            retime: Some(Box::new(RetimeFix {
                track: 6,
                kind,
                block_count: 10,
                phase_ms,
                untouched_blocks: 7,
                audio_track: 1,
                audio_name: "English".into(),
                audio_language: "eng".into(),
                lead_ms: 150,
                summary: PlaceSummary {
                    total_cues: 3,
                    total_words: 8,
                    matched_words: 8,
                    word_match_pct: 100,
                    has_vad: true,
                    median_move_ms: 400,
                    p90_move_ms: 400,
                    max_move_ms: 400,
                    vad_confirmed: 3,
                    word_only: 0,
                    gap_filled: 0,
                    shifted: 0,
                    sound: 0,
                    flagged: 0,
                },
                cues,
                flagged_order: vec![],
                paired: vec![PairedRetimeTrack {
                    track: 4,
                    name: "English Plain".into(),
                    block_count: 8,
                    untouched_blocks: 5,
                    cues: paired_cues,
                }],
            })),
        }
    }

    #[test]
    fn ass_retime_fix_round_trips_json_and_carry_key_distinguishes_kind_and_phase() {
        let ass_finding = ass_retime_finding(RetimeTrackKind::Ass, 3);
        let ass_fix = ass_finding.retime.as_deref().unwrap();
        let json = serde_json::to_string(ass_fix).unwrap();
        let decoded: RetimeFix = serde_json::from_str(&json).unwrap();
        assert_eq!(&decoded, ass_fix);
        assert_eq!(decoded.grid(), place::TrackGrid::ass(3));

        // resolve(&[]) uses TrackGrid::ass(3), preserving the overlapping simultaneous speakers.
        let resolved = decoded.resolve(&[]).unwrap();
        assert_eq!(
            resolved.primary,
            vec![(1_403, 3_403), (1_403, 2_903), (4_403, 5_403)]
        );
        assert_eq!(
            resolved.paired,
            vec![(
                4,
                Some(vec![(1_403, 3_403), (1_403, 2_903), (4_403, 5_403)])
            )]
        );

        assert_ne!(
            ass_finding.carry_key(),
            ass_retime_finding(RetimeTrackKind::Ssa, 3).carry_key()
        );
        assert_ne!(
            ass_finding.carry_key(),
            ass_retime_finding(RetimeTrackKind::Ass, 0).carry_key()
        );
    }

    #[test]
    fn an_ass_paired_cue_is_the_same_line_as_its_twin_by_its_text_alone() {
        // The twin moves 400 ms, from 4.003 s; the paired cue starts half a second before it.
        let resolved = |twin: &str, paired: &str| {
            let mut finding = ass_retime_finding(RetimeTrackKind::Ass, 3);
            let fix = finding.retime.as_deref_mut().unwrap();
            fix.cues[2].raw = twin.into();
            fix.paired[0].cues[2] = paired_cue(5, "Default", paired, (3_503, 4_503), 2, false);
            fix.resolve(&[]).unwrap().paired[0].1.as_ref().unwrap()[2]
        };

        // Two sounds share every field before their text, and no words: the cue moves as its twin.
        assert_eq!(
            resolved(
                "0,Default,,0,0,0,,[phone rings]",
                "0,Default,,0,0,0,,[sighs]"
            ),
            (3_903, 4_903)
        );
        // One line under two styles and names starts where the twin was placed.
        assert_eq!(
            resolved("0,Top,JOHN,0,0,0,,Come in", "0,Default,,0,0,0,,Come in"),
            (4_403, 5_403)
        );
    }
}
