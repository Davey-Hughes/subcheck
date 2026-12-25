//! Lines two tracks of one file share, and how many frames apart they are. A Signs/Songs track
//! repeats lines of its Full track (signs, songs, the OP and ED) but rarely has enough of them on
//! cuts for a verdict of its own. Where its lines are another track's, a whole number of frames
//! apart, it is timed as that track is.

use std::collections::{HashMap, HashSet};

use super::lines;
use super::{Analysis, MAX_OFFSET, Stretch, Verdict, Video, frame_index, wide};
use crate::text::Event;

/// How one track's lines sit against the same lines in another.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shared {
    /// Distinct times (per style, start or end) of lines with a twin: a start when within reach of
    /// the twin's start, an end when within reach of its end.
    pub times: usize,
    /// How many of them sit at each gap, this track's frame less the other's.
    pub counts: wide::Hits,
}

impl Shared {
    /// The gap the shared times agree on: at least MIN_AT_OFFSET of them, and twice as many as at
    /// any other gap, however near. Two groups' karaoke, each timed to the music, sits a frame or
    /// three apart and smears over neighbouring gaps; a gap read off such a smear would contradict
    /// a track's own verdict.
    pub fn gap(&self) -> Option<i64> {
        wide::decided_by(&self.counts, |g, gap| g != gap).map(|(gap, _)| gap)
    }

    /// How many shared times sit at `gap`.
    pub fn at(&self, gap: i64) -> usize {
        self.counts.get(&gap).copied().unwrap_or(0)
    }
}

/// How many frames apart a line and its twin may be. A video with too few keyframes to scan wide
/// has its tracks looked at within ±MAX_OFFSET only, so a gap between twins is held to that too:
/// further off, it would give a track following its twins a shift its own times are never
/// measured for.
fn reach(video: &Video) -> i64 {
    if video.judged() {
        wide::reach(video)
    } else {
        MAX_OFFSET
    }
}

/// Each event's twin in `other`: the one event there with the same raw text starting within
/// MAX_OFFSET frames of it or, when none is that near, within [`reach`] frames. `None` when there
/// is none, or two or more within the nearer bound that holds any: a sign repeated frame by frame
/// would match its neighbour as well as itself, and a shift would read as no shift. A chorus line
/// or a sign that comes back within reach is told from its repeat by the nearer bound.
pub fn twins(video: &Video, track: &[Event], other: &[Event]) -> Vec<Option<usize>> {
    let bounds = [MAX_OFFSET, reach(video)].map(|b| u128::from(b.unsigned_abs()));
    let theirs = Namesakes::of(video, other.iter().enumerate());
    track
        .iter()
        .map(|e| {
            let at = frame_index(video, e.start_ms);
            bounds
                .iter()
                .find_map(|&bound| match theirs.within(&e.raw, at, bound) {
                    [] => None,
                    &[(_, one)] => Some(Some(one)),
                    _ => Some(None),
                })
                .flatten()
        })
        .collect()
}

/// Some events of one track by raw text, each text's in the order of the frames they start on:
/// those starting within some frames of a time are then a range found by bisection. Passing over
/// every namesake for every event instead took the square of their number for each pair of
/// tracks, which a sign or a lyric repeated thousands of times made seconds.
struct Namesakes<'a> {
    /// The frame each starts on and its index in the track, ascending.
    by_raw: HashMap<&'a str, Vec<(i128, usize)>>,
}

impl<'a> Namesakes<'a> {
    /// Of `events`, each with its index in its track.
    fn of(video: &Video, events: impl Iterator<Item = (usize, &'a Event)>) -> Self {
        let mut by_raw: HashMap<&str, Vec<(i128, usize)>> = HashMap::new();
        for (i, e) in events {
            by_raw
                .entry(e.raw.as_str())
                .or_default()
                .push((frame_index(video, e.start_ms), i));
        }
        for group in by_raw.values_mut() {
            group.sort_unstable();
        }
        Namesakes { by_raw }
    }

    fn has(&self, raw: &str) -> bool {
        self.by_raw.contains_key(raw)
    }

    /// The events written `raw` that start within `bound` frames of frame `at`, either way.
    fn within(&self, raw: &str, at: i128, bound: u128) -> &[(i128, usize)] {
        let Some(group) = self.by_raw.get(raw) else {
            return &[];
        };
        let from = group.partition_point(|&(f, _)| f < at && (at - f).unsigned_abs() > bound);
        let to = group.partition_point(|&(f, _)| f <= at || (f - at).unsigned_abs() <= bound);
        &group[from..to]
    }
}

/// The gaps between `track`'s lines and their twins in `other`.
pub fn shared(video: &Video, track: &[Event], other: &[Event], twins: &[Option<usize>]) -> Shared {
    let reach = reach(video);
    let mut seen = HashSet::new();
    let mut counts = wide::Hits::new();
    for (e, twin) in track.iter().zip(twins) {
        let Some(t) = twin.map(|i| &other[i]) else {
            continue;
        };
        for (is_end, mine, theirs) in [(false, e.start_ms, t.start_ms), (true, e.end_ms, t.end_ms)]
        {
            if !seen.insert((e.style.as_str(), is_end, mine)) {
                continue;
            }
            let gap = i64::try_from(frame_index(video, mine) - frame_index(video, theirs))
                .ok()
                .filter(|g| g.unsigned_abs() <= reach.unsigned_abs());
            if let Some(gap) = gap {
                *counts.entry(gap).or_default() += 1;
            }
        }
    }
    Shared {
        times: counts.values().sum(),
        counts,
    }
}

/// A track timed as another is, `gap` frames after it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Follow {
    /// The other track's mkvmerge ID.
    pub source: usize,
    pub gap: i64,
    /// Over the twins the other track's verdict places.
    pub shared: Shared,
    /// The other track's verdict, `gap` frames later, for this track's events.
    pub verdict: Verdict,
    /// As [`Analysis::each`], for this track's events.
    pub each: Vec<Option<usize>>,
    /// As [`Analysis::unshifted`].
    pub unshifted: Vec<(i64, i64)>,
}

/// What a track's shared lines say about it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Lines {
    /// It has no verdict of its own and takes another track's.
    Follows(Follow),
    /// Its own whole-track verdict is not what its lines shared with `source` say.
    Disagrees { source: usize, says: Verdict },
}

/// What the file's tracks' shared lines say, track by track. Each track is compared with the
/// other tracks that have a verdict, and the one it shares the most times with at an agreed gap
/// is used (on a tie, the smaller gap, then the lower ID). A verdict says nothing of a line it
/// leaves where it is, so only twins the other track's verdict places count and, for a shifted or
/// in-sync track, only its lines its own verdict places. A track with too few lines or an unclear
/// verdict follows it, unless part of the track is flagged at another shift. A shifted or in-sync
/// track is checked against it when that track is shifted or in sync too; a partial one is not
/// checked.
///
/// `tracks`: each track's mkvmerge ID, events and analysis.
pub fn lines_of(video: &Video, tracks: &[(usize, &[Event], &Analysis)]) -> Vec<Option<Lines>> {
    tracks
        .iter()
        .map(|&(id, mine, own)| {
            // A partial track's verdict is not checked against shared lines, and neither is a
            // track flagged for part of its length at another shift: one gap cannot speak for both
            // parts, and following its twins would move the whole track by the shift of whichever
            // part they share. A track torn between two whole-track shifts is one track, and its
            // twins settle which way it points.
            if matches!(own.verdict, Verdict::Partial(_))
                || own.rivals.iter().any(|r| r.span.is_some())
            {
                return None;
            }
            // A track with no verdict of its own places none of its lines: its twins' verdict
            // alone says which of them count.
            let own_places = matches!(own.verdict, Verdict::InSync | Verdict::Shifted(_));
            let (source, theirs, twins, shared, gap) = tracks
                .iter()
                .filter(|&&(other, _, a)| other != id && is_decided(&a.verdict))
                .filter_map(|&(other, events, a)| {
                    let twins = twins(video, mine, events);
                    // A line a verdict leaves where it is sits at a shift that verdict does not
                    // see: neither it nor its twin says anything of the gap between the two
                    // tracks. `follow` still gets every twin: one its source leaves where it is
                    // leaves this track's copy where it is too.
                    let counts = |j: usize, i: usize| {
                        a.each[i].is_some() && (!own_places || own.each[j].is_some())
                    };
                    let placed: Vec<Option<usize>> = twins
                        .iter()
                        .enumerate()
                        .map(|(j, t)| t.filter(|&i| counts(j, i)))
                        .collect();
                    let shared = shared(video, mine, events, &placed);
                    let gap = shared.gap()?;
                    Some((other, a, twins, shared, gap))
                })
                .max_by_key(|(other, _, _, s, gap)| {
                    (
                        s.times,
                        std::cmp::Reverse(gap.abs()),
                        std::cmp::Reverse(*other),
                    )
                })?;
            match (&own.verdict, offset(&theirs.verdict)) {
                (Verdict::TooFew | Verdict::Unclear, _) => {
                    follow(video, source, mine, theirs, &twins, gap, shared).map(Lines::Follows)
                }
                (mine @ (Verdict::InSync | Verdict::Shifted(_)), Some(theirs)) => {
                    let says = super::whole(theirs + gap);
                    (says != *mine).then_some(Lines::Disagrees { source, says })
                }
                _ => None,
            }
        })
        .collect()
}

fn is_decided(v: &Verdict) -> bool {
    matches!(
        v,
        Verdict::InSync | Verdict::Shifted(_) | Verdict::Partial(_)
    )
}

/// A whole-track verdict's offset.
fn offset(v: &Verdict) -> Option<i64> {
    match v {
        Verdict::InSync => Some(0),
        Verdict::Shifted(frames) => Some(*frames),
        _ => None,
    }
}

/// `source`'s verdict for a track whose events are `mine`, `gap` frames after it. That verdict does
/// not see the shift of a line the source leaves where it is, nor of its twin, nor of any line in
/// one of the source's far windows. So a block with a line starting in a far window, `gap` frames
/// on, stays where it is, whatever its twins; any other block goes with its twins' stretch, and
/// stays where it is when its twins do or disagree; a block without twins goes with the stretch it
/// starts in. `None` when no block goes with a stretch.
fn follow(
    video: &Video,
    source: usize,
    mine: &[Event],
    theirs: &Analysis,
    twins: &[Option<usize>],
    gap: i64,
    shared: Shared,
) -> Option<Follow> {
    let whole_track = |frames: i64| Stretch {
        from_ms: None,
        to_ms: None,
        frames: frames + gap,
    };
    let stretches: Vec<Stretch> = match &theirs.verdict {
        Verdict::InSync => vec![whole_track(0)],
        Verdict::Shifted(frames) => vec![whole_track(*frames)],
        Verdict::Partial(stretches) => stretches
            .iter()
            .map(|s| Stretch {
                frames: s.frames + gap,
                ..*s
            })
            .collect(),
        Verdict::TooFew | Verdict::Unclear => return None,
    };
    let blocks = lines::blocks(mine);
    // A line is in the window it starts in by the source's times, `gap` frames earlier. In a far
    // window it stays where it is even when its twin is placed: a twin can sit up to `reach` away,
    // in the next window, and moved with it the line would move by the wrong amount, unreported,
    // where held it is listed as left where it is. In ns as an i128, as a corrupt time near either
    // end of i64 ms is past an i64 in ns; `text::ms` truncates toward 0:00, and a time before 0:00
    // is in the first window either way.
    let far = |i: usize| {
        let ns = i128::from(mine[i].start_ms) * 1_000_000
            - i128::from(gap) * i128::from(video.frame_ns());
        theirs.far.contains(&super::window_of(crate::text::ms(ns)))
    };
    let of: Vec<Option<usize>> = blocks
        .iter()
        .map(|b| {
            if b.events.iter().any(|&i| far(i)) {
                return None;
            }
            let mut theirs_of = b
                .events
                .iter()
                .filter_map(|&i| twins[i])
                .map(|t| theirs.each[t]);
            match theirs_of.next() {
                Some(first) => theirs_of.all(|s| s == first).then_some(first).flatten(),
                None => stretches
                    .iter()
                    .rposition(|s| s.from_ms.is_none_or(|from| from <= b.start_ms)),
            }
        })
        .collect();
    let m = lines::moves(&blocks, &of, mine.len(), &stretches);
    // Every line left where it is: the source says nothing of this track's timing, not that it is
    // in sync.
    if m.each.iter().all(Option::is_none) {
        return None;
    }
    // None of this track's lines in a stretch that moves: the track is in sync.
    let shifts = |k: usize| m.stretches[k].frames != 0;
    let (verdict, each, unshifted) = if !m.each.iter().flatten().any(|&k| shifts(k)) {
        (Verdict::InSync, vec![Some(0); mine.len()], Vec::new())
    } else if let [one] = m.stretches.as_slice() {
        (super::whole(one.frames), m.each, m.unshifted)
    } else {
        (Verdict::Partial(m.stretches), m.each, m.unshifted)
    };
    Some(Follow {
        source,
        gap,
        shared,
        verdict,
        each,
        unshifted,
    })
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct MixedCandidate {
    pub source: usize,
    /// Regional pairs whose endpoint gaps still need confirmation against the fitted grid.
    pub matched_gaps: Vec<(usize, usize, i64)>,
    pub split: MixedSplit,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum MixedSplit {
    Dialogue {
        stretches: [Stretch; 3],
        each: Vec<Option<usize>>,
    },
    FarOpening {
        opening: (i64, i64),
        dialogue: (i64, i64),
        suffix_start: Option<i64>,
        opening_frames: i64,
        dialogue_frames: i64,
    },
}

pub(super) fn mixed_candidate(
    video: &Video,
    tracks: &[(usize, &[Event], &Analysis)],
    index: usize,
    legacy: Option<&Lines>,
) -> Option<MixedCandidate> {
    if !video.judged() || !matches!(legacy, Some(Lines::Disagrees { .. })) {
        return None;
    }
    let &(id, full, _) = tracks.get(index)?;
    let blocks = lines::blocks(full);
    let mut best: Option<MixedCandidate> = None;
    for &(source, companion, _) in tracks.iter().filter(|&&(other, _, _)| other != id) {
        let local =
            |region: &[lines::Block]| Some(wide::local_scan(video, region_events(full, region)));
        let other = |region: &[lines::Block]| {
            Some(wide::local_scan(video, region_events(companion, region)))
        };
        let Some((candidate, _)) =
            mixed_with(video, full, &blocks, source, companion, local, other)
        else {
            continue;
        };
        if let Some(prior) = &best {
            if prior.split != candidate.split {
                return None;
            }
            if prior.source <= source {
                continue;
            }
        }
        best = Some(candidate);
    }
    best
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Match {
    Unmatched,
    Paired(usize),
    Ambiguous,
}

fn strict_twins(video: &Video, track: &[Event], other: &[Event]) -> Vec<Match> {
    let forward = twins(video, track, other);
    let reverse = twins(video, other, track);
    let mine = Namesakes::of(video, track.iter().enumerate());
    let theirs = Namesakes::of(video, other.iter().enumerate());
    let bound = u128::from(reach(video).unsigned_abs());
    let matches: Vec<Match> = track
        .iter()
        .enumerate()
        .map(|(i, e)| {
            let raw = e.raw.as_str();
            let at = frame_index(video, e.start_ms);
            match theirs.within(raw, at, bound) {
                [] => Match::Unmatched,
                // A pair when each is the other's twin and neither track has another namesake
                // within reach of either of the two: the event is itself the one of its track
                // within reach of both, and its twin the one of the other within reach of itself.
                &[(twin_at, j)]
                    if forward[i] == Some(j)
                        && reverse[j] == Some(i)
                        && mine.within(raw, at, bound).len() == 1
                        && mine.within(raw, twin_at, bound).len() == 1
                        && theirs.within(raw, twin_at, bound).len() == 1 =>
                {
                    Match::Paired(j)
                }
                _ => Match::Ambiguous,
            }
        })
        .collect();
    // A same-track namesake may fall outside the other member's reach and have no plausible
    // twin itself. It still belongs to the ambiguity around the pair, not to the dialogue.
    // Those of this track that did find a namesake of the other within reach.
    let in_reach = Namesakes::of(
        video,
        track
            .iter()
            .enumerate()
            .filter(|&(k, _)| matches[k] != Match::Unmatched),
    );
    matches
        .iter()
        .zip(track)
        .map(|(&found, e)| {
            let at = frame_index(video, e.start_ms);
            if found == Match::Unmatched
                && theirs.has(&e.raw)
                && !in_reach.within(&e.raw, at, bound).is_empty()
            {
                Match::Ambiguous
            } else {
                found
            }
        })
        .collect()
}

fn readable(event: &Event) -> bool {
    !event.text.trim().is_empty()
}

/// Whether a block is shared. An unknown or interleaved block cannot mark either side of a split.
fn shared_block(full: &[Event], block: &lines::Block, matches: &[Match]) -> Option<bool> {
    let members = &block.events;
    if members.iter().any(|&i| matches[i] == Match::Ambiguous) {
        return None;
    }
    let mut text = members.iter().copied().filter(|&i| readable(&full[i]));
    let first = text.next()?;
    let shared = matches!(matches[first], Match::Paired(_));
    if shared {
        text.all(|i| matches!(matches[i], Match::Paired(_)))
            .then_some(true)
    } else {
        members
            .iter()
            .all(|&i| matches[i] == Match::Unmatched && !full[i].karaoke)
            .then_some(false)
    }
}

fn region_events<'a>(
    events: &'a [Event],
    blocks: &'a [lines::Block],
) -> impl Iterator<Item = &'a Event> {
    blocks
        .iter()
        .flat_map(|b| b.events.iter().map(|&i| &events[i]))
}

fn hull(blocks: &[lines::Block]) -> (i64, i64) {
    (blocks[0].start_ms, blocks[blocks.len() - 1].end_ms)
}

struct PairedRegion<'a> {
    gap: i64,
    pairs: Vec<(usize, usize, i64)>,
    companion: &'a [lines::Block],
}

fn paired_region<'a>(
    video: &Video,
    full: &[Event],
    blocks: &[lines::Block],
    matches: &[Match],
    companion: &[Event],
    companion_blocks: &'a [lines::Block],
) -> Option<PairedRegion<'a>> {
    let mut pairs = Vec::new();
    let mut lines = HashSet::new();
    let mut frames = HashSet::new();
    let (mut from, mut to) = (i64::MAX, i64::MIN);
    let mut agreed = None;
    for &i in blocks.iter().flat_map(|b| &b.events) {
        let Match::Paired(j) = matches[i] else {
            continue;
        };
        let (a, b) = (&full[i], &companion[j]);
        from = from.min(b.start_ms);
        to = to.max(b.end_ms);
        let bears_text = readable(a);
        if bears_text {
            lines.insert(&a.raw);
        }
        for (a, b) in [(a.start_ms, b.start_ms), (a.end_ms, b.end_ms)] {
            let a = frame_index(video, a);
            let gap = i64::try_from(a - frame_index(video, b)).ok()?;
            if *agreed.get_or_insert(gap) != gap {
                return None;
            }
            if bears_text {
                frames.insert(a);
            }
        }
        pairs.push((i, j, agreed?));
    }
    if lines.len() < 5 || frames.len() < super::MIN_AT_OFFSET {
        return None;
    }
    let start = companion_blocks.partition_point(|b| b.end_ms < from);
    let end = companion_blocks.partition_point(|b| b.start_ms <= to);
    let inside = companion_blocks.get(start..end)?;
    if inside.first()?.start_ms < from || inside.last()?.end_ms > to {
        return None;
    }
    Some(PairedRegion {
        gap: agreed?,
        pairs,
        companion: inside,
    })
}

fn windows_agree(scan: &wide::LocalScan, shift: i64) -> bool {
    scan.windows.iter().all(|peak| match *peak {
        wide::LocalPeak::Weak => true,
        wide::LocalPeak::Ambiguous => false,
        wide::LocalPeak::Decided(local, _) => local == shift,
    })
}

fn held_in_sync(
    own: &wide::LocalScan,
    paired: &PairedRegion<'_>,
    other: &impl Fn(&[lines::Block]) -> Option<wide::LocalScan>,
) -> bool {
    match own.peak {
        wide::LocalPeak::Decided(0, _) => windows_agree(own, 0),
        wide::LocalPeak::Weak if paired.gap == 0 && windows_agree(own, 0) => {
            other(paired.companion).is_some_and(|scan| {
                matches!(scan.peak, wide::LocalPeak::Decided(0, _)) && windows_agree(&scan, 0)
            })
        }
        _ => false,
    }
}

struct MixedRegions<'a> {
    before: Option<&'a [lines::Block]>,
    opening: &'a [lines::Block],
    dialogue: &'a [lines::Block],
    suffix: Option<&'a [lines::Block]>,
}

fn mixed_regions<'a>(
    full: &[Event],
    blocks: &'a [lines::Block],
    matches: &[Match],
) -> Option<MixedRegions<'a>> {
    let shared: Vec<bool> = blocks
        .iter()
        .map(|block| shared_block(full, block, matches))
        .collect::<Option<_>>()?;
    let mut at = 0;
    let runs: Vec<_> = shared
        .chunk_by(|a, b| a == b)
        .map(|run| {
            let range = at..at + run.len();
            at = range.end;
            (run[0], &blocks[range])
        })
        .collect();
    let (before, runs) = match runs.as_slice() {
        [(false, first), rest @ ..] => (Some(*first), rest),
        rest => (None, rest),
    };
    let (opening, dialogue, suffix) = match runs {
        [(true, opening), (false, dialogue), (true, suffix)] => {
            (*opening, *dialogue, Some(*suffix))
        }
        [(true, opening), (false, dialogue)] => (*opening, *dialogue, None),
        _ => return None,
    };
    Some(MixedRegions {
        before,
        opening,
        dialogue,
        suffix,
    })
}

/// Repeat the regional decisions for the provisional companion with complete fitted-grid evidence.
pub(super) fn confirm_mixed(
    video: &Video,
    candidate: &MixedCandidate,
    full: &[Event],
    companion: &[Event],
    local: impl Fn(&[lines::Block]) -> Option<wide::LocalScan>,
    other: impl Fn(&[lines::Block]) -> Option<wide::LocalScan>,
) -> Option<wide::LocalScan> {
    let (confirmed, dialogue) = mixed_with(
        video,
        full,
        &lines::blocks(full),
        candidate.source,
        companion,
        local,
        other,
    )?;
    (&confirmed == candidate).then_some(dialogue)
}

fn mixed_with(
    video: &Video,
    full: &[Event],
    blocks: &[lines::Block],
    source: usize,
    companion: &[Event],
    local: impl Fn(&[lines::Block]) -> Option<wide::LocalScan>,
    other: impl Fn(&[lines::Block]) -> Option<wide::LocalScan>,
) -> Option<(MixedCandidate, wide::LocalScan)> {
    let matches = strict_twins(video, full, companion);
    let MixedRegions {
        before,
        opening,
        dialogue,
        suffix,
    } = mixed_regions(full, blocks, &matches)?;
    let companion_blocks = lines::blocks(companion);
    let pair = |region| paired_region(video, full, region, &matches, companion, &companion_blocks);
    let opening_pair = pair(opening)?;
    let opening_scan = local(opening)?;
    let dialogue_scan = local(dialogue)?;
    let (dialogue_frames, _) = dialogue_scan.peak.decision()?;
    let suffix_pair = if let Some(suffix) = suffix {
        let paired = pair(suffix)?;
        if !held_in_sync(&local(suffix)?, &paired, &other) {
            return None;
        }
        Some(paired)
    } else {
        None
    };

    let split = if let Some(suffix) = suffix.filter(|_| {
        before.is_none()
            && (1..=MAX_OFFSET).contains(&dialogue_frames)
            && held_in_sync(&opening_scan, &opening_pair, &other)
    }) {
        let (first, second) = dialogue.split_at(dialogue.len() / 2);
        let agrees = |region| {
            local(region)
                .and_then(|scan| scan.peak.decision())
                .is_some_and(|(s, _)| s == dialogue_frames)
        };
        if !agrees(first) || !agrees(second) || !windows_agree(&dialogue_scan, dialogue_frames) {
            return None;
        }
        dialogue_split(full.len(), [opening, dialogue, suffix], dialogue_frames)
    } else {
        let (opening_frames, opening_hits) = opening_scan.peak.decision()?;
        let opening = hull(opening);
        if opening_hits < 2 * super::MIN_AT_OFFSET
            || opening_frames.abs() <= MAX_OFFSET
            || opening_frames.abs_diff(dialogue_frames) <= MAX_OFFSET.unsigned_abs()
            || i128::from(opening.1) - i128::from(opening.0) >= i128::from(super::WINDOW_MS)
            || !windows_agree(&opening_scan, opening_frames)
            || !windows_agree(&dialogue_scan, dialogue_frames)
        {
            return None;
        }
        if let Some(region) = before {
            let scan = local(region)?;
            if scan.peak.decision()?.0 != dialogue_frames || !windows_agree(&scan, dialogue_frames)
            {
                return None;
            }
        }
        let companion_scan = other(opening_pair.companion)?;
        let (other_frames, _) = companion_scan.peak.decision()?;
        if opening_frames != other_frames + opening_pair.gap
            || !windows_agree(&companion_scan, other_frames)
        {
            return None;
        }
        MixedSplit::FarOpening {
            opening,
            dialogue: hull(dialogue),
            suffix_start: suffix.map(|blocks| hull(blocks).0),
            opening_frames,
            dialogue_frames,
        }
    };

    let mut matched_gaps = opening_pair.pairs;
    if let Some(paired) = suffix_pair {
        matched_gaps.extend(paired.pairs);
    }
    Some((
        MixedCandidate {
            source,
            matched_gaps,
            split,
        },
        dialogue_scan,
    ))
}

fn dialogue_split(events: usize, regions: [&[lines::Block]; 3], frames: i64) -> MixedSplit {
    let mut each = vec![None; events];
    for (k, region) in regions.into_iter().enumerate() {
        for &i in region.iter().flat_map(|b| &b.events) {
            each[i] = Some(k);
        }
    }
    let mut stretches = regions.map(|region| {
        let (from, to) = hull(region);
        Stretch {
            from_ms: Some(from),
            to_ms: Some(to),
            frames: 0,
        }
    });
    stretches[0].from_ms = None;
    stretches[1].frames = frames;
    MixedSplit::Dialogue { stretches, each }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::timing::synthetic;
    use crate::timing::wide::Hits;
    use crate::timing::{OFFSETS, analyse};

    /// 25 fps, a keyframe every 2 s.
    fn video() -> Video {
        Video::unjudged(40_000_000, (0..=900).map(|i| i * 2_000_000_000).collect())
    }

    /// [`video`], scanned wide: twins are looked for up to ten seconds apart.
    fn judged() -> Video {
        Video::all_cuts(40_000_000, video().keyframes_ns().to_vec())
    }

    fn event(text: &str, start_ms: i64, end_ms: i64) -> Event {
        Event {
            track: 0,
            start_ms,
            end_ms,
            layer: "0".into(),
            style: "Sign".into(),
            text: text.into(),
            pos: None,
            karaoke: false,
            raw: format!("0,Sign,,0,0,0,,{text}"),
        }
    }

    /// `n` signs, one every 10 s, each 3 s long, `frames` frames after those of `signs(n, 0)`.
    fn signs(n: i64, frames: i64) -> Vec<Event> {
        (0..n)
            .map(|i| {
                let start = i * 10_000 + 500 + frames * 40;
                event(&format!("Sign {i}"), start, start + 3000)
            })
            .collect()
    }

    /// `twins` as it was first written, passing over every namesake of an event: what the ranges
    /// found by bisection must agree with.
    fn twins_by_scan(video: &Video, track: &[Event], other: &[Event]) -> Vec<Option<usize>> {
        let bounds = [MAX_OFFSET, reach(video)].map(|b| u128::from(b.unsigned_abs()));
        let by_raw = namesakes_by_scan(other);
        track
            .iter()
            .map(|e| {
                let at = frame_index(video, e.start_ms);
                let namesakes = by_raw.get(e.raw.as_str())?;
                let apart = |i: usize| (frame_index(video, other[i].start_ms) - at).unsigned_abs();
                bounds
                    .iter()
                    .find_map(|&bound| {
                        let mut near = namesakes.iter().copied().filter(|&i| apart(i) <= bound);
                        let one = near.next()?;
                        Some(near.next().is_none().then_some(one))
                    })
                    .flatten()
            })
            .collect()
    }

    fn namesakes_by_scan(events: &[Event]) -> HashMap<&str, Vec<usize>> {
        let mut by_raw: HashMap<&str, Vec<usize>> = HashMap::new();
        for (i, e) in events.iter().enumerate() {
            by_raw.entry(e.raw.as_str()).or_default().push(i);
        }
        by_raw
    }

    /// `strict_twins` as it was first written, over [`twins_by_scan`].
    fn strict_twins_by_scan(video: &Video, track: &[Event], other: &[Event]) -> Vec<Match> {
        let forward = twins_by_scan(video, track, other);
        let reverse = twins_by_scan(video, other, track);
        let mine = namesakes_by_scan(track);
        let theirs = namesakes_by_scan(other);
        let bound = u128::from(reach(video).unsigned_abs());
        let near = |a: &Event, b: &Event| {
            (frame_index(video, a.start_ms) - frame_index(video, b.start_ms)).unsigned_abs()
                <= bound
        };
        let matches: Vec<Match> = track
            .iter()
            .enumerate()
            .map(|(i, e)| {
                let mut possible = theirs
                    .get(e.raw.as_str())
                    .into_iter()
                    .flatten()
                    .copied()
                    .filter(|&j| near(e, &other[j]));
                let Some(j) = possible.next() else {
                    return Match::Unmatched;
                };
                if possible.next().is_none()
                    && forward[i] == Some(j)
                    && reverse[j] == Some(i)
                    && mine[e.raw.as_str()]
                        .iter()
                        .all(|&k| k == i || (!near(&track[k], e) && !near(&track[k], &other[j])))
                    && theirs[e.raw.as_str()]
                        .iter()
                        .all(|&k| k == j || !near(&other[k], &other[j]))
                {
                    Match::Paired(j)
                } else {
                    Match::Ambiguous
                }
            })
            .collect();
        // A same-track namesake may fall outside the other member's reach and have no plausible
        // twin itself. It still belongs to the ambiguity around the pair, not to the dialogue.
        matches
            .iter()
            .enumerate()
            .map(|(i, &matched)| {
                let e = &track[i];
                if matched == Match::Unmatched
                    && theirs.contains_key(e.raw.as_str())
                    && mine[e.raw.as_str()]
                        .iter()
                        .any(|&k| matches[k] != Match::Unmatched && near(e, &track[k]))
                {
                    Match::Ambiguous
                } else {
                    matched
                }
            })
            .collect()
    }

    /// Tracks of a few texts repeated at random around a few moments, so that an event has no
    /// namesake, one, or several within each bound, in its own track and in the other.
    fn repeats(state: &mut u64, video: &Video) -> Vec<Event> {
        let mut next = |below: u64| {
            *state ^= *state << 13;
            *state ^= *state >> 7;
            *state ^= *state << 17;
            *state % below
        };
        let reach = u64::try_from(reach(video)).unwrap();
        (0..next(9))
            .map(|_| {
                // A moment, then a step from it as long as either bound, or just past one.
                let moment = [50, 50 + reach + 2, 3000][usize::try_from(next(3)).unwrap()];
                let step = [0, 1, 3, 4, reach, reach + 1][usize::try_from(next(6)).unwrap()];
                let frame = i64::try_from(moment + step * next(3)).unwrap();
                // On the frame's first millisecond or its last.
                let start = frame * 40 + [0, 39][usize::try_from(next(2)).unwrap()];
                let text = ["Sign", "Song"][usize::try_from(next(2)).unwrap()];
                event(text, start, start + 40)
            })
            .collect()
    }

    #[test]
    fn twins_found_by_bisection_are_those_found_by_scanning_every_namesake() {
        let mut state = 0x9E37_79B9_7F4A_7C15_u64;
        let (mut paired, mut ambiguous, mut unmatched, mut twinned, mut alone) = (0, 0, 0, 0, 0);
        for case in 0..6000 {
            let video = if case % 2 == 0 { video() } else { judged() };
            let mine = repeats(&mut state, &video);
            let theirs = repeats(&mut state, &video);

            let found = twins(&video, &mine, &theirs);
            assert_eq!(
                found,
                twins_by_scan(&video, &mine, &theirs),
                "case {case}: {mine:?} against {theirs:?}"
            );
            let strict = strict_twins(&video, &mine, &theirs);
            assert!(
                strict == strict_twins_by_scan(&video, &mine, &theirs),
                "case {case}: {mine:?} against {theirs:?}"
            );

            twinned += found.iter().flatten().count();
            alone += found.iter().filter(|t| t.is_none()).count();
            for m in strict {
                match m {
                    Match::Paired(_) => paired += 1,
                    Match::Ambiguous => ambiguous += 1,
                    Match::Unmatched => unmatched += 1,
                }
            }
        }
        // Every answer came up often, or the cases above would prove little.
        for seen in [paired, ambiguous, unmatched, twinned, alone] {
            assert!(
                seen > 500,
                "{paired} {ambiguous} {unmatched} {twinned} {alone}"
            );
        }
    }

    #[test]
    fn a_line_repeated_thousands_of_times_is_twinned_without_scanning_them_all() {
        // One sign, written the same on each of 20,000 frames in both tracks, two frames apart.
        let on_each_frame = |from: i64| -> Vec<Event> {
            (0..20_000)
                .map(|i| event("Sign", (from + i) * 40, (from + i + 1) * 40))
                .collect()
        };
        let (mine, theirs) = (on_each_frame(0), on_each_frame(2));
        for video in [video(), judged()] {
            // Each has its neighbours within reach as well as itself: no twin, and no pair.
            assert!(twins(&video, &mine, &theirs).iter().all(Option::is_none));
            assert!(
                strict_twins(&video, &mine, &theirs)
                    .iter()
                    .all(|&m| m == Match::Ambiguous)
            );
        }
    }

    const MIXED_FRAME_NS: u64 = 40_000_000;

    fn mixed_cuts() -> Vec<i64> {
        synthetic::cuts(160)
            .into_iter()
            .map(|f| f * 4 / 5)
            .collect()
    }

    fn mixed_video(frames: &[i64]) -> Video {
        Video::new(
            MIXED_FRAME_NS,
            frames.iter().copied().map(mixed_ns).collect(),
        )
    }

    fn mixed_ns(frame: i64) -> u64 {
        u64::try_from(frame).unwrap() * MIXED_FRAME_NS
    }

    fn mixed_region(name: &str, frames: &[i64], late: i64) -> Vec<Event> {
        let (pairs, []) = frames.as_chunks::<2>() else {
            panic!("fixture needs a cut at both endpoints");
        };
        pairs
            .iter()
            .map(|&[from, to]| {
                synthetic::event(
                    name,
                    (from + late) * 40,
                    (to + late) * 40,
                    &format!("{name} {from}"),
                )
            })
            .collect()
    }

    fn mixed_action(
        cuts: &[i64],
        prefix: &[Event],
        other_prefix: &[Event],
    ) -> (Vec<Event>, Vec<Event>) {
        let dialogue = mixed_region("Dialogue", &cuts[22..70], 2);
        let suffix = mixed_region("Suffix", &cuts[71..81], 0);
        (
            [prefix, &dialogue, &suffix].concat(),
            [other_prefix, &suffix].concat(),
        )
    }

    fn mixed_legacy(
        video: &Video,
        full: &[Event],
        other: &[Event],
    ) -> (Analysis, Analysis, Option<Lines>) {
        let a = analyse(video, full);
        let b = analyse(video, other);
        let legacy = lines_of(video, &[(3, full, &a), (5, other, &b)]).remove(0);
        (a, b, legacy)
    }

    fn mixed_conflict(
        video: &Video,
        full: &[Event],
        other: &[Event],
        own: i64,
        says: i64,
    ) -> Option<MixedCandidate> {
        let (a, b, legacy) = mixed_legacy(video, full, other);
        assert_eq!(a.verdict, super::super::whole(own), "{a:?}");
        assert_eq!(b.verdict, Verdict::InSync, "{b:?}");
        assert_eq!(
            legacy,
            Some(Lines::Disagrees {
                source: 5,
                says: super::super::whole(says),
            })
        );
        mixed_candidate(video, &[(3, full, &a), (5, other, &b)], 0, legacy.as_ref())
    }

    #[test]
    fn mixed_dialogue_is_local_even_within_one_window() {
        let cuts = mixed_cuts();
        let video = mixed_video(&cuts);
        assert!(video.judged() && video.forced_gaps().is_empty());
        let prefix = mixed_region("Prefix", &cuts[..12], 0);
        let (full, other) = mixed_action(&cuts, &prefix, &prefix);
        // The paired prefix can also be held when only the companion has cut-timed lines there.
        let mut weak = mixed_region("Prefix", &cuts[..12], 0);
        for (pad, e) in (11..).zip(&mut weak) {
            e.start_ms -= pad * 40;
            e.end_ms += (pad + 1) * 40;
        }
        let other_prefix = [&weak[..], &mixed_region("Companion only", &cuts[..12], 0)].concat();
        let (weak_full, weak_other) = mixed_action(&cuts, &weak, &other_prefix);
        assert_eq!(wide::local_scan(&video, &weak).peak, wide::LocalPeak::Weak);
        assert_eq!(
            wide::local_scan(&video, &other_prefix).peak,
            wide::LocalPeak::Decided(0, 12)
        );

        let cases = [(full, other), (weak_full, weak_other)].map(|(full, other)| {
            assert!(full.iter().all(|e| (0..180_000).contains(&e.end_ms)));
            let result = mixed_conflict(&video, &full, &other, 2, 0);
            (full, result)
        });
        for (full, result) in cases {
            let result = result.expect("local dialogue should resolve the legacy disagreement");
            assert_eq!(result.source, 5);
            let MixedSplit::Dialogue { stretches, each } = result.split else {
                panic!("{result:?}");
            };
            assert_eq!(stretches.map(|s| s.frames), [0, 2, 0]);
            assert_eq!(
                stretches.map(|s| s.from_ms),
                [None, Some(cuts[22] * 40 + 80), Some(cuts[71] * 40)]
            );
            assert_eq!(
                stretches.map(|s| s.to_ms),
                [
                    Some(full[5].end_ms),
                    Some(cuts[69] * 40 + 80),
                    Some(cuts[80] * 40)
                ]
            );
            assert_eq!(
                each,
                [vec![Some(0); 6], vec![Some(1); 24], vec![Some(2); 5]].concat()
            );
        }
    }

    #[test]
    fn mixed_far_openings_are_local_diagnostics() {
        let cuts = mixed_cuts();
        let video = mixed_video(&cuts);
        assert!(video.judged() && video.forced_gaps().is_empty());
        let cases = [(-7, -2, 0), (-5, -1, 10), (-6, -1, 0)].map(|(opening, dialogue, before)| {
            let on = mixed_region("Opening", &cuts[before..before + 20], 0);
            let early = mixed_region("Opening", &cuts[before..before + 20], opening);
            let pre = mixed_region("Pre-dialogue", &cuts[..before], dialogue);
            let post = mixed_region("Dialogue", &cuts[before + 21..before + 65], dialogue);
            let full = [&pre[..], &early, &post].concat();
            assert!(full.iter().all(|e| (0..180_000).contains(&e.end_ms)));
            (
                mixed_conflict(&video, &full, &on, dialogue, opening),
                MixedSplit::FarOpening {
                    opening: (early[0].start_ms, early.last().unwrap().end_ms),
                    dialogue: (post[0].start_ms, post.last().unwrap().end_ms),
                    suffix_start: None,
                    opening_frames: opening,
                    dialogue_frames: dialogue,
                },
                (0..10)
                    .map(|i| (before / 2 + i, i, opening))
                    .collect::<Vec<_>>(),
            )
        });

        let on = mixed_region("Opening", &cuts[..22], 0);
        let early = mixed_region("Opening", &cuts[..22], -7);
        let dialogue = mixed_region("Dialogue", &cuts[24..48], -2);
        let full = [&early[..], &dialogue].concat();
        let (a, b, legacy) = mixed_legacy(&video, &full, &on);
        let Some(Lines::Follows(follow)) = &legacy else {
            panic!("{a:?} {b:?} {legacy:?}");
        };
        assert_eq!(follow.verdict, Verdict::Shifted(-7));
        assert_eq!(
            mixed_candidate(&video, &[(3, &full, &a), (5, &on, &b)], 0, legacy.as_ref()),
            None
        );
        for (result, split, gaps) in cases {
            let result =
                result.expect("the local far opening should explain the legacy disagreement");
            assert_eq!(result.split, split);
            assert_eq!(result.matched_gaps, gaps);
        }
    }

    fn mixed_abstains(video: &Video, full: &[Event], other: &[Event], case: &str) {
        let (a, b, legacy) = mixed_legacy(video, full, other);
        assert_eq!(a.verdict, Verdict::Shifted(2), "{case}: {a:?}");
        assert_eq!(b.verdict, Verdict::InSync, "{case}: {b:?}");
        assert_eq!(
            legacy,
            Some(Lines::Disagrees {
                source: 5,
                says: Verdict::InSync
            }),
            "{case}"
        );
        assert_eq!(
            mixed_candidate(video, &[(3, full, &a), (5, other, &b)], 0, legacy.as_ref()),
            None,
            "{case}"
        );
    }

    #[test]
    fn mixed_needs_one_to_one_matches_and_picture_evidence() {
        let cuts = mixed_cuts();
        let video = mixed_video(&cuts);
        let prefix = mixed_region("Prefix", &[&cuts[..10], &cuts[18..20]].concat(), 0);
        let (full, other) = mixed_action(&cuts, &prefix, &prefix);

        let mut one_way = full.clone();
        one_way.push(full[0].clone());
        assert_eq!(twins(&video, &one_way, &other)[0], Some(0));
        assert_eq!(twins(&video, &other, &one_way)[0], None);
        mixed_abstains(&video, &one_way, &other, "one-way twin");

        let mut namesakes = other.clone();
        let repeat = &prefix[5];
        namesakes.push(Event {
            start_ms: full[6].start_ms,
            end_ms: full[6].start_ms + 40,
            ..repeat.clone()
        });
        assert_eq!(twins(&video, &full, &namesakes)[5], Some(5));
        assert!((namesakes.last().unwrap().start_ms - repeat.start_ms) <= wide::REACH_MS);
        mixed_abstains(&video, &full, &namesakes, "repeat beyond the near bound");

        let mut touching = full.clone();
        touching[5].end_ms = touching[6].start_ms;
        let mut touched = other.clone();
        touched[5].end_ms = touching[6].start_ms;
        mixed_abstains(&video, &touching, &touched, "touching dialogue and shared");

        let mut straddling = other.clone();
        straddling.push(synthetic::event(
            "Companion only",
            prefix[0].start_ms - 40,
            prefix[0].start_ms + 40,
            "Crosses the matched hull",
        ));
        mixed_abstains(
            &video,
            &full,
            &straddling,
            "companion block straddles its hull",
        );

        let mut mixed_gaps = other.clone();
        mixed_gaps[0].end_ms += 40;
        mixed_abstains(
            &video,
            &full,
            &mixed_gaps,
            "different gaps within one region",
        );

        let beat: Vec<_> = (0..6)
            .map(|i| {
                let start = 11_000 + 2_380 * i;
                synthetic::event("Beat", start, start + 810, &format!("Beat {i}"))
            })
            .collect();
        assert_eq!(wide::local_scan(&video, &beat).peak, wide::LocalPeak::Weak);
        let (beat_full, beat_other) = mixed_action(&cuts, &beat, &beat);
        mixed_abstains(
            &video,
            &beat_full,
            &beat_other,
            "a song sharing no cut proof",
        );

        let competing = [
            mixed_region("Prefix", &cuts[..10], 0),
            mixed_region("Prefix", &cuts[10..20], 1),
        ]
        .concat();
        assert_eq!(
            wide::local_scan(&video, &competing).peak,
            wide::LocalPeak::Ambiguous
        );
        let (ambiguous_full, ambiguous_other) = mixed_action(&cuts, &competing, &competing);
        mixed_abstains(
            &video,
            &ambiguous_full,
            &ambiguous_other,
            "comparable adjacent peaks",
        );

        let mut crowded: Vec<_> = (0..10)
            .map(|i| {
                let ms = cuts[2] * 40 - i;
                let mut e = synthetic::event("Layered", ms, ms + 640, &format!("Layered {i}"));
                e.layer = i.to_string();
                e
            })
            .collect();
        assert_eq!(wide::scan(&video, &crowded).hits.get(&0), Some(&10));
        assert_eq!(
            wide::local_scan(&video, &crowded).peak,
            wide::LocalPeak::Weak
        );
        crowded.extend(beat);
        let (crowded_full, crowded_other) = mixed_action(&cuts, &crowded, &crowded);
        mixed_abstains(
            &video,
            &crowded_full,
            &crowded_other,
            "layered votes on one cut",
        );
    }

    #[test]
    fn mixed_companions_must_agree_on_the_scope() {
        let cuts = mixed_cuts();
        let video = mixed_video(&cuts);
        let prefix = mixed_region("Prefix", &cuts[..12], 0);
        let (mut full, other) = mixed_action(&cuts, &prefix, &prefix);
        let boundary = synthetic::event(
            "Boundary",
            cuts[15] * 40 + 500,
            cuts[15] * 40 + 800,
            "A sign",
        );
        full.push(boundary.clone());
        let mut more = other.clone();
        more.push(boundary);
        let a = analyse(&video, &full);
        let b = analyse(&video, &other);
        let c = analyse(&video, &more);
        assert_eq!(a.verdict, Verdict::Shifted(2));
        assert_eq!(b.verdict, Verdict::InSync);
        assert_eq!(c.verdict, Verdict::InSync);
        let full = (3, full.as_slice(), &a);
        let other = (5, other.as_slice(), &b);
        let more = (7, more.as_slice(), &c);
        let candidate = |tracks: &[(usize, &[Event], &Analysis)], source| {
            let legacy = &lines_of(&video, tracks)[0];
            assert_eq!(
                *legacy,
                Some(Lines::Disagrees {
                    source,
                    says: Verdict::InSync
                })
            );
            mixed_candidate(&video, tracks, 0, legacy.as_ref())
        };
        let twin = candidate(&[full, other, (2, other.1, &b)], 2)
            .expect("equivalent evidence should keep the candidate");
        assert_eq!(twin.source, 2);
        let distinct = candidate(&[full, more], 7)
            .expect("the boundary line can instead be held with its twin");
        assert_ne!(twin.split, distinct.split);
        assert_eq!(candidate(&[full, other, more], 7), None);

        // A stronger, concordant companion removes the legacy conflict even though the
        // same regional evidence is still available from the other track.
        let tracks = [full, other, (1, full.1, &a)];
        let legacy = &lines_of(&video, &tracks)[0];
        assert_eq!(*legacy, None);
        assert_eq!(mixed_candidate(&video, &tracks, 0, legacy.as_ref()), None);
    }

    #[test]
    fn mixed_action_vetoes_a_contrary_window_even_when_its_style_is_diffuse_elsewhere() {
        let cuts = mixed_cuts();
        let second: Vec<_> = cuts.iter().map(|&f| f + 4500).collect();
        let third: Vec<_> = cuts.iter().map(|&f| f + 9000).collect();
        let video = mixed_video(&[&cuts[..81], &second[..81], &third[..81]].concat());
        assert!(video.judged() && video.forced_gaps().is_empty());
        let prefix = mixed_region("Prefix", &cuts[..12], 0);
        let suffix = mixed_region("Suffix", &third[71..81], 0);
        let other = [&prefix[..], &suffix].concat();
        let late = [
            mixed_region("Late", &cuts[22..70], 2),
            mixed_region("Late", &third[22..70], 2),
        ]
        .concat();
        let mut diffuse = [
            mixed_region("Other dialogue", &cuts[22..70], 0),
            mixed_region("Other dialogue", &third[22..70], 0),
        ]
        .concat();
        for (late, event) in (-3..=3).cycle().zip(&mut diffuse) {
            event.start_ms += late * 40;
            event.end_ms += late * 40;
        }
        let contrary = mixed_region("Other dialogue", &second[22..34], 1);
        assert!(
            wide::scan(&video, &[&diffuse[..], &contrary].concat())
                .hits
                .is_empty(),
            "the conflicting style should be filtered out of the regional total"
        );
        assert_eq!(
            wide::local_scan(&video, &contrary).peak,
            wide::LocalPeak::Decided(1, 12)
        );
        let dialogue = [&late[..], &diffuse, &contrary].concat();
        let blocks = lines::blocks(&dialogue);
        let (first, second) = blocks.split_at(blocks.len() / 2);
        for region in [&blocks[..], first, second] {
            assert!(matches!(
                wide::local_scan(&video, region_events(&dialogue, region)).peak,
                wide::LocalPeak::Decided(2, _)
            ));
        }
        let control = [&prefix[..], &late, &diffuse, &suffix].concat();
        assert!(mixed_conflict(&video, &control, &other, 2, 0).is_some());
        let full = [&prefix[..], &dialogue, &suffix].concat();
        mixed_abstains(&video, &full, &other, "locally contrary window");
    }

    #[test]
    fn mixed_window_pools_sparse_votes_from_regionally_timed_styles() {
        let cuts = mixed_cuts();
        let second: Vec<_> = cuts.iter().map(|&f| f + 4500).collect();
        let video = mixed_video(&[&cuts[..61], &second[..61]].concat());
        assert!(video.judged() && video.forced_gaps().is_empty());
        let first_style = [
            mixed_region("A", &cuts[..12], 2),
            mixed_region("A", &second[..6], 1),
        ]
        .concat();
        let second_style = [
            mixed_region("B", &cuts[12..24], 2),
            mixed_region("B", &second[6..12], 1),
        ]
        .concat();
        for style in [&first_style, &second_style] {
            assert_eq!(
                wide::local_scan(&video, style).peak,
                wide::LocalPeak::Decided(2, 12)
            );
            assert_eq!(
                wide::local_scan(&video, &style[6..]).peak,
                wide::LocalPeak::Weak
            );
        }
        let pooled = wide::local_scan(&video, first_style.iter().chain(&second_style));
        assert_eq!(pooled.peak, wide::LocalPeak::Decided(2, 24));
        assert_eq!(
            pooled.windows,
            [
                wide::LocalPeak::Decided(2, 24),
                wide::LocalPeak::Decided(1, 12)
            ]
        );
        let duplicates = mixed_region("B", &second[..6], 1);
        let overlapping = wide::local_scan(
            &video,
            first_style
                .iter()
                .chain(&second_style[..6])
                .chain(&duplicates),
        );
        assert_eq!(
            overlapping.windows,
            [wide::LocalPeak::Decided(2, 24), wide::LocalPeak::Weak]
        );
    }

    #[test]
    fn mixed_rejects_a_namesake_within_its_own_members_reach() {
        let cuts = mixed_cuts();
        let video = mixed_video(&cuts);
        let on = mixed_region("Opening", &cuts[10..30], 0);
        let early = mixed_region("Opening", &cuts[10..30], -5);
        let pre = mixed_region("Pre-dialogue", &cuts[..10], -1);
        let post = mixed_region("Dialogue", &cuts[31..75], -1);
        let start = early[0].start_ms - 9920;
        let ordinary = synthetic::event("Opening", start, start + 40, "Ordinary repeat");
        let extra = Event {
            start_ms: start - 80,
            end_ms: start - 40,
            ..ordinary.clone()
        };
        let mut full = [&pre[..], &early, &post, &[extra, ordinary]].concat();
        assert!(mixed_conflict(&video, &full, &on, -1, -5).is_some());
        let index = full.len() - 1;
        full[index].raw.clone_from(&early[0].raw);
        full[index].text.clone_from(&early[0].text);
        let legacy_twins = twins(&video, &full, &on);
        assert_eq!(legacy_twins[pre.len()], Some(0));
        assert_eq!(legacy_twins[index], None);
        let (a, b, legacy) = mixed_legacy(&video, &full, &on);
        assert_eq!(a.verdict, Verdict::Shifted(-1));
        assert_eq!(b.verdict, Verdict::InSync);
        assert_eq!(
            legacy,
            Some(Lines::Disagrees {
                source: 5,
                says: Verdict::Shifted(-5)
            })
        );
        assert!(
            mixed_candidate(&video, &[(3, &full, &a), (5, &on, &b)], 0, legacy.as_ref()).is_none(),
            "a shared pair with a nearby namesake cannot anchor a split"
        );
        let strict = strict_twins(&video, &full, &on);
        assert!(strict[pre.len()] == Match::Ambiguous && strict[index] == Match::Ambiguous);
        assert!(strict[index - 1] == Match::Unmatched);
    }

    #[test]
    fn mixed_ignores_forced_keyframes_and_existing_own_fixes() {
        let cuts = mixed_cuts();
        let frames = synthetic::keyframes(&cuts, 26, &[24]);
        let video = mixed_video(&frames);
        assert!(
            video.forced_gaps().contains(&26),
            "{:?}",
            video.forced_gaps()
        );
        let forced: Vec<_> = frames
            .into_iter()
            .filter(|&f| {
                f < cuts[15]
                    && cuts.binary_search(&f).is_err()
                    && video.cuts_ns().binary_search(&mixed_ns(f)).is_err()
            })
            .take(10)
            .collect();
        let alias = mixed_region("Forced", &forced, 0);
        let all = Video::all_cuts(MIXED_FRAME_NS, video.keyframes_ns().to_vec());
        assert_eq!(wide::scan(&all, &alias).hits.get(&0), Some(&10));
        assert!(
            wide::scan(&video, &alias)
                .hits
                .get(&0)
                .copied()
                .unwrap_or(0)
                < 10
        );
        let (full, other) = mixed_action(&cuts, &alias, &alias);
        mixed_abstains(&video, &full, &other, "forced-cut alias");

        let video = mixed_video(&cuts);
        let on = mixed_region("Signs", &cuts[..20], 0);
        for (events, partial) in [
            (mixed_region("Signs", &cuts[..20], 2), false),
            (
                [
                    mixed_region("Signs", &cuts[..20], 2),
                    mixed_region("Late dialogue", &cuts[90..130], 1),
                ]
                .concat(),
                true,
            ),
        ] {
            let (a, b, legacy) = mixed_legacy(&video, &events, &on);
            if partial {
                assert!(matches!(a.verdict, Verdict::Partial(_)), "{a:?}");
            } else {
                assert_eq!(a.verdict, Verdict::Shifted(2));
            }
            assert_eq!(legacy, None);
            assert_eq!(
                mixed_candidate(
                    &video,
                    &[(3, &events, &a), (5, &on, &b)],
                    0,
                    legacy.as_ref()
                ),
                None
            );
        }
    }

    #[test]
    fn a_twin_is_the_one_line_with_the_same_raw_text_within_ten_seconds() {
        let other = [
            event("A", 1000, 2000),
            event("B", 5000, 6000),
            // The same sign on two frames in a row: neither is anyone's only twin.
            event("C", 9000, 9040),
            event("C", 9040, 9080),
            event("E", 30_000, 31_000),
            event("F", 50_000, 51_000),
            event("F", 55_000, 56_000),
        ];
        let track = [
            event("A", 1040, 2040),
            event("B", 5160, 6160),
            event("C", 9040, 9080),
            event("D", 1000, 2000),
            // Eleven seconds from its namesake: too far.
            event("E", 41_000, 42_000),
            // Two namesakes within reach, 2 s and 3 s off: neither is its only twin.
            event("F", 52_000, 53_000),
        ];
        assert_eq!(
            twins(&judged(), &track, &other),
            [Some(0), Some(1), None, None, None, None]
        );
    }

    #[test]
    fn a_namesake_within_three_frames_is_the_twin_however_many_are_within_ten_seconds() {
        let other = [
            // A chorus line sung twice, 6 s apart.
            event("Chorus", 10_000, 12_000),
            event("Chorus", 16_000, 18_000),
            event("Sign", 30_000, 31_000),
            event("Sign", 37_000, 38_000),
        ];
        let track = [
            // A frame after the first chorus line.
            event("Chorus", 10_040, 12_040),
            // 3 s after one sign and 4 s before the other: neither is its only twin.
            event("Sign", 33_000, 34_000),
        ];
        assert_eq!(twins(&judged(), &track, &other), [Some(0), None]);
    }

    #[test]
    fn on_a_clip_too_short_to_scan_wide_a_twin_is_within_three_frames() {
        // 24 frames apart: a clip's track is looked at within 3 frames, a longer video's within
        // ten seconds.
        let other = [event("A", 10_000, 12_000)];
        let track = [event("A", 10_960, 12_960)];
        let (short, long) = (video(), judged());
        assert_eq!(twins(&short, &track, &other), [None]);
        assert_eq!(twins(&long, &track, &other), [Some(0)]);
        // Nor is a pair that far apart counted at its gap.
        assert_eq!(shared(&short, &track, &other, &[Some(0)]).times, 0);
        assert_eq!(shared(&long, &track, &other, &[Some(0)]).at(24), 2);
    }

    #[test]
    fn a_gap_needs_twice_the_times_of_any_other_however_near() {
        let split = Shared {
            times: 249,
            counts: Hits::from([(23, 51), (24, 198)]),
        };
        assert_eq!((split.gap(), split.at(24)), (Some(24), 198));
        let torn = Shared {
            times: 300,
            counts: Hits::from([(0, 150), (24, 150)]),
        };
        assert_eq!(torn.gap(), None);
        // Karaoke timed to the music a frame or three apart in each track.
        let smeared = Shared {
            times: 95,
            counts: Hits::from([(2, 30), (3, 40), (4, 25)]),
        };
        assert_eq!(smeared.gap(), None);
    }

    #[test]
    fn a_track_a_second_after_its_twins_follows_them_and_a_two_frame_verdict_is_blocked() {
        let cuts = synthetic::cuts(500);
        let video = synthetic::yuru(&cuts);
        let late = synthetic::track(&cuts, 24);
        let on = synthetic::track(&cuts, 0);
        let in_sync = analysis(Verdict::InSync, vec![Some(0); on.len()]);
        // With no verdict of its own, it takes the other track's, 24 frames on.
        let unclear = analysis(Verdict::Unclear, vec![None; late.len()]);
        let out = lines_of(&video, &[(3, &late, &unclear), (5, &on, &in_sync)]);
        let Some(Lines::Follows(f)) = &out[0] else {
            panic!("{out:?}")
        };
        assert_eq!(
            (f.source, f.gap, f.verdict.clone()),
            (5, 24, Verdict::Shifted(24))
        );
        // Read as two frames early, its twins say otherwise: no fix.
        let early = analysis(Verdict::Shifted(-2), vec![Some(0); late.len()]);
        let out = lines_of(&video, &[(3, &late, &early), (5, &on, &in_sync)]);
        assert_eq!(
            out[0],
            Some(Lines::Disagrees {
                source: 5,
                says: Verdict::Shifted(24)
            })
        );
    }

    #[test]
    fn a_track_torn_between_two_whole_track_shifts_follows_its_twins() {
        let cuts = synthetic::cuts(500);
        // Every keyframe taken for a cut: a track a second late reads two frames early as well.
        let video = Video::all_cuts(
            synthetic::FRAME_NS,
            synthetic::keyframes_ns(&synthetic::keyframes(&cuts, 26, &[24])),
        );
        let late = synthetic::track(&cuts, 24);
        let on = synthetic::track(&cuts, 0);
        let torn = analyse(&video, &late);
        let &[r] = torn.rivals.as_slice() else {
            panic!("{:?}", torn.rivals);
        };
        assert_eq!(
            (torn.verdict.clone(), r.ours.0, r.theirs.0, r.span),
            (Verdict::Unclear, -2, 24, None)
        );
        // Read off the same keyframes, the twins' own times are unclear too: their verdict is set.
        let in_sync = analysis(Verdict::InSync, vec![Some(0); on.len()]);
        let out = lines_of(&video, &[(3, &late, &torn), (5, &on, &in_sync)]);
        let Some(Lines::Follows(f)) = &out[0] else {
            panic!("{out:?}")
        };
        assert_eq!(
            (f.source, f.gap, f.verdict.clone()),
            (5, 24, Verdict::Shifted(24))
        );
    }

    #[test]
    fn shared_lines_agree_on_a_gap_with_ten_times_and_twice_the_runner_up() {
        let v = video();
        let theirs = signs(5, 0);
        // Five signs a frame later: 10 times at +1.
        let later = signs(5, 1);
        let s = shared(&v, &later, &theirs, &twins(&v, &later, &theirs));
        assert_eq!((s.times, s.at(1), s.gap()), (10, 10, Some(1)));
        // Four of them: 8 times, too few.
        let fewer = signs(4, 1);
        let s = shared(&v, &fewer, &theirs, &twins(&v, &fewer, &theirs));
        assert_eq!((s.times, s.gap()), (8, None));
        // The same signs: gap 0.
        let same = signs(5, 0);
        let s = shared(&v, &same, &theirs, &twins(&v, &same, &theirs));
        assert_eq!(s.gap(), Some(0));
    }

    fn analysis(verdict: Verdict, each: Vec<Option<usize>>) -> Analysis {
        Analysis {
            verdict,
            times: 0,
            pool: [0; OFFSETS],
            windows: 0,
            agreeing: 0,
            styles: Vec::new(),
            frame_ns: 40_000_000,
            each,
            unshifted: Vec::new(),
            far: Vec::new(),
            centre: 0,
            rivals: Vec::new(),
            peaks: Vec::new(),
        }
    }

    #[test]
    fn an_undecided_track_follows_the_track_it_shares_most_with() {
        let v = video();
        let full = signs(20, 0);
        let few = signs(6, 0);
        let thin = signs(20, 0);
        let late = analysis(Verdict::Shifted(1), vec![Some(0); 20]);
        let in_sync = analysis(Verdict::InSync, vec![Some(0); 6]);
        let unclear = analysis(Verdict::Unclear, vec![None; 20]);
        let out = lines_of(
            &v,
            &[(2, &full, &late), (3, &few, &in_sync), (5, &thin, &unclear)],
        );
        // Track 5 shares 40 times with track 2 and 12 with track 3 (both at gap 0): it follows 2.
        let Some(Lines::Follows(f)) = &out[2] else {
            panic!("{out:?}")
        };
        assert_eq!((f.source, f.gap, f.shared.times), (2, 0, 40));
        assert_eq!(f.verdict, Verdict::Shifted(1));
        assert_eq!(f.each, vec![Some(0); 20]);
        // Track 3's own verdict, in sync, is not what its lines shared with track 2 say.
        assert_eq!(
            out[1],
            Some(Lines::Disagrees {
                source: 2,
                says: Verdict::Shifted(1)
            })
        );
        // And track 2's, a frame late, is not what its lines shared with track 3 say: track 5 has
        // no verdict to compare with. Neither track's own verdict stands.
        assert_eq!(
            out[0],
            Some(Lines::Disagrees {
                source: 3,
                says: Verdict::InSync
            })
        );
    }

    #[test]
    fn a_track_a_frame_apart_from_its_source_gets_a_shift_of_its_own() {
        let v = video();
        let full = signs(20, 0);
        let signs_late = signs(20, 1);
        let late = analysis(Verdict::Shifted(1), vec![Some(0); 20]);
        let unclear = analysis(Verdict::TooFew, vec![None; 20]);
        let out = lines_of(&v, &[(5, &full, &late), (6, &signs_late, &unclear)]);
        let Some(Lines::Follows(f)) = &out[1] else {
            panic!("{out:?}")
        };
        assert_eq!((f.gap, f.verdict.clone()), (1, Verdict::Shifted(2)));
    }

    #[test]
    fn off_a_partial_source_a_track_with_no_line_in_a_stretch_that_moves_is_in_sync() {
        let v = video();
        // The source: late to 0:40, in sync after. This track's signs are all after 0:40.
        let full = signs(20, 0);
        let mut each: Vec<Option<usize>> = vec![Some(0); 4];
        each.extend(vec![Some(1); 16]);
        let partial = analysis(
            Verdict::Partial(vec![
                Stretch {
                    from_ms: None,
                    to_ms: Some(33_500),
                    frames: 1,
                },
                Stretch {
                    from_ms: Some(40_500),
                    to_ms: None,
                    frames: 0,
                },
            ]),
            each,
        );
        let thin: Vec<Event> = full[4..].to_vec();
        let unclear = analysis(Verdict::Unclear, vec![None; 16]);
        let out = lines_of(&v, &[(5, &full, &partial), (6, &thin, &unclear)]);
        let Some(Lines::Follows(f)) = &out[1] else {
            panic!("{out:?}")
        };
        assert_eq!(f.verdict, Verdict::InSync);
    }

    #[test]
    fn off_a_partial_source_each_block_goes_with_its_twins_stretch() {
        let v = video();
        // Ten signs late, then ten in sync: the source's stretches end on lines.
        let full = signs(20, 0);
        let mut each: Vec<Option<usize>> = vec![Some(0); 10];
        each.extend(vec![Some(1); 10]);
        // One sign the source left where it was.
        each[15] = None;
        let partial = analysis(
            Verdict::Partial(vec![
                Stretch {
                    from_ms: None,
                    to_ms: Some(93_500),
                    frames: 1,
                },
                Stretch {
                    from_ms: Some(100_500),
                    to_ms: None,
                    frames: 0,
                },
            ]),
            each,
        );
        // This track has the signs and one line of its own at 0:55, between the 6th and 7th.
        let mut thin = full.clone();
        thin.push(event("Own", 55_000, 56_000));
        let unclear = analysis(Verdict::Unclear, vec![None; 21]);
        let out = lines_of(&v, &[(5, &full, &partial), (6, &thin, &unclear)]);
        let Some(Lines::Follows(f)) = &out[1] else {
            panic!("{out:?}")
        };
        assert_eq!(
            f.verdict,
            Verdict::Partial(vec![
                Stretch {
                    from_ms: None,
                    to_ms: Some(93_500),
                    frames: 1,
                },
                Stretch {
                    from_ms: Some(100_500),
                    to_ms: None,
                    frames: 0,
                },
            ])
        );
        let mut want: Vec<Option<usize>> = vec![Some(0); 10];
        want.extend(vec![Some(1); 10]);
        want[15] = None;
        // The line of its own starts in the first stretch.
        want.push(Some(0));
        assert_eq!(f.each, want);
        assert_eq!(f.unshifted, [(150_500, 153_500)]);
    }

    /// `events` a frame late, as [`analyse`] makes it when the wide scan puts the window from 3:00
    /// to 6:00 far from the centre: the lines starting there stay where they are.
    fn late_but_3_to_6(events: &[Event]) -> Analysis {
        let far = |e: &Event| (180_000..360_000).contains(&e.start_ms);
        let each = events.iter().map(|e| (!far(e)).then_some(0)).collect();
        let left: Vec<(i64, i64)> = events
            .iter()
            .filter(|e| far(e))
            .map(|e| (e.start_ms, e.end_ms))
            .collect();
        let mut a = analysis(Verdict::Shifted(1), each);
        a.unshifted = lines::blocks_of(&left)
            .into_iter()
            .map(|b| (b.start_ms, b.end_ms))
            .collect();
        a.far = vec![1];
        a
    }

    #[test]
    fn off_a_shifted_source_a_line_whose_twin_stays_where_it_is_stays_too() {
        let v = video();
        let full = signs(20, 0);
        let late = late_but_3_to_6(&full);
        // This track has the signs and one line of its own at 0:55, between the 6th and 7th.
        let mut thin = full.clone();
        thin.push(event("Own", 55_000, 56_000));
        let unclear = analysis(Verdict::Unclear, vec![None; 21]);
        let out = lines_of(&v, &[(5, &full, &late), (6, &thin, &unclear)]);
        let Some(Lines::Follows(f)) = &out[1] else {
            panic!("{out:?}")
        };
        assert_eq!(f.verdict, Verdict::Shifted(1));
        let mut want = vec![Some(0); 21];
        want[18] = None;
        want[19] = None;
        assert_eq!(f.each, want);
        assert_eq!(f.unshifted, [(180_500, 183_500), (190_500, 193_500)]);
    }

    #[test]
    fn off_a_shifted_source_a_block_whose_twins_disagree_stays_where_it_is() {
        let v = video();
        // A line from 2:55 to 3:05 the source moves, under the 19th sign, which starts after 3:00
        // and stays where it is.
        let mut full = signs(20, 0);
        full.push(event("Long", 175_000, 185_000));
        let late = late_but_3_to_6(&full);
        let thin = full.clone();
        let unclear = analysis(Verdict::Unclear, vec![None; 21]);
        let out = lines_of(&v, &[(5, &full, &late), (6, &thin, &unclear)]);
        let Some(Lines::Follows(f)) = &out[1] else {
            panic!("{out:?}")
        };
        assert_eq!(f.verdict, Verdict::Shifted(1));
        // The two show together: neither moves.
        let mut want = vec![Some(0); 21];
        want[18] = None;
        want[19] = None;
        want[20] = None;
        assert_eq!(f.each, want);
        assert_eq!(f.unshifted, [(175_000, 185_000), (190_500, 193_500)]);
    }

    #[test]
    fn a_track_whose_twins_all_stay_where_they_are_follows_no_one() {
        let v = video();
        let full = signs(40, 0);
        let late = late_but_3_to_6(&full);
        // This track has only the signs from 3:00 to 6:00: its twins say nothing of its timing.
        let thin = full[18..36].to_vec();
        let unclear = analysis(Verdict::Unclear, vec![None; 18]);
        let out = lines_of(&v, &[(5, &full, &late), (6, &thin, &unclear)]);
        assert_eq!(out[1], None);
    }

    #[test]
    fn off_a_shifted_source_a_line_of_its_own_in_a_far_window_stays_where_it_is() {
        let v = video();
        let full = signs(20, 0);
        let late = late_but_3_to_6(&full);
        // This track has the signs and one line of its own at 3:20, after the last sign.
        let mut thin = full.clone();
        thin.push(event("Own", 200_000, 201_000));
        let unclear = analysis(Verdict::Unclear, vec![None; 21]);
        let out = lines_of(&v, &[(5, &full, &late), (6, &thin, &unclear)]);
        let Some(Lines::Follows(f)) = &out[1] else {
            panic!("{out:?}")
        };
        assert_eq!(f.verdict, Verdict::Shifted(1));
        let mut want = vec![Some(0); 21];
        want[18] = None;
        want[19] = None;
        want[20] = None;
        assert_eq!(f.each, want);
        assert_eq!(
            f.unshifted,
            [(180_500, 183_500), (190_500, 193_500), (200_000, 201_000)]
        );
    }

    #[test]
    fn off_an_analysed_source_a_line_of_its_own_in_a_far_window_stays_where_it_is() {
        let cuts = synthetic::cuts(500);
        let video = synthetic::yuru(&cuts);
        // A second late but for shots from 9:00 to 12:00, on the cuts.
        let full = synthetic::track_by(&cuts, |cut| {
            if (540_000..720_000).contains(&synthetic::ms(cut)) {
                0
            } else {
                24
            }
        });
        let late = analyse(&video, &full);
        assert_eq!(
            (late.verdict.clone(), late.far.clone()),
            (Verdict::Shifted(24), vec![3])
        );
        // This track has the lines before 9:00 and one of its own at 10:00.
        let mut thin: Vec<Event> = full
            .iter()
            .filter(|e| e.start_ms < 540_000)
            .cloned()
            .collect();
        let own = thin.len();
        thin.push(event("Own", 600_000, 601_000));
        let unclear = analysis(Verdict::Unclear, vec![None; thin.len()]);
        let out = lines_of(&video, &[(5, &full, &late), (6, &thin, &unclear)]);
        let Some(Lines::Follows(f)) = &out[1] else {
            panic!("{out:?}")
        };
        assert_eq!(f.verdict, Verdict::Shifted(24));
        let mut want = vec![Some(0); thin.len()];
        want[own] = None;
        assert_eq!(f.each, want);
        assert_eq!(f.unshifted, [(600_000, 601_000)]);
    }

    #[test]
    fn a_track_whose_twins_all_stay_where_they_are_and_a_line_of_its_own_follows_no_one() {
        let v = video();
        let full = signs(40, 0);
        let late = late_but_3_to_6(&full);
        // The signs from 3:00 to 6:00, which say nothing of its timing, and one line of its own at
        // 0:55, which says nothing either.
        let mut thin = full[18..36].to_vec();
        thin.push(event("Own", 55_000, 56_000));
        let unclear = analysis(Verdict::Unclear, vec![None; 19]);
        let out = lines_of(&v, &[(5, &full, &late), (6, &thin, &unclear)]);
        assert_eq!(out[1], None);
    }

    #[test]
    fn a_track_every_block_of_which_reaches_a_far_window_follows_no_one() {
        let v = video();
        let full = signs(40, 0);
        let late = late_but_3_to_6(&full);
        // The signs from 1:40 to 3:00 the source moves, and the first one after 3:00, all under
        // a line from 1:35 to 3:05: one block, starting a line in the far window.
        let mut thin = full[10..19].to_vec();
        thin.push(event("Long", 95_000, 185_000));
        let unclear = analysis(Verdict::Unclear, vec![None; 10]);
        let out = lines_of(&v, &[(5, &full, &late), (6, &thin, &unclear)]);
        assert_eq!(out[1], None);
    }

    #[test]
    fn a_track_whose_twins_all_stay_where_they_are_does_not_disagree_with_their_verdict() {
        let v = video();
        let full = signs(40, 0);
        let late = late_but_3_to_6(&full);
        // In sync by its own times, and sharing only the signs from 3:00 to 6:00, which the
        // source's verdict says nothing of.
        let thin = full[18..36].to_vec();
        let in_sync = analysis(Verdict::InSync, vec![Some(0); 18]);
        let out = lines_of(&v, &[(5, &full, &late), (6, &thin, &in_sync)]);
        assert_eq!(out[1], None);
    }

    #[test]
    fn a_track_follows_the_track_whose_verdict_places_its_twins_over_one_sharing_more() {
        let v = video();
        let full = signs(40, 0);
        let late = late_but_3_to_6(&full);
        // Track 7 has six of the signs from 3:00 to 6:00, in sync; track 5 has all of them, but
        // leaves them where they are.
        let few = full[18..24].to_vec();
        let in_sync = analysis(Verdict::InSync, vec![Some(0); 6]);
        let thin = full[18..36].to_vec();
        let unclear = analysis(Verdict::Unclear, vec![None; 18]);
        let out = lines_of(
            &v,
            &[(5, &full, &late), (6, &thin, &unclear), (7, &few, &in_sync)],
        );
        let Some(Lines::Follows(f)) = &out[1] else {
            panic!("{out:?}")
        };
        assert_eq!(
            (f.source, f.gap, f.shared.times, f.verdict.clone()),
            (7, 0, 12, Verdict::InSync)
        );
        // Nor does track 5's verdict disagree with track 7's: the lines they share are ones track
        // 5 leaves where they are.
        assert_eq!((&out[0], &out[2]), (&None, &None));
    }

    #[test]
    fn a_line_in_a_far_window_stays_where_it_is_though_the_source_places_its_twin() {
        let v = video();
        // A line ending the window before 3:00, a frame before it starts, which the source moves.
        let mut full = signs(20, 0);
        full.push(event("Edge", 179_960, 180_400));
        let late = late_but_3_to_6(&full);
        // This track has the signs, and the line a frame later, a frame into the far window.
        let mut thin = signs(20, 0);
        thin.push(event("Edge", 180_000, 180_440));
        let unclear = analysis(Verdict::Unclear, vec![None; 21]);
        let out = lines_of(&v, &[(5, &full, &late), (6, &thin, &unclear)]);
        let Some(Lines::Follows(f)) = &out[1] else {
            panic!("{out:?}")
        };
        assert_eq!((f.gap, f.verdict.clone()), (0, Verdict::Shifted(1)));
        let mut want = vec![Some(0); 21];
        want[18] = None;
        want[19] = None;
        want[20] = None;
        assert_eq!(f.each, want);
        assert_eq!(
            f.unshifted,
            [(180_000, 180_440), (180_500, 183_500), (190_500, 193_500)]
        );
    }

    #[test]
    fn a_line_is_in_a_far_window_by_its_time_in_the_source() {
        let v = judged();
        let full = signs(20, 0);
        let late = late_but_3_to_6(&full);
        // This track has the signs a second (25 frames) later, and two lines of its own: one at
        // 3:00.5, at 2:59.5 in the source's times, and one at 6:00.5, at 5:59.5 there.
        let mut thin = signs(20, 25);
        thin.push(event("Own", 180_500, 181_000));
        thin.push(event("Own", 360_500, 361_000));
        let unclear = analysis(Verdict::Unclear, vec![None; 22]);
        let out = lines_of(&v, &[(5, &full, &late), (6, &thin, &unclear)]);
        let Some(Lines::Follows(f)) = &out[1] else {
            panic!("{out:?}")
        };
        assert_eq!((f.gap, f.verdict.clone()), (25, Verdict::Shifted(26)));
        let mut want = vec![Some(0); 22];
        want[18] = None;
        want[19] = None;
        want[21] = None;
        assert_eq!(f.each, want);
        assert_eq!(
            f.unshifted,
            [(181_500, 184_500), (191_500, 194_500), (360_500, 361_000)]
        );
    }

    #[test]
    fn off_an_analysed_source_a_line_before_0_00_is_in_its_first_window() {
        let cuts = synthetic::cuts(500);
        let video = synthetic::yuru(&cuts);
        // A second late but for shots to 3:00, on the cuts.
        let full = synthetic::track_by(
            &cuts,
            |cut| {
                if synthetic::ms(cut) < 180_000 { 0 } else { 24 }
            },
        );
        let late = analyse(&video, &full);
        assert_eq!(
            (late.verdict.clone(), late.far.clone()),
            (Verdict::Shifted(24), vec![0])
        );
        // This track has the lines from 3:00 and one of its own before 0:00.
        let mut thin: Vec<Event> = full
            .iter()
            .filter(|e| e.start_ms >= 180_000)
            .cloned()
            .collect();
        let own = thin.len();
        thin.push(event("Own", -1000, -500));
        let unclear = analysis(Verdict::Unclear, vec![None; thin.len()]);
        let out = lines_of(&video, &[(5, &full, &late), (6, &thin, &unclear)]);
        let Some(Lines::Follows(f)) = &out[1] else {
            panic!("{out:?}")
        };
        assert_eq!(f.verdict, Verdict::Shifted(24));
        let mut want = vec![Some(0); thin.len()];
        want[own] = None;
        assert_eq!(f.each, want);
        assert_eq!(f.unshifted, [(-1000, -500)]);
    }

    #[test]
    fn a_line_at_the_end_of_time_is_in_the_last_window_by_the_sources_times_too() {
        // A line of its own at the end of i64 ms, 3 frames after its place in the source's times:
        // past the end of i64 there, and in the window holding the end of i64.
        let mine = [event("Own", i64::MAX - 10, i64::MAX)];
        let mut theirs = analysis(Verdict::Shifted(1), Vec::new());
        theirs.far = vec![crate::timing::window_of(i64::MAX)];
        let shared = Shared {
            times: 0,
            counts: Hits::new(),
        };
        assert_eq!(
            follow(&video(), 5, &mine, &theirs, &[None], -3, shared),
            None
        );
    }

    #[test]
    fn frames_at_either_end_of_time_are_far_apart_not_an_overflow() {
        // At 1 ns a frame, a line at the end of i64 ms is more frames in than an i64 counts.
        let video = Video::unjudged(1, (0..=10).map(|i| i * 1_000_000_000).collect());
        let mine = [event("Sign", -1000, -500)];
        let theirs = [event("Sign", i64::MAX, i64::MAX)];
        assert_eq!(twins(&video, &mine, &theirs), [None]);
        assert_eq!(shared(&video, &mine, &theirs, &[Some(0)]).times, 0);
        // Two such lines 20 s apart are as far apart as they are, not both at the last frame an
        // i64 counts.
        let late = [event("Sign", i64::MAX - 20_000, i64::MAX - 19_000)];
        assert_eq!(twins(&video, &theirs, &late), [None]);
    }

    #[test]
    fn a_track_with_multiple_span_rivals_follows_no_twins() {
        let v = video();
        let full = signs(20, 0);
        let in_sync = analysis(Verdict::InSync, vec![Some(0); 20]);
        let mut multi_rival = analysis(Verdict::Unclear, vec![None; 20]);
        multi_rival.rivals = vec![
            wide::Rival {
                ours: (0, 2),
                theirs: (120, 30),
                span: Some((180_000, 540_000)),
            },
            wide::Rival {
                ours: (0, 1),
                theirs: (-80, 25),
                span: Some((900_000, 1_260_000)),
            },
        ];
        let out = lines_of(&v, &[(3, &full, &multi_rival), (5, &full, &in_sync)]);
        assert_eq!(out[0], None);
    }
}
