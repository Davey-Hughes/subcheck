//! What an accepted fix changes: the events each finding was made from, found in a track's blocks,
//! and their new text. Pure: blocks and the run in, edits and outcomes out.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ops::Range;

use super::exact::{self, Output, Unwritable};
use super::karaoke::{self, Align, Letter, Widths};
use super::line_break::{self, EventLayout};
use super::shift::{self, Shifts};
use crate::blocks::Block;
use crate::store::{AssLayout, AssLayoutEvent, Decision, Finding, LineRef, Run, State, TimingFix};
use crate::subs::{self, Kind};
use crate::text::{self, Event, Occurrence};

/// A finding and the text it should read.
#[derive(Debug, Clone, PartialEq)]
pub struct Fix<'a> {
    pub finding: &'a Finding,
    pub text: String,
    pub layout: Option<&'a AssLayout>,
}

pub fn wording(finding: &Finding, decision: Option<&Decision>) -> String {
    let edited = decision.and_then(|d| d.edited.as_deref());
    text::collapse(edited.unwrap_or(&finding.suggestion))
}

/// The run's accepted findings, in run order, each with the reviewer's wording where they reworded
/// it and else the suggestion, whitespace collapsed as the original was. Timing findings are not
/// among them: they are [`shift::fixes`](super::shift::fixes).
pub fn fixes(run: &Run) -> Vec<Fix<'_>> {
    run.findings
        .iter()
        .filter(|f| {
            run.state_of(f.id) == State::Accepted && f.timing.is_none() && f.retime.is_none()
        })
        .map(|f| {
            let decision = run.decisions.get(&f.id);
            Fix {
                finding: f,
                text: wording(f, decision),
                layout: decision.and_then(|d| d.layout.as_ref()),
            }
        })
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// Its events get the new text.
    Patched,
    /// Its per-letter karaoke rows get the new letters and are re-spaced, each by widths of its own
    /// track's style: one entry per row, never none.
    Respaced { rows: Vec<RespacedRow> },
    /// A timing fix: this many events move by whole frames, and those in `cut` start at 0 because
    /// the shift moves their start before the frame at 0.
    Shifted { events: usize, cut: Vec<LineRef> },
    /// An ASR retime fix: per-cue retime on an SRT, ASS, or SSA track and any paired subset tracks.
    Retimed {
        events: usize,
        skipped: usize,
        paired_events: usize,
    },
    /// Its events read the fix already.
    AlreadyApplied,
    /// Left for a fix by hand, and why.
    ByHand(String),
    /// No event reads the original or the fix: the file changed since the scan.
    NotFound,
}

/// One text track's blocks, as read.
#[derive(Debug, Clone, Copy)]
pub struct Track<'a> {
    /// mkvmerge ID.
    pub id: usize,
    pub kind: Kind,
    pub blocks: &'a [Block],
    /// Its CodecPrivate, decoded: the ASS header, written out again with the events.
    pub header: &'a [u8],
    /// TimestampScale.
    pub scale: u64,
    /// Nanoseconds.
    pub default_duration: Option<u64>,
    /// Source compression, which a replacement must carry through the remux.
    pub encodings: &'a [crate::mkv::ContentEncoding],
    /// The structural proof for an exact replacement of this file-backed track.
    pub exact_source: Option<exact::AssSource<'a>>,
    /// Where its typos are, by its timing fix.
    pub timing: Timing<'a>,
    /// Whether it can be written out exactly, and how. The exact source proof can wait until
    /// the plan selects this output.
    pub writable: Result<Output, Unwritable>,
}

/// One scanned-to-retimed cue mapping: scanned span, exact post-retime block index, and style.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RetimePair {
    pub old: (i64, i64),
    pub block: usize,
    pub style: String,
}

/// Post-retime occurrence lookup data for one track whose ASR retime is already applied.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TrackRetimeMap {
    pub pairs: Vec<RetimePair>,
    pub moved_blocks: BTreeSet<usize>,
}

/// Exact mapping from scanned `(old_start_ms, old_end_ms, style)` to resolved post-retime
/// block slots, plus the set of retimed block indices excluded from untouched fallback lookup.
#[derive(Debug, Clone, Copy)]
pub struct RetimeMap<'a> {
    pub pairs: &'a [RetimePair],
    pub moved_blocks: &'a BTreeSet<usize>,
}

/// Where a track's typos are, by its timing fix.
#[derive(Debug, Clone, Copy)]
pub enum Timing<'a> {
    /// No timing fix, or one still to do: at the times the scan recorded.
    AsScanned,
    /// Its timing fix is in: a typo found before the shift is at its times shifted.
    Moved(Shifts<'a>),
    /// Its ASR retime is in: a typo found before the retime sits at its exact post-retime slot.
    Retimed(RetimeMap<'a>),
    /// Its timing fix reads as neither in nor to do, or could not be read: a typo on a line it
    /// moves could be at either time, where a sign set frame by frame has another copy of it, so
    /// is left for a hand fix; one on a line it does not move is where the scan found it.
    Unsure(&'a TimingFix),
    /// This track's complete timing scope could not be verified.
    Recheck,
}

/// What the fixes do to one track's blocks.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Edits {
    /// New payloads, by block index.
    pub changed: BTreeMap<usize, Vec<u8>>,
    /// Blocks left out, by index.
    pub removed: BTreeSet<usize>,
    /// New blocks, by the index of the block each is cloned from and takes its times from.
    pub added: BTreeMap<usize, Added>,
    /// New times, as (timestamp, duration) in TimestampScale units, by block index.
    pub times: BTreeMap<usize, (i64, Option<u64>)>,
}

impl Edits {
    fn merge_wording(&mut self, other: Self) {
        self.changed.extend(other.changed);
        self.removed.extend(other.removed);
        self.added.extend(other.added);
    }
}

/// New blocks beside one block: right before it and right after it, each in order.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Added {
    pub before: Vec<Vec<u8>>,
    pub after: Vec<Vec<u8>>,
}

/// A per-letter karaoke row re-spaced, which the dry run shows as one line rather than event by
/// event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KaraokeRow {
    pub track: usize,
    /// Its events, by block index.
    pub blocks: Vec<usize>,
    pub was: String,
    pub now: String,
    /// Letters kept that now read another character.
    pub changed: usize,
    pub added: usize,
    pub removed: usize,
    /// Letters kept that moved.
    pub moved: usize,
}

/// One karaoke row a fix re-spaced, told row by row: the rows of one fix can be in tracks whose
/// styles measure different widths, so each grows by its own and guesses letters of its own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RespacedRow {
    /// mkvmerge ID.
    pub track: usize,
    /// The start of the occurrence it is in, as the scan found it: the report tells every time as
    /// the scan found it, and in a track remuxed with its timing fix the file has the row a shift
    /// away.
    pub start_ms: i64,
    /// How much wider it is, in whole pixels; narrower when negative.
    pub px: i64,
    /// The characters its style never shows, whose widths are guesses, in char order.
    pub guessed: String,
}

/// What applying a file's fixes comes to.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Plan {
    /// One per fix, in the order given, by finding ID.
    pub outcomes: Vec<(u64, Outcome)>,
    /// By track ID.
    pub edits: BTreeMap<usize, Edits>,
    /// The karaoke rows re-spaced, in fix order.
    pub rows: Vec<KaraokeRow>,
    /// Already-moved tracks proved after undoing approved wording in the proof input only.
    pub(super) layout_retry_tracks: BTreeSet<usize>,
}

/// `blocks` as `edits` leaves them: payloads replaced, blocks left out, new blocks beside the ones
/// they were cloned from, with their times, and times moved. Blocks with new times are put in the
/// order mkvmerge writes the track in: by timestamp, then as the file lists them (ASS by ReadOrder,
/// SRT as written).
pub fn edited(kind: Kind, blocks: &[Block], edits: &Edits) -> Vec<Block> {
    let with = |b: &Block, payload: &Vec<u8>| Block {
        payload: payload.clone(),
        ..b.clone()
    };
    let mut out = Vec::with_capacity(blocks.len());
    for (i, b) in blocks.iter().enumerate() {
        let moved;
        let b = match edits.times.get(&i) {
            Some(&(timestamp, duration)) => {
                moved = Block {
                    timestamp,
                    duration,
                    ..b.clone()
                };
                &moved
            }
            None => b,
        };
        let added = edits.added.get(&i);
        out.extend(
            added
                .into_iter()
                .flat_map(|a| &a.before)
                .map(|p| with(b, p)),
        );
        if !edits.removed.contains(&i) {
            out.push(
                edits
                    .changed
                    .get(&i)
                    .map_or_else(|| b.clone(), |p| with(b, p)),
            );
        }
        out.extend(added.into_iter().flat_map(|a| &a.after).map(|p| with(b, p)));
    }
    if !edits.times.is_empty() {
        match kind {
            Kind::Ass | Kind::Ssa => out.sort_by_cached_key(|b| (b.timestamp, read_order(b))),
            Kind::Srt => out.sort_by_key(|b| b.timestamp),
        }
    }
    out
}

/// An ASS block's ReadOrder; one that does not parse goes after the rest.
fn read_order(b: &Block) -> i64 {
    subs::read_order(&b.payload).unwrap_or(i64::MAX)
}

/// What one fix does.
#[derive(Debug, Default)]
struct Change {
    /// By track ID.
    edits: BTreeMap<usize, Edits>,
    /// The validated payload changes on exact ASS tracks, by track ID.
    exact_deltas: Vec<(usize, exact::PayloadDelta)>,
    /// The events it depends on, as (track ID, block index): those it edits, and every event of a
    /// karaoke row it re-spaces.
    owned: BTreeSet<(usize, usize)>,
    rows: Vec<KaraokeRow>,
    /// A karaoke fix's rows, as its outcome tells them; empty for any other fix.
    karaoke: Vec<RespacedRow>,
}

impl Change {
    fn validate_exact(&mut self, budgets: &ExactBudgets<'_>) -> Result<(), Unwritable> {
        // Refuse a finding that cannot fit even on its own before checking line ownership.
        for (id, edits) in &self.edits {
            if let Some(&(track, remaining)) = budgets.get(id) {
                let delta = exact::wording_delta(track, edits)?;
                delta.remaining(*id, remaining)?;
                exact::prove_output(track, Output::Mks)?;
                self.exact_deltas.push((*id, delta));
            }
        }
        Ok(())
    }

    fn patch_block(
        &mut self,
        track: &Track,
        block: usize,
        original: &str,
        fixed: &str,
    ) -> Result<(), Outcome> {
        let new = patch_event(track, block, original, fixed)?;
        self.edits
            .entry(track.id)
            .or_default()
            .changed
            .insert(block, new);
        self.owned.insert((track.id, block));
        Ok(())
    }
}

type ExactBudgets<'a> = BTreeMap<usize, (&'a Track<'a>, usize)>;

fn exact_budgets<'a>(tracks: &'a [Track<'a>]) -> ExactBudgets<'a> {
    tracks
        .iter()
        .filter(|t| t.writable == Ok(Output::Mks))
        .map(|t| {
            // Timing changes neither the payload bytes nor the number of packets.
            let bytes: usize = t.blocks.iter().map(|b| b.payload.len()).sum();
            (t.id, (t, crate::blocks::COMPLETE_SUBTITLE_BYTES - bytes))
        })
        .collect()
}

/// What every fix of a file reads.
struct Context<'a> {
    tracks: &'a [Track<'a>],
    /// Each track's blocks as events, by track ID and block index.
    events: HashMap<usize, Vec<Option<Event>>>,
    /// Re-space per-letter karaoke (`--karaoke`), rather than leave it for a hand fix.
    karaoke: bool,
    /// Each style's alignment, by track ID and style, read when first needed.
    aligns: HashMap<(usize, String), Result<Align, &'static str>>,
    /// Letter widths, by track ID, style and the width-changing tags of the letters (see
    /// [`widening`]), fitted when first needed.
    widths: HashMap<(usize, String, Vec<String>), Widths>,
}

/// Find the events of each fix among `tracks`, and their new payloads. `karaoke`: re-space
/// per-letter karaoke rows rather than leave them for a hand fix.
pub fn plan(tracks: &[Track], fixes: &[Fix], karaoke: bool) -> Plan {
    plan_with_timing(tracks, fixes, karaoke, BTreeMap::new())
}

pub(super) fn plan_with_timing(
    tracks: &[Track],
    fixes: &[Fix],
    karaoke: bool,
    timing: BTreeMap<usize, Edits>,
) -> Plan {
    if fixes.is_empty() {
        return Plan {
            edits: timing,
            ..Plan::default()
        };
    }
    let mut cx = Context {
        tracks,
        events: track_events(tracks),
        karaoke,
        aligns: HashMap::new(),
        widths: HashMap::new(),
    };
    let mut outcomes = Vec::new();
    let mut changes: Vec<Change> = Vec::new();
    let mut exact = exact_budgets(tracks);
    for fix in fixes {
        let change = cx.one(fix).and_then(|mut change| {
            change
                .validate_exact(&exact)
                .map_err(|why| Outcome::ByHand(why.to_string()))?;
            Ok(change)
        });
        let (outcome, change) = match change {
            Ok(c) if c.owned.is_empty() => (Outcome::AlreadyApplied, c),
            Ok(mut c) => {
                let outcome = if c.karaoke.is_empty() {
                    Outcome::Patched
                } else {
                    Outcome::Respaced {
                        rows: std::mem::take(&mut c.karaoke),
                    }
                };
                (outcome, c)
            }
            Err(outcome) => (outcome, Change::default()),
        };
        outcomes.push((fix.finding.id, outcome));
        changes.push(change);
    }
    // Two fixes of one event would each be computed against the original: neither is made.
    let mut owners: HashMap<(usize, usize), Vec<usize>> = HashMap::new();
    for (i, c) in changes.iter().enumerate() {
        for &event in &c.owned {
            owners.entry(event).or_default().push(i);
        }
    }
    for fixes_of_one in owners.values().filter(|o| o.len() > 1) {
        for &i in fixes_of_one {
            outcomes[i].1 = Outcome::ByHand("two fixes on one line".into());
            changes[i] = Change::default();
        }
    }
    let mut out = Plan {
        outcomes,
        edits: timing,
        ..Plan::default()
    };
    for (i, c) in changes.into_iter().enumerate() {
        // Surviving findings own disjoint blocks. Only their combined byte count can conflict.
        // Check every track before charging any budget or merging changes on text peers.
        let budgets = c
            .exact_deltas
            .iter()
            .map(|(id, delta)| delta.remaining(*id, exact[id].1).map(|left| (*id, left)))
            .collect::<Result<Vec<_>, _>>();
        let budgets = match budgets {
            Ok(budgets) => budgets,
            Err(why) => {
                out.outcomes[i].1 = Outcome::ByHand(why.to_string());
                continue;
            }
        };
        for (id, remaining) in budgets {
            exact.get_mut(&id).expect("an exact track was budgeted").1 = remaining;
        }
        for (track, e) in c.edits {
            out.edits.entry(track).or_default().merge_wording(e);
        }
        out.rows.extend(c.rows);
    }
    out
}

fn track_events(tracks: &[Track]) -> HashMap<usize, Vec<Option<Event>>> {
    tracks
        .iter()
        .map(|t| {
            let events = t
                .blocks
                .iter()
                .map(|b| text::event(t.id, t.kind, b, t.scale, t.default_duration))
                .collect();
            (t.id, events)
        })
        .collect()
}

impl Context<'_> {
    /// What one fix changes: nothing when it is in already.
    fn one(&mut self, fix: &Fix) -> Result<Change, Outcome> {
        if let Some(layout) = fix.layout {
            return self
                .line_break(fix, layout)
                .map_err(|why| Outcome::ByHand(format!("{why}; make a fresh line-break preview")));
        }
        let f = fix.finding;
        let mut change = Change::default();
        // Reworded back to the line itself: nothing to change, so nothing to remux.
        if fix.text == f.original {
            return Ok(change);
        }
        for o in &f.occurrences {
            let Some(track) = self.tracks.iter().find(|t| t.id == o.track) else {
                return Err(Outcome::NotFound);
            };
            let markup: &[char] = match track.kind {
                Kind::Ass | Kind::Ssa => &['{', '}', '\\'],
                Kind::Srt => &['<', '>'],
            };
            if fix.text.contains(markup) {
                return Err(Outcome::ByHand("the fix has markup characters".into()));
            }
            let events = &self.events[&track.id];
            let here = occurrence(events, track, o, f).map_err(Outcome::ByHand)?;
            let original: Vec<usize> = here
                .iter()
                .filter(|(_, e)| e.text == f.original)
                .map(|&(i, _)| i)
                .collect();
            if original.is_empty() {
                if here.iter().any(|(_, e)| e.text == fix.text) {
                    continue;
                }
                let rows = karaoke_rows(&here);
                let of_original: Vec<&Group> = rows
                    .iter()
                    .filter(|(_, line)| *line == f.original)
                    .map(|(g, _)| g)
                    .collect();
                if of_original.is_empty() {
                    if rows.iter().any(|(_, line)| *line == fix.text) {
                        continue;
                    }
                    if let Some((i, e)) =
                        fallback_occurrence(events, track, o, &f.style, &f.original, &fix.text)
                    {
                        if e.text == fix.text {
                            continue;
                        }
                        writable(track).map_err(Outcome::ByHand)?;
                        change.patch_block(track, i, &f.original, &fix.text)?;
                        continue;
                    }
                    return Err(Outcome::NotFound);
                }
                writable(track).map_err(Outcome::ByHand)?;
                let align = *self
                    .aligns
                    .entry((track.id, f.style.clone()))
                    .or_insert_with(|| karaoke::alignment(track.header, &f.style));
                let align = align.map_err(|why| Outcome::ByHand(why.into()))?;
                for group in of_original {
                    // A letter set moving (no \pos) leaves a hole in the row of \pos letters.
                    let layer = &group[0].1.layer;
                    if here
                        .iter()
                        .any(|(_, e)| e.pos.is_none() && e.layer == *layer)
                    {
                        return Err(Outcome::ByHand(
                            "karaoke row has a letter without \\pos".into(),
                        ));
                    }
                    let (letters, size) = read_row(track, group, align)?;
                    let widths = self
                        .widths
                        .entry((track.id, f.style.clone(), size))
                        .or_insert_with_key(|(_, style, size)| {
                            fit_style(track, events, style, size, align)
                        });
                    let row = (&letters[..], f.original.as_str());
                    respace_row(
                        track,
                        row,
                        o.start_ms,
                        &fix.text,
                        widths,
                        align,
                        &mut change,
                    )?;
                }
                // Worked out in full first: the hint is given only where --karaoke would do it.
                if !self.karaoke {
                    return Err(Outcome::ByHand("per-letter karaoke (try --karaoke)".into()));
                }
                continue;
            }
            writable(track).map_err(Outcome::ByHand)?;
            for i in original {
                change.patch_block(track, i, &f.original, &fix.text)?;
            }
        }
        Ok(change)
    }

    fn line_break(&self, fix: &Fix, approved: &AssLayout) -> Result<Change, String> {
        let slots = layout_slots(self.tracks, &self.events, fix.finding)?;
        let candidates = layout_candidates(&slots, fix.finding, approved)?;
        if candidates.matches(approved, |e| &e.result) {
            return Ok(Change::default());
        }
        if !candidates.matches(approved, |e| &e.source)
            || infer_layout(&slots, fix.finding, &fix.text)? != *approved
        {
            return Err("ASS events no longer match the approved layout".into());
        }

        Ok(layout_change(&candidates, approved))
    }
}

fn layout_change(candidates: &LayoutCandidates, approved: &AssLayout) -> Change {
    let mut change = Change::default();
    for event in &approved.events {
        let track = event.occurrence.track;
        let &(block, read_order) = &candidates.0[&(event.occurrence, event.source.as_str())];
        let payload = [read_order.as_bytes(), event.result.as_bytes()].concat();
        change
            .edits
            .entry(track)
            .or_default()
            .changed
            .insert(block, payload);
        change.owned.insert((track, block));
    }
    change
}

/// Nothing, where `track` can be written out exactly; else its fixes' outcome, a hand fix.
fn writable(track: &Track) -> Result<(), String> {
    track.writable.map(|_| ()).map_err(|why| why.to_string())
}

/// The events of `track` at occurrence `o`'s time, in its fix's style: the line is among them. In a
/// track remuxed with its timing fix, at that time shifted: what is at the time itself now came
/// from a frame later (a sign set frame by frame has a copy of the line there). An error where its
/// track's timing cannot tell which.
fn occurrence<'e>(
    events: &'e [Option<Event>],
    track: &Track,
    o: &Occurrence,
    f: &Finding,
) -> Result<Vec<(usize, &'e Event)>, String> {
    let at = |start_ms: i64, end_ms: i64| -> Vec<(usize, &Event)> {
        events
            .iter()
            .enumerate()
            .filter_map(|(i, e)| Some((i, e.as_ref()?)))
            .filter(|(_, e)| e.start_ms == start_ms && e.end_ms == end_ms && e.style == f.style)
            .collect()
    };
    let recorded = (o.start_ms, o.end_ms);
    let unknown = || Err("its track's timing fix leaves its time unknown".into());
    if let Timing::Retimed(map) = track.timing {
        let mut found = Vec::new();
        let mut seen = BTreeSet::new();
        for p in map.pairs {
            if p.old == recorded
                && p.style == f.style
                && let Some(Some(ev)) = events.get(p.block)
                && ev.style == f.style
                && seen.insert(p.block)
            {
                found.push((p.block, ev));
            }
        }
        for (idx, ev) in at(recorded.0, recorded.1) {
            if !map.moved_blocks.contains(&idx) && seen.insert(idx) {
                found.push((idx, ev));
            }
        }
        return Ok(found);
    }
    let (start, end) = match track.timing {
        Timing::Moved(s) => match s.times(o.start_ms, o.end_ms) {
            Ok(times) => times.unwrap_or(recorded),
            // Moved by frames the keyframes leave at either of two times, the file not saying.
            Err(_) => return unknown(),
        },
        Timing::Retimed(_) => unreachable!("handled above"),
        Timing::Unsure(t) if shift::moves(t, o.start_ms, o.end_ms) => return unknown(),
        Timing::Recheck => return Err(shift::RECHECK.into()),
        Timing::AsScanned | Timing::Unsure(_) => recorded,
    };
    Ok(at(start, end))
}

const EXTERNAL_RETIME_WINDOW_MS: i64 = 5_000;

/// Unique SRT event matching `original` or `target` in `style` within ±5 s of `o.start_ms` when
/// the track is at scanned timing. Restricted to SRT because external ASR retiming only targets
/// SRT tracks, whereas ASS/SSA tracks require frame-exact timestamp matching.
fn fallback_occurrence<'e>(
    events: &'e [Option<Event>],
    track: &Track,
    o: &Occurrence,
    style: &str,
    original: &str,
    target: &str,
) -> Option<(usize, &'e Event)> {
    if track.kind != Kind::Srt || !matches!(track.timing, Timing::AsScanned) {
        return None;
    }
    let mut matches = events
        .iter()
        .enumerate()
        .filter_map(|(i, e)| Some((i, e.as_ref()?)))
        .filter(|(_, e)| {
            e.style == style
                && e.start_ms.abs_diff(o.start_ms) <= EXTERNAL_RETIME_WINDOW_MS as u64
                && (e.text == original || e.text == target)
        });
    let first = matches.next()?;
    matches.next().is_none().then_some(first)
}

/// Offer one layout only when it describes every original event of this file finding.
pub fn offer_layout(
    tracks: &[Track<'_>],
    finding: &Finding,
    wording: &str,
) -> Result<AssLayout, String> {
    let events = track_events(tracks);
    let slots = layout_slots(tracks, &events, finding)?;
    let approval = infer_layout(&slots, finding, wording)?;
    let candidates = layout_candidates(&slots, finding, &approval)?;
    if !candidates.matches(&approval, |e| &e.source) {
        return Err("an ASS occurrence already contains a result lookalike".into());
    }
    layout_change(&candidates, &approval)
        .validate_exact(&exact_budgets(tracks))
        .map_err(|why| why.to_string())?;
    Ok(approval)
}

struct LayoutSlot<'a> {
    at: Occurrence,
    track: &'a Track<'a>,
    here: Vec<(usize, &'a Event)>,
}

fn layout_slots<'a>(
    tracks: &'a [Track<'a>],
    events: &'a HashMap<usize, Vec<Option<Event>>>,
    finding: &Finding,
) -> Result<Vec<LayoutSlot<'a>>, String> {
    if finding.timing.is_some() || finding.retime.is_some() || finding.occurrences.is_empty() {
        return Err("no ASS text occurrences to approve".into());
    }
    let distinct: BTreeSet<_> = finding.occurrences.iter().copied().collect();
    distinct
        .into_iter()
        .map(|at| {
            let mut same_id = tracks.iter().filter(|t| t.id == at.track);
            let track = same_id
                .next()
                .ok_or("an ASS occurrence's track is missing")?;
            if track.kind != Kind::Ass || same_id.next().is_some() {
                return Err("an occurrence does not identify one ASS track".into());
            }
            let here = occurrence(&events[&track.id], track, &at, finding)?;
            Ok(LayoutSlot { at, track, here })
        })
        .collect()
}

fn layout_payload<'a>(track: &'a Track, block: usize) -> Result<&'a str, String> {
    std::str::from_utf8(subs::c_bytes(&track.blocks[block].payload))
        .map_err(|_| "an ASS event is not UTF-8".into())
}

fn infer_layout(
    slots: &[LayoutSlot],
    finding: &Finding,
    wording: &str,
) -> Result<AssLayout, String> {
    let mut rows = None;
    let mut events = Vec::new();
    let mut sources = BTreeSet::new();
    let mut results = BTreeSet::new();
    for slot in slots {
        writable(slot.track)?;
        let before = events.len();
        for &(block, _) in slot.here.iter().filter(|(_, e)| e.text == finding.original) {
            let payload = layout_payload(slot.track, block)?;
            let raw = text::raw(Kind::Ass, payload);
            let at = text::text_field(Kind::Ass, payload).expect("an ASS event has a text field");
            let raw_start = payload.len() - raw.len();
            let EventLayout {
                source_rows,
                result_rows,
                patched,
            } = line_break::infer(&payload[at..], &finding.original, wording)?;
            let result = format!("{}{patched}", &payload[raw_start..at]);
            if !sources.insert((slot.at, raw)) || !results.insert((slot.at, result.clone())) {
                return Err("an ASS occurrence has indistinguishable events".into());
            }
            let this_rows = (source_rows, result_rows);
            match &rows {
                Some(first) if *first != this_rows => {
                    return Err("ASS occurrences have different visible rows".into());
                }
                Some(_) => {}
                None => rows = Some(this_rows),
            }
            events.push(AssLayoutEvent {
                occurrence: slot.at,
                source: raw.into(),
                result,
            });
        }
        if events.len() == before {
            return Err("an ASS occurrence no longer reads the original".into());
        }
    }
    let (source_rows, result_rows) = rows.ok_or("no ASS events to approve")?;
    events.sort_by(|a, b| {
        (a.occurrence, &a.source, &a.result).cmp(&(b.occurrence, &b.source, &b.result))
    });
    Ok(AssLayout {
        source_rows,
        result_rows,
        events,
    })
}

/// Candidate payloads keyed by recorded slot and exact bytes, with the current block and ReadOrder.
struct LayoutCandidates<'a>(BTreeMap<(Occurrence, &'a str), (usize, &'a str)>);

impl LayoutCandidates<'_> {
    fn matches(&self, approved: &AssLayout, payload: impl Fn(&AssLayoutEvent) -> &str) -> bool {
        let expected: BTreeSet<_> = approved
            .events
            .iter()
            .map(|e| (e.occurrence, payload(e)))
            .collect();
        expected.len() == approved.events.len() && self.0.keys().copied().eq(expected)
    }
}

fn layout_candidates<'a>(
    slots: &[LayoutSlot<'a>],
    finding: &Finding,
    approved: &AssLayout,
) -> Result<LayoutCandidates<'a>, String> {
    let mut lookalikes: BTreeMap<Occurrence, BTreeSet<String>> = BTreeMap::new();
    for e in &approved.events {
        // Layer-through-Text has seven commas before Text, since ReadOrder was left out.
        let raw = e
            .result
            .splitn(8, ',')
            .nth(7)
            .ok_or("invalid approved ASS payload")?;
        lookalikes
            .entry(e.occurrence)
            .or_default()
            .insert(text::cleaned(raw, Kind::Ass).text);
    }
    let mut candidates = BTreeMap::new();
    let mut owned = BTreeSet::new();
    for slot in slots {
        let lookalikes = lookalikes
            .get(&slot.at)
            .ok_or("an ASS occurrence is missing from the approval")?;
        let before = candidates.len();
        for &(block, e) in &slot.here {
            if e.text != finding.original && !lookalikes.contains(&e.text) {
                continue;
            }
            let payload = layout_payload(slot.track, block)?;
            let raw = text::raw(Kind::Ass, payload);
            let read_order = &payload[..payload.len() - raw.len()];
            if !owned.insert((slot.at.track, block))
                || candidates
                    .insert((slot.at, raw), (block, read_order))
                    .is_some()
            {
                return Err("an ASS occurrence has ambiguous events".into());
            }
        }
        if candidates.len() == before {
            return Err("an approved ASS occurrence is missing".into());
        }
    }
    Ok(LayoutCandidates(candidates))
}

/// Recover the old payloads only for complete, exact approvals at the proposed placement.
pub(super) fn undo_layouts_for_proof(
    tracks: &[Track],
    fixes: &[Fix],
    track: &Track,
) -> Option<(Vec<Block>, BTreeSet<u64>)> {
    let mut layouts = fixes
        .iter()
        .filter_map(|fix| {
            let layout = fix.layout?;
            layout
                .events
                .iter()
                .any(|event| event.occurrence.track == track.id)
                .then_some((fix.finding, layout))
        })
        .peekable();
    layouts.peek()?;
    let events = track_events(tracks);
    let mut undo = BTreeMap::new();
    let mut findings = BTreeSet::new();
    for (finding, layout) in layouts {
        let candidates = layout_slots(tracks, &events, finding)
            .and_then(|slots| layout_candidates(&slots, finding, layout));
        let Ok(candidates) = candidates else { continue };
        if !candidates.matches(layout, |event| &event.result) {
            continue;
        }
        for event in layout
            .events
            .iter()
            .filter(|event| event.occurrence.track == track.id)
        {
            let &(index, read_order) = &candidates.0[&(event.occurrence, event.result.as_str())];
            let payload = [read_order.as_bytes(), event.source.as_bytes()].concat();
            if undo.insert(index, payload).is_some() {
                return None;
            }
        }
        findings.insert(finding.id);
    }
    if undo.is_empty() {
        return None;
    }
    let mut blocks = track.blocks.to_vec();
    for (index, payload) in undo {
        blocks[index].payload = payload;
    }
    Some((blocks, findings))
}

/// Block `i` of `track` (an ordinary line reading `original`) with the change to `fixed` made in
/// its text; an error, the reason to leave it for a hand fix, when that cannot be done safely.
fn patch_event(track: &Track, i: usize, original: &str, fixed: &str) -> Result<Vec<u8>, Outcome> {
    let payload = subs::c_string(&track.blocks[i].payload);
    let at = text::text_field(track.kind, &payload).expect("an event has a text field");
    let raw = &payload[at..];
    let patched = if per_letter(raw, track.kind) {
        let sheared = match track.kind {
            Kind::Ass => patch_sheared_letter(raw, original, fixed),
            _ => None,
        };
        sheared.ok_or_else(|| Outcome::ByHand("per-letter typesetting".into()))?
    } else {
        patch_text(raw, track.kind, original, fixed).map_err(Outcome::ByHand)?
    };
    // Up to the first NUL, as the track is written: anything after one is not kept.
    let mut new = payload.as_bytes()[..at].to_vec();
    new.extend_from_slice(patched.as_bytes());
    Ok(new)
}

/// Events of one karaoke row, with their block indices.
type Group<'e> = Vec<(usize, &'e Event)>;

/// The per-letter karaoke rows among `here` (events of one time and style), each with its line:
/// grouped as `text::lines` groups them (`text::row_of`).
fn karaoke_rows<'e>(here: &[(usize, &'e Event)]) -> Vec<(Group<'e>, String)> {
    let mut rows: BTreeMap<text::RowKey, Group> = BTreeMap::new();
    for &(i, e) in here {
        rows.entry(text::row_of(e)).or_default().push((i, e));
    }
    rows.into_values()
        .filter_map(|g| {
            let line = text::karaoke_line(&g.iter().map(|(_, e)| *e).collect::<Vec<_>>())?;
            Some((g, line))
        })
        .collect()
}

/// An event's one letter: its character, a space when it is empty; `None` for two or more.
fn letter_of(e: &Event) -> Option<char> {
    let mut chars = e.text.chars();
    match (chars.next(), chars.next()) {
        (None, _) => Some(' '),
        (Some(c), None) => Some(c),
        _ => None,
    }
}

/// The tags in `raw` (an event's text) that change how wide its letters are drawn: letters with the
/// same ones, in one style, are drawn at the same widths.
fn widening(raw: &str, kind: Kind) -> Vec<&str> {
    text::tags(raw, kind)
        .into_iter()
        .filter(|t| karaoke::widens(t))
        .collect()
}

/// Whether a letter sits on its `\pos` by its centre: its own first alignment tag (libass heeds a
/// line's first only), else `align`, its style's.
fn centred(raw: &str, kind: Kind, align: Align) -> bool {
    let own = text::tags(raw, kind)
        .into_iter()
        .find_map(karaoke::tag_alignment);
    own.flatten().unwrap_or(align) == Align::Centre
}

/// Letter widths for `style` in `track`, from every per-letter row of it with its letters centred
/// on their `\pos` (`align` is the style's) and drawn at `size` (their [`widening`] tags; a blank
/// draws nothing, so its own do not count): three or more events of one row (`text::row_of`), one
/// letter each. A row beside an event with no `\pos` (a letter set moving with `\move`, say) is
/// left out: the gap it leaves would read as a pair of neighbours.
fn fit_style(
    track: &Track,
    events: &[Option<Event>],
    style: &str,
    size: &[String],
    align: Align,
) -> Widths {
    let mut rows: BTreeMap<text::RowKey, Option<karaoke::Row>> = BTreeMap::new();
    let mut gaps: BTreeSet<text::RowKey> = BTreeSet::new();
    for (i, e) in events.iter().enumerate() {
        let Some(e) = e.as_ref().filter(|e| e.style == style) else {
            continue;
        };
        let key = text::row_of(e);
        if key.4.is_none() {
            gaps.insert(key);
            continue;
        }
        let payload = subs::c_string(&track.blocks[i].payload);
        let raw = text::text_field(track.kind, &payload).map(|at| &payload[at..]);
        let x = raw.and_then(|r| text::pos_x(r, track.kind)).map(|(_, x)| x);
        let letter = letter_of(e);
        let usable = raw.is_some_and(|r| {
            centred(r, track.kind, align)
                && (letter == Some(' ') || widening(r, track.kind) == size)
        });
        let row = rows.entry(key).or_insert_with(|| Some(Vec::new()));
        // A syllable, a \pos that does not parse, or a letter not centred or drawn at another size:
        // not a row to learn from.
        match (row.as_mut(), x, letter, usable) {
            (Some(row), Some(x), Some(c), true) => row.push((x, c)),
            _ => *row = None,
        }
    }
    let rows: Vec<karaoke::Row> = rows
        .into_iter()
        .filter(|((start, end, style, layer, _), _)| {
            !gaps.contains(&(*start, *end, *style, *layer, None))
        })
        .filter_map(|(_, row)| row)
        .filter(|r| r.len() >= 3)
        .map(|mut r| {
            r.sort_by(|a, b| a.0.total_cmp(&b.0));
            r
        })
        .collect();
    Widths::fit(&rows)
}

/// One letter of a karaoke row as read: its block, payload, where its text starts, where its x
/// is in that text, and the x and character.
struct Read {
    block: usize,
    payload: String,
    at: usize,
    x_at: Range<usize>,
    x: f64,
    c: char,
}

impl Read {
    /// Its text field, markup and all.
    fn raw(&self) -> &str {
        &self.payload[self.at..]
    }

    /// Its x as written.
    fn x_text(&self) -> &str {
        &self.raw()[self.x_at.clone()]
    }

    /// Its fields before the text (ReadOrder and all), then the text of `from` with the x written as
    /// `x` and the letter as `c` (a space empties it). `from` is itself but where its tags would not
    /// do: a blank, which may lack the row's tags, made a letter.
    fn with(&self, from: &Read, x: &str, c: char, kind: Kind) -> String {
        let raw = from.raw();
        let m = text::cleaned(raw, kind);
        let letter = m.spans.first().cloned().unwrap_or(raw.len()..raw.len());
        let c = if c == ' ' {
            String::new()
        } else {
            c.to_string()
        };
        // The later of the two first, so the earlier one's bytes stay where they are.
        let mut edits = [(from.x_at.clone(), x.to_string()), (letter, c)];
        edits.sort_by_key(|e| std::cmp::Reverse(e.0.start));
        let mut raw = raw.to_string();
        for (range, with) in edits {
            raw.replace_range(range, &with);
        }
        format!("{}{raw}", &self.payload[..self.at])
    }
}

/// A karaoke row's letters as read, in x order, and the [`widening`] tags they carry. `align` is
/// the style's: a letter without an alignment tag of its own sits on its `\pos` by it. An error,
/// the reason to leave the row for a hand fix, when it is not one letter per event, a letter is not
/// centred on its `\pos` (the widths read the positions as centres), or the letters (a blank draws
/// nothing, so not the blanks) are drawn at different sizes or timed one by one.
fn read_row(
    track: &Track,
    group: &[(usize, &Event)],
    align: Align,
) -> Result<(Vec<Read>, Vec<String>), Outcome> {
    let hand = |why: &str| Outcome::ByHand(why.into());
    let mut letters = Vec::new();
    for &(block, e) in group {
        let payload = subs::c_string(&track.blocks[block].payload);
        let at = text::text_field(track.kind, &payload).expect("an event has a text field");
        let (x_at, x) = text::pos_x(&payload[at..], track.kind)
            .ok_or_else(|| hand("a letter's \\pos does not parse"))?;
        let c = letter_of(e).ok_or_else(|| hand("karaoke not one letter per event"))?;
        if !centred(&payload[at..], track.kind, align) {
            return Err(hand("karaoke letters not centered on their \\pos"));
        }
        let placed = ["clip(", "iclip(", "org(", "move("];
        if text::tags(&payload[at..], track.kind)
            .iter()
            .any(|t| placed.iter().any(|p| t.starts_with(p)))
        {
            return Err(hand("karaoke letters carry \\clip, \\org or \\move"));
        }
        letters.push(Read {
            block,
            payload,
            at,
            x_at,
            x,
            c,
        });
    }
    letters.sort_by(|a, b| a.x.total_cmp(&b.x));
    // Blank letters at an end, or two in a row, are not in the line: its letters would not line up.
    let joined: String = letters.iter().map(|l| l.c).collect();
    if joined != text::collapse(&joined) {
        return Err(hand("karaoke not one letter per event"));
    }
    let drawn: Vec<&Read> = letters.iter().filter(|l| l.c != ' ').collect();
    let first = drawn[0];
    let size = widening(first.raw(), track.kind);
    if drawn.iter().any(|l| widening(l.raw(), track.kind) != size) {
        return Err(hand("karaoke letters drawn at different sizes"));
    }
    let timing = text::timing(first.raw(), track.kind);
    if drawn
        .iter()
        .any(|l| text::timing(l.raw(), track.kind) != timing)
    {
        return Err(hand("per-letter timing"));
    }
    let size = size.into_iter().map(str::to_string).collect();
    Ok((letters, size))
}

/// How a karaoke row writes its positions: with as many decimals as its most precise x.
struct Precision {
    decimals: usize,
    scale: f64,
}

impl Precision {
    fn of(letters: &[Read]) -> Precision {
        let decimals = letters
            .iter()
            .map(|l| {
                l.x_text()
                    .trim()
                    .split_once('.')
                    .map_or(0, |(_, d)| d.len())
            })
            .max()
            .unwrap_or(0);
        Precision {
            decimals,
            scale: (0..decimals).fold(1.0, |s, _| s * 10.0),
        }
    }

    /// `v` rounded to the row's precision, halves away from zero.
    fn round(&self, v: f64) -> f64 {
        (v * self.scale).round() / self.scale
    }

    fn write(&self, x: f64) -> String {
        format!("{:.*}", self.decimals, self.round(x))
    }
}

/// The edits that change one karaoke row to `fixed`, re-spaced. `row` is its letters as
/// [`read_row`] reads them, and the line they were found reading; `start_ms` is the line's start
/// as the scan found it.
fn respace_row(
    track: &Track,
    (letters, original): (&[Read], &str),
    start_ms: i64,
    fixed: &str,
    widths: &Widths,
    align: Align,
    change: &mut Change,
) -> Result<(), Outcome> {
    let row: karaoke::Row = letters.iter().map(|l| (l.x, l.c)).collect();
    let old: Vec<char> = row.iter().map(|l| l.1).collect();
    // The line was read in whole-pixel order: two letters on one pixel may read otherwise here.
    if old.iter().collect::<String>() != original {
        return Err(Outcome::ByHand("karaoke letters overlap".into()));
    }
    if !widths.fits(&row) {
        return Err(Outcome::ByHand("karaoke letter widths do not fit".into()));
    }
    let new: Vec<char> = fixed.chars().collect();
    let (from, to, new_to) = differ(&old, &new);
    let precision = Precision::of(letters);
    let span = &new[from..new_to];
    let respaced = karaoke::respace(&row, from, to, span, widths, align, |v| precision.round(v))
        .ok_or_else(|| Outcome::ByHand("the change covers the whole line".into()))?;
    // A letter drawn like the row's: the nearest one that is not a blank, before `k` if any.
    let drawn_near = |k: usize| {
        (0..=k)
            .rev()
            .chain(k + 1..letters.len())
            .find(|&i| letters[i].c != ' ')
            .expect("a row has a letter that is not a blank")
    };
    let edits = change.edits.entry(track.id).or_default();
    let (mut changed, mut added, mut moved) = (0, 0, 0);
    let mut kept = BTreeSet::new();
    for &(letter, x, c) in &respaced.letters {
        match letter {
            Letter::Old(k) => {
                let l = &letters[k];
                // Each letter moves by its shift rounded to the row's precision: the same on both
                // sides of the change, so a centred row stays centred. One that stays put keeps its
                // x as it is written (" 315").
                let shift = precision.round(x - l.x);
                let x = if shift == 0.0 {
                    l.x_text().to_string()
                } else {
                    moved += 1;
                    precision.write(l.x + shift)
                };
                if c != l.c {
                    changed += 1;
                }
                let from = if c == ' ' || l.c != ' ' {
                    l
                } else {
                    &letters[drawn_near(k)]
                };
                let new = l.with(from, &x, c, track.kind);
                if new != l.payload {
                    edits.changed.insert(l.block, new.into_bytes());
                }
                kept.insert(k);
            }
            Letter::New { from, after } => {
                // Beside the letter it was placed by (and with its ReadOrder), drawn like a letter.
                let l = &letters[from];
                let like = if c == ' ' {
                    l
                } else {
                    &letters[drawn_near(from)]
                };
                let new = l
                    .with(like, &precision.write(x), c, track.kind)
                    .into_bytes();
                let beside = edits.added.entry(l.block).or_default();
                if after {
                    beside.after.push(new);
                } else {
                    beside.before.push(new);
                }
                added += 1;
            }
        }
    }
    let removed: Vec<usize> = (0..letters.len())
        .filter(|k| !kept.contains(k))
        .map(|k| letters[k].block)
        .collect();
    edits.removed.extend(&removed);
    change
        .owned
        .extend(letters.iter().map(|l| (track.id, l.block)));
    change.rows.push(KaraokeRow {
        track: track.id,
        blocks: letters.iter().map(|l| l.block).collect(),
        was: old.iter().collect(),
        now: fixed.to_string(),
        changed,
        added,
        removed: removed.len(),
        moved,
    });
    #[allow(clippy::cast_possible_truncation)] // a row's growth in pixels
    let px = respaced.growth.round() as i64;
    change.karaoke.push(RespacedRow {
        track: track.id,
        start_ms,
        px,
        guessed: respaced.guessed.iter().collect(),
    });
    Ok(())
}

/// Whether an event has three letters or more and half or more of them have override tags of their
/// own: a sign set along a curve, each letter rotated and spaced for where it sits. A letter added
/// or removed would move the ones after it out of their places.
pub(super) fn per_letter(raw: &str, kind: Kind) -> bool {
    if kind == Kind::Srt {
        return false;
    }
    let m = text::cleaned(raw, kind);
    let letters: Vec<usize> = m
        .text
        .chars()
        .enumerate()
        .filter(|(_, c)| !c.is_whitespace())
        .map(|(k, _)| m.spans[k].start)
        .collect();
    let tagged = letters
        .iter()
        .filter(|&&at| raw[..at].ends_with('}'))
        .count();
    letters.len() >= 3 && tagged * 2 >= letters.len()
}

/// Insert a uniquely placed letter with a shear between its two neighbours' static shears.
fn patch_sheared_letter(raw: &str, original: &str, fixed: &str) -> Option<String> {
    let old: Vec<char> = original.chars().collect();
    let new: Vec<char> = fixed.chars().collect();
    if new.len() != old.len() + 1 {
        return None;
    }
    let prefix = old.iter().zip(&new).take_while(|(a, b)| a == b).count();
    // The prefix and suffix can overlap: a repeated letter can fit in more than one place.
    let suffix = old
        .iter()
        .rev()
        .zip(new.iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    if old.len() - suffix != prefix || prefix == 0 || prefix == old.len() {
        return None;
    }
    let (left, inserted, right) = (old[prefix - 1], new[prefix], old[prefix]);
    if ![left, inserted, right]
        .iter()
        .all(char::is_ascii_alphabetic)
    {
        return None;
    }

    // The text mapper tolerates malformed braces, which can hide overrides from this check.
    let mut open = false;
    for brace in raw.bytes().filter(|b| matches!(b, b'{' | b'}')) {
        let opening = brace == b'{';
        if opening == open {
            return None;
        }
        open = opening;
    }
    if open
        || text::tags(raw, Kind::Ass).into_iter().any(|tag| {
            let tag = tag.trim_start();
            // Cleaned byte spans can still point to drawing commands rather than glyphs.
            let drawing =
                tag.starts_with('p') && !tag.starts_with("pos") && !tag.starts_with("pbo");
            drawing
                || tag.starts_with(['t', 'k', 'K'])
                || tag.starts_with("move")
                || tag.starts_with("fad")
        })
    {
        return None;
    }

    let m = text::cleaned(raw, Kind::Ass);
    debug_assert_eq!(m.text, original);
    let (left_span, right_span) = (&m.spans[prefix - 1], &m.spans[prefix]);
    if !raw[left_span.clone()].chars().eq([left]) || !raw[right_span.clone()].chars().eq([right]) {
        return None;
    }
    let before_left = if prefix == 1 {
        0
    } else {
        m.spans[prefix - 2].end
    };
    let (marker, left_shear) = shear_block(&raw[before_left..left_span.start])?;
    let (right_marker, right_shear) = shear_block(&raw[left_span.end..right_span.start])?;
    if marker != right_marker {
        return None;
    }

    let sum = i128::from(left_shear) + i128::from(right_shear);
    // Division truncates; the signed remainder rounds a half-thousandth away from zero.
    let midpoint = sum / 2 + sum % 2;
    let sign = if midpoint < 0 { "-" } else { "" };
    let magnitude = midpoint.unsigned_abs();
    let at = left_span.end;
    Some(format!(
        r"{}{{{marker}\fax{sign}{}.{:03}}}{inserted}{}",
        &raw[..at],
        magnitude / 1000,
        magnitude % 1000,
        &raw[at..]
    ))
}

/// One entire `\fax` block, with its marker and shear in integer thousandths.
fn shear_block(gap: &str) -> Option<(&str, i64)> {
    let body = gap.strip_prefix('{')?.strip_suffix('}')?;
    let (marker, tag) = body.strip_prefix('*').map_or(("", body), |tag| ("*", tag));
    let value = tag.strip_prefix(r"\fax")?;
    let (whole, fraction) = match value.split_once('.') {
        Some((whole, digits)) if digits.len() <= 3 && text::is_number(digits) => {
            let scale = [100, 10, 1][digits.len() - 1];
            (whole, digits.parse::<i64>().ok()? * scale)
        }
        Some(_) => return None,
        None => (value, 0),
    };
    if !text::is_number(whole.strip_prefix(['+', '-']).unwrap_or(whole)) {
        return None;
    }
    let whole = whole.parse::<i64>().ok()?.checked_mul(1000)?;
    let fraction = if value.starts_with('-') {
        -fraction
    } else {
        fraction
    };
    Some((marker, whole.checked_add(fraction)?))
}

/// Where `old` and `new` differ: the end of their common start, and where their common end begins
/// in `old` and in `new`. The two never overlap.
fn differ(old: &[char], new: &[char]) -> (usize, usize, usize) {
    let prefix = old.iter().zip(new).take_while(|(a, b)| a == b).count();
    let room = old.len().min(new.len()) - prefix;
    let suffix = old
        .iter()
        .rev()
        .zip(new.iter().rev())
        .take(room)
        .take_while(|(a, b)| a == b)
        .count();
    (prefix, old.len() - suffix, new.len() - suffix)
}

/// `raw` (an event's text, markup and all) with the change from `original` (its cleaned text) to
/// `fixed` made in it: the characters between their common start and common end are replaced, and
/// the markup around them is kept. An error, the reason to leave it for a hand fix, when the change
/// covers markup or a line break.
pub fn patch_text(raw: &str, kind: Kind, original: &str, fixed: &str) -> Result<String, String> {
    let m = text::cleaned(raw, kind);
    debug_assert_eq!(m.text, original);
    let old: Vec<char> = original.chars().collect();
    let new: Vec<char> = fixed.chars().collect();
    let (from, to, new_to) = differ(&old, &new);
    let insert: String = new[from..new_to].iter().collect();
    let (start, end) = if from == to {
        // An insertion goes right after the character before it, ahead of any markup that follows.
        let at = match from {
            0 => m.spans.first().map_or(0, |s| s.start),
            n => m.spans[n - 1].end,
        };
        (at, at)
    } else {
        for k in from..to {
            let source = &raw[m.spans[k].clone()];
            let plain = source == old[k].to_string()
                || (old[k] == ' ' && source.bytes().all(|b| b == b' ' || b == b'\t'));
            let joined = k + 1 == to || m.spans[k].end == m.spans[k + 1].start;
            if !plain || !joined {
                return Err("the change crosses formatting".into());
            }
        }
        (m.spans[from].start, m.spans[to - 1].end)
    };
    Ok(format!("{}{insert}{}", &raw[..start], &raw[end..]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::text::Occurrence;

    #[test]
    fn a_word_inside_markup_is_fixed_and_the_markup_kept() {
        let raw = r"{\i1}Ihave{\i0} to go.";
        assert_eq!(
            patch_text(raw, Kind::Ass, "Ihave to go.", "I have to go."),
            Ok(r"{\i1}I have{\i0} to go.".into())
        );
    }

    #[test]
    fn a_fix_after_a_line_break_keeps_the_break() {
        let raw = r"Two rows here\Nand teh second.";
        assert_eq!(
            patch_text(
                raw,
                Kind::Ass,
                "Two rows here and teh second.",
                "Two rows here and the second."
            ),
            Ok(r"Two rows here\Nand the second.".into())
        );
        let srt = "A line split\r\nacros two rows";
        assert_eq!(
            patch_text(
                srt,
                Kind::Srt,
                "A line split acros two rows",
                "A line split across two rows"
            ),
            Ok("A line split\r\nacross two rows".into())
        );
    }

    #[test]
    fn an_insertion_lands_before_the_markup_that_follows() {
        // "Every" then a tag: the space goes after the y, outside the bold.
        let raw = r"Every{\b1}day{\b0} again.";
        assert_eq!(
            patch_text(raw, Kind::Ass, "Everyday again.", "Every day again."),
            Ok(r"Every {\b1}day{\b0} again.".into())
        );
        // At the very start: inside the leading markup, where the first letter was.
        assert_eq!(
            patch_text(r"{\i1}ave{\i0}", Kind::Ass, "ave", "Have"),
            Ok(r"{\i1}Have{\i0}".into())
        );
    }

    #[test]
    fn a_change_across_markup_or_a_line_break_is_left_for_a_hand_fix() {
        let err = Err("the change crosses formatting".to_string());
        assert_eq!(patch_text(r"ab{\i1}cd", Kind::Ass, "abcd", "aXYd"), err);
        assert_eq!(
            patch_text(r"one\Ntwo", Kind::Ass, "one two", "one-two"),
            err
        );
        assert_eq!(
            patch_text("one\r\ntwo", Kind::Srt, "one two", "one-two"),
            err
        );
        // A run of plain spaces is text, and changes like it.
        assert_eq!(
            patch_text("one  two", Kind::Ass, "one two", "one-two"),
            Ok("one-two".into())
        );
    }

    #[test]
    fn a_repeated_letter_is_matched_from_both_ends() {
        // "than than" -> "than": the prefix and suffix must not overlap.
        assert_eq!(
            patch_text(
                "more than than ours",
                Kind::Ass,
                "more than than ours",
                "more than ours"
            ),
            Ok("more than ours".into())
        );
    }

    fn block(ms: i64, layer: u32, style: &str, text: &str) -> Block {
        Block {
            track: 1,
            position: 0,
            timestamp: ms,
            duration: Some(1000),
            payload: format!("0,{layer},{style},,0,0,0,,{text}").into_bytes(),
        }
    }

    fn finding(id: u64, style: &str, original: &str, at: &[(usize, i64)]) -> Finding {
        Finding {
            id,
            file: "a.mkv".into(),
            style: style.into(),
            original: original.into(),
            suggestion: String::new(),
            reason: String::new(),
            source: "llm".into(),
            occurrences: at
                .iter()
                .map(|&(track, start_ms)| Occurrence {
                    track,
                    start_ms,
                    end_ms: start_ms + 1000,
                })
                .collect(),
            before: vec![],
            after: vec![],
            timing: None,
            retime: None,
        }
    }

    /// OP is centred (8, at the top), Left left-aligned (7).
    const HEADER: &[u8] =
        b"[Script Info]\n\n[V4+ Styles]\nFormat: Name, Alignment\nStyle: OP,8\nStyle: Left,7\n";

    fn track(id: usize, blocks: &[Block]) -> Track<'_> {
        Track {
            id,
            kind: Kind::Ass,
            blocks,
            header: HEADER,
            scale: 1_000_000,
            default_duration: None,
            timing: Timing::AsScanned,
            encodings: &[],
            exact_source: None,
            writable: Ok(Output::Text(exact::Early::NONE)),
        }
    }

    fn payload(p: &Plan, track: usize, block: usize) -> String {
        String::from_utf8(p.edits[&track].changed[&block].clone()).unwrap()
    }

    const LAYOUT_SOURCE: &str = r"{\be2}Grape\Nfruit\Nwater";
    const LAYOUT_RESULT: &str = r"{\be2}Grape-\Nfruit";
    const LAYOUT_WORDING: &str = "Grapefruit";

    fn layout_fix<'a>(finding: &'a Finding, approved: &'a AssLayout) -> Fix<'a> {
        Fix {
            finding,
            text: LAYOUT_WORDING.into(),
            layout: Some(approved),
        }
    }

    fn needs_layout_preview(p: &Plan) {
        assert!(
            matches!(&p.outcomes[..], [(1, Outcome::ByHand(why))]
            if why.contains("fresh line-break preview")),
            "{:?}",
            p.outcomes
        );
        assert!(p.edits.is_empty());
    }

    #[test]
    fn ass_line_break_checks_every_occurrence() {
        let mut first = [block(1000, 0, "D", LAYOUT_SOURCE)];
        first[0].payload[0] = b'8';
        first[0].payload.extend_from_slice(b"\0pad");
        let second = [
            block(1000, 0, "D", r"{\bord3}Grape\Nfruit\Nwater"),
            block(1000, 1, "D", r"{\bord0}Grape\Nfruit\Nwater"),
            block(1000, 1, "D", "unrelated sibling"),
        ];
        let f = finding(
            1,
            "D",
            "Grape fruit water",
            &[(0, 1000), (1, 1000), (1, 1000)],
        );
        let tracks = [track(0, &first), track(1, &second)];
        let approved = offer_layout(&tracks, &f, LAYOUT_WORDING).unwrap();
        assert_eq!(approved.source_rows, ["Grape", "fruit", "water"]);
        assert_eq!(approved.result_rows, ["Grape-", "fruit"]);
        assert_eq!(approved.events.len(), 3);
        let fix = layout_fix(&f, &approved);
        let p = plan(&tracks, std::slice::from_ref(&fix), false);
        assert_eq!(p.outcomes, [(1, Outcome::Patched)]);
        assert_eq!(payload(&p, 0, 0), format!("8,0,D,,0,0,0,,{LAYOUT_RESULT}"));
        assert_eq!(payload(&p, 1, 0), r"0,0,D,,0,0,0,,{\bord3}Grape-\Nfruit");
        assert_eq!(payload(&p, 1, 1), r"0,1,D,,0,0,0,,{\bord0}Grape-\Nfruit");
        assert_eq!(p.edits[&1].changed.len(), 2);

        for changed in [
            vec![block(1000, 0, "D", r"{\be1}Grape\Nfruit\Nwater")],
            vec![],
            vec![first[0].clone(), block(1000, 2, "D", LAYOUT_SOURCE)],
            vec![block(1000, 0, "D", LAYOUT_RESULT)],
            vec![first[0].clone(), block(1000, 2, "D", r"Grape-\N\Nfruit")],
        ] {
            needs_layout_preview(&plan(
                &[track(0, &changed), track(1, &second)],
                std::slice::from_ref(&fix),
                false,
            ));
        }
        let mut lossy = block(1000, 0, "D", LAYOUT_SOURCE);
        let override_start = lossy.payload.iter().position(|&b| b == b'{').unwrap();
        lossy.payload.insert(override_start + 1, 0xff);
        for unsupported in [
            vec![block(1000, 0, "D", r"Grape\nfruit\Nwater")],
            vec![first[0].clone(), first[0].clone()],
            vec![block(1000, 0, "D", r"Grape\Nfruit\N\Nwater")],
            vec![first[0].clone(), block(1000, 1, "D", LAYOUT_RESULT)],
            vec![lossy],
        ] {
            assert!(
                offer_layout(&[track(0, &unsupported), tracks[1]], &f, LAYOUT_WORDING).is_err()
            );
        }
    }

    #[test]
    fn ass_line_break_retry_requires_exact_payloads() {
        let f = finding(1, "D", "Grape fruit water", &[(0, 1000)]);
        let source = [block(1000, 0, "D", LAYOUT_SOURCE)];
        let approved = offer_layout(&[track(0, &source)], &f, LAYOUT_WORDING).unwrap();
        let run = Run {
            findings: vec![f],
            decisions: [(
                1,
                Decision {
                    finding: 1,
                    state: State::Accepted,
                    edited: Some("  Grapefruit ".into()),
                    layout: Some(approved),
                    at: jiff::Timestamp::UNIX_EPOCH,
                    retime_skipped: Vec::new(),
                },
            )]
            .into(),
            ..Run::default()
        };
        let fixes = fixes(&run);
        assert_eq!(fixes[0].text, LAYOUT_WORDING);
        let mut result = block(1000, 0, "D", LAYOUT_RESULT);
        result.payload[0] = b'7';
        let p = plan(&[track(0, &[result.clone()])], &fixes, false);
        assert_eq!(p.outcomes, [(1, Outcome::AlreadyApplied)]);
        assert!(p.edits.is_empty());
        needs_layout_preview(&plan(
            &[track(0, &[block(1000, 0, "D", r"{\be2}Grape-\N\Nfruit")])],
            &fixes,
            false,
        ));
        needs_layout_preview(&plan(
            &[track(0, &[result, source[0].clone()])],
            &fixes,
            false,
        ));
    }

    #[test]
    fn ass_line_break_matches_shifted_time() {
        use crate::store::{Basis, FixStretch};
        use crate::timing::Video;
        let video = Video::unjudged(40_000_000, (0..=10).map(|i| i * 2_000_000_000).collect());
        let grid = super::super::shift::Grid::fit(&video, 1_000_000).unwrap();
        let shift = TimingFix {
            track: 0,
            frame_ns: 40_000_000,
            stretches: vec![FixStretch {
                from_ms: None,
                to_ms: None,
                frames: 1,
                first: None,
                last: None,
                frame_ms: None,
            }],
            unshifted: vec![],
            scope: None,
            basis: Basis::Cuts {
                times: 2,
                agreeing: 0,
                windows: 0,
            },
        };
        let f = finding(1, "D", "Grape fruit water", &[(0, 2040)]);
        let source = [block(2040, 0, "D", LAYOUT_SOURCE)];
        let approved = offer_layout(&[track(0, &source)], &f, LAYOUT_WORDING).unwrap();
        let fix = layout_fix(&f, &approved);
        let plan_on = |raw| {
            let blocks = [block(2040, 0, "D", LAYOUT_SOURCE), block(2000, 0, "D", raw)];
            let t = Track {
                timing: Timing::Moved(Shifts::new(&shift, grid, Kind::Ass)),
                ..track(0, &blocks)
            };
            plan(&[t], std::slice::from_ref(&fix), false)
        };
        let p = plan_on(LAYOUT_SOURCE);
        assert_eq!(p.outcomes, [(1, Outcome::Patched)]);
        assert_eq!(p.edits[&0].changed.keys().collect::<Vec<_>>(), [&1]);
        assert_eq!(payload(&p, 0, 1), format!("0,0,D,,0,0,0,,{LAYOUT_RESULT}"));
        let p = plan_on(LAYOUT_RESULT);
        assert_eq!(p.outcomes, [(1, Outcome::AlreadyApplied)]);
        assert!(p.edits.is_empty());
    }

    #[test]
    fn every_event_of_every_occurrence_is_patched() {
        // A sign on two layers in track 3, and a song line in tracks 2 and 3.
        let full = [block(9000, 0, "Song", r"{\be2}We happen share")];
        let signs = [
            block(2000, 0, "Sign", r"{\bord3}Libary"),
            block(2000, 1, "Sign", r"{\bord0}Libary"),
            block(9000, 0, "Song", r"{\be2}We happen share"),
        ];
        let sign = finding(1, "Sign", "Libary", &[(3, 2000)]);
        let song = finding(2, "Song", "We happen share", &[(2, 9000), (3, 9000)]);
        let fixes = [
            Fix {
                finding: &sign,
                text: "Library".into(),
                layout: None,
            },
            Fix {
                finding: &song,
                text: "We happen to share".into(),
                layout: None,
            },
        ];
        let p = plan(&[track(2, &full), track(3, &signs)], &fixes, false);
        assert_eq!(p.outcomes, [(1, Outcome::Patched), (2, Outcome::Patched)]);
        assert_eq!(payload(&p, 3, 0), r"0,0,Sign,,0,0,0,,{\bord3}Library");
        assert_eq!(payload(&p, 3, 1), r"0,1,Sign,,0,0,0,,{\bord0}Library");
        assert_eq!(
            payload(&p, 2, 0),
            r"0,0,Song,,0,0,0,,{\be2}We happen to share"
        );
        assert_eq!(
            payload(&p, 3, 2),
            r"0,0,Song,,0,0,0,,{\be2}We happen to share"
        );
    }

    #[test]
    fn a_fix_already_in_the_file_is_not_made_again() {
        let blocks = [block(1000, 0, "D", "We leave before it rains.")];
        let f = finding(1, "D", "We leave befor it rains.", &[(0, 1000)]);
        let fix = Fix {
            finding: &f,
            text: "We leave before it rains.".into(),
            layout: None,
        };
        let p = plan(&[track(0, &blocks)], &[fix], false);
        assert_eq!(p.outcomes, [(1, Outcome::AlreadyApplied)]);
        assert!(p.edits.is_empty());
    }

    #[test]
    fn a_typo_on_a_shifted_track_is_found_at_its_times_shifted_too() {
        use crate::store::{Basis, FixStretch, TimingFix};
        use crate::timing::Video;
        // 25 fps, a cut every 2 s; the line was found a frame after the cut at 2 s.
        let video = Video::unjudged(40_000_000, (0..=10).map(|i| i * 2_000_000_000).collect());
        let grid = super::super::shift::Grid::fit(&video, 1_000_000).unwrap();
        let shift = TimingFix {
            track: 0,
            frame_ns: 40_000_000,
            stretches: vec![FixStretch {
                from_ms: None,
                to_ms: None,
                frames: 1,
                first: None,
                last: None,
                frame_ms: None,
            }],
            unshifted: vec![],
            scope: None,
            basis: Basis::Cuts {
                times: 2,
                agreeing: 0,
                windows: 0,
            },
        };
        let f = finding(1, "D", "teh end", &[(0, 2040)]);
        let fix = Fix {
            finding: &f,
            text: "the end".into(),
            layout: None,
        };
        let plan_on = |blocks: &[Block]| {
            let t = Track {
                timing: Timing::Moved(Shifts::new(&shift, grid, Kind::Ass)),
                ..track(0, blocks)
            };
            plan(&[t], std::slice::from_ref(&fix), false)
        };
        // Remuxed with the shift: the typo is a frame earlier, and patched there.
        let p = plan_on(&[block(2000, 0, "D", "teh end")]);
        assert_eq!(p.outcomes, [(1, Outcome::Patched)]);
        assert_eq!(payload(&p, 0, 0), "0,0,D,,0,0,0,,the end");
        // Or in already.
        let p = plan_on(&[block(2000, 0, "D", "the end")]);
        assert_eq!(p.outcomes, [(1, Outcome::AlreadyApplied)]);
        // A sign set frame by frame has a copy where the scan found it, come from a frame later:
        // the one patched is the one at the time shifted.
        let p = plan_on(&[
            block(2040, 0, "D", "teh end"),
            block(2000, 0, "D", "teh end"),
        ]);
        assert_eq!(p.edits[&0].changed.keys().collect::<Vec<_>>(), [&1]);
        // A karaoke row found there is told at the scan's time, as the fix's own line is.
        let song = finding(2, "OP", "go trough", &[(0, 2040)]);
        let letters = row(2000, 0, "OP", "", "go trough");
        let t = Track {
            timing: Timing::Moved(Shifts::new(&shift, grid, Kind::Ass)),
            ..track(0, &letters)
        };
        let karaoke_fix = Fix {
            finding: &song,
            text: "go through".into(),
            layout: None,
        };
        let p = plan(&[t], &[karaoke_fix], true);
        let told = RespacedRow {
            start_ms: 2040,
            ..grown(0, 20, "")
        };
        assert_eq!(p.outcomes, [(2, Outcome::Respaced { rows: vec![told] })]);
        // A track whose timing fix reads as neither in nor to do: a line it moves could be at
        // either time, and is left for a hand fix.
        let blocks = [block(2040, 0, "D", "teh end")];
        let unsure = |fix_of_track| Track {
            timing: Timing::Unsure(fix_of_track),
            ..track(0, &blocks)
        };
        let p = plan(&[unsure(&shift)], std::slice::from_ref(&fix), false);
        let why = "its track's timing fix leaves its time unknown";
        assert_eq!(p.outcomes, [(1, Outcome::ByHand(why.into()))]);
        // A line it does not move (in a stretch in sync) is where the scan found it.
        let in_sync = TimingFix {
            stretches: vec![FixStretch {
                frames: 0,
                ..shift.stretches[0].clone()
            }],
            ..shift.clone()
        };
        let p = plan(&[unsure(&in_sync)], std::slice::from_ref(&fix), false);
        assert_eq!(p.outcomes, [(1, Outcome::Patched)]);
    }

    #[test]
    fn a_typo_on_a_line_moved_by_a_frame_stored_at_either_time_is_looked_for_once_it_is_read() {
        use crate::store::{Basis, FixStretch, TimingFix};
        use crate::timing::Video;
        // 23.976 fps less 1/24 ms, keyframes half a millisecond past a frame stored both ways:
        // frames 29 and 53 are at 1209.5 and 2210.5 ms, so a line at 1.21 to 2.21 s moves to
        // where the file has them.
        let video = Video::unjudged(41_708_333, vec![0, 7_216_000_000, 1_373_580_000_000]);
        let grid = super::super::shift::Grid::fit(&video, 1_000_000).unwrap();
        let shift = TimingFix {
            track: 0,
            frame_ns: 41_708_333,
            stretches: vec![FixStretch {
                from_ms: None,
                to_ms: None,
                frames: 1,
                first: None,
                last: None,
                frame_ms: None,
            }],
            unshifted: vec![],
            scope: None,
            basis: Basis::Cuts {
                times: 2,
                agreeing: 0,
                windows: 0,
            },
        };
        let f = finding(1, "D", "teh end", &[(0, 1210)]);
        let fix = Fix {
            finding: &f,
            text: "the end".into(),
            layout: None,
        };
        let blocks = [block(1160, 0, "D", "teh end")];
        let plan_on = |grid| {
            let t = Track {
                timing: Timing::Moved(Shifts::new(&shift, grid, Kind::Ass)),
                ..track(0, &blocks)
            };
            plan(&[t], std::slice::from_ref(&fix), false)
        };
        let why = "its track's timing fix leaves its time unknown";
        assert_eq!(plan_on(grid).outcomes, [(1, Outcome::ByHand(why.into()))]);
        // Both at the later: the line is at 1.16 to 2.16 s.
        let later = [(29, 1_210_000_000), (53, 2_211_000_000)];
        assert_eq!(
            plan_on(grid.knowing(&later)).outcomes,
            [(1, Outcome::Patched)]
        );
    }

    #[test]
    fn a_line_that_is_not_there_is_not_found_and_nothing_is_patched() {
        // Found in track 0 but gone from track 1: none of it is made.
        let a = [block(1000, 0, "D", "teh end")];
        let b = [block(1000, 0, "D", "something else")];
        let f = finding(1, "D", "teh end", &[(0, 1000), (1, 1000)]);
        let fix = Fix {
            finding: &f,
            text: "the end".into(),
            layout: None,
        };
        let p = plan(
            &[track(0, &a), track(1, &b)],
            std::slice::from_ref(&fix),
            false,
        );
        assert_eq!(p.outcomes, [(1, Outcome::NotFound)]);
        assert!(p.edits.is_empty());
        // A different time or style is a different line.
        let f = finding(1, "Other", "teh end", &[(0, 1000)]);
        let fix = Fix {
            finding: &f,
            text: "the end".into(),
            layout: None,
        };
        assert_eq!(
            plan(&[track(0, &a)], &[fix], false).outcomes,
            [(1, Outcome::NotFound)]
        );
    }

    /// A per-letter row of `text` at `ms` on `layer`: letters 20 px apart from x 200, each
    /// `{\an5<tags>\pos(x,40)}c`, a space an empty event.
    fn row(ms: i64, layer: u32, style: &str, tags: &str, text: &str) -> Vec<Block> {
        text.chars()
            .enumerate()
            .map(|(i, c)| {
                let c = if c == ' ' {
                    String::new()
                } else {
                    c.to_string()
                };
                let x = 200 + 20 * i;
                block(ms, layer, style, &format!(r"{{\an5{tags}\pos({x},40)}}{c}"))
            })
            .collect()
    }

    /// Plan one fix of `original` to `fixed` in `style` at 5 s, on the given tracks.
    fn plan_one(tracks: &[Track], style: &str, original: &str, fixed: &str, karaoke: bool) -> Plan {
        let at: Vec<(usize, i64)> = tracks.iter().map(|t| (t.id, 5000)).collect();
        let f = finding(1, style, original, &at);
        let fix = Fix {
            finding: &f,
            text: fixed.into(),
            layout: None,
        };
        plan(tracks, &[fix], karaoke)
    }

    fn hand(why: &str) -> Vec<(u64, Outcome)> {
        vec![(1, Outcome::ByHand(why.into()))]
    }

    /// A row of [`plan_one`]'s fix in `track`, `px` wider, the widths of `guessed` guessed.
    fn grown(track: usize, px: i64, guessed: &str) -> RespacedRow {
        RespacedRow {
            track,
            start_ms: 5000,
            px,
            guessed: guessed.into(),
        }
    }

    #[test]
    fn per_letter_karaoke_is_left_for_a_hand_fix_without_the_flag() {
        let letters = row(5000, 0, "OP", "", "go trough");
        let p = plan_one(
            &[track(0, &letters)],
            "OP",
            "go trough",
            "go through",
            false,
        );
        assert_eq!(p.outcomes, hand("per-letter karaoke (try --karaoke)"));
        assert!(p.edits.is_empty());
    }

    #[test]
    fn exact_wording_reuses_the_timing_baseline_and_checks_cumulative_growth() {
        let mut blocks = [
            block(252, 0, "OP", "Marker."),
            block(1000, 0, "OP", "abc"),
            block(2000, 0, "OP", "def"),
            block(3000, 0, "OP", "ghi"),
        ];
        for (i, block) in blocks.iter_mut().enumerate() {
            block.payload[0] += u8::try_from(i).unwrap();
        }
        let bytes: usize = blocks.iter().map(|b| b.payload.len()).sum();
        let limit = crate::blocks::COMPLETE_SUBTITLE_BYTES;
        // Pad the marker's Effect field, leaving six bytes for wording growth.
        let effect = blocks[0].payload.len() - b",Marker.".len();
        blocks[0]
            .payload
            .splice(effect..effect, std::iter::repeat_n(b'x', limit - bytes - 6));
        let header = [HEADER, b"[Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\n"].concat();
        let mut exact = Track {
            header: &header,
            ..track(3, &blocks)
        };
        let times = BTreeMap::from([(3, (460, Some(1000)))]);
        exact.writable = exact::writable(&exact, &times, Ok(()));
        assert_eq!(exact.writable, Ok(Output::Mks));
        let timing = BTreeMap::from([(
            3,
            Edits {
                times,
                ..Edits::default()
            },
        )]);
        let findings = [
            finding(1, "OP", "abc", &[(3, 1000)]),
            finding(2, "OP", "def", &[(2, 2000), (3, 2000)]),
            finding(3, "OP", "ghi", &[(3, 3000)]),
        ];
        let fixes: Vec<_> = findings
            .iter()
            .zip(["abc12345", "def12345", "ghi1"])
            .map(|(finding, text)| Fix {
                finding,
                text: text.into(),
                layout: None,
            })
            .collect();
        let peer = [block(2000, 0, "OP", "def")];
        let validations = super::super::mks::FULL_VALIDATIONS.get();
        let p = plan_with_timing(&[track(2, &peer), exact], &fixes, false, timing);
        assert!(
            matches!(&p.outcomes[..], [
                (1, Outcome::Patched), (2, Outcome::ByHand(why)), (3, Outcome::Patched)
            ] if why.contains("verification payload limit")),
            "{:?}",
            p.outcomes
        );
        assert!(!p.edits.contains_key(&2));
        let output = edited(Kind::Ass, &blocks, &p.edits[&3]);
        assert_eq!(
            output.iter().map(|b| b.timestamp).collect::<Vec<_>>(),
            [252, 460, 1000, 2000]
        );
        assert_eq!(output[1].payload, b"3,0,OP,,0,0,0,,ghi1");
        assert_eq!(output[2].payload, b"1,0,OP,,0,0,0,,abc12345");
        assert_eq!(output[3].payload, blocks[2].payload);
        assert_eq!(super::super::mks::FULL_VALIDATIONS.get(), validations);
        super::super::mks::validate(&header, &output, 1_000_000, None).unwrap();
    }

    #[test]
    fn exact_karaoke_additions_are_refused_on_both_tracks() {
        let mut letters = vec![block(252, 0, "OP", "Marker")];
        letters.extend(
            row(5000, 0, "OP", "", "go trough")
                .into_iter()
                .enumerate()
                .map(|(i, mut b)| {
                    b.payload.splice(..1, (i + 1).to_string().bytes());
                    b
                }),
        );
        let header = [HEADER, b"[Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\n"].concat();
        let mut exact = Track {
            header: &header,
            ..track(3, &letters)
        };
        let times = BTreeMap::from([(1, (4960, Some(1000)))]);
        exact.writable = super::super::exact::writable(&exact, &times, Ok(()));
        let peer = [block(5000, 0, "OP", "go trough")];
        assert_eq!(exact.writable, Ok(Output::Mks));
        let f = finding(1, "OP", "go trough", &[(2, 5000), (3, 5000)]);
        let fix = Fix {
            finding: &f,
            text: "go through".into(),
            layout: None,
        };
        let timing = BTreeMap::from([(
            3,
            Edits {
                times,
                ..Edits::default()
            },
        )]);
        let p = plan_with_timing(&[track(2, &peer), exact], &[fix], true, timing.clone());
        assert!(
            matches!(&p.outcomes[..], [(_, Outcome::ByHand(why))] if why.contains("duplicate ReadOrder")),
            "{:?}",
            p.outcomes
        );
        assert_eq!(p.edits, timing);
        assert_eq!(p.rows, []);
    }

    #[test]
    fn karaoke_is_re_spaced_in_every_row_of_the_line() {
        // One row in track 2; two layers of it in track 3, each with tags of its own.
        let full = row(5000, 0, "OP", "", "go trough");
        let mut signs = row(5000, 0, "OP", r"\bord3", "go trough");
        signs.extend(row(5000, 1, "OP", r"\bord0", "go trough"));
        let p = plan_one(
            &[track(2, &full), track(3, &signs)],
            "OP",
            "go trough",
            "go through",
            true,
        );
        assert_eq!(
            p.outcomes,
            [(
                1,
                Outcome::Respaced {
                    rows: vec![grown(2, 20, ""), grown(3, 20, ""), grown(3, 20, "")]
                }
            )]
        );
        // OP is centred: the letters before the h move 10 px left, those after it 10 px right, and
        // the h is a clone of the t, right after it, midway between it and the r.
        let e = &p.edits[&2];
        assert_eq!(e.changed.len(), 9);
        assert_eq!(payload(&p, 2, 0), r"0,0,OP,,0,0,0,,{\an5\pos(190,40)}g");
        assert_eq!(payload(&p, 2, 3), r"0,0,OP,,0,0,0,,{\an5\pos(250,40)}t");
        assert_eq!(payload(&p, 2, 4), r"0,0,OP,,0,0,0,,{\an5\pos(290,40)}r");
        assert_eq!(
            e.added[&3].after,
            [br"0,0,OP,,0,0,0,,{\an5\pos(270,40)}h".to_vec()]
        );
        assert!(e.added[&3].before.is_empty() && e.removed.is_empty());
        assert_eq!(
            p.edits[&3].added[&3].after,
            [br"0,0,OP,,0,0,0,,{\an5\bord3\pos(270,40)}h".to_vec()]
        );
        assert_eq!(
            p.edits[&3].added[&12].after,
            [br"0,1,OP,,0,0,0,,{\an5\bord0\pos(270,40)}h".to_vec()]
        );
        let rows: Vec<(usize, usize, usize, usize)> = p
            .rows
            .iter()
            .map(|r| (r.track, r.added, r.removed, r.moved))
            .collect();
        assert_eq!(rows, [(2, 1, 0, 9), (3, 1, 0, 9), (3, 1, 0, 9)]);
        assert_eq!(p.rows[0].blocks, (0..9).collect::<Vec<_>>());
    }

    #[test]
    fn a_removed_letter_closes_a_left_row_up_written_as_its_decimals() {
        // Style Left is left-aligned: only the letters after the change move. Positions are
        // written with as many decimals as the row writes them.
        for (decimals, gone) in [(".50", "280.50"), (".555", "280.555")] {
            let letters: Vec<Block> = row(5000, 0, "Left", "", "omellette")
                .into_iter()
                .map(|mut b| {
                    let p = String::from_utf8(b.payload).unwrap();
                    b.payload = p.replace(",40)", &format!("{decimals},40)")).into_bytes();
                    b
                })
                .collect();
            let p = plan_one(&[track(0, &letters)], "Left", "omellette", "omelette", true);
            assert_eq!(
                p.outcomes,
                [(
                    1,
                    Outcome::Respaced {
                        rows: vec![grown(0, -20, "")]
                    }
                )]
            );
            let e = &p.edits[&0];
            assert_eq!(e.removed, [4].into());
            // The letters before it stay as they are written.
            assert_eq!(e.changed.len(), 4, "{decimals}");
            assert!(!e.changed.contains_key(&0));
            assert_eq!(
                payload(&p, 0, 5),
                format!(r"0,0,Left,,0,0,0,,{{\an5\pos({gone},40)}}e")
            );
            let r = &p.rows[0];
            assert_eq!((r.changed, r.added, r.removed, r.moved), (0, 0, 1, 4));
        }
    }

    #[test]
    fn a_letter_never_seen_in_the_style_gets_a_guessed_width() {
        let letters = row(5000, 0, "OP", "", "go trough");
        let p = plan_one(&[track(0, &letters)], "OP", "go trough", "go trouqh", true);
        assert_eq!(
            p.outcomes,
            [(
                1,
                Outcome::Respaced {
                    rows: vec![grown(0, 0, "q")]
                }
            )]
        );
        // A swap: the g's event now reads q, in place.
        assert_eq!(payload(&p, 0, 7), r"0,0,OP,,0,0,0,,{\an5\pos(340,40)}q");
        let r = &p.rows[0];
        assert_eq!((r.changed, r.added, r.removed, r.moved), (1, 0, 0, 0));
    }

    #[test]
    fn a_letter_put_where_a_blank_was_takes_a_drawn_letters_tags() {
        // The blank has none of the row's tags; the letters' \k and \fscx must not be lost.
        let mut letters = row(5000, 0, "OP", r"\k20\fscx90", "go hat");
        letters[2] = block(5000, 0, "OP", r"{\an5\pos(240,40)}");
        // Added after the blank: beside it, but drawn like the o before it.
        let p = plan_one(&[track(0, &letters)], "OP", "go hat", "go that", true);
        assert_eq!(
            p.edits[&0].added[&2].after,
            [br"0,0,OP,,0,0,0,,{\an5\k20\fscx90\pos(250,40)}t".to_vec()]
        );
        // The blank's own event made a letter: the same.
        let p = plan_one(&[track(0, &letters)], "OP", "go hat", "goxhat", true);
        assert_eq!(
            payload(&p, 0, 2),
            r"0,0,OP,,0,0,0,,{\an5\k20\fscx90\pos(240,40)}x"
        );
    }

    #[test]
    fn karaoke_letters_with_coordinates_besides_pos_are_left_for_a_hand_fix() {
        // A clip, an origin or a move is placed in the frame too: re-spacing would leave it behind.
        for tag in [r"\clip(0,0,100,100)", r"\iclip(0,0,100,100)", r"\org(0,0)"] {
            let letters = row(5000, 0, "OP", tag, "go trough");
            let p = plan_one(&[track(0, &letters)], "OP", "go trough", "go through", true);
            assert_eq!(
                p.outcomes,
                hand("karaoke letters carry \\clip, \\org or \\move"),
                "{tag}"
            );
        }
    }

    #[test]
    fn karaoke_timed_letter_by_letter_is_left_for_a_hand_fix() {
        let mut letters = row(5000, 0, "OP", r"\t(0,200,\alpha&H00&)", "go trough");
        letters[4] = block(5000, 0, "OP", r"{\an5\t(100,300,\alpha&H00&)\pos(280,40)}r");
        let p = plan_one(&[track(0, &letters)], "OP", "go trough", "go through", true);
        assert_eq!(p.outcomes, hand("per-letter timing"));
        let k: Vec<Block> = (0..3)
            .map(|i| {
                let x = 200 + 20 * i;
                let c = ["a", "", "b"][i];
                block(
                    5000,
                    0,
                    "OP",
                    &format!(r"{{\an5\k{}\pos({x},40)}}{c}", 10 + i),
                )
            })
            .collect();
        let p = plan_one(&[track(0, &k)], "OP", "a b", "a c", true);
        assert_eq!(p.outcomes, hand("per-letter timing"));
    }

    #[test]
    fn karaoke_that_is_not_one_letter_per_event_is_left_for_a_hand_fix() {
        let syllables = [
            block(5000, 0, "OP", r"{\an5\pos(200,40)}go"),
            block(5000, 0, "OP", r"{\an5\pos(240,40)}"),
            block(5000, 0, "OP", r"{\an5\pos(300,40)}trough"),
        ];
        let p = plan_one(
            &[track(0, &syllables)],
            "OP",
            "go trough",
            "go through",
            true,
        );
        assert_eq!(p.outcomes, hand("karaoke not one letter per event"));
        // Without the flag too: --karaoke would not help, so it is not suggested.
        let p = plan_one(
            &[track(0, &syllables)],
            "OP",
            "go trough",
            "go through",
            false,
        );
        assert_eq!(p.outcomes, hand("karaoke not one letter per event"));
        // Two blank letters in a row: the line reads one space where the row has two.
        let gap = row(5000, 0, "OP", "", "go  trough");
        let p = plan_one(&[track(0, &gap)], "OP", "go trough", "go through", true);
        assert_eq!(p.outcomes, hand("karaoke not one letter per event"));
    }

    #[test]
    fn karaoke_letters_read_in_another_order_are_left_for_a_hand_fix() {
        // b and c round to the same pixel, so the line was read b, c; their positions say c, b.
        let letters = [
            block(5000, 0, "OP", r"{\an5\pos(60,40)}x"),
            block(5000, 0, "OP", r"{\an5\pos(80,40)}a"),
            block(5000, 0, "OP", r"{\an5\pos(100.4,40)}b"),
            block(5000, 0, "OP", r"{\an5\pos(99.6,40)}c"),
            block(5000, 0, "OP", r"{\an5\pos(120,40)}d"),
        ];
        let p = plan_one(&[track(0, &letters)], "OP", "xabcd", "xabcde", true);
        assert_eq!(p.outcomes, hand("karaoke letters overlap"));
    }

    #[test]
    fn blank_letters_need_no_tags_of_their_own() {
        // A blank draws nothing: its missing \k and \fscx are neither timing nor size.
        let mut letters = row(5000, 0, "OP", r"\k20\fscx90", "go trough");
        letters[2] = block(5000, 0, "OP", r"{\an5\pos(240,40)}");
        let p = plan_one(&[track(0, &letters)], "OP", "go trough", "go through", true);
        assert_eq!(
            p.outcomes,
            [(
                1,
                Outcome::Respaced {
                    rows: vec![grown(0, 20, "")]
                }
            )]
        );
    }

    #[test]
    fn an_odd_growth_moves_both_sides_alike() {
        // Every letter 25 px wide: an h grows the row by 25, 12.5 each way, and both sides move
        // 13 px rather than one 12 and the other 13.
        let wide = |ms: i64, text: &str| -> Vec<Block> {
            text.chars()
                .enumerate()
                .map(|(i, c)| {
                    let c = if c == ' ' {
                        String::new()
                    } else {
                        c.to_string()
                    };
                    let x = 200 + 25 * i;
                    block(ms, 0, "OP", &format!(r"{{\an5\pos({x},40)}}{c}"))
                })
                .collect()
        };
        let mut letters = wide(5000, "do it");
        letters.extend(wide(9000, "hhh"));
        let p = plan_one(&[track(0, &letters)], "OP", "do it", "do hit", true);
        assert_eq!(
            p.outcomes,
            [(
                1,
                Outcome::Respaced {
                    rows: vec![grown(0, 26, "")]
                }
            )]
        );
        assert_eq!(payload(&p, 0, 0), r"0,0,OP,,0,0,0,,{\an5\pos(187,40)}d");
        assert_eq!(payload(&p, 0, 4), r"0,0,OP,,0,0,0,,{\an5\pos(313,40)}t");
        // The h is laid out from the blank as written (237), not as it would be unrounded
        // (237.5); the row has grown 26, as the status says.
        assert_eq!(
            p.edits[&0].added[&2].after,
            [br"0,0,OP,,0,0,0,,{\an5\pos(262,40)}h".to_vec()]
        );
    }

    #[test]
    fn a_karaoke_row_beside_a_letter_without_pos_is_left_for_a_hand_fix() {
        // A letter of the row set moving with \move: the row of \pos letters has a hole there.
        let mut letters = row(5000, 0, "OP", "", "go trough");
        letters.push(block(5000, 0, "OP", r"{\an5\move(400,40,400,0)}s"));
        let p = plan_one(&[track(0, &letters)], "OP", "go trough", "go through", true);
        assert_eq!(p.outcomes, hand("karaoke row has a letter without \\pos"));
    }

    #[test]
    fn a_fix_that_reads_as_the_original_is_in_already() {
        // A reviewer's wording that is the line itself changes nothing: no remux for it.
        let blocks = [block(5000, 0, "D", "teh end")];
        let p = plan_one(&[track(0, &blocks)], "D", "teh end", "teh end", true);
        assert_eq!(p.outcomes, [(1, Outcome::AlreadyApplied)]);
        assert!(p.edits.is_empty());
        let letters = row(5000, 0, "OP", "", "go trough");
        let p = plan_one(&[track(0, &letters)], "OP", "go trough", "go trough", true);
        assert_eq!(p.outcomes, [(1, Outcome::AlreadyApplied)]);
        assert!(p.edits.is_empty() && p.rows.is_empty());
    }

    #[test]
    fn karaoke_spaced_unlike_its_style_is_left_for_a_hand_fix() {
        // Another row of the style, its letters twice as far apart: no widths explain both.
        let mut letters = row(5000, 0, "OP", "", "go trough");
        letters.extend(row(9000, 0, "OP", "", "go go").into_iter().enumerate().map(
            |(i, mut b)| {
                let p = String::from_utf8(b.payload).unwrap();
                let x = 200 + 40 * i;
                b.payload = p
                    .replace(&format!("({},40)", 200 + 20 * i), &format!("({x},40)"))
                    .into_bytes();
                b
            },
        ));
        let p = plan_one(&[track(0, &letters)], "OP", "go trough", "go through", true);
        assert_eq!(p.outcomes, hand("karaoke letter widths do not fit"));
    }

    /// `blocks` with each payload's `from` replaced by `to`.
    fn retagged(blocks: Vec<Block>, from: &str, to: &str) -> Vec<Block> {
        blocks
            .into_iter()
            .map(|mut b| {
                let p = String::from_utf8(b.payload).unwrap();
                b.payload = p.replace(from, to).into_bytes();
                b
            })
            .collect()
    }

    #[test]
    fn karaoke_letters_not_centred_on_their_pos_are_left_for_a_hand_fix() {
        let not_centred = hand("karaoke letters not centered on their \\pos");
        // Each letter's \pos is its left edge: their spacing is not the half-widths it is read as.
        let left = retagged(row(5000, 0, "OP", "", "go trough"), r"\an5", r"\an7");
        let p = plan_one(&[track(0, &left)], "OP", "go trough", "go through", true);
        assert_eq!(p.outcomes, not_centred);
        // No tag of their own, in a left-aligned style: the same.
        let plain = retagged(row(5000, 0, "Left", "", "go trough"), r"\an5", "");
        let p = plan_one(&[track(0, &plain)], "Left", "go trough", "go through", true);
        assert_eq!(p.outcomes, not_centred);
        // An \an libass cannot use comes first: it claims the line for the style's alignment, and
        // the \an5 after it is ignored.
        let first = retagged(row(5000, 0, "Left", "", "go trough"), r"\an5", r"\an0\an5");
        let p = plan_one(&[track(0, &first)], "Left", "go trough", "go through", true);
        assert_eq!(p.outcomes, not_centred);
        // No tag of their own, in a centred style: centred.
        let plain = retagged(row(5000, 0, "OP", "", "go trough"), r"\an5", "");
        let p = plan_one(&[track(0, &plain)], "OP", "go trough", "go through", true);
        assert_eq!(
            p.outcomes,
            [(
                1,
                Outcome::Respaced {
                    rows: vec![grown(0, 20, "")]
                }
            )]
        );
    }

    #[test]
    fn a_width_guessed_in_any_row_of_the_fix_is_said() {
        // Track 2's style shows an h elsewhere; track 3's never does, so its h is a guess. Track 3
        // spaces its letters wider, so its row grows by widths of its own.
        let mut full = row(5000, 0, "OP", "", "go troug");
        full.extend(row(9000, 0, "OP", "", "ha ha"));
        let signs: Vec<Block> = row(5000, 0, "OP", "", "go troug")
            .into_iter()
            .enumerate()
            .map(|(i, mut b)| {
                let p = String::from_utf8(b.payload).unwrap();
                let x = 200 + 25 * i;
                b.payload = p
                    .replace(&format!("({},40)", 200 + 20 * i), &format!("({x},40)"))
                    .into_bytes();
                b
            })
            .collect();
        let p = plan_one(
            &[track(2, &full), track(3, &signs)],
            "OP",
            "go troug",
            "go trough",
            true,
        );
        assert_eq!(
            p.outcomes,
            [(
                1,
                Outcome::Respaced {
                    rows: vec![grown(2, 20, ""), grown(3, 26, "h")]
                }
            )]
        );
    }

    #[test]
    fn rows_drawn_at_another_size_or_missing_a_letter_are_not_learnt_from() {
        let spread = |blocks: Vec<Block>| -> Vec<Block> {
            blocks
                .into_iter()
                .enumerate()
                .map(|(i, mut b)| {
                    let p = String::from_utf8(b.payload).unwrap();
                    let x = 200 + 40 * i;
                    b.payload = p
                        .replace(&format!("({},40)", 200 + 20 * i), &format!("({x},40)"))
                        .into_bytes();
                    b
                })
                .collect()
        };
        let respaced = [(
            1,
            Outcome::Respaced {
                rows: vec![grown(0, 20, "")],
            },
        )];
        // Another row at twice the width, as its \fscx says: the fit leaves it out.
        let mut letters = row(5000, 0, "OP", "", "go trough");
        letters.extend(spread(row(9000, 0, "OP", r"\fscx200", "go go")));
        let p = plan_one(&[track(0, &letters)], "OP", "go trough", "go through", true);
        assert_eq!(p.outcomes, respaced);
        // Another row whose letters sit on their \pos by their left edges: the same.
        let mut letters = row(5000, 0, "OP", "", "go trough");
        letters.extend(spread(retagged(
            row(9000, 0, "OP", "", "go go"),
            r"\an5",
            r"\an7",
        )));
        let p = plan_one(&[track(0, &letters)], "OP", "go trough", "go through", true);
        assert_eq!(p.outcomes, respaced);
        // Another row with a letter moving (no \pos): its gap is no pair of neighbours.
        let mut letters = row(5000, 0, "OP", "", "go trough");
        let mut holed = row(9000, 0, "OP", "", "oo oo oo oo");
        for i in [1, 4, 7, 10] {
            let x = 200 + 20 * i;
            holed[i] = block(9000, 0, "OP", &format!(r"{{\an5\move({x},40,{x},0)}}o"));
        }
        letters.extend(holed);
        let p = plan_one(&[track(0, &letters)], "OP", "go trough", "go through", true);
        assert_eq!(p.outcomes, respaced);
        // The row being fixed drawn at two sizes: no widths for it.
        let mut mixed = row(5000, 0, "OP", "", "go trough");
        mixed[0] = block(5000, 0, "OP", r"{\an5\fscx150\pos(200,40)}g");
        let p = plan_one(&[track(0, &mixed)], "OP", "go trough", "go through", true);
        assert_eq!(p.outcomes, hand("karaoke letters drawn at different sizes"));
    }

    #[test]
    fn karaoke_left_for_a_hand_fix_for_its_style_or_the_whole_line() {
        let letters = row(5000, 0, "Gone", "", "go trough");
        let p = plan_one(
            &[track(0, &letters)],
            "Gone",
            "go trough",
            "go through",
            true,
        );
        assert_eq!(p.outcomes, hand("its style is not in the header"));
        let letters = row(5000, 0, "OP", "", "abc");
        let p = plan_one(&[track(0, &letters)], "OP", "abc", "xyz", true);
        assert_eq!(p.outcomes, hand("the change covers the whole line"));
    }

    #[test]
    fn karaoke_reading_the_fix_already_is_not_made_again() {
        let letters = row(5000, 0, "OP", "", "go through");
        let p = plan_one(&[track(0, &letters)], "OP", "go trough", "go through", true);
        assert_eq!(p.outcomes, [(1, Outcome::AlreadyApplied)]);
        assert!(p.edits.is_empty() && p.rows.is_empty());
    }

    #[test]
    fn two_fixes_of_one_karaoke_row_are_both_left_for_a_hand_fix() {
        let letters = row(5000, 0, "OP", "", "go trough");
        let f1 = finding(1, "OP", "go trough", &[(0, 5000)]);
        let f2 = finding(2, "OP", "go trough", &[(0, 5000)]);
        let fixes = [
            Fix {
                finding: &f1,
                text: "go through".into(),
                layout: None,
            },
            Fix {
                finding: &f2,
                text: "so trough".into(),
                layout: None,
            },
        ];
        let p = plan(&[track(0, &letters)], &fixes, true);
        let both = Outcome::ByHand("two fixes on one line".into());
        assert_eq!(p.outcomes, [(1, both.clone()), (2, both)]);
        assert!(p.edits.is_empty() && p.rows.is_empty());
    }

    #[test]
    fn blocks_with_new_times_go_by_timestamp_then_read_order() {
        // ReadOrder 2 moves onto ReadOrder 5's time, and a block added beside it moves with it.
        let mut blocks = [block(1000, 0, "D", "a"), block(1040, 0, "D", "b")];
        blocks[0].payload = b"5,0,D,,0,0,0,,a".to_vec();
        blocks[1].payload = b"2,0,D,,0,0,0,,b".to_vec();
        let mut e = Edits::default();
        e.times.insert(1, (1000, Some(960)));
        e.added.insert(
            1,
            Added {
                before: vec![],
                after: vec![b"9,0,D,,0,0,0,,c".to_vec()],
            },
        );
        let got: Vec<(i64, Option<u64>, String)> = edited(Kind::Ass, &blocks, &e)
            .into_iter()
            .map(|b| {
                (
                    b.timestamp,
                    b.duration,
                    String::from_utf8(b.payload).unwrap(),
                )
            })
            .collect();
        assert_eq!(
            got,
            [
                (1000, Some(960), "2,0,D,,0,0,0,,b".into()),
                (1000, Some(1000), "5,0,D,,0,0,0,,a".into()),
                (1000, Some(960), "9,0,D,,0,0,0,,c".into()),
            ]
        );
        // SRT keeps the order it is written in among blocks of one time.
        let srt = [
            block(1000, 0, "D", "a"),
            block(1040, 0, "D", "b"),
            block(2000, 0, "D", "c"),
        ];
        let mut e = Edits::default();
        e.times.insert(1, (1000, Some(1000)));
        e.times.insert(2, (900, Some(1000)));
        let order: Vec<String> = edited(Kind::Srt, &srt, &e)
            .into_iter()
            .map(|b| String::from_utf8(b.payload).unwrap())
            .collect();
        assert_eq!(
            order,
            ["0,0,D,,0,0,0,,c", "0,0,D,,0,0,0,,a", "0,0,D,,0,0,0,,b"]
        );
    }

    #[test]
    fn new_blocks_go_beside_the_block_they_were_cloned_from_with_its_times() {
        let blocks = [block(1000, 0, "D", "a"), block(2000, 0, "D", "b")];
        let mut e = Edits::default();
        e.removed.insert(0);
        e.added.insert(
            1,
            Added {
                before: vec![b"x".to_vec()],
                after: vec![b"y".to_vec(), b"z".to_vec()],
            },
        );
        let got: Vec<(i64, String)> = edited(Kind::Ass, &blocks, &e)
            .into_iter()
            .map(|b| (b.timestamp, String::from_utf8(b.payload).unwrap()))
            .collect();
        assert_eq!(
            got,
            [
                (2000, "x".into()),
                (2000, "0,0,D,,0,0,0,,b".into()),
                (2000, "y".into()),
                (2000, "z".into())
            ]
        );
    }

    #[test]
    fn a_sign_with_tags_on_every_letter_is_left_for_a_hand_fix() {
        // As typeset along a curve: each letter rotated for its place.
        let sign = r"{\org(0,900)\frz6}S{\frz5}o{\frz4}u{\frz3}v{\frz2}e{\frz1}r{\frz0}n";
        let blocks = [block(1000, 0, "Sign", sign)];
        let f = finding(1, "Sign", "Souvern", &[(0, 1000)]);
        let fix = Fix {
            finding: &f,
            text: "Souven".into(),
            layout: None,
        };
        assert_eq!(
            plan(&[track(0, &blocks)], &[fix], false).outcomes,
            [(1, Outcome::ByHand("per-letter typesetting".into()))]
        );
        // Italics around a word are not that.
        assert!(!per_letter(r"{\i1}Ihave{\i0} to go.", Kind::Ass));
    }

    const SHEARED_SIGN: &str = r"N{*\fax0.492}i{*\fax0.483}g{*\fax0.480}h{*\fax0.462}h{*\fax0.453}a{*\fax0.444}w{*\fax0.435}k";

    #[test]
    fn a_per_letter_ass_insertion_keeps_each_existing_shear() {
        let want = r"N{*\fax0.492}i{*\fax0.483}g{*\fax0.480}h{*\fax0.471}t{*\fax0.462}h{*\fax0.453}a{*\fax0.444}w{*\fax0.435}k";
        let blocks = [block(1000, 0, "Sign", SHEARED_SIGN)];
        let f = finding(1, "Sign", "Nighhawk", &[(0, 1000)]);
        let fixes = [Fix {
            finding: &f,
            text: "Nighthawk".into(),
            layout: None,
        }];
        let p = plan(&[track(0, &blocks)], &fixes, false);
        assert_eq!(p.outcomes, [(1, Outcome::Patched)]);
        assert_eq!(payload(&p, 0, 0), format!("0,0,Sign,,0,0,0,,{want}"));
        let changed = edited(Kind::Ass, &blocks, &p.edits[&0]);
        let [event] = changed.as_slice() else {
            panic!("expected one edited block, got {}", changed.len());
        };
        assert_eq!((event.timestamp, event.duration), (1000, Some(1000)));

        let again = plan(&[track(0, &changed)], &fixes, false);
        assert_eq!(again.outcomes, [(1, Outcome::AlreadyApplied)]);
        assert!(again.edits.is_empty());
    }

    #[test]
    fn a_per_letter_ass_insertion_keeps_static_positioning() {
        let raw = format!(r"{{\pos(10,50)\pbo0}}{SHEARED_SIGN}");
        let want = r"{\pos(10,50)\pbo0}N{*\fax0.492}i{*\fax0.483}g{*\fax0.480}h{*\fax0.471}t{*\fax0.462}h{*\fax0.453}a{*\fax0.444}w{*\fax0.435}k";
        let blocks = [block(1000, 0, "Sign", &raw)];
        let f = finding(1, "Sign", "Nighhawk", &[(0, 1000)]);
        let fixes = [Fix {
            finding: &f,
            text: "Nighthawk".into(),
            layout: None,
        }];
        let p = plan(&[track(0, &blocks)], &fixes, false);
        assert_eq!(p.outcomes, [(1, Outcome::Patched)]);
        assert_eq!(payload(&p, 0, 0), format!("0,0,Sign,,0,0,0,,{want}"));
    }

    #[test]
    fn a_per_letter_ass_insertion_declines_motion_and_fades() {
        let f = finding(1, "Sign", "Nighhawk", &[(0, 1000)]);
        let fixes = [Fix {
            finding: &f,
            text: "Nighthawk".into(),
            layout: None,
        }];
        for tag in [
            r"\move(10,50,200,50,0,750)",
            r"\move (10,50,200,50,0,750)",
            r"\fad(200,200)",
            r"\fad (200,200)",
            r"\fade(255,0,255,0,200,800,1000)",
            r"\fade (255,0,255,0,200,800,1000)",
        ] {
            let raw = format!("{{{tag}}}{SHEARED_SIGN}");
            let blocks = [block(1000, 0, "Sign", &raw)];
            let p = plan(&[track(0, &blocks)], &fixes, false);
            assert_eq!(
                p.outcomes,
                [(1, Outcome::ByHand("per-letter typesetting".into()))],
                "{tag}"
            );
            assert!(p.edits.is_empty(), "{tag}");
        }
    }

    #[test]
    fn a_per_letter_ass_insertion_declines_drawing_controls() {
        let f = finding(1, "Sign", "Nighhawk", &[(0, 1000)]);
        let fixes = [Fix {
            finding: &f,
            text: "Nighthawk".into(),
            layout: None,
        }];
        for raw in [
            format!(r"{{\p1 }}{SHEARED_SIGN}"),
            format!(r"{{\p(1)}}{SHEARED_SIGN}"),
            format!(r"{SHEARED_SIGN}{{\p0}}"),
        ] {
            let blocks = [block(1000, 0, "Sign", &raw)];
            let p = plan(&[track(0, &blocks)], &fixes, false);
            assert_eq!(
                p.outcomes,
                [(1, Outcome::ByHand("per-letter typesetting".into()))],
                "{raw}"
            );
            assert!(p.edits.is_empty(), "{raw}");
        }
    }

    #[test]
    fn a_per_letter_ass_insertion_rounds_signed_midpoints() {
        let f = finding(1, "Sign", "abcd", &[(0, 1000)]);
        let fixes = [Fix {
            finding: &f,
            text: "abXcd".into(),
            layout: None,
        }];
        for (left, right, inserted) in [
            ("0.001", "0", r"{\fax0.001}X"),
            ("-0.001", "0", r"{\fax-0.001}X"),
            ("-0.001", "+0.001", r"{\fax0.000}X"),
        ] {
            let raw = format!(r"a{{\fax{left}}}b{{\fax{right}}}cd");
            let blocks = [block(1000, 0, "Sign", &raw)];
            let p = plan(&[track(0, &blocks)], &fixes, false);
            assert_eq!(p.outcomes, [(1, Outcome::Patched)], "{raw}");
            assert_eq!(
                payload(&p, 0, 0),
                format!(r"0,0,Sign,,0,0,0,,a{{\fax{left}}}b{inserted}{{\fax{right}}}cd")
            );
        }
    }

    #[test]
    fn unsupported_per_letter_ass_insertions_stay_by_hand() {
        let tagged_start = r"{\fax0.490}a{\fax0.480}b{\fax0.462}cd";
        for (kind, raw, original, fixed) in [
            (Kind::Ass, r"a{\fax0.480}b{\fax0.462}bd", "abbd", "abbbd"),
            (
                Kind::Ass,
                r"a{\fax0.480}b{\t(0,100,\fax0.462)}cd",
                "abcd",
                "abXcd",
            ),
            (
                Kind::Ass,
                r"{\t (0,100,\blur3)}a{\fax0.480}b{\fax0.462}cd",
                "abcd",
                "abXcd",
            ),
            (
                Kind::Ass,
                r"{\kt0}a{\fax0.480}b{\fax0.462}cd",
                "abcd",
                "abXcd",
            ),
            (Kind::Ass, r"a{{\fax0.480}b{\fax0.462}cd", "abcd", "abXcd"),
            (Kind::Ass, r"a{\fax0.480}b{\faxNaN}cd", "abcd", "abXcd"),
            (Kind::Ass, r"a{\fax0.480}b{\fax0.4621}cd", "abcd", "abXcd"),
            (Kind::Ass, r"a{\fax0.480}b{\fax0.462e0}cd", "abcd", "abXcd"),
            (Kind::Ass, r"a{*\fax0.480}b{\fax0.462}cd", "abcd", "abXcd"),
            (
                Kind::Ass,
                r"a{\fax0.480}b\N{\fax0.462}cd",
                "ab cd",
                "abX cd",
            ),
            (
                Kind::Ass,
                r"a{\fax0.480}b\h{\fax0.462}cd",
                "ab cd",
                "abX cd",
            ),
            (Kind::Ass, tagged_start, "abcd", "Xabcd"),
            (Kind::Ass, tagged_start, "abcd", "abcdX"),
            (Kind::Ass, tagged_start, "abcd", "abd"),
            (Kind::Ass, tagged_start, "abcd", "abXd"),
            (Kind::Ass, tagged_start, "abcd", "abXYcd"),
            (Kind::Ass, tagged_start, "abcd", "abécd"),
            (Kind::Ssa, r"a{\fax0.480}b{\fax0.462}cd", "abcd", "abXcd"),
        ] {
            let blocks = [block(1000, 0, "Sign", raw)];
            let f = finding(1, "Sign", original, &[(0, 1000)]);
            let fixes = [Fix {
                finding: &f,
                text: fixed.into(),
                layout: None,
            }];
            let p = plan(
                &[Track {
                    kind,
                    ..track(0, &blocks)
                }],
                &fixes,
                false,
            );
            assert_eq!(
                p.outcomes,
                [(1, Outcome::ByHand("per-letter typesetting".into()))],
                "{kind:?}: {raw} → {fixed}"
            );
            assert!(p.edits.is_empty(), "{kind:?}: {raw} → {fixed}");
        }
    }

    #[test]
    fn one_unsupported_per_letter_ass_occurrence_leaves_all_untouched() {
        let eligible = [block(1000, 0, "Sign", r"a{\fax0.480}b{\fax0.462}cd")];
        let animated = [block(
            1000,
            0,
            "Sign",
            r"a{\fax0.480}b{\t(0,100,\fax0.462)}cd",
        )];
        let f = finding(1, "Sign", "abcd", &[(0, 1000), (1, 1000)]);
        let fixes = [Fix {
            finding: &f,
            text: "abXcd".into(),
            layout: None,
        }];
        let p = plan(&[track(0, &eligible), track(1, &animated)], &fixes, false);
        assert_eq!(
            p.outcomes,
            [(1, Outcome::ByHand("per-letter typesetting".into()))]
        );
        assert!(p.edits.is_empty());
    }

    #[test]
    fn two_fixes_of_one_line_are_both_left_for_a_hand_fix() {
        let blocks = [block(1000, 0, "D", "teh cat sat on teh mat")];
        let f1 = finding(1, "D", "teh cat sat on teh mat", &[(0, 1000)]);
        let f2 = finding(2, "D", "teh cat sat on teh mat", &[(0, 1000)]);
        let fixes = [
            Fix {
                finding: &f1,
                text: "the cat sat on teh mat".into(),
                layout: None,
            },
            Fix {
                finding: &f2,
                text: "teh cat sat on the mat".into(),
                layout: None,
            },
        ];
        let p = plan(&[track(0, &blocks)], &fixes, false);
        let hand = Outcome::ByHand("two fixes on one line".into());
        assert_eq!(p.outcomes, [(1, hand.clone()), (2, hand)]);
        assert!(p.edits.is_empty());
    }

    #[test]
    fn a_fix_with_markup_characters_is_left_for_a_hand_fix() {
        let blocks = [block(1000, 0, "D", "a b")];
        let f = finding(1, "D", "a b", &[(0, 1000)]);
        let fix = Fix {
            finding: &f,
            text: r"a\Nb".into(),
            layout: None,
        };
        assert_eq!(
            plan(&[track(0, &blocks)], &[fix], false).outcomes,
            [(1, Outcome::ByHand("the fix has markup characters".into()))]
        );
    }

    /// Track 1's verdict, as its times give it: a line 7 ms off the centisecond.
    const FINER: Unwritable = Unwritable::Times {
        track: 1,
        kind: Kind::Ass,
        why: super::super::exact::Why::Finer(1_007_000_000),
    };

    #[test]
    fn a_fix_on_a_track_that_cannot_be_written_exactly_is_left_for_a_hand_fix() {
        let blocks = [block(1000, 0, "D", "teh end")];
        let f = finding(1, "D", "teh end", &[(1, 1000)]);
        let fix = Fix {
            finding: &f,
            text: "the end".into(),
            layout: None,
        };
        for why in [FINER, Unwritable::NotUtf8 { track: 1 }] {
            let t = Track {
                writable: Err(why),
                ..track(1, &blocks)
            };
            let p = plan(&[t], std::slice::from_ref(&fix), false);
            assert_eq!(p.outcomes, [(1, Outcome::ByHand(why.to_string()))]);
            assert!(p.edits.is_empty());
        }
        assert_eq!(
            FINER.to_string(),
            "track 1's .ass file cannot keep its times (0:00:01.007 is finer than centiseconds)"
        );
    }

    #[test]
    fn on_a_track_that_cannot_be_written_a_fix_in_already_or_not_there_says_so() {
        let blocks = [
            block(1000, 0, "D", "the end"),
            block(2000, 0, "D", "the start"),
        ];
        let t = Track {
            writable: Err(FINER),
            ..track(1, &blocks)
        };
        let in_already = finding(1, "D", "teh end", &[(1, 1000)]);
        let gone = finding(2, "D", "teh middle", &[(1, 3000)]);
        let fixes = [
            Fix {
                finding: &in_already,
                text: "the end".into(),
                layout: None,
            },
            Fix {
                finding: &gone,
                text: "the middle".into(),
                layout: None,
            },
        ];
        assert_eq!(
            plan(&[t], &fixes, false).outcomes,
            [(1, Outcome::AlreadyApplied), (2, Outcome::NotFound)]
        );
    }

    #[test]
    fn a_fix_on_two_tracks_one_of_them_unwritable_is_left_whole_for_a_hand_fix() {
        let full = [block(9000, 0, "Song", "We happen share")];
        let signs = [block(9000, 0, "Song", "We happen share")];
        let f = finding(1, "Song", "We happen share", &[(2, 9000), (3, 9000)]);
        let fix = Fix {
            finding: &f,
            text: "We happen to share".into(),
            layout: None,
        };
        let refused = Track {
            writable: Err(FINER),
            ..track(3, &signs)
        };
        let p = plan(&[track(2, &full), refused], &[fix], false);
        assert_eq!(p.outcomes, [(1, Outcome::ByHand(FINER.to_string()))]);
        assert!(p.edits.is_empty());
    }

    #[test]
    fn per_letter_karaoke_on_a_track_that_cannot_be_written_is_left_for_a_hand_fix() {
        let letters = row(5000, 0, "OP", "", "go trough");
        let t = Track {
            writable: Err(FINER),
            ..track(0, &letters)
        };
        let p = plan_one(&[t], "OP", "go trough", "go through", true);
        assert_eq!(p.outcomes, hand(&FINER.to_string()));
        assert!(p.edits.is_empty());
    }

    #[test]
    fn a_payload_is_patched_up_to_its_first_nul() {
        let mut b = block(1000, 0, "D", "teh end");
        b.payload.extend_from_slice(b"\0\0pad");
        let f = finding(1, "D", "teh end", &[(0, 1000)]);
        let fix = Fix {
            finding: &f,
            text: "the end".into(),
            layout: None,
        };
        let p = plan(&[track(0, std::slice::from_ref(&b))], &[fix], false);
        assert_eq!(p.edits[&0].changed[&0], b"0,0,D,,0,0,0,,the end");
    }

    #[test]
    fn only_accepted_findings_are_fixes_with_the_reviewers_wording() {
        use crate::store::Decision;
        let mut run = Run::default();
        for id in 1..=3 {
            let mut f = finding(id, "D", "teh", &[(0, 1000)]);
            f.suggestion = "the".into();
            run.findings.push(f);
        }
        let decide = |finding, state, edited: Option<&str>| Decision {
            finding,
            state,
            edited: edited.map(Into::into),
            layout: None,
            at: jiff::Timestamp::UNIX_EPOCH,
            retime_skipped: Vec::new(),
        };
        run.decisions.insert(1, decide(1, State::Accepted, None));
        run.decisions
            .insert(2, decide(2, State::Accepted, Some("  The  ")));
        run.decisions.insert(3, decide(3, State::Rejected, None));
        let got: Vec<(u64, String)> = fixes(&run)
            .into_iter()
            .map(|f| (f.finding.id, f.text))
            .collect();
        assert_eq!(got, [(1, "the".into()), (2, "The".into())]);
    }

    #[test]
    fn an_accepted_timing_finding_is_a_shift_not_a_text_fix() {
        use crate::store::{Basis, Decision, TimingFix};
        let mut f = finding(1, "", "1 frame late", &[(0, 1000)]);
        f.timing = Some(TimingFix {
            track: 0,
            frame_ns: 41_708_333,
            stretches: vec![],
            unshifted: vec![],
            scope: None,
            basis: Basis::Cuts {
                times: 0,
                agreeing: 0,
                windows: 0,
            },
        });
        let mut run = Run {
            findings: vec![f],
            ..Run::default()
        };
        run.decisions.insert(
            1,
            Decision {
                finding: 1,
                state: State::Accepted,
                edited: None,
                layout: None,
                at: jiff::Timestamp::UNIX_EPOCH,
                retime_skipped: Vec::new(),
            },
        );
        assert_eq!(fixes(&run), []);
        assert_eq!(super::super::shift::fixes(&run), [&run.findings[0]]);
    }

    fn srt_block(start_ms: i64, end_ms: i64, text: &str) -> Block {
        Block {
            track: 1,
            position: 0,
            timestamp: start_ms,
            duration: Some(u64::try_from(end_ms - start_ms).unwrap()),
            payload: text.as_bytes().to_vec(),
        }
    }

    fn srt_track(id: usize, blocks: &[Block]) -> Track<'_> {
        Track {
            kind: Kind::Srt,
            header: b"",
            ..track(id, blocks)
        }
    }

    fn srt_finding(id: u64, original: &str, at: &[(usize, i64, i64)]) -> Finding {
        Finding {
            occurrences: at
                .iter()
                .map(|&(track, start_ms, end_ms)| Occurrence {
                    track,
                    start_ms,
                    end_ms,
                })
                .collect(),
            ..finding(id, "", original, &[])
        }
    }

    #[test]
    fn external_retime_fallback_patches_unique_nearby_original() {
        let blocks = [srt_block(11_400, 13_100, "Teh cat.")];
        let t = srt_track(1, &blocks);
        let f = srt_finding(1, "Teh cat.", &[(1, 10_000, 12_000)]);
        let fix = Fix {
            finding: &f,
            text: "The cat.".into(),
            layout: None,
        };
        let p = plan(&[t], &[fix], false);
        assert_eq!(p.outcomes, [(1, Outcome::Patched)]);
        assert_eq!(payload(&p, 1, 0), "The cat.");
        assert_eq!(p.edits[&1].changed.len(), 1);
    }

    #[test]
    fn external_retime_fallback_marks_unique_nearby_already_applied() {
        let blocks = [srt_block(11_400, 13_100, "The cat.")];
        let t = srt_track(1, &blocks);
        let f = srt_finding(1, "Teh cat.", &[(1, 10_000, 12_000)]);
        let fix = Fix {
            finding: &f,
            text: "The cat.".into(),
            layout: None,
        };
        let p = plan(&[t], &[fix], false);
        assert_eq!(p.outcomes, [(1, Outcome::AlreadyApplied)]);
        assert!(p.edits.is_empty());
    }

    #[test]
    fn external_retime_fallback_rejects_duplicate_within_window() {
        let blocks = [
            srt_block(10_500, 11_500, "Wait!"),
            srt_block(12_000, 13_000, "Wait!"),
        ];
        let t = srt_track(1, &blocks);
        let f = srt_finding(1, "Wait!", &[(1, 10_000, 11_000)]);
        let fix = Fix {
            finding: &f,
            text: "Wait.".into(),
            layout: None,
        };
        let p = plan(&[t], &[fix], false);
        assert_eq!(p.outcomes, [(1, Outcome::NotFound)]);
        assert!(p.edits.is_empty());
    }

    #[test]
    fn external_retime_fallback_rejects_outside_5s_window() {
        let blocks = [srt_block(15_001, 17_001, "Teh cat.")];
        let t = srt_track(1, &blocks);
        let f = srt_finding(1, "Teh cat.", &[(1, 10_000, 12_000)]);
        let fix = Fix {
            finding: &f,
            text: "The cat.".into(),
            layout: None,
        };
        let p = plan(&[t], &[fix], false);
        assert_eq!(p.outcomes, [(1, Outcome::NotFound)]);
        assert!(p.edits.is_empty());
    }

    #[test]
    fn external_retime_fallback_does_not_run_when_timing_unsure() {
        use crate::store::{Basis, FixStretch, TimingFix};
        let shift = TimingFix {
            track: 1,
            frame_ns: 40_000_000,
            stretches: vec![FixStretch {
                from_ms: None,
                to_ms: None,
                frames: 1,
                first: None,
                last: None,
                frame_ms: None,
            }],
            unshifted: vec![],
            scope: None,
            basis: Basis::Cuts {
                times: 2,
                agreeing: 0,
                windows: 0,
            },
        };
        let blocks = [srt_block(11_400, 13_100, "Teh cat.")];
        let t = Track {
            timing: Timing::Unsure(&shift),
            ..srt_track(1, &blocks)
        };
        let f = srt_finding(1, "Teh cat.", &[(1, 10_000, 12_000)]);
        let fix = Fix {
            finding: &f,
            text: "The cat.".into(),
            layout: None,
        };
        let p = plan(&[t], &[fix], false);
        assert!(matches!(p.outcomes[..], [(1, Outcome::ByHand(_))]));
        assert!(p.edits.is_empty());
    }

    #[test]
    fn external_retime_fallback_does_not_run_on_ass_tracks() {
        let blocks = [block(11_400, 0, "D", "Teh cat.")];
        let t = track(1, &blocks);
        let f = finding(1, "D", "Teh cat.", &[(1, 10_000)]);
        let fix = Fix {
            finding: &f,
            text: "The cat.".into(),
            layout: None,
        };
        let p = plan(&[t], &[fix], false);
        assert_eq!(p.outcomes, [(1, Outcome::NotFound)]);
        assert!(p.edits.is_empty());
    }

    #[test]
    fn timing_retimed_translates_scanned_occurrence_to_exact_post_retime_slot() {
        // Move exceeds ±5 s external fallback window to prove Timing::Retimed locates it exactly.
        let pairs = [RetimePair {
            old: (10_000, 12_000),
            block: 0,
            style: String::new(),
        }];
        let moved_blocks = BTreeSet::from([0]);
        let blocks = [srt_block(22_400, 24_100, "Teh cat.")];
        let t = Track {
            timing: Timing::Retimed(RetimeMap {
                pairs: &pairs,
                moved_blocks: &moved_blocks,
            }),
            ..srt_track(1, &blocks)
        };
        let f = srt_finding(1, "Teh cat.", &[(1, 10_000, 12_000)]);
        let fix = Fix {
            finding: &f,
            text: "The cat.".into(),
            layout: None,
        };
        let p = plan(&[t], std::slice::from_ref(&fix), false);
        assert_eq!(p.outcomes, [(1, Outcome::Patched)]);
        assert_eq!(p.edits[&1].changed[&0], b"The cat.");

        let already_blocks = [srt_block(22_400, 24_100, "The cat.")];
        let already_track = Track {
            timing: Timing::Retimed(RetimeMap {
                pairs: &pairs,
                moved_blocks: &moved_blocks,
            }),
            ..srt_track(1, &already_blocks)
        };
        let p2 = plan(&[already_track], &[fix], false);
        assert_eq!(p2.outcomes, [(1, Outcome::AlreadyApplied)]);
        assert!(p2.edits.is_empty());
    }

    #[test]
    fn timing_retimed_resolves_untouched_same_style_sign_without_matching_drifted_dialogue() {
        let ass_span = |start_ms: i64, end_ms: i64, text: &str| Block {
            duration: Some(u64::try_from(end_ms - start_ms).unwrap()),
            ..block(start_ms, 0, "Default", text)
        };
        let blocks = [
            // Untouched Default sign that remained at (10_000, 12_000).
            ass_span(10_000, 12_000, r"{\pos(100,50)}Teh Sign"),
            // Another retimed Default dialogue cue that drifted onto (10_000, 12_000).
            ass_span(10_000, 12_000, "Teh Sign"),
            // Retimed Default dialogue cue that originally sat at (10_000, 12_000).
            ass_span(22_400, 24_100, "Teh line"),
        ];
        let pairs = [
            RetimePair {
                old: (6_000, 8_000),
                block: 1,
                style: "Default".into(),
            },
            RetimePair {
                old: (10_000, 12_000),
                block: 2,
                style: "Default".into(),
            },
        ];
        let moved_blocks = BTreeSet::from([1, 2]);
        let t = Track {
            timing: Timing::Retimed(RetimeMap {
                pairs: &pairs,
                moved_blocks: &moved_blocks,
            }),
            ..track(1, &blocks)
        };
        let mut sign_finding = finding(1, "Default", "Teh Sign", &[(1, 10_000)]);
        sign_finding.occurrences[0].end_ms = 12_000;
        let mut dialogue_finding = finding(2, "Default", "Teh line", &[(1, 10_000)]);
        dialogue_finding.occurrences[0].end_ms = 12_000;
        let mut wrong_style = finding(3, "Alt", "Teh line", &[(1, 10_000)]);
        wrong_style.occurrences[0].end_ms = 12_000;

        let fixes = [
            Fix {
                finding: &sign_finding,
                text: "The Sign".into(),
                layout: None,
            },
            Fix {
                finding: &dialogue_finding,
                text: "The line".into(),
                layout: None,
            },
            Fix {
                finding: &wrong_style,
                text: "Other line".into(),
                layout: None,
            },
        ];
        let p = plan(&[t], &fixes, false);
        assert_eq!(
            p.outcomes,
            [
                (1, Outcome::Patched),
                (2, Outcome::Patched),
                (3, Outcome::NotFound),
            ]
        );
        assert_eq!(
            p.edits[&1].changed.keys().copied().collect::<Vec<_>>(),
            [0, 2]
        );
        assert_eq!(
            payload(&p, 1, 0),
            r"0,0,Default,,0,0,0,,{\pos(100,50)}The Sign"
        );
        assert_eq!(payload(&p, 1, 2), "0,0,Default,,0,0,0,,The line");
    }

    #[test]
    fn fixes_excludes_retime_findings_and_layout_slots_refuses_retime() {
        use crate::asr::place::{PlaceSummary, PlacementClass};
        use crate::store::{RetimeCue, RetimeFix, RetimeTrackKind};

        let mut f = srt_finding(1, "drift", &[(1, 1_000, 2_000)]);
        f.source = "asr".into();
        f.retime = Some(Box::new(RetimeFix {
            track: 1,
            kind: RetimeTrackKind::Srt,
            block_count: 1,
            phase_ms: 0,
            untouched_blocks: 0,
            audio_track: 0,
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
                raw: "Hello.".into(),
                before_ns: (1_000_000_000, 2_000_000_000),
                after_ns: (1_400_000_000, 2_400_000_000),
                old_start_ms: 1_000,
                old_end_ms: 2_000,
                new_start_ms: 1_400,
                new_end_ms: 2_400,
                class: PlacementClass::VadConfirmed,
                flags: vec![],
                move_ms: 400,
                text_preview: String::new(),
            }],
            flagged_order: vec![],
            paired: vec![],
        }));
        let mut run = Run::default();
        run.findings.push(f.clone());
        run.decisions.insert(
            1,
            Decision {
                finding: 1,
                state: State::Accepted,
                edited: None,
                layout: None,
                retime_skipped: vec![],
                at: jiff::Timestamp::UNIX_EPOCH,
            },
        );
        assert_eq!(fixes(&run), []);
        assert!(offer_layout(&[], &f, "retime").is_err());
    }
}
