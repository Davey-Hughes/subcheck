//! A timing fix on its track: every event of a stretch that moves, moved by whole frames on the
//! video's frame grid, each time to the same place in its new frame. Pure: the fix, the blocks and
//! the grid in, new times or an outcome out.

use std::collections::HashSet;

use super::patch::{Outcome, Track};
use crate::blocks::Block;
use crate::store::{Finding, FixStretch, LineRef, Run, ScopeEvent, State, TimingFix, TimingScope};
use crate::subs::{self, Kind};
use crate::text;
use crate::timing::{Video, lines};

/// The run's accepted timing findings, in run order.
pub fn fixes(run: &Run) -> Vec<&Finding> {
    run.findings
        .iter()
        .filter(|f| f.timing.is_some() && run.state_of(f.id) == State::Accepted)
        .collect()
}

/// The video's frames: frame n (counted from the first keyframe) at `phase + n * frame`, stored
/// rounded to the timestamp scale, as mkvmerge stores them. `frame` is the exact duration the
/// DefaultDuration stands for, and `phase` the offset that puts every keyframe on a frame. In
/// ticks of `1/den` ns.
#[derive(Debug, Clone, Copy)]
pub struct Grid<'a> {
    phase: i128,
    frame: i128,
    den: i128,
    /// TimestampScale, in ns.
    scale: i128,
    /// The phases that put every keyframe on a frame, `[lo, hi)`; `phase` is their middle. Where
    /// none does, `lo == hi`: the one phase that puts them all on frames if a frame exactly
    /// between two stored times may be stored at either, as their stored times say it is.
    lo: i128,
    hi: i128,
    /// Such frames' stored times as the file gives them, by frame (ns), in frame order: a
    /// keyframe's in the Cues ([`Grid::cued`]), another's read from its Cluster.
    known: &'a [(i128, i128)],
}

/// Frame rates whose frame duration is no whole number of nanoseconds, as (frames, seconds): a
/// DefaultDuration within a nanosecond of one stands for it.
const RATES: [(i128, i128); 13] = [
    (24_000, 1001),
    (30_000, 1001),
    (48_000, 1001),
    (60_000, 1001),
    (120_000, 1001),
    (24, 1),
    (25, 1),
    (30, 1),
    (48, 1),
    (50, 1),
    (60, 1),
    (100, 1),
    (120, 1),
];

impl Grid<'_> {
    /// The grid of `video`'s frames, timestamps at `scale`; an error when no phase puts every
    /// keyframe on a frame (the frames are on no one grid, or not at the DefaultDuration).
    pub fn fit(video: &Video, scale: u64) -> Result<Grid<'static>, String> {
        let frame_ns = i128::from(video.frame_ns().max(1));
        let (frame, den) = RATES
            .iter()
            .map(|&(frames, seconds)| (1_000_000_000 * seconds, frames))
            .find(|&(ns, den)| (ns - frame_ns * den).abs() < den)
            .unwrap_or((frame_ns, 1));
        let scale = i128::from(scale.max(1));
        let first = video.keyframes_ns().first().map_or(0, |&k| i128::from(k));
        // Each keyframe stored at `k` was at a time in [k - scale/2, k + scale/2). Or at k +
        // scale/2, where the keyframes show the mux stores such a time either way. Keyframes that
        // fit a range of phases say nothing of that, and the frames are taken to be rounded half
        // up, as mkvmerge does.
        let (mut lo, mut hi) = (i128::MIN, i128::MAX);
        for &k in video.keyframes_ns() {
            let k = i128::from(k);
            let n = ((k - first) * den * 2 + frame).div_euclid(frame * 2);
            lo = lo.max((k * 2 - scale) * den / 2 - n * frame);
            hi = hi.min((k * 2 + scale) * den / 2 - n * frame);
        }
        if lo > hi {
            return Err("the video's keyframes are on no one frame grid".into());
        }
        Ok(Grid {
            phase: lo + (hi - lo) / 2,
            frame,
            den,
            scale,
            lo,
            hi,
            known: &[],
        })
    }

    /// This grid, with `known` frames' stored times as the file gives them: each one exactly
    /// between two stored times, at either ([`Grid::either`]). In frame order.
    pub fn knowing<'k>(&self, known: &'k [(i128, i128)]) -> Grid<'k> {
        Grid { known, ..*self }
    }

    /// `video`'s keyframes exactly between two stored times, with the times the Cues give them.
    pub fn cued(&self, video: &Video) -> Vec<(i128, i128)> {
        video
            .keyframes_ns()
            .iter()
            .map(|&k| (self.frame_of(i128::from(k)), i128::from(k)))
            .filter(|&(n, k)| self.is_tie(n) && self.either(n).contains(&k))
            .collect()
    }

    /// Frame `n`'s time, in ns.
    fn at(&self, n: i128) -> i128 {
        self.given(n).unwrap_or_else(|| self.rounded(n))
    }

    /// Frame `n`'s time as the file gives it, if it does.
    fn given(&self, n: i128) -> Option<i128> {
        let i = self.known.binary_search_by_key(&n, |&(k, _)| k).ok()?;
        Some(self.known[i].1)
    }

    /// Frame `n`'s time at the phase, rounded half up.
    fn rounded(&self, n: i128) -> i128 {
        let t = self.phase + n * self.frame;
        let unit = self.den * self.scale;
        (t * 2 + unit).div_euclid(unit * 2) * self.scale
    }

    /// Whether frame `n` is exactly between two stored times at the one phase, so stored at
    /// either, and not known from the file.
    fn is_tie(&self, n: i128) -> bool {
        let below = Grid {
            phase: self.phase - 1,
            ..*self
        };
        self.lo == self.hi && self.given(n).is_none() && below.rounded(n) != self.rounded(n)
    }

    /// The two times frame `n`, exactly between them, may be stored at: the earlier first.
    pub fn either(&self, n: i128) -> [i128; 2] {
        let later = self.rounded(n);
        [later - self.scale, later]
    }

    /// The frame a line starting or ending at `x` starts or stops showing on: the first at or after
    /// it, `T(n-1) < x ≤ T(n)`. An i128: at a short enough frame, a time read from a corrupt file is
    /// more frames in than an i64 counts.
    pub fn frame_of(&self, x: i128) -> i128 {
        // T(n) >= x when frame n's time rounds to the k-th multiple of the scale or later, k =
        // ceil(x / scale): when 2 (phase + n frame) >= (2k - 1) unit. T(n) never falls as n
        // rises, so the least such n is the frame, however many frames share one stored time.
        let ceil = |a: i128, b: i128| -(-a).div_euclid(b);
        let k = ceil(x, self.scale);
        let mut n = ceil(
            (2 * k - 1) * self.den * self.scale - 2 * self.phase,
            2 * self.frame,
        );
        // One read at the earlier of its two times may come before `x`.
        while self.at(n) < x {
            n += 1;
        }
        n
    }

    /// The frames `x` may be on ([`Grid::frame_of`]): the first with each frame exactly between
    /// two stored times, and not read from the file, at the later; the second with them at the
    /// earlier.
    pub fn frames_of(&self, x: i128) -> [i128; 2] {
        let first = self.frame_of(x);
        let mut last = first;
        while self.is_tie(last) && self.at(last) - self.scale < x {
            last += 1;
        }
        [first, last]
    }

    /// The rendered frame, when neither the allowed phases nor a stored-time tie changes it.
    pub(crate) fn certain_frame_of(&self, x: i128) -> Option<i128> {
        let [first, last] = self.frame_bounds(x);
        (first == last).then_some(first)
    }

    fn frame_bounds(&self, x: i128) -> [i128; 2] {
        let late = Grid {
            phase: self.lo.max(self.hi - 1),
            ..*self
        };
        let early = Grid {
            phase: self.lo,
            ..*self
        };
        [late.frames_of(x)[0], early.frames_of(x)[1]]
    }

    /// `x` moved `frames` frames earlier (later when negative), to the same place in its new
    /// frame, rounded to `precision` and kept inside that frame: rounding never makes it another.
    /// Never before 0: a line at the very start stays there.
    pub fn moved(&self, x: i128, frames: i64, precision: i128) -> i128 {
        self.moved_with(&[], x, frames, precision)
    }

    /// [`Grid::moved`], with each frame in `down`, one exactly between two stored times, stored
    /// at the earlier.
    fn moved_with(&self, down: &[i128], x: i128, frames: i64, precision: i128) -> i128 {
        let at = |n| self.at(n) - if down.contains(&n) { self.scale } else { 0 };
        // A frame stored earlier may come before `x`, and the next be the first at or after it.
        let mut n = self.frame_of(x);
        while at(n) < x {
            n += 1;
        }
        let m = n - i128::from(frames);
        let y = x - (at(n) - at(m));
        let rounded = (y + precision / 2).div_euclid(precision) * precision;
        // The multiples of `precision` in (T(m-1), T(m)]: none when a frame is shorter than that.
        let (lo, hi) = (at(m - 1), at(m));
        let first = lo.div_euclid(precision) * precision + precision;
        let last = hi.div_euclid(precision) * precision;
        let kept = if first <= last {
            rounded.clamp(first, last)
        } else {
            rounded
        };
        kept.max(0)
    }

    /// The frames moving `x` reads (n-1, n, m-1 and m), and those another phase, or a frame stored
    /// at the earlier of two times, may make them instead.
    fn read_by(&self, x: i128, frames: i64) -> Vec<i128> {
        let n = self.frame_of(x);
        let m = n - i128::from(frames);
        let mut read: Vec<i128> = (n - 2..=n + 1).chain(m - 2..=m + 1).collect();
        read.sort_unstable();
        read.dedup();
        read
    }

    /// Of `frames`, those stored at either of two times ([`Grid::is_tie`]).
    fn ties(&self, frames: &[i128]) -> Vec<i128> {
        frames.iter().copied().filter(|&k| self.is_tie(k)).collect()
    }

    /// The frames whose stored times, read from the file, may settle where moving `x` takes it
    /// when [`Grid::moved_surely`] cannot tell: those it reads exactly between two stored times.
    pub fn unsure(&self, x: i128, frames: i64) -> Vec<i128> {
        self.ties(&self.read_by(x, frames))
    }

    /// [`Grid::moved`], when every phase the keyframes allow moves `x` to the same time; `None`
    /// when they leave it a millisecond apart. Keyframes that all sit at one place in a
    /// millisecond (a fixed GOP's at 23.976 fps) pin the phase only to within one. Keyframes
    /// stored either way from half a millisecond past pin it exactly, but leave any other frame
    /// that far past stored at either, unless read from the file.
    pub fn moved_surely(&self, x: i128, frames: i64, precision: i128) -> Option<i128> {
        let moved = self.moved(x, frames, precision);
        let read = self.read_by(x, frames);
        // Another phase may make each frame read a frame either way: one phase from each stretch
        // where none of their stored times changes.
        let unit = self.den * self.scale;
        let mut phases = vec![self.lo];
        for &k in &read {
            // Frame k's stored time steps up where phase + k * frame + unit / 2 is a multiple of
            // `unit`: the first such phase above `lo`.
            let base = k * self.frame + unit / 2;
            let step = self.lo + 1 + (-(self.lo + 1 + base)).rem_euclid(unit);
            if step < self.hi {
                phases.push(step);
            }
        }
        let every_phase = phases
            .into_iter()
            .all(|phase| Grid { phase, ..*self }.moved(x, frames, precision) == moved);
        // At the one phase, every choice of the frames stored at either to be at the earlier.
        let ties = self.ties(&read);
        let every_choice = (0..1_u32 << ties.len()).all(|choice| {
            let down: Vec<i128> = (0..ties.len())
                .filter(|i| choice >> i & 1 == 1)
                .map(|i| ties[i])
                .collect();
            self.moved_with(&down, x, frames, precision) == moved
        });
        (every_phase && every_choice).then_some(moved)
    }
}

/// How finely a track's times are written: ASS and SSA in centiseconds, SRT in milliseconds. In
/// nanoseconds.
pub fn precision(kind: Kind) -> i128 {
    match kind {
        Kind::Ass | Kind::Ssa => 10_000_000,
        Kind::Srt => 1_000_000,
    }
}

/// Block `i` of `track` as a line is recorded (`text::event`): its raw text (all but ReadOrder)
/// and times in ms. These are the times moved, too: the ones the scan recorded and the writer
/// writes.
fn line(track: &Track, i: usize) -> (String, i64, i64) {
    let b = &track.blocks[i];
    let payload = subs::c_string(&b.payload);
    let (start, end) = text::event_times(b, track.scale, track.default_duration);
    (text::raw(track.kind, &payload).to_string(), start, end)
}

/// A recorded line (its raw form, ReadOrder left out) as its fields before the text and its text:
/// for ASS and SSA, Layer to Effect, with their commas; for SRT nothing, and the whole line.
pub fn fields_and_text(kind: Kind, raw: &str) -> (&str, &str) {
    match kind {
        Kind::Ass | Kind::Ssa => raw
            .match_indices(',')
            .nth(6)
            .map_or(("", raw), |(i, _)| raw.split_at(i + 1)),
        Kind::Srt => ("", raw),
    }
}

/// A line as it is known on its track: by the fields before its text and its times.
fn key(kind: Kind, raw: &str, start_ms: i64, end_ms: i64) -> (&str, i64, i64) {
    (fields_and_text(kind, raw).0, start_ms, end_ms)
}

fn ms(ns: i128) -> i64 {
    i64::try_from(ns.div_euclid(1_000_000)).unwrap_or(i64::MAX)
}

/// The stretch an event starting at `start_ms` belongs to: the last that starts at or before it.
/// A block between two stretches (one the scan did not see, a drawing say, that overlaps none of
/// the lines it did) goes with the first.
fn stretch_of(stretches: &[FixStretch], start_ms: i64) -> Option<&FixStretch> {
    stretches
        .iter()
        .rev()
        .find(|s| s.from_ms.is_none_or(|from| from <= start_ms))
}

/// The stretch that moves a line of these times, if one does: not an unshifted line's. The scan
/// leaves lines where they are a block of overlapping lines, or every line starting in a window,
/// at a time, so an event at an unshifted line's times, whatever its text (a typo fixed since), is
/// left with it. A drawing goes by its neighbours ([`stretches`]).
fn moving(fix: &TimingFix, start_ms: i64, end_ms: i64) -> Option<&FixStretch> {
    let unshifted = fix
        .unshifted
        .iter()
        .any(|l| l.start_ms == start_ms && l.end_ms == end_ms);
    stretch_of(&fix.stretches, start_ms).filter(|s| s.frames != 0 && !unshifted)
}

/// Whether `fix` moves a line of these times, frame grid or not (a line shown on no frame, which
/// stays where it is, counts as moved here).
pub fn moves(fix: &TimingFix, start_ms: i64, end_ms: i64) -> bool {
    moving(fix, start_ms, end_ms).is_some()
}

/// A track's times as a timing fix moves them: for looking up a typo found before the shift in
/// a track remuxed with it. Lines the scan read, as typos are: a drawing goes by its neighbours
/// ([`stretches`]).
#[derive(Debug, Clone, Copy)]
pub struct Shifts<'a> {
    pub fix: &'a TimingFix,
    pub grid: Grid<'a>,
    pub precision: i128,
}

impl<'a> Shifts<'a> {
    /// `fix` on a track of `kind`, on the file's frame grid.
    pub fn new(fix: &'a TimingFix, grid: Grid<'a>, kind: Kind) -> Shifts<'a> {
        Shifts {
            fix,
            grid,
            precision: precision(kind),
        }
    }

    /// The stretch that moves a line of these times, if one does. A line with time to show but
    /// shown on no frame (both its times before one frame) stays where it is: moved, it could come
    /// to no time, and an SRT line of none is dropped by mkvmerge. One of no time moves (an SRT
    /// line with no duration is shown until the next).
    fn stretch(&self, start_ms: i64, end_ms: i64) -> Option<&FixStretch> {
        moving(self.fix, start_ms, end_ms).filter(|_| self.shown(start_ms, end_ms))
    }

    /// Whether a line of these times is shown on a frame, or has no time to show: one that moves.
    /// Where a frame exactly between two stored times, not read from the file, leaves that
    /// unsure, whether it may be: the time on that frame or the next moves into one or the other,
    /// so its move is unsure, and reads the frame ([`Grid::unsure`]).
    fn shown(&self, start_ms: i64, end_ms: i64) -> bool {
        let frames = |t: i64| self.grid.frames_of(i128::from(t) * 1_000_000);
        start_ms == end_ms || frames(start_ms)[0] < frames(end_ms)[1]
    }

    /// A line's times (ms) after the shift; `None` when it does not move. Where frames the
    /// keyframes leave at either of two stored times, and the file has not given, leave where it
    /// goes unsure, an error: those frames, which read would settle it ([`Grid::unsure`]).
    pub fn times(&self, start_ms: i64, end_ms: i64) -> Result<Option<(i64, i64)>, Vec<i128>> {
        let Some(s) = self.stretch(start_ms, end_ms) else {
            return Ok(None);
        };
        let mut unsure = Vec::new();
        let [start, end] = [start_ms, end_ms].map(|t| {
            let x = i128::from(t) * 1_000_000;
            // A move only the range of phases leaves unsure, with no frame to read, takes the
            // middle phase's: a guess, which `plan` never makes, but the in-already check and a
            // typo's lookup on a track moved some other way do.
            let moved = self.grid.moved_surely(x, s.frames, self.precision);
            ms(moved.unwrap_or_else(|| {
                unsure.extend(self.grid.unsure(x, s.frames));
                self.grid.moved(x, s.frames, self.precision)
            }))
        });
        if unsure.is_empty() {
            Ok(Some((start, end)))
        } else {
            Err(unsure)
        }
    }
}

/// What a timing fix comes to on its track.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    pub outcome: Outcome,
    /// The blocks it moves, as (index, timestamp, duration) in TimestampScale units.
    pub times: Vec<(usize, i64, Option<u64>)>,
    /// Where its lines are, which says where the track's typos are.
    pub lines: Lines,
    /// Frames whose stored times, read from the file, may settle a move the keyframes leave
    /// unsure ([`Grid::unsure`]): of a line it moves, or of a stretch's first or last line, which
    /// say whether it is in already.
    pub unsure: Vec<i128>,
}

/// Where a timing fix's lines read on their track.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lines {
    /// Where the scan found them: the fix is to do (or, once they were found so, left for a hand
    /// fix).
    AsScanned,
    /// Moved by the fix: it is in already.
    Moved,
    /// Neither, or not looked at.
    Unsure,
}

/// Where a recorded line is now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Found {
    AsRecorded,
    Shifted,
    Missing,
}

/// Where each moving stretch's first and last line is on a track whose lines are `keys` (as
/// [`key`] gives them): found by its times and the fields before its text, so that a typo fixed in
/// it, in the same remux or an earlier one, leaves it found; at the recorded times, or, given the
/// shift, at those times shifted. An end the shift does not move (one shown on no frame) reads the
/// same either way and is not asked.
fn ends(
    fix: &TimingFix,
    keys: &[(&str, i64, i64)],
    kind: Kind,
    shifts: Option<&Shifts>,
) -> Vec<Found> {
    let known: HashSet<&(&str, i64, i64)> = keys.iter().collect();
    let find = |l: &LineRef| -> Found {
        let at = |start, end| known.contains(&key(kind, &l.raw, start, end));
        if at(l.start_ms, l.end_ms) {
            Found::AsRecorded
        } else if shifts
            .and_then(|s| s.times(l.start_ms, l.end_ms).ok().flatten())
            .is_some_and(|(s, e)| at(s, e))
        {
            Found::Shifted
        } else {
            Found::Missing
        }
    };
    let moved = |l: &&LineRef| match shifts {
        Some(s) => s.stretch(l.start_ms, l.end_ms).is_some(),
        None => moves(fix, l.start_ms, l.end_ms),
    };
    fix.stretches
        .iter()
        .flat_map(|s| s.first.iter().chain(&s.last))
        .filter(moved)
        .map(find)
        .collect()
}

/// Where `fix`'s lines are on `track` with no frame grid to shift their times by: where the scan
/// found them, or not to be told.
pub fn lines_without_grid(fix: &TimingFix, track: &Track) -> Lines {
    if fix.scope.is_some() {
        return Lines::Unsure;
    }
    let lines: Vec<(String, i64, i64)> = (0..track.blocks.len()).map(|i| line(track, i)).collect();
    let keys: Vec<(&str, i64, i64)> = lines
        .iter()
        .map(|(raw, s, e)| key(track.kind, raw, *s, *e))
        .collect();
    let found = ends(fix, &keys, track.kind, None);
    if !found.is_empty() && found.iter().all(|&f| f == Found::AsRecorded) {
        Lines::AsScanned
    } else {
        Lines::Unsure
    }
}

/// Each line's moving stretch, as [`moving`] gives it, for `track`'s lines as `keys`; but a line
/// the scan did not read (a drawing) goes with the read lines it overlaps or touches when they all
/// move alike, as the scan moves a block of such lines together. One that meets none, or lines
/// that move apart, goes by its own times.
fn stretches<'f>(
    fix: &'f TimingFix,
    track: &Track,
    keys: &[(&str, i64, i64)],
) -> Vec<Option<&'f FixStretch>> {
    let mut each: Vec<Option<&FixStretch>> = keys.iter().map(|k| moving(fix, k.1, k.2)).collect();
    let read: Vec<bool> = track
        .blocks
        .iter()
        .map(|b| {
            text::event(track.id, track.kind, b, track.scale, track.default_duration).is_some()
        })
        .collect();
    let times: Vec<(i64, i64)> = keys.iter().map(|k| (k.1, k.2)).collect();
    // A drawing's neighbours are in its block, which holds them earliest first.
    for block in lines::blocks_of(&times) {
        let (seen, drawn): (Vec<usize>, Vec<usize>) = block.events.iter().partition(|&&i| read[i]);
        for d in drawn {
            let (start, end) = times[d];
            let by_end = seen.partition_point(|&i| times[i].0 <= end);
            let mut near = seen[..by_end].iter().filter(|&&i| times[i].1 >= start);
            let Some(&first) = near.next() else {
                continue;
            };
            let frames = |i: usize| each[i].map(|s| s.frames);
            if near.all(|&i| frames(i) == frames(first)) {
                each[d] = each[first];
            }
        }
    }
    each
}

/// The fix on `track`: which blocks move and to where, or why none do. Each stretch's first and
/// last moved line says whether the fix is still to do (at the recorded times), in already (at
/// those times shifted), or the file changed (neither). Every time must move by exactly its
/// stretch's frames, so one a frame after a keyframe lands on it, or the fix is left for a hand
/// fix.
pub fn plan(fix: &TimingFix, track: &Track, grid: &Grid) -> Plan {
    match &fix.scope {
        Some(scope) => guarded_plan(fix, track, grid, scope).unwrap_or_else(recheck),
        None => plan_shift(fix, track, grid),
    }
}

pub(super) const RECHECK: &str = "timing scope changed or is unsafe; recheck timing";

pub(super) fn recheck() -> Plan {
    Plan {
        outcome: Outcome::ByHand(RECHECK.into()),
        times: Vec::new(),
        lines: Lines::Unsure,
        unsure: Vec::new(),
    }
}

pub(crate) fn scope_bounds(
    block: &Block,
    scale: u64,
    default_duration: Option<u64>,
) -> Option<(i64, Option<i64>)> {
    if scale == 0 || block.timestamp < 0 {
        return None;
    }
    // Reject a duration that cannot fit even before adding it to the start.
    if let Some(duration) = block.duration {
        i64::try_from(duration.checked_mul(scale)?).ok()?;
    }
    let (start, duration) = super::verify::expected(block, scale, default_duration.map(i128::from));
    Some((
        i64::try_from(start).ok()?,
        duration
            .map(|d| i64::try_from(start + d))
            .transpose()
            .ok()?,
    ))
}

pub(crate) fn scope_times(
    block: &Block,
    scale: u64,
    default_duration: Option<u64>,
) -> Option<(i64, i64)> {
    let (start, end) = scope_bounds(block, scale, default_duration)?;
    Some((start, end?))
}

pub(crate) fn scope_arithmetic_valid(
    blocks: &[Block],
    scale: u64,
    default_duration: Option<u64>,
) -> bool {
    blocks
        .iter()
        .all(|block| scope_bounds(block, scale, default_duration).is_some())
}

pub(super) fn scope_times_valid(
    blocks: &[Block],
    scale: u64,
    default_duration: Option<u64>,
) -> bool {
    blocks
        .iter()
        .all(|block| scope_times(block, scale, default_duration).is_some())
}

fn scope_rows(
    blocks: &[Block],
    kind: Kind,
    scale: u64,
    default_duration: Option<u64>,
) -> Option<Vec<ScopeEvent>> {
    blocks
        .iter()
        .map(|block| {
            let payload = std::str::from_utf8(subs::c_bytes(&block.payload)).ok()?;
            text::text_field(kind, payload)?;
            let raw = match kind {
                Kind::Srt => payload.replace('\r', ""),
                Kind::Ass | Kind::Ssa => {
                    subs::read_order(payload.as_bytes())?;
                    text::raw(kind, payload).to_owned()
                }
            };
            Some(ScopeEvent {
                raw,
                before_ns: scope_times(block, scale, default_duration)?,
                after_ns: None,
            })
        })
        .collect()
}

pub(super) fn current_scope(
    blocks: &[Block],
    kind: Kind,
    scale: u64,
    default_duration: Option<u64>,
) -> Option<TimingScope> {
    Some(TimingScope {
        events: scope_rows(blocks, kind, scale, default_duration)?,
    })
}

pub(super) fn matches_destination(
    scope: &TimingScope,
    blocks: &[Block],
    kind: Kind,
    scale: u64,
    default_duration: Option<u64>,
) -> bool {
    scope_rows(blocks, kind, scale, default_duration)
        .is_some_and(|rows| snapshot(&rows, false) == snapshot(&scope.events, true))
}

fn snapshot(rows: &[ScopeEvent], moved: bool) -> Vec<(&str, (i64, i64))> {
    let mut snapshot: Vec<_> = rows
        .iter()
        .map(|row| {
            let time = if moved {
                row.after_ns.unwrap_or(row.before_ns)
            } else {
                row.before_ns
            };
            (row.raw.as_str(), time)
        })
        .collect();
    snapshot.sort_unstable();
    snapshot
}

struct Dialogue<'a> {
    middle: &'a FixStretch,
    from: i64,
    suffix: i64,
}

impl<'a> Dialogue<'a> {
    fn of(fix: &'a TimingFix, id: usize) -> Option<Self> {
        let [prefix, middle, suffix] = fix.stretches.as_slice() else {
            return None;
        };
        let (from, end) = (middle.from_ms?, suffix.from_ms?);
        (id == fix.track
            && fix.unshifted.is_empty()
            && [prefix.frames, middle.frames, suffix.frames] == [0, middle.frames, 0]
            && (1..=3).contains(&middle.frames)
            && prefix.from_ms.is_none()
            && from >= 0
            && from < end
            && end <= i64::MAX / 1_000_000
            && middle.first.is_some()
            && middle.last.is_some())
        .then_some(Self {
            middle,
            from,
            suffix: end,
        })
    }

    fn group(&self, start_ns: i64) -> usize {
        let start = start_ns / 1_000_000;
        usize::from(start >= self.from) + usize::from(start >= self.suffix)
    }

    fn safe(&self, rows: &[ScopeEvent], shifts: &Shifts, kind: Kind) -> bool {
        let mut before = [None; 3];
        let mut after = [None; 3];
        for row in rows {
            let group = self.group(row.before_ns.0);
            let moved = row.after_ns.unwrap_or(row.before_ns);
            if (group == 1) != row.after_ns.is_some()
                || !hull(&mut before[group], row.before_ns)
                || !hull(&mut after[group], moved)
            {
                return false;
            }
            if group == 1 {
                let frame = |t| shifts.grid.certain_frame_of(i128::from(t));
                let (s, e) = row.before_ns;
                let [Some(first), Some(last)] = [frame(s), frame(e)] else {
                    return false;
                };
                let frames = i128::from(self.middle.frames);
                if (s < e && first >= last)
                    || (s == e) != (moved.0 == moved.1)
                    || frame(moved.0) != Some(first - frames)
                    || frame(moved.1) != Some(last - frames)
                    || [(s, moved.0), (e, moved.1)].into_iter().any(|(x, to)| {
                        shifts.grid.moved_surely(
                            i128::from(x),
                            self.middle.frames,
                            shifts.precision,
                        ) != Some(i128::from(to))
                    })
                {
                    return false;
                }
            }
        }
        let gaps = |hulls: [Option<(i64, i64)>; 3]| {
            let [Some((_, a)), Some((b, c)), Some((d, _))] = hulls else {
                return false;
            };
            [(a, b), (c, d)].into_iter().all(|(end, start)| {
                end < start
                    && shifts.grid.frame_bounds(i128::from(end))[1]
                        < shifts.grid.frame_bounds(i128::from(start))[0]
            })
        };
        let mut anchors = self.middle.first.iter().chain(&self.middle.last);
        gaps(before)
            && gaps(after)
            && anchors.all(|anchor| {
                shifts.stretch(anchor.start_ms, anchor.end_ms).is_some()
                    && rows.iter().filter(|r| r.after_ns.is_some()).any(|r| {
                        let (s, e) = r.before_ns;
                        let start = s / 1_000_000;
                        let end = start + (e - s) / 1_000_000;
                        let raw = if kind == Kind::Srt {
                            anchor.raw.replace('\r', "")
                        } else {
                            anchor.raw.clone()
                        };
                        (start, end, r.raw.as_str())
                            == (anchor.start_ms, anchor.end_ms, raw.as_str())
                    })
            })
    }
}

fn hull(hull: &mut Option<(i64, i64)>, (start, end): (i64, i64)) -> bool {
    if start < 0 || end < start {
        return false;
    }
    *hull = Some(hull.map_or((start, end), |(s, e)| (s.min(start), e.max(end))));
    true
}

fn shifted_anchors(fix: &TimingFix, rows: &[ScopeEvent], kind: Kind, shifts: &Shifts) -> bool {
    let keys: Vec<_> = rows
        .iter()
        .map(|r| {
            let (s, e) = r.after_ns.unwrap_or(r.before_ns);
            let start = s / 1_000_000;
            key(kind, &r.raw, start, start + (e - s) / 1_000_000)
        })
        .collect();
    let found = ends(fix, &keys, kind, Some(shifts));
    !found.is_empty() && found.iter().all(|&f| f == Found::Shifted)
}

pub(super) fn destination_safe(
    fix: &TimingFix,
    scope: &TimingScope,
    id: usize,
    kind: Kind,
    grid: &Grid,
) -> bool {
    let shifts = Shifts::new(fix, *grid, kind);
    Dialogue::of(fix, id).is_some_and(|dialogue| {
        dialogue.safe(&scope.events, &shifts, kind)
            && shifted_anchors(fix, &scope.events, kind, &shifts)
    })
}

/// Prove that the ordinary move is exactly the chronological middle, isolated even after it moves.
pub(crate) fn dialogue_scope(
    fix: &TimingFix,
    track: &Track<'_>,
    grid: &Grid<'_>,
) -> Result<(TimingScope, Plan), String> {
    let unsafe_scope = || RECHECK.to_owned();
    let dialogue = Dialogue::of(fix, track.id).ok_or_else(unsafe_scope)?;
    let mut rows = scope_rows(
        track.blocks,
        track.kind,
        track.scale,
        track.default_duration,
    )
    .ok_or_else(unsafe_scope)?;
    let p = plan_shift(fix, track, grid);
    if !matches!(&p.outcome, Outcome::Shifted { events, cut } if *events > 0 && cut.is_empty()) {
        return Err(unsafe_scope());
    }
    let expected = track.blocks.iter().enumerate().filter_map(|(i, block)| {
        let (start, _) = text::event_times(block, track.scale, track.default_duration);
        stretch_of(&fix.stretches, start)
            .is_some_and(|s| std::ptr::eq(s, dialogue.middle))
            .then_some(i)
    });
    if !expected.eq(p.times.iter().map(|&(i, _, _)| i)) {
        return Err(unsafe_scope());
    }
    for &(i, timestamp, duration) in &p.times {
        let projected = Block {
            timestamp,
            duration,
            payload: Vec::new(),
            ..track.blocks[i]
        };
        rows[i].after_ns = Some(
            scope_times(&projected, track.scale, track.default_duration)
                .ok_or_else(unsafe_scope)?,
        );
    }
    let shifts = Shifts::new(fix, *grid, track.kind);
    if !dialogue.safe(&rows, &shifts, track.kind)
        || snapshot(&rows, false) == snapshot(&rows, true)
        || !shifted_anchors(fix, &rows, track.kind, &shifts)
    {
        return Err(unsafe_scope());
    }
    let moved = p.times.iter().map(|&(i, t, d)| (i, (t, d))).collect();
    super::exact::candidate_guarded(track, &moved, Ok(())).map_err(|_| unsafe_scope())?;
    rows.sort_unstable();
    Ok((TimingScope { events: rows }, p))
}

fn guarded_plan(fix: &TimingFix, track: &Track, grid: &Grid, scope: &TimingScope) -> Option<Plan> {
    let current = scope_rows(
        track.blocks,
        track.kind,
        track.scale,
        track.default_duration,
    )?;
    let current = snapshot(&current, false);
    let before = snapshot(&scope.events, false);
    let after = snapshot(&scope.events, true);
    if before == after {
        return None;
    }
    if current == before {
        let (regenerated, plan) = dialogue_scope(fix, track, grid).ok()?;
        return (regenerated == scope.canonical()).then_some(plan);
    }
    if current == after && destination_safe(fix, scope, track.id, track.kind, grid) {
        return Some(Plan {
            outcome: Outcome::AlreadyApplied,
            times: Vec::new(),
            lines: Lines::Moved,
            unsure: Vec::new(),
        });
    }
    None
}

fn plan_shift(fix: &TimingFix, track: &Track, grid: &Grid) -> Plan {
    let shifts = Shifts::new(fix, *grid, track.kind);
    let lines: Vec<(String, i64, i64)> = (0..track.blocks.len()).map(|i| line(track, i)).collect();
    let keys: Vec<(&str, i64, i64)> = lines
        .iter()
        .map(|(raw, s, e)| key(track.kind, raw, *s, *e))
        .collect();
    let checks = ends(fix, &keys, track.kind, Some(&shifts));
    let at_ends: Vec<i128> = fix
        .stretches
        .iter()
        .flat_map(|s| s.first.iter().chain(&s.last))
        .flat_map(|l| shifts.times(l.start_ms, l.end_ms).err().unwrap_or_default())
        .collect();
    let none = |outcome, lines| Plan {
        outcome,
        times: Vec::new(),
        lines,
        unsure: at_ends.clone(),
    };
    if checks.is_empty() || checks.contains(&Found::Missing) {
        return none(Outcome::NotFound, Lines::Unsure);
    }
    if checks.iter().all(|&f| f == Found::Shifted) {
        return none(Outcome::AlreadyApplied, Lines::Moved);
    }
    if checks.contains(&Found::Shifted) {
        return none(Outcome::NotFound, Lines::Unsure);
    }
    let hand = |why: &str| none(Outcome::ByHand(why.into()), Lines::AsScanned);
    let each = stretches(fix, track, &keys);
    let mut times = Vec::new();
    // Each unsure move's frames, which may settle it: looked for in every line, so that the file
    // is read for them once.
    let mut sure = true;
    let mut settle = Vec::new();
    let mut cut = Vec::new();
    let first_frame = grid.frame_of(0);
    for (i, k) in keys.iter().enumerate() {
        let Some(s) = each[i].filter(|_| shifts.shown(k.1, k.2)) else {
            continue;
        };
        let (start, end) = (i128::from(k.1) * 1_000_000, i128::from(k.2) * 1_000_000);
        let moved = [start, end].map(|x| (x, grid.moved_surely(x, s.frames, shifts.precision)));
        let [(_, Some(new_start)), (_, Some(new_end))] = moved else {
            sure = false;
            for (x, _) in moved.into_iter().filter(|(_, new)| new.is_none()) {
                settle.extend(grid.unsure(x, s.frames));
            }
            continue;
        };
        // The frames the line would start and stop showing on once moved, if a time moved before
        // the frame at 0 were not held at 0.
        let [to_start, to_end] = [start, end].map(|x| grid.frame_of(x) - i128::from(s.frames));
        // Rounded to the track's precision, a time in a frame shorter than that may land in
        // another; one held at 0 stays there.
        for (to, new) in [(to_start, new_start), (to_end, new_end)] {
            if new != 0 && grid.frame_of(new) != to {
                return hand("the shift did not land on the frame grid");
            }
        }
        // A block with no duration and no DefaultDuration to take one from has no end of its
        // own: an SRT line shown until the next.
        let has_end = track.blocks[i].duration.is_some() || track.default_duration.is_some();
        // A line that would stop showing on the frame at 0 or before shows on none, and one with
        // no end of its own that would start before it may show for no time: a remux would drop
        // the first (SRT) or show it on no frame. apply leaves out no line, so the fix is a hand
        // fix. A line whose own end is its start shows on no frame wherever it moves.
        let gone = if has_end {
            end > start && to_end <= first_frame
        } else {
            to_start < first_frame
        };
        if gone {
            let at = super::time(track.kind, k.1);
            return hand(&format!("the shift moves the line at {at} before 0:00"));
        }
        // A frame exactly between two stored times can put both ends of a line in one frame,
        // where rounding to the track's precision may leave them equal.
        if new_end <= new_start && end > start {
            return hand("the shift leaves a line no time");
        }
        // The rest of a line that would start showing before the frame at 0 still shows, from
        // it: kept, but said.
        if end > start && to_start < first_frame {
            cut.push(LineRef {
                raw: lines[i].0.clone(),
                start_ms: k.1,
                end_ms: k.2,
            });
        }
        let scale = i128::from(track.scale.max(1));
        let timestamp = i64::try_from(new_start / scale).unwrap_or(i64::MAX);
        // Moved times keep their order; were one ever to come before the other, a hand fix
        // rather than a wrong line.
        let Ok(length) = u64::try_from((new_end - new_start) / scale) else {
            return hand("the shift leaves a line no time");
        };
        // The moved end, as a duration; a block with no end of its own keeps none.
        times.push((i, timestamp, has_end.then_some(length)));
    }
    if !sure {
        let mut p = hand("the keyframes do not fix the frame grid to the millisecond");
        p.unsure.extend(settle);
        return p;
    }
    Plan {
        outcome: Outcome::Shifted {
            events: times.len(),
            cut,
        },
        times,
        lines: Lines::AsScanned,
        unsure: at_ends,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::blocks::Block;
    use std::collections::BTreeSet;

    /// 23.976 fps from 0, stored as K-On!! E09's frames are: frames 12022, 26180 and 30005 are
    /// keyframes, the last stored at 20:51.458 where plain rounding of 30005 frames of 1001/24 ms
    /// (1251458.54) gives 20:51.459.
    fn e09() -> Video {
        Video::unjudged(
            41_708_333,
            vec![0, 501_418_000_000, 1_091_924_000_000, 1_251_458_000_000],
        )
    }

    fn e09_grid() -> Grid<'static> {
        Grid::fit(&e09(), 1_000_000).unwrap()
    }

    const CS: i128 = 10_000_000;

    fn ms_of(ns: i128) -> i64 {
        ms(ns)
    }

    #[test]
    fn a_time_a_frame_late_moves_to_its_frame_before_at_the_centisecond() {
        let grid = e09_grid();
        // The cut at 18:11.924 is frame 26180; the sign starting at 18:11.95 shows from 26181.
        assert_eq!(grid.at(26_180), 1_091_924_000_000);
        assert_eq!(grid.frame_of(1_091_950_000_000), 26_181);
        // Moved a frame, it lands at 18:11.908, 16 ms before the cut, written 18:11.91 at the
        // centisecond, and shows from the cut.
        let moved = grid.moved(1_091_950_000_000, 1, CS);
        assert_eq!(ms_of(moved), 1_091_910);
        assert_eq!(grid.frame_of(moved), 26_180);
        assert_eq!(crate::timing::frame_offset(&e09(), ms_of(moved)), 0);
    }

    #[test]
    fn a_time_on_a_frame_lands_on_the_frame_before_and_rounding_stays_inside_it() {
        let grid = e09_grid();
        // Exactly frame 26181's time (18:11.966): to frame 26180, 18:11.924, written 18:11.92.
        assert_eq!(ms_of(grid.moved(grid.at(26_181), 1, CS)), 1_091_920);
        // Frame 26182's time moves to 26181's, 18:11.966, which rounds up past it to 18:11.97:
        // kept inside, it is 18:11.96.
        let moved = grid.moved(grid.at(26_182), 1, CS);
        assert_eq!(ms_of(moved), 1_091_960);
        assert_eq!(grid.frame_of(moved), 26_181);
    }

    #[test]
    fn two_frames_or_later_moves_as_far() {
        let grid = e09_grid();
        let x = 1_091_950_000_000;
        assert_eq!(grid.frame_of(grid.moved(x, 2, CS)), 26_179);
        assert_eq!(grid.frame_of(grid.moved(x, -1, CS)), 26_182);
        // At the millisecond (SRT) it keeps its place in the frame to the millisecond.
        assert_eq!(ms_of(grid.moved(x, 1, 1_000_000)), 1_091_908);
        // A second at 23.976 fps is 24 frames, either way.
        assert_eq!(grid.frame_of(grid.moved(x, 24, CS)), 26_157);
        assert_eq!(grid.frame_of(grid.moved(x, -24, CS)), 26_205);
    }

    #[test]
    fn the_keyframes_fix_the_phase_of_the_frames() {
        let grid = e09_grid();
        assert_eq!(grid.at(30_005), 1_251_458_000_000);
        // A millisecond past that frame, a line starts on the next.
        assert_eq!(grid.frame_of(1_251_459_000_000), 30_006);
        // Frame 5, at 208.54 ms exactly, is stored at 208 ms, as in E09.
        assert_eq!(grid.at(5), 208_000_000);
        // Keyframes no one phase puts on frames: a cut 25 ms past a frame at 25 fps.
        let off = Video::unjudged(40_000_000, vec![0, 2_025_000_000, 6_025_000_000]);
        assert_eq!(
            Grid::fit(&off, 1_000_000).map(|_| ()),
            Err("the video's keyframes are on no one frame grid".into())
        );
    }

    /// 23.976 fps less 1/24 ms, as S;G 0's Valentine's special is: every 24th frame from frame 5
    /// is exactly half a millisecond past one, and stored a millisecond later up to a point (frame
    /// 173, at 7215.5 ms, at 7216) and earlier after it (frame 32933, at 1373580.5 ms, at 1373580).
    fn valentine() -> Video {
        Video::unjudged(41_708_333, vec![0, 7_216_000_000, 1_373_580_000_000])
    }

    #[test]
    fn keyframes_stored_either_way_from_a_half_millisecond_fit_the_one_phase_between() {
        let grid = Grid::fit(&valentine(), 1_000_000).unwrap();
        // 1/24 ms early, in ticks of 1/24000 ns.
        assert_eq!((grid.lo, grid.hi), (-1_000_000_000, -1_000_000_000));
        assert_eq!(grid.at(5), 209_000_000);
        assert_eq!(grid.at(6), 250_000_000);
        // Either keyframe a millisecond further from its frame: no phase fits.
        let base = valentine();
        let shifted = |i: usize, delta: i64| {
            let mut keyframes = base.keyframes_ns().to_vec();
            keyframes[i] = keyframes[i].checked_add_signed(delta).unwrap();
            Video::unjudged(base.frame_ns(), keyframes)
        };
        for off in [shifted(1, 1_000_000), shifted(2, -1_000_000)] {
            assert_eq!(
                Grid::fit(&off, 1_000_000).map(|_| ()),
                Err("the video's keyframes are on no one frame grid".into())
            );
        }
    }

    #[test]
    fn a_time_whose_move_reads_a_frame_stored_either_way_is_moved_only_where_both_agree() {
        let grid = Grid::fit(&valentine(), 1_000_000).unwrap();
        // From frame 32934 (stored at 1373622) to 32933, at 1373580 or 1373581: to the
        // millisecond, a time keeps its place in the frame a millisecond apart; to the
        // centisecond, both are 1373550.
        let x = 1_373_590_000_000;
        assert_eq!(grid.moved_surely(x, 1, 1_000_000), None);
        assert_eq!(grid.moved_surely(x, 1, CS), Some(1_373_550_000_000));
        // Frame 29 is at 1209.5 ms: 1210 ms is on it stored at 1210, and on frame 30 stored at
        // 1209. To the millisecond, the move to frame 28's 1168 is to 29's (1169 to 1209) too.
        assert_eq!(grid.moved_surely(1_210_000_000, 1, CS), None);
        assert_eq!(grid.moved_surely(1_210_000_000, 1, 1_000_000), None);
        // A move that reads no such frame: 350 ms, on frame 9, to frame 8.
        assert_eq!(grid.moved_surely(350_000_000, 1, CS), Some(310_000_000));
    }

    #[test]
    fn keyframes_half_a_millisecond_past_a_frame_are_known_from_the_cues() {
        let grid = Grid::fit(&valentine(), 1_000_000).unwrap();
        let cued = grid.cued(&valentine());
        assert_eq!(cued, [(173, 7_216_000_000), (32_933, 1_373_580_000_000)]);
        // From frame 32934 to 32933, which the Cues have at 1373580: sure to the millisecond.
        let x = 1_373_590_000_000;
        assert_eq!(grid.moved_surely(x, 1, 1_000_000), None);
        assert_eq!(
            grid.knowing(&cued).moved_surely(x, 1, 1_000_000),
            Some(1_373_548_000_000)
        );
        // Keyframes that leave a range of phases: none is either way.
        assert_eq!(e09_grid().cued(&e09()), []);
    }

    #[test]
    fn a_frame_read_from_the_file_settles_the_times_on_it() {
        let grid = Grid::fit(&valentine(), 1_000_000).unwrap();
        assert_eq!(grid.either(29), [1_209_000_000, 1_210_000_000]);
        // 1210 ms is on frame 29 or 30 until the file says which, and its move turns on it.
        let x = 1_210_000_000;
        assert_eq!(grid.frames_of(x), [29, 30]);
        assert_eq!(grid.unsure(x, 1), [29]);
        let later = [(29, 1_210_000_000)];
        let earlier = [(29, 1_209_000_000)];
        assert_eq!(grid.knowing(&later).frames_of(x), [29, 29]);
        assert_eq!(grid.knowing(&earlier).frames_of(x), [30, 30]);
        assert_eq!(grid.knowing(&later).unsure(x, 1), []);
        assert_eq!(
            grid.knowing(&later).moved_surely(x, 1, CS),
            Some(1_160_000_000)
        );
        assert_eq!(
            grid.knowing(&earlier).moved_surely(x, 1, CS),
            Some(1_170_000_000)
        );
        // Keyframes that leave a range of phases leave no frame at either of two times.
        let x = 1_091_950_000_000;
        assert_eq!(e09_grid().frames_of(x), [26_181, 26_181]);
        assert_eq!(e09_grid().unsure(x, 1), []);
    }

    #[test]
    fn a_long_film_is_on_the_exact_rate_not_the_default_duration() {
        // Two hours in, 41708333 ns a frame has drifted 67 µs from 1001/24 ms: no one phase fits
        // its keyframes.
        let base = e09();
        let mut keyframes = base.keyframes_ns().to_vec();
        keyframes.extend([8_342_251_000_000, 8_342_542_000_000]);
        let film = Video::unjudged(base.frame_ns(), keyframes);
        let grid = Grid::fit(&film, 1_000_000).unwrap();
        assert_eq!(grid.at(200_021), 8_342_542_000_000);
    }

    #[test]
    fn a_time_at_the_very_start_stays_there() {
        let grid = e09_grid();
        assert_eq!(grid.moved(0, 1, CS), 0);
        // A frame in, it moves to the start.
        assert_eq!(grid.moved(grid.at(1), 1, CS), 0);
        // Moved further back than the start, it stops there.
        assert_eq!(grid.moved(grid.at(10), 24, CS), 0);
    }

    /// 25 fps, a keyframe every 2 s.
    fn grid() -> Grid<'static> {
        let video = Video::unjudged(40_000_000, (0..=100).map(|i| i * 2_000_000_000).collect());
        Grid::fit(&video, 1_000_000).unwrap()
    }

    fn block(order: usize, start_ms: i64, end_ms: i64, text: &str) -> Block {
        Block {
            track: 1,
            position: 0,
            timestamp: start_ms,
            duration: Some(u64::try_from(end_ms - start_ms).unwrap()),
            payload: format!("{order},0,Default,,0,0,0,,{text}").into_bytes(),
        }
    }

    fn line(start_ms: i64, end_ms: i64, text: &str) -> LineRef {
        LineRef {
            raw: format!("0,Default,,0,0,0,,{text}"),
            start_ms,
            end_ms,
        }
    }

    /// Three lines a frame late: each starts and ends a frame after a cut.
    fn late() -> Vec<Block> {
        vec![
            block(0, 2040, 4040, "One."),
            block(1, 6040, 8040, "Two."),
            block(2, 10_040, 12_040, "Three."),
        ]
    }

    fn stretch(
        from_ms: Option<i64>,
        to_ms: Option<i64>,
        frames: i64,
        lines: Option<(LineRef, LineRef)>,
    ) -> FixStretch {
        let (first, last) = lines.unzip();
        FixStretch {
            from_ms,
            to_ms,
            frames,
            first,
            last,
            frame_ms: None,
        }
    }

    fn fix(stretches: Vec<FixStretch>, unshifted: Vec<LineRef>) -> TimingFix {
        TimingFix {
            track: 1,
            frame_ns: 40_000_000,
            stretches,
            unshifted,
            scope: None,
            basis: crate::store::Basis::Cuts {
                times: 6,
                agreeing: 1,
                windows: 1,
            },
        }
    }

    fn track(blocks: &[Block]) -> Track<'_> {
        Track {
            id: 1,
            kind: Kind::Ass,
            blocks,
            header: b"",
            scale: 1_000_000,
            default_duration: None,
            timing: crate::apply::patch::Timing::AsScanned,
            encodings: &[],
            exact_source: None,
            writable: Ok(crate::apply::exact::Output::Text(
                crate::apply::exact::Early::NONE,
            )),
        }
    }

    /// A timing fix's outcome moving `events` events, none of them cut short at 0.
    fn shifted(events: usize) -> Outcome {
        Outcome::Shifted {
            events,
            cut: vec![],
        }
    }

    fn whole() -> TimingFix {
        let ends = (line(2040, 4040, "One."), line(10_040, 12_040, "Three."));
        fix(vec![stretch(None, None, 1, Some(ends))], vec![])
    }

    fn mixed_blocks() -> Vec<Block> {
        vec![
            block(0, 400, 800, r"{\p1}m 0 0 l 1 1"),
            block(1, 1000, 1160, "One."),
            block(2, 1200, 1200, "Point."),
            block(3, 1280, 1440, "Last."),
            block(4, 1600, 1800, r"{\p1}m 0 0 l 2 2"),
        ]
    }

    fn mixed_fix() -> TimingFix {
        fix(
            vec![
                stretch(None, Some(800), 0, None),
                stretch(
                    Some(1000),
                    Some(1440),
                    2,
                    Some((line(1000, 1160, "One."), line(1280, 1440, "Last."))),
                ),
                stretch(Some(1600), None, 0, None),
            ],
            vec![],
        )
    }

    fn saved_mixed_fix(blocks: &[Block]) -> TimingFix {
        let mut json = serde_json::to_value(mixed_fix()).unwrap();
        json["scope"] = serde_json::json!({"events": (0..blocks.len()).map(|i| {
            let (raw, s, e) = super::line(&track(blocks), i);
            serde_json::json!({
                "raw": raw, "before_ns": [s * 1_000_000, e * 1_000_000],
                "after_ns": (1..=3).contains(&i).then(|| [(s - 80) * 1_000_000, (e - 80) * 1_000_000]),
            })
        }).collect::<Vec<_>>()});
        serde_json::from_value(json).unwrap()
    }

    #[test]
    fn mixed_scope_replays_then_recognizes_the_moved_multiset() {
        use crate::apply::patch::{Edits, edited};
        let blocks = mixed_blocks();
        let fix = saved_mixed_fix(&blocks);
        let plan = |blocks: &[Block]| super::plan(&fix, &track(blocks), &grid());
        let first = plan(&blocks);
        assert_eq!(first.outcome, shifted(3));
        assert_eq!(
            first.times,
            [
                (1, 920, Some(160)),
                (2, 1120, Some(0)),
                (3, 1200, Some(160))
            ]
        );
        let edits = Edits {
            times: first
                .times
                .into_iter()
                .map(|(i, t, d)| (i, (t, d)))
                .collect(),
            ..Edits::default()
        };
        let mut moved = edited(Kind::Ass, &blocks, &edits);
        moved[1].payload[0] = b'9';
        let retried = plan(&moved);
        assert_eq!(retried.outcome, Outcome::AlreadyApplied);
        assert_eq!(retried.times, []);
        let mut reticked = moved.clone();
        for block in &mut reticked {
            block.timestamp *= 10;
            block.duration = block.duration.map(|d| d * 10);
            if block.duration == Some(1600) {
                block.duration = None;
            }
        }
        reticked.reverse();
        let view = Track {
            scale: 100_000,
            default_duration: Some(160_000_000),
            ..track(&reticked)
        };
        assert_eq!(
            super::plan(&fix, &view, &grid()).outcome,
            Outcome::AlreadyApplied
        );
        moved.push(block(9, 1900, 2000, "Extra."));
        assert_recheck(&plan(&moved));
    }

    fn assert_recheck(plan: &Plan) {
        assert_eq!(plan.times, [], "{plan:?}");
        assert!(
            matches!(plan.outcome, Outcome::ByHand(ref why) if why.contains("recheck timing")),
            "{plan:?}"
        );
    }

    #[test]
    fn mixed_scope_rejects_stale_or_unsafe_blocks() {
        let blocks = mixed_blocks();
        let fix = saved_mixed_fix(&blocks);
        let check = |blocks: &[Block]| assert_recheck(&plan(&fix, &track(blocks), &grid()));
        for extra in [
            block(9, 1460, 1480, "Extra."),
            blocks[2].clone(),
            block(9, 990, 1010, r"{\p1}m 0 0 l 1 1"),
            block(9, 1590, 1610, r"{\p1}m 0 0 l 1 1"),
        ] {
            let mut changed = blocks.clone();
            changed.push(extra);
            check(&changed);
        }
        let mut changed = blocks.clone();
        changed[2] = block(2, 1200, 1200, "Replaced.");
        check(&changed);
    }

    #[test]
    fn mixed_scope_preflight_requires_open_gaps_and_certain_visible_moves() {
        let original = mixed_blocks();
        let fix = mixed_fix();
        let g = grid();
        let approved = dialogue_scope(&fix, &track(&original), &g).unwrap().0;
        assert_eq!(
            approved.canonical(),
            saved_mixed_fix(&original).scope.unwrap().canonical()
        );

        for held in [
            block(0, 400, 1000, "Raw gap closes."),
            block(0, 400, 920, "Moved gap closes."),
            block(0, 400, 910, "Same rendered frame as the moved start."),
            block(0, 920, 920, "Point on the held edge."),
        ] {
            let mut blocks = original.clone();
            blocks[0] = held;
            assert!(dialogue_scope(&fix, &track(&blocks), &g).is_err());
        }
        let mut too_short = original.clone();
        too_short.push(block(9, 1210, 1220, "No visible frame."));
        assert!(dialogue_scope(&fix, &track(&too_short), &g).is_err());
        let mut no_end = original.clone();
        no_end[2].duration = None;
        assert!(dialogue_scope(&fix, &track(&no_end), &g).is_err());
        let mut malformed = original.clone();
        malformed[0].payload = b"0,0,Style,Not enough fields".to_vec();
        assert!(dialogue_scope(&fix, &track(&malformed), &g).is_err());
        for extra in [
            block(9, 990, 1010, r"{\p1}m 0 0 l 1 1"),
            block(9, 1590, 1610, r"{\p1}m 0 0 l 1 1"),
            block(9, 1080, 1240, "Would occupy the original anchor times."),
        ] {
            let mut blocks = original.clone();
            blocks.push(extra);
            assert!(dialogue_scope(&fix, &track(&blocks), &g).is_err());
        }

        // At 24000/1001 fps, phases fitting these Cues store frame 29 on either 1209 or 1210 ms.
        let video = Video::unjudged(41_708_333, vec![0, 1_001_000_000, 2_002_000_000]);
        let ambiguous = Grid::fit(&video, 1_000_000).unwrap();
        assert_eq!(ambiguous.certain_frame_of(1_210_000_000), None);
        let mut blocks = original.clone();
        blocks[2] = block(2, 1210, 1210, "Ambiguous point.");
        assert!(dialogue_scope(&fix, &track(&blocks), &ambiguous).is_err());
        assert_recheck(&plan(
            &saved_mixed_fix(&original),
            &track(&original),
            &ambiguous,
        ));
    }

    fn mixed_source() -> crate::apply::Source<'static> {
        use crate::apply::Source;
        use crate::mkv;
        use std::collections::BTreeMap;
        use std::path::Path;
        let fixture = Path::new(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/typos.mkv"
        ));
        let (r, mut layout) = mkv::open(fixture).unwrap();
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
            guarded: BTreeSet::from([1]),
            scopes: BTreeMap::new(),
            exact_proofs: BTreeMap::new(),
        }
    }

    #[test]
    fn mixed_scope_defers_to_effective_text_edits_and_blocks_stale_tracks_only() {
        use crate::apply::{Job, Mode, patch};
        use std::ffi::OsStr;
        use std::path::Path;

        let blocks = mixed_blocks();
        let mut other = blocks.clone();
        other[1].track = 2;
        let typo = |id, track| Finding {
            id,
            file: "generated.mkv".into(),
            style: "Default".into(),
            original: "One.".into(),
            suggestion: "Fixed.".into(),
            reason: String::new(),
            source: "llm".into(),
            occurrences: vec![text::Occurrence {
                track,
                start_ms: 1000,
                end_ms: 1160,
            }],
            before: vec![],
            after: vec![],
            timing: None,
            retime: None,
        };
        let (one, two) = (typo(1, 1), typo(2, 2));
        let accepted = Finding {
            timing: Some(saved_mixed_fix(&blocks)),
            source: "timing".into(),
            ..typo(3, 1)
        };
        let fixes = [
            patch::Fix {
                finding: &one,
                text: one.suggestion.clone(),
                layout: None,
            },
            patch::Fix {
                finding: &two,
                text: two.suggestion.clone(),
                layout: None,
            },
        ];
        let job = Job {
            path: Path::new("generated.mkv"),
            name: "generated".into(),
            fixes: &fixes,
            timing: &[&accepted],
            retimes: &[],
            applied_retimes: &[],
            mode: &Mode::DryRun,
            karaoke: false,
            state: Path::new("."),
            mkvmerge: OsStr::new(""),
            version: None,
            report: &|_| {},
            cancel: &crate::apply::NEVER_CANCELLED,
        };
        let source = mixed_source();
        let planned = |first: &[Block]| {
            let mut views = [
                track(first),
                Track {
                    id: 2,
                    ..track(&other)
                },
            ];
            let mut maps = std::collections::BTreeMap::new();
            job.plan(&mut views, &source, &mut Vec::new(), &mut maps)
                .unwrap()
                .0
        };

        let p = planned(&blocks);
        assert_eq!(
            p.outcomes,
            [
                (1, Outcome::Patched),
                (2, Outcome::Patched),
                (3, Outcome::ByHand("recheck timing after text fixes".into())),
            ]
        );
        assert!(p.edits[&1].times.is_empty());
        let patched = patch::edited(Kind::Ass, &blocks, &p.edits[&1]);
        let newer = planned(&patched);
        assert!(!newer.edits.contains_key(&1));
        assert!(newer.edits.contains_key(&2));
        assert_eq!(newer.outcomes[2], (3, Outcome::ByHand(RECHECK.into())));

        let mut views = [Track {
            timing: patch::Timing::Recheck,
            ..track(&blocks)
        }];
        let mut maps = std::collections::BTreeMap::new();
        let (no_proof, _) = job
            .plan(&mut views, &source, &mut Vec::new(), &mut maps)
            .unwrap();
        assert!(!no_proof.edits.contains_key(&1));
        assert_eq!(no_proof.outcomes[0], (1, Outcome::ByHand(RECHECK.into())));
    }

    #[test]
    fn a_late_track_moves_every_line_a_frame_and_then_reads_as_applied() {
        let blocks = late();
        let p = plan(&whole(), &track(&blocks), &grid());
        assert_eq!(p.outcome, shifted(3));
        assert_eq!(
            p.times,
            [
                (0, 2000, Some(2000)),
                (1, 6000, Some(2000)),
                (2, 10_000, Some(2000))
            ]
        );
        // The same track remuxed with those times, and a typo fixed in its last line: in already.
        let mut moved: Vec<Block> = blocks
            .iter()
            .zip(&p.times)
            .map(|(b, &(_, timestamp, duration))| Block {
                timestamp,
                duration,
                ..b.clone()
            })
            .collect();
        moved[2].payload = b"2,0,Default,,0,0,0,,Three!".to_vec();
        assert_eq!(
            plan(&whole(), &track(&moved), &grid()).outcome,
            Outcome::AlreadyApplied
        );
        // One end in and the other not: not this fix's doing.
        let mut half = blocks.clone();
        half[0] = moved[0].clone();
        assert_eq!(
            plan(&whole(), &track(&half), &grid()).outcome,
            Outcome::NotFound
        );
        // A track that reads neither way changed since the scan: a line's time, or its style.
        let mut other = blocks.clone();
        other[2].timestamp += 100;
        assert_eq!(
            plan(&whole(), &track(&other), &grid()).outcome,
            Outcome::NotFound
        );
        let mut other = blocks.clone();
        other[0].payload = b"0,0,Sign,,0,0,0,,One.".to_vec();
        assert_eq!(
            plan(&whole(), &track(&other), &grid()).outcome,
            Outcome::NotFound
        );
    }

    #[test]
    fn with_no_grid_a_fixs_lines_read_as_scanned_or_unsure() {
        let blocks = late();
        assert_eq!(
            lines_without_grid(&whole(), &track(&blocks)),
            Lines::AsScanned
        );
        // Moved, or changed: no grid to tell which.
        let mut moved = blocks.clone();
        moved[0].timestamp = 2000;
        assert_eq!(lines_without_grid(&whole(), &track(&moved)), Lines::Unsure);
    }

    #[test]
    fn a_partial_fix_moves_only_its_late_stretches_and_leaves_its_unshifted_lines() {
        let blocks = late();
        let ends = (line(2040, 4040, "One."), line(6040, 8040, "Two."));
        let partial = fix(
            vec![
                stretch(None, Some(8040), 1, Some(ends)),
                stretch(Some(10_040), None, 0, None),
            ],
            vec![],
        );
        let p = plan(&partial, &track(&blocks), &grid());
        let moved: Vec<usize> = p.times.iter().map(|t| t.0).collect();
        assert_eq!((p.outcome, moved), (shifted(2), vec![0, 1]));
        // Line two recorded as left where it is.
        let ends = (line(2040, 4040, "One."), line(2040, 4040, "One."));
        let with_unshifted = fix(
            vec![
                stretch(None, Some(8040), 1, Some(ends)),
                stretch(Some(10_040), None, 0, None),
            ],
            vec![line(6040, 8040, "Two.")],
        );
        let p = plan(&with_unshifted, &track(&blocks), &grid());
        assert_eq!(p.times.iter().map(|t| t.0).collect::<Vec<_>>(), [0]);
        // Still so with a typo in it fixed by an earlier remux.
        let mut fixed = blocks.clone();
        fixed[1].payload = b"1,0,Default,,0,0,0,,Two!".to_vec();
        let p = plan(&with_unshifted, &track(&fixed), &grid());
        assert_eq!(p.times.iter().map(|t| t.0).collect::<Vec<_>>(), [0]);
    }

    #[test]
    fn a_shift_that_misses_the_frame_grid_is_left_for_a_hand_fix() {
        // At 120 fps frame 7 (50 to 58 ms) holds no centisecond: a line starting in frame 8, at
        // 60 ms, cannot be written a frame earlier.
        let video = Video::unjudged(8_333_333, (0..=10).map(|i| i * 2_000_000_000).collect());
        let fast = Grid::fit(&video, 1_000_000).unwrap();
        let blocks = [block(0, 60, 2000, "One.")];
        let ends = (line(60, 2000, "One."), line(60, 2000, "One."));
        let fix = fix(vec![stretch(None, None, 1, Some(ends))], vec![]);
        assert_eq!(
            plan(&fix, &track(&blocks), &fast).outcome,
            Outcome::ByHand("the shift did not land on the frame grid".into())
        );
    }

    #[test]
    fn keyframes_that_leave_a_frame_a_millisecond_unsure_leave_its_times_for_a_hand_fix() {
        // A fixed GOP: a keyframe every 24 frames at 23.976 fps, each on a whole millisecond, so
        // any phase within half a millisecond fits, and frame 5 (208.54 ms) is at 208 or 209.
        let video = Video::unjudged(41_708_333, (0..=40).map(|k| k * 1_001_000_000).collect());
        let gop = Grid::fit(&video, 1_000_000).unwrap();
        let whole = |start| {
            let blocks = [block(0, start, 2000, "One.")];
            let ends = (line(start, 2000, "One."), line(start, 2000, "One."));
            let fix = fix(vec![stretch(None, None, 1, Some(ends))], vec![]);
            plan(&fix, &track(&blocks), &gop).outcome
        };
        // At 209 ms the line starts on frame 5 or 6; at 230 ms on 6 either way.
        assert_eq!(
            whole(209),
            Outcome::ByHand("the keyframes do not fix the frame grid to the millisecond".into())
        );
        // Frame 2 (83.42 ms) is at 84 only for phases above the middle: at 84 ms a line starts
        // on frame 2 or 3.
        assert_eq!(
            whole(84),
            Outcome::ByHand("the keyframes do not fix the frame grid to the millisecond".into())
        );
        assert_eq!(whole(230), shifted(1));
    }

    #[test]
    fn lines_on_a_frame_stored_at_either_time_move_once_it_is_read() {
        // Frames 29 and 269 are each half a millisecond past one on the Valentine's grid (1209.5
        // and 11219.5 ms): line one ends a millisecond past 29's later time, and line two at
        // 269's, so is shown on frame 269 or on none.
        let grid = Grid::fit(&valentine(), 1_000_000).unwrap();
        let blocks = [
            block(0, 1100, 1250, "One."),
            block(1, 11_180, 11_220, "Two."),
        ];
        let ends = (line(1100, 1250, "One."), line(11_180, 11_220, "Two."));
        let fix = fix(vec![stretch(None, None, 1, Some(ends))], vec![]);
        let p = plan(&fix, &track(&blocks), &grid);
        assert_eq!(
            p.outcome,
            Outcome::ByHand("the keyframes do not fix the frame grid to the millisecond".into())
        );
        let unsure: BTreeSet<i128> = p.unsure.into_iter().collect();
        assert_eq!(unsure, BTreeSet::from([29, 269]));
        // Both at the later: line two is shown on no frame, and stays.
        let later = [(29, 1_210_000_000), (269, 11_220_000_000)];
        let p = plan(&fix, &track(&blocks), &grid.knowing(&later));
        assert_eq!(p.times, [(0, 1060, Some(150))]);
        // Both at the earlier: it is shown on frame 269, and moves to 268.
        let earlier = [(29, 1_209_000_000), (269, 11_219_000_000)];
        let p = plan(&fix, &track(&blocks), &grid.knowing(&earlier));
        assert_eq!(p.times, [(0, 1060, Some(140)), (1, 11_140, Some(40))]);
        // Moved so, the track reads as in only once they are read.
        let moved: Vec<Block> = blocks
            .iter()
            .zip(&p.times)
            .map(|(b, &(_, timestamp, duration))| Block {
                timestamp,
                duration,
                ..b.clone()
            })
            .collect();
        let p = plan(&fix, &track(&moved), &grid);
        assert_eq!(p.outcome, Outcome::NotFound);
        let unsure: BTreeSet<i128> = p.unsure.into_iter().collect();
        assert_eq!(unsure, BTreeSet::from([29, 269]));
        assert_eq!(
            plan(&fix, &track(&moved), &grid.knowing(&earlier)).outcome,
            Outcome::AlreadyApplied
        );
    }

    #[test]
    fn a_line_timed_by_the_default_duration_reads_as_in_after_its_shift() {
        // 41.708 ms of DefaultDuration from 2039 ms: the scan records its end at 2080 ms, on the
        // frame; moved as that (not as 2080.708, a frame later), the re-run finds it.
        let blocks = [Block {
            duration: None,
            ..block(0, 2039, 2039, "One.")
        }];
        let t = Track {
            default_duration: Some(41_708_333),
            ..track(&blocks)
        };
        let ends = (line(2039, 2080, "One."), line(2039, 2080, "One."));
        let fix = fix(vec![stretch(None, None, 1, Some(ends))], vec![]);
        let p = plan(&fix, &t, &grid());
        assert_eq!(p.times, [(0, 2000, Some(40))]);
        let moved = [Block {
            timestamp: 2000,
            duration: Some(40),
            ..blocks[0].clone()
        }];
        let again = plan(
            &fix,
            &Track {
                blocks: &moved,
                ..t
            },
            &grid(),
        );
        assert_eq!(again.outcome, Outcome::AlreadyApplied);
    }

    #[test]
    fn a_line_the_shift_moves_before_0_is_left_for_a_hand_fix_that_names_it() {
        // One frame from 0: a frame earlier, it would start and end at 0.
        let blocks = [block(0, 0, 40, "One.")];
        let ends = (line(0, 40, "One."), line(0, 40, "One."));
        let fix_one = fix(vec![stretch(None, None, 1, Some(ends))], vec![]);
        assert_eq!(
            plan(&fix_one, &track(&blocks), &grid()).outcome,
            Outcome::ByHand("the shift moves the line at 0:00:00.00 before 0:00".into())
        );
        // Three seconds earlier, the first line would end a second before 0.
        let blocks = [
            block(0, 1000, 2000, "Gone."),
            block(1, 10_000, 12_000, "Kept."),
        ];
        let ends = (line(1000, 2000, "Gone."), line(10_000, 12_000, "Kept."));
        let fix_three = fix(vec![stretch(None, None, 75, Some(ends))], vec![]);
        assert_eq!(
            plan(&fix_three, &track(&blocks), &grid()).outcome,
            Outcome::ByHand("the shift moves the line at 0:00:01.00 before 0:00".into())
        );
        // An SRT line of no time (shown until the next) moved before 0 would start there, and
        // may show for no time; named to the millisecond, as SRT writes it.
        let mut no_time = block(0, 1234, 1234, "Gone.");
        no_time.duration = None;
        let blocks = [no_time, block(1, 10_000, 12_000, "Kept.")];
        let srt = Track {
            kind: Kind::Srt,
            ..track(&blocks)
        };
        let ends = (line(1234, 1234, "Gone."), line(10_000, 12_000, "Kept."));
        let fix_srt = fix(vec![stretch(None, None, 75, Some(ends))], vec![]);
        assert_eq!(
            plan(&fix_srt, &srt, &grid()).outcome,
            Outcome::ByHand("the shift moves the line at 0:00:01.234 before 0:00".into())
        );
    }

    #[test]
    fn a_line_the_shift_moves_partly_before_0_starts_there_and_is_named() {
        // Three seconds earlier, 2.5 to 5 s would be -0.5 to 2 s: it shows from 0.
        let blocks = [
            block(0, 2500, 5000, "Early."),
            block(1, 10_000, 12_000, "Kept."),
        ];
        let ends = (line(2500, 5000, "Early."), line(10_000, 12_000, "Kept."));
        let early = fix(vec![stretch(None, None, 75, Some(ends))], vec![]);
        let p = plan(&early, &track(&blocks), &grid());
        assert_eq!(
            p.outcome,
            Outcome::Shifted {
                events: 2,
                cut: vec![line(2500, 5000, "Early.")],
            }
        );
        assert_eq!(p.times, [(0, 0, Some(2000)), (1, 7000, Some(2000))]);
        // 2.99 s would be -0.01 s, in the frame at 0: held at 0, it shows on the same frames.
        let blocks = [
            block(0, 2990, 5000, "Close."),
            block(1, 10_000, 12_000, "Kept."),
        ];
        let ends = (line(2990, 5000, "Close."), line(10_000, 12_000, "Kept."));
        let close = fix(vec![stretch(None, None, 75, Some(ends))], vec![]);
        assert_eq!(plan(&close, &track(&blocks), &grid()).outcome, shifted(2));
        // One whose own end is its start shows on no frame wherever it moves: neither a hand fix
        // nor named.
        let blocks = [
            block(0, 1000, 1000, "Blank."),
            block(1, 10_000, 12_000, "Kept."),
        ];
        let ends = (line(1000, 1000, "Blank."), line(10_000, 12_000, "Kept."));
        let blank = fix(vec![stretch(None, None, 75, Some(ends))], vec![]);
        assert_eq!(plan(&blank, &track(&blocks), &grid()).outcome, shifted(2));
        // A line the shift leaves inside the video is named by none.
        let late = late();
        let p = plan(&whole(), &track(&late), &grid());
        assert_eq!(p.outcome, shifted(3));
    }

    #[test]
    fn a_line_shown_on_no_frame_stays_where_it_is() {
        // 4 ms at the end of a frame (2036 to 2040 ms), first in a stretch a frame late: the
        // others move, it stays, in ASS or SRT alike.
        let blocks = [
            block(0, 2036, 2040, "Blink."),
            block(1, 2040, 3000, "One."),
            block(2, 4040, 5000, "Two."),
        ];
        let ends = (line(2036, 2040, "Blink."), line(4040, 5000, "Two."));
        let fix = fix(vec![stretch(None, None, 1, Some(ends))], vec![]);
        for kind in [Kind::Ass, Kind::Srt] {
            let t = Track {
                kind,
                ..track(&blocks)
            };
            let p = plan(&fix, &t, &grid());
            assert_eq!(p.times, [(1, 2000, Some(960)), (2, 4000, Some(960))]);
            // Remuxed so, it reads as in: the unmoved first line, the same either way, is not
            // what tells.
            let mut moved = blocks.clone();
            for &(i, timestamp, duration) in &p.times {
                moved[i] = Block {
                    timestamp,
                    duration,
                    ..blocks[i].clone()
                };
            }
            let again = Track {
                blocks: &moved,
                ..t
            };
            assert_eq!(plan(&fix, &again, &grid()).outcome, Outcome::AlreadyApplied);
        }
    }

    #[test]
    fn a_block_without_a_duration_gets_the_moved_one_of_the_tracks_or_keeps_none() {
        // Its end, from the track's DefaultDuration, moves as an end: its own from now on.
        let blocks: Vec<Block> = late()
            .into_iter()
            .map(|b| Block {
                duration: None,
                ..b
            })
            .collect();
        let t = Track {
            default_duration: Some(2_000_000_000),
            ..track(&blocks)
        };
        let p = plan(&whole(), &t, &grid());
        let moved = [
            (0, 2000, Some(2000)),
            (1, 6000, Some(2000)),
            (2, 10_000, Some(2000)),
        ];
        assert_eq!(p.times, moved);
        // With no DefaultDuration either (an SRT line shown until the next), it keeps none.
        let blocks = [Block {
            duration: None,
            ..block(0, 2040, 2040, "One.")
        }];
        let ends = (line(2040, 2040, "One."), line(2040, 2040, "One."));
        let fix = fix(vec![stretch(None, None, 1, Some(ends))], vec![]);
        assert_eq!(
            plan(&fix, &track(&blocks), &grid()).times,
            [(0, 2000, None)]
        );
    }

    #[test]
    fn a_timing_fix_moves_a_lavf_zero_length_event_as_zero_length() {
        let path = crate::test_support::fixture("apply-zero-ass.mkv");
        let (_, layout) = crate::mkv::open(&path).unwrap();
        let mut blocks = [Block {
            track: layout.tracks[1].number,
            duration: None,
            ..block(0, 2040, 2040, "One.")
        }];
        crate::apply::exact::preserve_lavf_ass_zeroes(
            Some("Lavf61.7.100"),
            &layout.tracks[1],
            &mut blocks,
        );
        let ends = (line(2040, 2040, "One."), line(2040, 2040, "One."));
        let fix = fix(vec![stretch(None, None, 1, Some(ends))], vec![]);
        assert_eq!(
            plan(&fix, &track(&blocks), &grid()).times,
            [(0, 2000, Some(0))]
        );
    }

    #[test]
    fn a_typos_times_shift_with_the_stretch_they_fall_in() {
        let ends = (line(2040, 4040, "One."), line(6040, 8040, "Two."));
        let partial = fix(
            vec![
                stretch(None, Some(8040), 1, Some(ends)),
                stretch(Some(10_040), None, 0, None),
            ],
            vec![],
        );
        let shifts = Shifts::new(&partial, grid(), Kind::Ass);
        assert_eq!(shifts.times(6040, 8040), Ok(Some((6000, 8000))));
        assert_eq!(shifts.times(10_040, 12_040), Ok(None));
        // A line left where it is stays at its times.
        let kept = fix(partial.stretches.clone(), vec![line(6040, 8040, "Two.")]);
        let shifts = Shifts::new(&kept, grid(), Kind::Ass);
        assert_eq!(shifts.times(6040, 8040), Ok(None));
        assert_eq!(shifts.times(2040, 4040), Ok(Some((2000, 4000))));
    }

    /// A drawing (`\p1`): a line the scan does not read, so no stretch starts or ends on it.
    fn drawing(order: usize, start_ms: i64, end_ms: i64) -> Block {
        block(order, start_ms, end_ms, r"{\p1}m 0 0 l 100 0 l 100 2 l 0 2")
    }

    /// In sync to line one, then a frame late from line two: the late stretch starts at its first
    /// line the scan read.
    fn late_from_two() -> TimingFix {
        let ends = (line(6040, 8040, "Two."), line(10_040, 12_040, "Three."));
        fix(
            vec![
                stretch(None, Some(4040), 0, None),
                stretch(Some(6040), None, 1, Some(ends)),
            ],
            vec![],
        )
    }

    fn moved(p: &Plan) -> Vec<usize> {
        p.times.iter().map(|t| t.0).collect()
    }

    #[test]
    fn a_drawing_moves_with_the_lines_it_overlaps_though_it_starts_before_their_stretch() {
        // A drawing starts before the first line of the stretch it overlaps, and must move with it.
        let mut blocks = late();
        blocks.push(drawing(3, 5500, 7000));
        let p = plan(&late_from_two(), &track(&blocks), &grid());
        assert_eq!(p.outcome, shifted(3));
        assert_eq!(moved(&p), [1, 2, 3]);
        assert_eq!(p.times[2], (3, 5460, Some(1500)));
    }

    #[test]
    fn a_drawing_stays_with_the_lines_it_overlaps_though_it_starts_in_a_moving_stretch() {
        let ends = (line(2040, 4040, "One."), line(2040, 4040, "One."));
        let partial = fix(
            vec![
                stretch(None, Some(4040), 1, Some(ends)),
                stretch(Some(6040), None, 0, None),
            ],
            vec![],
        );
        let mut blocks = late();
        blocks.push(drawing(3, 5000, 6500));
        assert_eq!(moved(&plan(&partial, &track(&blocks), &grid())), [0]);
    }

    #[test]
    fn a_drawing_over_a_line_left_where_it_is_stays_too() {
        let ends = (line(2040, 4040, "One."), line(2040, 4040, "One."));
        let kept = fix(
            vec![
                stretch(None, Some(8040), 1, Some(ends)),
                stretch(Some(10_040), None, 0, None),
            ],
            vec![line(6040, 8040, "Two.")],
        );
        let mut blocks = late();
        blocks.push(drawing(3, 7000, 7500));
        assert_eq!(moved(&plan(&kept, &track(&blocks), &grid())), [0]);
    }

    #[test]
    fn a_drawing_overlapping_no_line_goes_with_the_stretch_before_it() {
        let mut blocks = late();
        blocks.push(drawing(3, 4500, 5000));
        let p = plan(&late_from_two(), &track(&blocks), &grid());
        assert_eq!(moved(&p), [1, 2]);
    }

    #[test]
    fn a_drawing_overlapping_lines_that_move_apart_goes_by_its_own_times() {
        // It starts in line one's stretch, which stays: so does it, and the fix still applies.
        let mut blocks = late();
        blocks.push(drawing(3, 3000, 6500));
        let p = plan(&late_from_two(), &track(&blocks), &grid());
        assert_eq!((moved(&p), p.outcome), (vec![1, 2], shifted(2)));
        // Late only at line two: one starting before it and reaching line three stays too, though
        // the first line it meets moves.
        let two = (line(6040, 8040, "Two."), line(6040, 8040, "Two."));
        let middle = fix(
            vec![
                stretch(None, Some(4040), 0, None),
                stretch(Some(6040), Some(8040), 1, Some(two)),
                stretch(Some(10_040), None, 0, None),
            ],
            vec![],
        );
        let mut blocks = late();
        blocks.push(drawing(3, 5000, 11_000));
        assert_eq!(moved(&plan(&middle, &track(&blocks), &grid())), [1]);
    }

    #[test]
    fn a_drawing_touching_a_line_moves_with_it() {
        // It ends where line two starts: left behind, it would show a frame with it.
        let mut blocks = late();
        blocks.push(drawing(3, 5000, 6040));
        assert_eq!(
            moved(&plan(&late_from_two(), &track(&blocks), &grid())),
            [1, 2, 3]
        );
    }

    #[test]
    fn a_drawing_goes_by_the_lines_it_overlaps_not_those_a_longer_one_reaches() {
        // A bar over the whole track overlaps lines that move apart and goes by its own times;
        // the drawing under it overlaps only line two and moves with it.
        let mut blocks = late();
        blocks.push(drawing(3, 0, 12_040));
        blocks.push(drawing(4, 5500, 7000));
        assert_eq!(
            moved(&plan(&late_from_two(), &track(&blocks), &grid())),
            [1, 2, 4]
        );
    }

    #[test]
    fn a_time_at_the_end_of_i64_is_on_its_frame_however_short_the_frames() {
        // A corrupt BlockDuration ends a line at i64::MAX ms; at 1 µs a frame, no i64 counts its
        // frame.
        let video = Video::unjudged(1_000, (0..10).map(|i| i * 1_000_000).collect());
        let grid = Grid::fit(&video, 1_000_000).unwrap();
        let x = i128::from(i64::MAX) * 1_000_000;
        let n = grid.frame_of(x);
        assert!(grid.at(n - 1) < x && x <= grid.at(n));
    }

    #[test]
    fn a_line_to_the_end_of_i64_on_frames_shorter_than_a_millisecond_is_left_for_a_hand_fix() {
        // A corrupt BlockDuration: the line ends at i64::MAX ms. At 1 µs a frame, no centisecond
        // keeps a time on its frame, so the shift is a hand fix, as for any line on such a grid.
        let video = Video::unjudged(1_000, (0..10).map(|i| i * 1_000_000).collect());
        let grid = Grid::fit(&video, 1_000_000).unwrap();
        // From 0, which a shift earlier leaves where it is: the end decides.
        let blocks = [block(0, 0, i64::MAX, "One.")];
        let one = line(0, i64::MAX, "One.");
        let fix = fix(
            vec![stretch(None, None, 1, Some((one.clone(), one)))],
            vec![],
        );
        let p = plan(&fix, &track(&blocks), &grid);
        assert_eq!(
            p.outcome,
            Outcome::ByHand("the shift did not land on the frame grid".into())
        );
    }

    #[test]
    fn a_frame_far_shorter_than_a_tick_is_found_at_once() {
        // 1 ns frames on 100 s ticks: a hundred billion frames share each stored time, and a time
        // between two is on the first frame stored at the later one.
        let video = Video::unjudged(1, (0..10).map(|i| i * 100_000_000_000).collect());
        let grid = Grid::fit(&video, 100_000_000_000).unwrap();
        let x = 40_000_000_000;
        let n = grid.frame_of(x);
        assert_eq!(n, 50_000_000_000);
        assert!(grid.at(n - 1) < x && x <= grid.at(n));
    }

    #[test]
    fn every_time_is_on_the_first_frame_stored_at_or_after_it() {
        let grid = e09_grid();
        // Each tenth of a millisecond over half a second either side of the cut at 18:11.924, and
        // of 0, where a time before it (a block's own time less than its Cluster's) is negative.
        let around = |cut: i128| (cut - 500_000_000..cut + 500_000_000).step_by(100_000);
        for x in around(1_091_924_000_000).chain(around(0)) {
            let n = grid.frame_of(x);
            assert!(grid.at(n - 1) < x && x <= grid.at(n), "{x}");
        }
    }
}
