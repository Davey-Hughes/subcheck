//! A file's timing findings, as a run records them: one for each track whose lines need moving,
//! by its own times against the cuts or by the lines it shares with another track.

use std::collections::{BTreeMap, BTreeSet};

use super::lines;
use super::shared::{self, Lines, MixedCandidate, MixedSplit};
use super::wide::{FittedCuts, LocalPeak, LocalScan};
use super::{Analysis, Stretch, Verdict, Video, detail, frame_offset_at, measured_from};
use super::{frames_way, rival_words, shift_label, verdict_label};
use crate::apply::{exact, patch, shift};
use crate::blocks::{self, Block};
use crate::store::{Basis, Finding, FixStretch, LineRef, TimingFix};
use crate::subs::Kind;
use crate::text::{self, Event, Occurrence};
use crate::{ebml, mkv};

/// One track of a file, as read and analysed.
pub struct Track<'a> {
    /// mkvmerge ID.
    pub id: usize,
    pub events: &'a [Event],
    pub analysis: &'a Analysis,
    /// What its lines shared with another track say.
    pub lines: Option<&'a Lines>,
}

/// The result of checking a shared-line conflict against the complete file.
#[derive(Debug, Clone, PartialEq)]
#[allow(clippy::large_enum_variant)] // The decisions live in one batch and own their findings.
pub enum MixedDecision {
    Fix(Finding),
    Note(String),
}

/// Final decisions for the supplied tracks, in input order. Ordinary verdicts need no second read.
pub fn mixed(
    r: &ebml::Reader,
    layout: &mkv::Layout,
    video: &Video,
    file: &str,
    tracks: &[Track<'_>],
) -> Vec<Option<MixedDecision>> {
    let analysed: Vec<_> = tracks
        .iter()
        .map(|t| (t.id, t.events, t.analysis))
        .collect();
    let candidates: Vec<_> = tracks
        .iter()
        .enumerate()
        .map(|(i, t)| shared::mixed_candidate(video, &analysed, i, t.lines))
        .collect();
    let wanted: BTreeSet<_> = tracks
        .iter()
        .zip(&candidates)
        .filter_map(|(t, c)| c.as_ref().map(|c| [t.id, c.source]))
        .flatten()
        .collect();
    let none = || vec![None; tracks.len()];
    if wanted.is_empty() {
        return none();
    }
    let Ok(grid) = shift::Grid::fit(video, layout.timestamp_scale) else {
        return none();
    };
    let cued = grid.cued(video);
    let grid = grid.knowing(&cued);
    let Some(cuts) = FittedCuts::new(video, grid) else {
        return none();
    };
    let metadata: Vec<_> = layout
        .tracks
        .iter()
        .filter(|t| wanted.contains(&t.id))
        .collect();
    let numbers: Vec<_> = metadata.iter().map(|t| t.number).collect();
    let Ok(reads) = blocks::read_complete_subtitles(r, layout, &numbers) else {
        return none();
    };
    let complete: BTreeMap<_, _> = metadata
        .into_iter()
        .zip(reads)
        .filter_map(|(t, read)| {
            let original = tracks.iter().find(|original| original.id == t.id)?;
            if read.track != t.number {
                return None;
            }
            let track = CompleteTrack::new(layout, t, read.blocks, original.events)?;
            Some((t.id, track))
        })
        .collect();
    tracks
        .iter()
        .zip(candidates)
        .map(|(t, candidate)| {
            let candidate = candidate?;
            let full = complete.get(&t.id)?;
            let companion = complete.get(&candidate.source)?;
            finalize(file, &cuts, full, companion, candidate)
        })
        .collect()
}

struct CompleteTrack<'a> {
    track: &'a mkv::Track,
    events: &'a [Event],
    kind: Kind,
    blocks: Vec<Block>,
    /// Indices into `blocks` corresponding to the analysed events, in that same order.
    readable: Vec<usize>,
    scale: u64,
}

impl<'a> CompleteTrack<'a> {
    fn new(
        layout: &mkv::Layout,
        track: &'a mkv::Track,
        mut blocks: Vec<Block>,
        events: &'a [Event],
    ) -> Option<Self> {
        let kind = Kind::of(track)?;
        let scale = layout.timestamp_scale;
        exact::preserve_lavf_ass_zeroes(layout.writing_app.as_deref(), track, &mut blocks);
        if !shift::scope_arithmetic_valid(&blocks, scale, track.default_duration) {
            return None;
        }
        let mut readable = Vec::new();
        let mut original = events.iter();
        // A different readable snapshot could change both the legacy gate and the local evidence.
        for (i, block) in blocks.iter().enumerate() {
            if let Some(event) = text::event(track.id, kind, block, scale, track.default_duration) {
                if original.next() != Some(&event) {
                    return None;
                }
                readable.push(i);
            }
        }
        original.next().is_none().then_some(Self {
            track,
            events,
            kind,
            blocks,
            readable,
            scale,
        })
    }

    fn times(&self, i: usize) -> Option<(i64, i64)> {
        shift::scope_times(self.blocks.get(i)?, self.scale, self.track.default_duration)
    }

    fn frames(&self, i: usize, grid: &shift::Grid<'_>) -> Option<[i128; 2]> {
        let (start, end) = self.times(*self.readable.get(i)?)?;
        Some([
            grid.certain_frame_of(start.into())?,
            grid.certain_frame_of(end.into())?,
        ])
    }

    fn supports_hull(&self, (from, to): (i64, i64)) -> bool {
        self.blocks.iter().all(|block| {
            shift::scope_bounds(block, self.scale, self.track.default_duration).is_some_and(
                |(start, end)| {
                    start > to || end.is_some_and(|end| end < from || (start >= from && end <= to))
                },
            )
        })
    }

    fn score(&self, cuts: &FittedCuts<'_>, region: &[lines::Block]) -> Option<LocalScan> {
        let mut endpoints = Vec::new();
        for &i in region.iter().flat_map(|block| &block.events) {
            let event = &self.events[i];
            if event.karaoke {
                continue;
            }
            let (start, end) = self.times(self.readable[i])?;
            if start < end {
                let [first, last] = self.frames(i, &cuts.grid)?;
                // The end frame is exclusive: equal frame numbers leave nothing on screen.
                if first >= last {
                    continue;
                }
                endpoints.push((
                    event.style.as_str(),
                    [(start / 1_000_000, first), (end / 1_000_000, last)],
                ));
            }
        }
        Some(cuts.score(endpoints))
    }
}

/// The whole raw target must leave gaps between the candidate's chronological groups.
fn split_groups(
    full: &CompleteTrack<'_>,
    grid: &shift::Grid<'_>,
    splits: &[i64],
    moving: Option<usize>,
) -> Option<Vec<usize>> {
    let mut hulls: Vec<Option<(i64, i64)>> = vec![None; splits.len() + 1];
    let mut groups = Vec::with_capacity(full.blocks.len());
    for i in 0..full.blocks.len() {
        let (start, end) = full.times(i)?;
        let start_ms = start / 1_000_000;
        let group = splits.partition_point(|&split| split <= start_ms);
        if (start == end || full.readable.binary_search(&i).is_err())
            && (moving == Some(group) || splits.contains(&start_ms))
        {
            return None;
        }
        hulls[group] = Some(hulls[group].map_or((start, end), |(a, b)| (a.min(start), b.max(end))));
        groups.push(group);
    }
    let hulls: Vec<_> = hulls.into_iter().flatten().collect();
    for pair in hulls.windows(2) {
        let end = pair[0].1;
        let start = pair[1].0;
        if end >= start
            || grid.certain_frame_of(end.into())? >= grid.certain_frame_of(start.into())?
        {
            return None;
        }
    }
    Some(groups)
}

fn finalize(
    file: &str,
    cuts: &FittedCuts<'_>,
    full: &CompleteTrack<'_>,
    companion: &CompleteTrack<'_>,
    candidate: MixedCandidate,
) -> Option<MixedDecision> {
    let suffix = match &candidate.split {
        MixedSplit::Dialogue { stretches, .. } => stretches[2].from_ms,
        MixedSplit::FarOpening { suffix_start, .. } => *suffix_start,
    };
    let mut paired_frames = [BTreeSet::new(), BTreeSet::new()];
    let mut companion_hulls: [Option<(i64, i64)>; 2] = [None; 2];
    for &(i, j, gap) in &candidate.matched_gaps {
        let [a, b] = full.frames(i, &cuts.grid)?;
        let [c, d] = companion.frames(j, &cuts.grid)?;
        if a - c != i128::from(gap) || b - d != i128::from(gap) {
            return None;
        }
        let event = &full.events[i];
        let region = usize::from(suffix.is_some_and(|start| event.start_ms >= start));
        let (start, end) = companion.times(companion.readable[j])?;
        let hull = &mut companion_hulls[region];
        *hull = Some(hull.map_or((start, end), |(s, e)| (s.min(start), e.max(end))));
        if !event.text.trim().is_empty() {
            paired_frames[region].extend([a, b]);
        }
    }
    if paired_frames[..=usize::from(suffix.is_some())]
        .iter()
        .any(|frames| frames.len() < super::MIN_AT_OFFSET)
    {
        return None;
    }
    // Unreadable blocks can join a matched region to material outside it.
    let hulls = companion_hulls.into_iter().flatten().collect::<Vec<_>>();
    if !hulls.iter().all(|&hull| companion.supports_hull(hull)) {
        return None;
    }
    let local = shared::confirm_mixed(
        cuts.video,
        &candidate,
        full.events,
        companion.events,
        |region| full.score(cuts, region),
        |region| {
            for &i in region.iter().flat_map(|block| &block.events) {
                let (start, end) = companion.times(companion.readable[i])?;
                if !hulls.iter().any(|&(from, to)| from <= start && end <= to) {
                    return None;
                }
            }
            companion.score(cuts, region)
        },
    )?;
    match candidate.split {
        MixedSplit::Dialogue { stretches, each } => {
            dialogue(file, cuts, full, stretches, &each, &local).map(MixedDecision::Fix)
        }
        MixedSplit::FarOpening {
            opening,
            dialogue,
            suffix_start,
            opening_frames,
            dialogue_frames,
        } => {
            let splits: Vec<_> = [opening.0, dialogue.0]
                .into_iter()
                .chain(suffix_start)
                .collect();
            split_groups(full, &cuts.grid, &splits, None)?;
            Some(MixedDecision::Note(format!(
                "track {}: shared opening {} is {}; dialogue {}: no fix",
                full.track.id,
                span(opening),
                shift_label(opening_frames),
                shift_label(dialogue_frames)
            )))
        }
    }
}

fn dialogue(
    file: &str,
    cuts: &FittedCuts<'_>,
    full: &CompleteTrack<'_>,
    stretches: [Stretch; 3],
    each: &[Option<usize>],
    local: &LocalScan,
) -> Option<Finding> {
    let middle = stretches[1];
    let from = middle.from_ms?;
    let groups = split_groups(full, &cuts.grid, &[from, stretches[2].from_ms?], Some(1))?;
    if !full
        .readable
        .iter()
        .map(|&i| Some(groups[i]))
        .eq(each.iter().copied())
    {
        return None;
    }
    let moving: Vec<_> = full
        .events
        .iter()
        .enumerate()
        .zip(each)
        .filter_map(|(event, &group)| (group == Some(1)).then_some(event))
        .collect();
    let (shown, cut) = fitted_audition(cuts, full, middle, &moving)?;
    let frame_ms = i64::try_from((i128::from(cut) + 500_000) / 1_000_000).ok()?;
    let mine: Vec<_> = moving.iter().map(|&(_, event)| event).collect();
    let fixed = vec![
        fix_stretch(&[], &stretches[0], None),
        fix_stretch(&mine, &middle, Some(frame_ms)),
        fix_stretch(&[], &stretches[2], None),
    ];
    let (_, hits) = local.peak.decision()?;
    let agreeing = local
        .windows
        .iter()
        .filter(|peak| matches!(peak, LocalPeak::Decided(n, _) if *n == middle.frames))
        .count();
    let mut fix = TimingFix {
        track: full.track.id,
        frame_ns: cuts.video.frame_ns(),
        stretches: fixed,
        unshifted: Vec::new(),
        scope: None,
        basis: Basis::Cuts {
            times: hits,
            agreeing,
            windows: local.windows.len(),
        },
    };
    let header = blocks::decode_codec_private(full.track, true).ok()?;
    let view = patch::Track {
        id: full.track.id,
        kind: full.kind,
        blocks: &full.blocks,
        header: &header,
        scale: full.scale,
        default_duration: full.track.default_duration,
        timing: patch::Timing::AsScanned,
        encodings: &full.track.encodings,
        exact_source: None,
        writable: Ok(exact::Output::Text(exact::Early::NONE)),
    };
    // This also proves the destination gaps and exact writability with the actual DefaultDuration.
    let (scope, plan) = shift::dialogue_scope(&fix, &view, &cuts.grid).ok()?;
    let dialogue = full
        .readable
        .iter()
        .zip(each)
        .filter_map(|(&block, &group)| (group == Some(1)).then_some(block));
    if !dialogue.eq(plan.times.iter().map(|&(i, _, _)| i)) {
        return None;
    }
    fix.scope = Some(scope);
    Some(Finding {
        id: 0,
        file: file.into(),
        style: String::new(),
        original: original(&Verdict::Partial(stretches.to_vec())),
        suggestion: format!(
            "move dialogue {} {}; keep the shared opening and ending in place",
            span((from, middle.to_ms?)),
            move_label(middle.frames)
        ),
        reason: format!("dialogue: {hits} independent cuts, opening and ending shared"),
        source: "timing".into(),
        occurrences: vec![Occurrence {
            track: full.track.id,
            start_ms: shown.start_ms,
            end_ms: shown.end_ms,
        }],
        before: Vec::new(),
        after: Vec::new(),
        timing: Some(fix),
        retime: None,
    })
}

fn fitted_audition<'e>(
    cuts: &FittedCuts<'_>,
    full: &CompleteTrack<'_>,
    stretch: Stretch,
    moving: &[(usize, &'e Event)],
) -> Option<(&'e Event, u64)> {
    let from = stretch.from_ms?;
    let middle = from.midpoint(stretch.to_ms?);
    // Prefer a late end: it still shows over the new shot.
    [1, 0].into_iter().find_map(|endpoint| {
        moving
            .iter()
            .filter(|(_, e)| !e.karaoke)
            .filter_map(|&(i, e)| {
                let frame = full.frames(i, &cuts.grid)?[endpoint];
                Some((e, cuts.at(frame - i128::from(stretch.frames))?))
            })
            .min_by_key(|(e, _)| (e.start_ms.abs_diff(middle), e.start_ms))
    })
}

fn span((start, end): (i64, i64)) -> String {
    format!("{} – {}", text::timestamp(start), text::timestamp(end))
}

/// The file's timing findings, numbered 0 for the run to number, and a note for each track whose
/// own verdict its shared lines contradict, or whose times point two ways and that follows no
/// other track (neither gets a finding).
pub fn findings(file: &str, video: &Video, tracks: &[Track]) -> (Vec<Finding>, Vec<String>) {
    findings_with_mixed(file, video, tracks, &[])
}

pub(crate) fn findings_with_mixed(
    file: &str,
    video: &Video,
    tracks: &[Track<'_>],
    mixed: &[Option<MixedDecision>],
) -> (Vec<Finding>, Vec<String>) {
    let mut out = Vec::new();
    let mut notes = Vec::new();
    for (i, t) in tracks.iter().enumerate() {
        let a = t.analysis;
        let (verdict, each, basis) = match (&a.verdict, t.lines) {
            (_, Some(Lines::Disagrees { source, says })) => {
                match mixed.get(i).and_then(Option::as_ref) {
                    Some(MixedDecision::Fix(f)) => out.push(f.clone()),
                    Some(MixedDecision::Note(note)) => notes.push(note.clone()),
                    None => notes.push(format!(
                        "track {}: its times against the cuts say {}, its lines shared with track \
                     {source} say {}: no fix",
                        t.id,
                        verdict_label(&a.verdict),
                        verdict_label(says)
                    )),
                }
                continue;
            }
            (Verdict::Shifted(_) | Verdict::Partial(_), _) => (
                &a.verdict,
                &a.each,
                Basis::Cuts {
                    times: a.times,
                    agreeing: a.agreeing,
                    windows: a.windows,
                },
            ),
            (_, Some(Lines::Follows(f)))
                if matches!(f.verdict, Verdict::Shifted(_) | Verdict::Partial(_)) =>
            {
                (
                    &f.verdict,
                    &f.each,
                    Basis::Lines {
                        source: f.source,
                        shared: f.shared.times,
                        at_gap: f.shared.at(f.gap),
                        gap: f.gap,
                    },
                )
            }
            // A track that follows another gets that verdict's finding, or none, and no note: its
            // shared lines settle it.
            (Verdict::Unclear, None) => {
                for r in &a.rivals {
                    notes.push(format!("track {}: unclear: {}", t.id, rival_words(r)));
                }
                continue;
            }
            _ => continue,
        };
        let stretches = match verdict {
            Verdict::Shifted(frames) => vec![Stretch {
                from_ms: None,
                to_ms: None,
                frames: *frames,
            }],
            Verdict::Partial(stretches) => stretches.clone(),
            _ => continue,
        };
        let (fixed, occurrences) =
            fix_stretches(video, t, each, &stretches, |s| centre(a, &basis, s));
        let reason = reason(a, verdict, &basis);
        let unshifted = t
            .events
            .iter()
            .zip(each)
            .filter(|(_, s)| s.is_none())
            .map(|(e, _)| line_ref(e))
            .collect();
        out.push(Finding {
            id: 0,
            file: file.to_string(),
            style: String::new(),
            original: original(verdict),
            suggestion: suggestion(&stretches),
            reason,
            source: "timing".into(),
            occurrences,
            before: Vec::new(),
            after: Vec::new(),
            timing: Some(TimingFix {
                track: t.id,
                frame_ns: video.frame_ns(),
                stretches: fixed,
                unshifted,
                scope: None,
                basis,
            }),
            retime: None,
        });
    }
    (out, notes)
}

/// What a finding rests on, in words: "cuts: 289 times, +1 in 7 of 9 windows", "shares 11268
/// times with track 5, all at the same frame".
fn reason(a: &Analysis, verdict: &Verdict, basis: &Basis) -> String {
    match basis {
        Basis::Cuts { .. } => match verdict {
            Verdict::Partial(s) => format!(
                "cuts: {} times, the offset changing {} times",
                a.times,
                s.len() - 1
            ),
            _ => format!(
                "cuts: {}",
                detail(a)
                    .unwrap_or_default()
                    .trim_start_matches('(')
                    .trim_end_matches(')')
            ),
        },
        Basis::Lines {
            source,
            shared,
            at_gap,
            gap,
        } => {
            let how_many = if at_gap == shared {
                "all".to_string()
            } else {
                format!("{at_gap} of them")
            };
            format!(
                "shares {shared} times with track {source}, {how_many} {}",
                apart(*gap)
            )
        }
    }
}

/// What a stretch's times are measured around: on the track's own cuts, the centre its analysis
/// counted them around; off another track's lines, the stretch's shift, all there is to go by.
fn centre(a: &Analysis, basis: &Basis, s: &Stretch) -> i64 {
    match basis {
        Basis::Cuts { .. } => a.centre,
        Basis::Lines { .. } => s.frames,
    }
}

fn fix_stretches(
    video: &Video,
    track: &Track<'_>,
    each: &[Option<usize>],
    stretches: &[Stretch],
    centre: impl Fn(&Stretch) -> i64,
) -> (Vec<FixStretch>, Vec<Occurrence>) {
    let mut occurrences = Vec::new();
    let fixed = stretches
        .iter()
        .enumerate()
        .map(|(i, s)| {
            let mine: Vec<_> = track
                .events
                .iter()
                .zip(each)
                .filter_map(|(event, &group)| (group == Some(i)).then_some(event))
                .collect();
            let centre = centre(s);
            let shown = (s.frames != 0)
                .then(|| evidence(video, &mine, s, centre))
                .flatten();
            occurrences.extend(shown.map(|(e, _)| Occurrence {
                track: track.id,
                start_ms: e.start_ms,
                end_ms: e.end_ms,
            }));
            let frame = shown.map(|(_, time)| shown_frame_ms(video, time, s.frames, centre));
            fix_stretch(&mine, s, frame)
        })
        .collect();
    (fixed, occurrences)
}

/// The first and last anchors and audition frame for a stretch that moves.
fn fix_stretch(mine: &[&Event], s: &Stretch, frame_ms: Option<i64>) -> FixStretch {
    let moves = s.frames != 0;
    let first = mine.iter().min_by_key(|e| (e.start_ms, e.end_ms));
    let last = mine.iter().max_by_key(|e| (e.end_ms, e.start_ms));
    FixStretch {
        from_ms: s.from_ms,
        to_ms: s.to_ms,
        frames: s.frames,
        first: first.filter(|_| moves).map(|e| line_ref(e)),
        last: last.filter(|_| moves).map(|e| line_ref(e)),
        frame_ms,
    }
}

/// The line that shows a stretch's error best, and the time of it on a cut: of the lines with an
/// end at the stretch's offset (a late one still on the new shot's first frame), the one starting
/// nearest the stretch's middle; failing that, a start at the offset. Each time is measured from
/// the keyframe nearest the point `centre` frames before it.
fn evidence<'e>(
    video: &Video,
    mine: &[&'e Event],
    s: &Stretch,
    centre: i64,
) -> Option<(&'e Event, i64)> {
    let from = s
        .from_ms
        .or_else(|| mine.iter().map(|e| e.start_ms).min())?;
    let to = s.to_ms.or_else(|| mine.iter().map(|e| e.end_ms).max())?;
    // Times read from a corrupt file reach both ends of i64: the middle and distances are taken
    // without overflow. The middle lies between `from` and `to`, so it is an i64.
    let (a, b) = (i128::from(from), i128::from(to));
    let middle = i64::try_from(a + (b - a) / 2).expect("between from and to");
    let nearest = |times: &dyn Fn(&Event) -> i64| {
        mine.iter()
            .filter(|e| frame_offset_at(video, times(e), centre) == i128::from(s.frames))
            .min_by_key(|e| (e.start_ms.abs_diff(middle), e.start_ms))
            .map(|e| (*e, times(e)))
    };
    nearest(&|e| e.end_ms).or_else(|| nearest(&|e| e.start_ms))
}

/// The frame that shows the error of a time `frames` after its cut, the keyframe nearest the point
/// `centre` frames before it, in ms: the cut's own frame for a late time (the line still showing,
/// or not yet), the frame before it for an early one.
fn shown_frame_ms(video: &Video, time_ms: i64, frames: i64, centre: i64) -> i64 {
    let cut = measured_from(video, time_ms, centre);
    let ns = if frames > 0 {
        cut
    } else {
        cut - i128::from(video.frame_ns())
    };
    i64::try_from((ns + 500_000).div_euclid(1_000_000)).unwrap_or(i64::MAX)
}

/// The cut frame (in ms) that best demonstrates `stretch` across `events` within `[from_ms, to_ms]`.
#[cfg(not(target_family = "wasm"))]
pub(crate) fn stretch_sample_frame(
    video: &Video,
    events: &[Event],
    stretch: &Stretch,
    centre: i64,
) -> Option<i64> {
    if stretch.frames == 0 {
        return None;
    }
    let mine: Vec<&Event> = events
        .iter()
        .filter(|e| stretch.from_ms.is_none_or(|from| e.start_ms >= from))
        .filter(|e| stretch.to_ms.is_none_or(|to| e.end_ms <= to))
        .collect();
    let (_, time) = evidence(video, &mine, stretch, centre)?;
    Some(shown_frame_ms(video, time, stretch.frames, centre))
}

fn line_ref(e: &Event) -> LineRef {
    LineRef {
        raw: e.raw.clone(),
        start_ms: e.start_ms,
        end_ms: e.end_ms,
    }
}

/// "1 frame late", or for a partial track "partial: 1 frame late, in sync, 1 frame late".
fn original(v: &Verdict) -> String {
    match v {
        Verdict::Partial(stretches) => {
            let labels: Vec<String> = stretches.iter().map(|s| shift_label(s.frames)).collect();
            format!("partial: {}", labels.join(", "))
        }
        v => verdict_label(v),
    }
}

/// "shift 1 frame earlier", or for a partial track each shift with its stretches, in order:
/// "shift 1 frame earlier: start – 0:07:55.78, 0:15:40.47 – end".
fn suggestion(stretches: &[Stretch]) -> String {
    if let [whole] = stretches {
        return format!("shift {}", move_label(whole.frames));
    }
    let mut shifts: Vec<(i64, Vec<String>)> = Vec::new();
    for s in stretches.iter().filter(|s| s.frames != 0) {
        let from = s.from_ms.map_or_else(|| "start".into(), text::timestamp);
        let to = s.to_ms.map_or_else(|| "end".into(), text::timestamp);
        let range = format!("{from} – {to}");
        match shifts.iter_mut().find(|(frames, _)| *frames == s.frames) {
            Some((_, ranges)) => ranges.push(range),
            None => shifts.push((s.frames, vec![range])),
        }
    }
    let parts: Vec<String> = shifts
        .iter()
        .map(|(frames, ranges)| format!("{}: {}", move_label(*frames), ranges.join(", ")))
        .collect();
    format!("shift {}", parts.join("; "))
}

/// What undoes `frames` of lateness: "1 frame earlier", "2 frames later".
fn move_label(frames: i64) -> String {
    frames_way(frames, "earlier", "later")
}

/// "at the same frame", "1 frame later", "2 frames earlier".
fn apart(gap: i64) -> String {
    if gap == 0 {
        return "at the same frame".into();
    }
    frames_way(gap, "later", "earlier")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::timing::shared::{Follow, Shared};
    use crate::timing::wide::Rival;
    use crate::timing::{OFFSETS, analyse, shared, synthetic};

    fn element(id: u32, body: &[u8]) -> Vec<u8> {
        let id = id.to_be_bytes();
        let size = (0x1000_0000 | u32::try_from(body.len()).unwrap()).to_be_bytes();
        [&id[id.iter().position(|&b| b != 0).unwrap()..], &size, body].concat()
    }

    fn mixed_layout(
        file: &std::path::Path,
        full: &[Event],
        signs: &[Event],
        uncued: &[(u8, i64, Option<i64>, &str)],
        companion_end_offset: u64,
    ) -> (crate::ebml::Reader, crate::mkv::Layout) {
        use crate::mkv::*;
        let uint = |id, n: u64| element(id, &n.to_be_bytes());
        let info = element(INFO, &uint(TIMESTAMP_SCALE, 100_000));
        let tracks = element(
            TRACKS,
            &[1, 2]
                .map(|n| {
                    element(
                        TRACK_ENTRY,
                        &[
                            uint(TRACK_NUMBER, n),
                            uint(TRACK_UID, n),
                            uint(TRACK_TYPE, TRACK_TYPE_SUBTITLE),
                            element(CODEC_ID, b"S_TEXT/ASS"),
                        ]
                        .concat(),
                    )
                })
                .concat(),
        );
        let mut segment = [info, tracks].concat();
        let mut cues = Vec::new();
        let events = [full, signs]
            .into_iter()
            .enumerate()
            .flat_map(|(i, events)| {
                let number = u8::try_from(i + 1).unwrap();
                events.iter().map(move |e| {
                    (
                        number,
                        e.start_ms * 10,
                        Some(e.end_ms * 10),
                        e.raw.as_str(),
                        true,
                    )
                })
            });
        for (read_order, (track, start, end, raw, cued)) in events
            .chain(
                uncued
                    .iter()
                    .map(|&(track, start, end, raw)| (track, start, end, raw, false)),
            )
            .enumerate()
        {
            let duration = end.map(|end| {
                u64::try_from(end - start).unwrap()
                    + if track == 2 && start == 76_800 {
                        companion_end_offset
                    } else {
                        0
                    }
            });
            let start = u64::try_from(start).unwrap();
            let time = uint(TIMESTAMP, start);
            if cued {
                cues.push(Cue {
                    time: start,
                    track: u64::from(track),
                    cluster: segment.len() as u64,
                    relative: Some(time.len() as u64),
                });
            }
            let payload = format!("{read_order},{raw}");
            let block = element(
                BLOCK,
                &[&[0x80 | track, 0, 0, 0], payload.as_bytes()].concat(),
            );
            let group = if let Some(duration) = duration {
                element(
                    BLOCK_GROUP,
                    &[block, uint(BLOCK_DURATION, duration)].concat(),
                )
            } else {
                element(
                    SIMPLE_BLOCK,
                    &[&[0x80 | track, 0, 0, 0], payload.as_bytes()].concat(),
                )
            };
            segment.extend(element(CLUSTER, &[time, group].concat()));
        }
        std::fs::write(
            file,
            [element(EBML, b""), element(SEGMENT, &segment)].concat(),
        )
        .unwrap();
        let (reader, mut layout) = open(file).unwrap();
        layout.cues = cues;
        (reader, layout)
    }

    fn mixed_cuts() -> Vec<i64> {
        synthetic::cuts(160)
            .into_iter()
            .map(|f| f * 4 / 5)
            .collect()
    }

    fn phase_video(cuts: &[i64], phase: i64) -> Video {
        Video::new(
            40_000_000,
            cuts.iter()
                .map(|&f| u64::try_from(f * 40_000_000 + phase).unwrap())
                .collect(),
        )
    }

    fn mixed_region(cuts: &[i64], name: &str, frames: i64) -> Vec<Event> {
        let (pairs, []) = cuts.as_chunks::<2>() else {
            panic!("each event needs two cut frames");
        };
        pairs
            .iter()
            .map(|&[s, e]| {
                synthetic::event(
                    name,
                    (s + frames) * 40,
                    (e + frames) * 40,
                    &format!("{name} {s}"),
                )
            })
            .collect()
    }

    fn mixed_fixture() -> (Video, Vec<Event>, Vec<Event>) {
        let cuts = mixed_cuts();
        let region =
            |name, range: std::ops::Range<usize>, frames| mixed_region(&cuts[range], name, frames);
        let opening = region("Opening", 0..12, 0);
        let dialogue = region("Dialogue", 22..70, 2);
        let suffix = region("Ending", 71..81, 0);
        let full = [&opening[..], &dialogue, &suffix].concat();
        let signs = [opening, suffix].concat();
        (phase_video(&cuts, 0), full, signs)
    }

    #[test]
    fn mixed_policy_does_not_count_events_that_show_on_no_frame() {
        let (video, full, signs) = mixed_fixture();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mixed.mkv");
        for visible in [true, false] {
            let mut full = full.clone();
            let mut signs = signs.clone();
            if !visible {
                let end = full.pop().unwrap();
                signs.pop().unwrap();
                let footprints = [end.start_ms, end.end_ms].map(|cut| {
                    assert_eq!(cut % 40, 0);
                    synthetic::event("Ending", cut - 10, cut, &format!("Ending {cut}"))
                });
                full.extend(footprints.clone());
                signs.extend(footprints);
            }
            let (reader, layout) = mixed_layout(&path, &full, &signs, &[], 0);
            let reads = blocks::read_complete_subtitles(&reader, &layout, &[1, 2]).unwrap();
            let events = |id: usize| {
                text::events(
                    id,
                    Kind::Ass,
                    &reads[id].blocks,
                    layout.timestamp_scale,
                    None,
                )
            };
            let (full, signs) = (events(0), events(1));
            if !visible {
                let grid = shift::Grid::fit(&video, layout.timestamp_scale).unwrap();
                let cued = grid.cued(&video);
                let grid = grid.knowing(&cued);
                for block in &reads[0].blocks[reads[0].blocks.len() - 2..] {
                    let (start, end) =
                        shift::scope_times(block, layout.timestamp_scale, None).unwrap();
                    assert_eq!(end - start, 10_000_000);
                    let first = grid.certain_frame_of(start.into()).unwrap();
                    assert_eq!(grid.certain_frame_of(end.into()), Some(first));
                }
            }
            let (a, b) = (analyse(&video, &full), analyse(&video, &signs));
            let analysed = [(0, full.as_slice(), &a), (1, signs.as_slice(), &b)];
            let lines = shared::lines_of(&video, &analysed);
            let proposed = shared::mixed_candidate(&video, &analysed, 0, lines[0].as_ref());
            assert!(
                matches!(proposed.map(|c| c.split), Some(MixedSplit::Dialogue { .. })),
                "{visible}: {lines:?}"
            );
            let tracks = [
                Track {
                    id: 0,
                    events: &full,
                    analysis: &a,
                    lines: lines[0].as_ref(),
                },
                Track {
                    id: 1,
                    events: &signs,
                    analysis: &b,
                    lines: lines[1].as_ref(),
                },
            ];
            let decisions = mixed(&reader, &layout, &video, "mixed.mkv", &tracks);
            let (found, notes) = findings_with_mixed("mixed.mkv", &video, &tracks, &decisions);
            assert_eq!(found.len(), usize::from(visible), "{visible}: {notes:?}");
            if !visible {
                assert_eq!(
                    notes[0],
                    "track 0: its times against the cuts say 2 frames late, its lines shared with track 1 say in sync: no fix"
                );
            }
        }
    }

    #[test]
    fn mixed_policy_requires_absolute_cut_evidence_on_the_fitted_grid() {
        let (_, mut full, mut signs) = mixed_fixture();
        // The held events stay on their cuts in both phases, with centisecond ASS times.
        for event in full
            .iter_mut()
            .chain(&mut signs)
            .filter(|e| e.style != "Dialogue")
        {
            event.start_ms -= 10;
            event.end_ms -= 10;
        }
        let dir = tempfile::tempdir().unwrap();
        let (reader, layout) = mixed_layout(&dir.path().join("mixed.mkv"), &full, &signs, &[], 0);
        let reads = blocks::read_tracks(&reader, &layout, &[1, 2], false).unwrap();
        assert!(reads.iter().all(|r| r.path == blocks::ReadPath::Cues));
        let complete = blocks::read_complete_subtitles(&reader, &layout, &[1, 2]).unwrap();
        assert_eq!(reads[0].blocks, complete[0].blocks);
        assert_eq!(reads[1].blocks, complete[1].blocks);
        let events = |id: usize| text::events(id, Kind::Ass, &reads[id].blocks, 100_000, None);
        let (full, signs) = (events(0), events(1));
        for (phase, expected_frames, offer) in [(400_000, 2, true), (-400_000, 3, false)] {
            let video = phase_video(&mixed_cuts(), phase);
            assert!(video.judged() && video.forced_gaps().is_empty());
            let dialogue = &full[6];
            let cut = video.cuts_ns()[22];
            assert_eq!(dialogue.start_ms, 48_560);
            assert_eq!(cut, 48_480_000_000_u64.checked_add_signed(phase).unwrap());
            assert_eq!(frame_offset_at(&video, dialogue.start_ms, 2), 2);
            let grid = shift::Grid::fit(&video, layout.timestamp_scale).unwrap();
            let cued = grid.cued(&video);
            let grid = grid.knowing(&cued);
            let (rendered, _) = shift::scope_times(&reads[0].blocks[6], 100_000, None).unwrap();
            let at = |ns| grid.certain_frame_of(ns).unwrap();
            assert_eq!(
                at(i128::from(full[0].start_ms) * 1_000_000),
                at(video.cuts_ns()[0].into())
            );
            assert_eq!(at(rendered.into()) - at(cut.into()), expected_frames);

            let (a, b) = (analyse(&video, &full), analyse(&video, &signs));
            let analysed = [(0, full.as_slice(), &a), (1, signs.as_slice(), &b)];
            let lines = shared::lines_of(&video, &analysed);
            assert!(
                matches!(lines[0], Some(Lines::Disagrees { .. })),
                "{lines:?}"
            );
            let candidate =
                shared::mixed_candidate(&video, &analysed, 0, lines[0].as_ref()).unwrap();
            let MixedSplit::Dialogue { stretches, .. } = candidate.split else {
                panic!("{candidate:?}");
            };
            assert_eq!(stretches.map(|s| s.frames), [0, 2, 0]);
            let tracks: Vec<_> = analysed
                .iter()
                .zip(&lines)
                .map(|(&(id, events, analysis), lines)| Track {
                    id,
                    events,
                    analysis,
                    lines: lines.as_ref(),
                })
                .collect();
            let decisions = mixed(&reader, &layout, &video, "mixed.mkv", &tracks);
            let (findings, notes) = findings_with_mixed("mixed.mkv", &video, &tracks, &decisions);
            assert_eq!(findings.len(), usize::from(offer), "{phase}: {notes:?}");
            if !offer {
                assert!(
                    notes
                        .iter()
                        .any(|n| n.starts_with("track 0: its times against the cuts"))
                );
            }
        }
    }

    #[test]
    fn mixed_far_diagnostic_requires_fitted_offsets() {
        let cuts = mixed_cuts();
        let full = [
            mixed_region(&cuts[..20], "Opening", -7),
            mixed_region(&cuts[21..65], "Dialogue", -2),
        ]
        .concat();
        let signs = mixed_region(&cuts[..20], "Opening", 0);
        let dir = tempfile::tempdir().unwrap();
        let (reader, layout) = mixed_layout(&dir.path().join("far.mkv"), &full, &signs, &[], 0);
        let reads = blocks::read_tracks(&reader, &layout, &[1, 2], false).unwrap();
        let events = |id: usize| {
            text::events(
                id,
                Kind::Ass,
                &reads[id].blocks,
                layout.timestamp_scale,
                None,
            )
        };
        let (full, signs) = (events(0), events(1));
        for (phase, expect_note) in [(400_000, true), (-400_000, false)] {
            let video = phase_video(&cuts, phase);
            let (a, b) = (analyse(&video, &full), analyse(&video, &signs));
            let analysed = [(0, full.as_slice(), &a), (1, signs.as_slice(), &b)];
            let lines = shared::lines_of(&video, &analysed);
            let proposed =
                shared::mixed_candidate(&video, &analysed, 0, lines[0].as_ref()).unwrap();
            assert!(matches!(
                proposed.split,
                MixedSplit::FarOpening {
                    opening_frames: -7,
                    dialogue_frames: -2,
                    ..
                }
            ));
            let tracks = [
                Track {
                    id: 0,
                    events: &full,
                    analysis: &a,
                    lines: lines[0].as_ref(),
                },
                Track {
                    id: 1,
                    events: &signs,
                    analysis: &b,
                    lines: lines[1].as_ref(),
                },
            ];
            let decisions = mixed(&reader, &layout, &video, "far.mkv", &tracks);
            let (findings, notes) = findings_with_mixed("far.mkv", &video, &tracks, &decisions);
            assert!(findings.is_empty(), "{phase}: {findings:?}");
            let diagnostic = "track 0: shared opening 0:00:07.40 – 0:00:44.16 is 7 frames early; dialogue 2 frames early: no fix";
            if expect_note {
                assert_eq!(decisions[0], Some(MixedDecision::Note(diagnostic.into())));
                assert!(notes.iter().any(|n| n == diagnostic), "{notes:?}");
            } else {
                assert_eq!(decisions[0], None, "{notes:?}");
                assert!(notes.iter().any(|n| n == "track 0: its times against the cuts say 2 frames early, its lines shared with track 1 say 7 frames early: no fix"), "{notes:?}");
            }
        }
    }

    #[test]
    fn mixed_action_checks_exact_companion_hulls() {
        let (video, full, signs) = mixed_fixture();
        check_companion_hulls(&video, &full, &signs, true);
    }

    #[test]
    fn mixed_diagnostic_checks_exact_companion_hulls() {
        let cuts = mixed_cuts();
        let full = [
            mixed_region(&cuts[..20], "Opening", -7),
            mixed_region(&cuts[21..65], "Dialogue", -2),
        ]
        .concat();
        let signs = mixed_region(&cuts[..20], "Opening", 0);
        check_companion_hulls(&phase_video(&cuts, 0), &full, &signs, false);
    }

    fn check_companion_hulls(video: &Video, full: &[Event], signs: &[Event], action: bool) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mixed.mkv");
        let drawing = r"0,D,,0,0,0,,{\p1}m 0 0 l 1 1{\p0}";
        let start = signs[0].start_ms * 10;
        let last = signs.last().unwrap().end_ms * 10;
        for (case, from, to, expected) in [
            ("inside", start, Some(start + 1), true),
            ("before", start - 20, Some(start - 1), true),
            ("touches from outside", start - 20, Some(start), false),
            ("crosses by 0.1 ms", start - 1, Some(start + 1), false),
            ("crosses last hull", last - 1, Some(last + 1), false),
            ("unknown before hull", start - 1, None, false),
            ("unknown after hulls", last + 1, None, true),
        ] {
            let (reader, layout) = mixed_layout(&path, full, signs, &[(2, from, to, drawing)], 0);
            let reads = blocks::read_tracks(&reader, &layout, &[1, 2], false).unwrap();
            let events = |i: usize| {
                text::events(i, Kind::Ass, &reads[i].blocks, layout.timestamp_scale, None)
            };
            let (full, signs) = (events(0), events(1));
            let (a, b) = (analyse(video, &full), analyse(video, &signs));
            let analysed = [(0, full.as_slice(), &a), (1, signs.as_slice(), &b)];
            let lines = shared::lines_of(video, &analysed);
            let views = analysed
                .iter()
                .zip(&lines)
                .map(|(&(id, events, analysis), line)| Track {
                    id,
                    events,
                    analysis,
                    lines: line.as_ref(),
                })
                .collect::<Vec<_>>();
            assert!(shared::mixed_candidate(video, &analysed, 0, lines[0].as_ref()).is_some());
            let decisions = mixed(&reader, &layout, video, "mixed.mkv", &views);
            let (found, notes) = findings_with_mixed("mixed.mkv", video, &views, &decisions);
            assert_eq!(
                decisions[0].is_some(),
                expected,
                "action={action} {case}: {notes:?}"
            );
            assert_eq!(found.len(), usize::from(action && expected));
            assert_eq!(
                notes.iter().any(|n| n.contains("shared opening")),
                !action && expected
            );
        }
    }

    #[test]
    fn mixed_policy_requires_complete_subtitle_membership() {
        let (video, full, signs) = mixed_fixture();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mixed.mkv");
        let budget = vec![(1, 10, Some(20), "0,D,,0,0,0,,oversized membership"); 20_001];
        let stationary = [(
            1,
            290_000,
            Some(300_000),
            r"0,D,,0,0,0,,{\p1}m 0 0 l 1 1{\p0}",
        )];
        let bridge = [(
            1,
            300_000,
            Some(490_000),
            r"1,D,,0,0,0,,{\p1}m 0 0 l 1 1{\p0}",
        )];
        let moving_drawing = [(
            1,
            600_000,
            Some(601_000),
            r"1,D,,0,0,0,,{\p1}m 0 0 l 1 1{\p0}",
        )];
        let new_line = [(1, 600_000, Some(601_000), "1,D,,0,0,0,,new interior line")];
        for (case, uncued, expected) in [
            ("clean", &[][..], true),
            ("stationary drawing", &stationary[..], true),
            ("uncued bridge", &bridge[..], false),
            ("uncued moving drawing", &moving_drawing[..], false),
            ("uncued readable event", &new_line[..], false),
            ("different fitted endpoint", &[][..], false),
            ("truncated", &[][..], false),
            ("budget exhausted", &budget[..], false),
        ] {
            // An end 0.4 ms later still projects to the same text event, but stops on a different frame.
            let offset = if case == "different fitted endpoint" {
                4
            } else {
                0
            };
            let (reader, mut layout) = mixed_layout(&path, &full, &signs, uncued, offset);
            let reads = blocks::read_tracks(&reader, &layout, &[1, 2], false).unwrap();
            assert!(reads.iter().all(|r| r.path == blocks::ReadPath::Cues));
            let events: Vec<_> = reads
                .iter()
                .zip(&layout.tracks)
                .map(|(r, t)| {
                    text::events(t.id, Kind::Ass, &r.blocks, layout.timestamp_scale, None)
                })
                .collect();
            assert!(events[1].iter().zip(&signs).all(|(actual, expected)| (
                actual.start_ms,
                actual.end_ms
            ) == (
                expected.start_ms,
                expected.end_ms
            )));
            let measured: Vec<_> = events.iter().map(|e| analyse(&video, e)).collect();
            let analysed: Vec<_> = events
                .iter()
                .zip(&measured)
                .enumerate()
                .map(|(id, (e, a))| (id, e.as_slice(), a))
                .collect();
            let lines = shared::lines_of(&video, &analysed);
            assert!(
                matches!(&lines[0], Some(Lines::Disagrees { .. })),
                "{case}: {lines:?}"
            );
            assert!(
                shared::mixed_candidate(&video, &analysed, 0, lines[0].as_ref()).is_some(),
                "{case}"
            );
            let views: Vec<_> = analysed
                .iter()
                .zip(&lines)
                .map(|(&(id, events, analysis), line)| Track {
                    id,
                    events,
                    analysis,
                    lines: line.as_ref(),
                })
                .collect();
            if case == "truncated" {
                layout.truncated = Some(mkv::Truncated {
                    declared_end: reader.file_size() + 1,
                    file_size: reader.file_size(),
                });
            }
            let decisions = mixed(&reader, &layout, &video, "mixed.mkv", &views);
            assert_eq!(
                decisions.iter().map(Option::is_some).collect::<Vec<_>>(),
                [expected, false],
                "{case}"
            );
            let (found, _) = findings_with_mixed("mixed.mkv", &video, &views, &decisions);
            assert_eq!(found.len(), usize::from(expected), "{case}");
        }
    }

    /// 25 fps, a keyframe every 2 s.
    fn video() -> Video {
        Video::unjudged(40_000_000, (0..=900).map(|i| i * 2_000_000_000).collect())
    }

    /// `frames` frames after keyframe `n`, in ms.
    fn at(n: i64, frames: i64) -> i64 {
        n * 2000 + frames * 40
    }

    fn event(start_ms: i64, end_ms: i64) -> Event {
        Event {
            track: 5,
            start_ms,
            end_ms,
            layer: "0".into(),
            style: "D".into(),
            text: "Line.".into(),
            pos: None,
            karaoke: false,
            raw: format!("0,D,,0,0,0,,Line at {start_ms}."),
        }
    }

    #[test]
    fn a_late_track_gets_one_finding_opening_on_the_cut_its_middle_line_runs_past() {
        // A line every 6 s, each starting and ending a frame after a cut: 6 minutes, 2 windows.
        let events: Vec<Event> = (0..60)
            .map(|n| event(at(3 * n, 1), at(3 * n + 1, 1)))
            .collect();
        let a = analyse(&video(), &events);
        assert_eq!(a.verdict, Verdict::Shifted(1));
        let track = Track {
            id: 5,
            events: &events,
            analysis: &a,
            lines: None,
        };
        let (found, notes) = findings("/m/a.mkv", &video(), &[track]);
        assert!(notes.is_empty(), "{notes:?}");
        let [f] = found.as_slice() else {
            panic!("{found:?}")
        };
        assert_eq!(
            (
                f.original.as_str(),
                f.suggestion.as_str(),
                f.reason.as_str(),
                f.source.as_str()
            ),
            (
                "1 frame late",
                "shift 1 frame earlier",
                "cuts: 120 times, +1 in 2 of 2 windows",
                "timing"
            )
        );
        // The middle is 2:58.04; the line starting nearest it, at 3:00.04, ends at 3:02.04, a
        // frame after the cut at 3:02.
        assert_eq!(
            f.occurrences,
            [Occurrence {
                track: 5,
                start_ms: 180_040,
                end_ms: 182_040
            }]
        );
        let fix = f.timing.as_ref().unwrap();
        assert_eq!((fix.track, fix.frame_ns), (5, 40_000_000));
        assert_eq!(
            fix.stretches,
            [FixStretch {
                from_ms: None,
                to_ms: None,
                frames: 1,
                first: Some(line_ref(&events[0])),
                last: Some(line_ref(&events[59])),
                frame_ms: Some(182_000),
            }]
        );
        assert_eq!(
            fix.basis,
            Basis::Cuts {
                times: 120,
                agreeing: 2,
                windows: 2
            }
        );
    }

    fn analysis(verdict: Verdict, each: Vec<Option<usize>>) -> Analysis {
        Analysis {
            verdict,
            times: 200,
            pool: [0; OFFSETS],
            windows: 9,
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

    fn stretch(from_ms: Option<i64>, to_ms: Option<i64>, frames: i64) -> Stretch {
        Stretch {
            from_ms,
            to_ms,
            frames,
        }
    }

    #[test]
    fn a_partial_track_records_each_stretch_and_the_lines_it_leaves_alone() {
        let events = [
            event(at(1, 5), at(2, 1)),
            event(at(3, 5), at(4, 1)),
            event(at(10, 5), at(11, 0)),
            // Left where it is.
            event(at(15, 5), at(16, 0)),
            event(at(20, 5), at(21, 1)),
        ];
        let a = analysis(
            Verdict::Partial(vec![
                stretch(None, Some(at(4, 1)), 1),
                stretch(Some(at(10, 5)), Some(at(11, 0)), 0),
                stretch(Some(at(20, 5)), None, 1),
            ]),
            vec![Some(0), Some(0), Some(1), None, Some(2)],
        );
        let track = Track {
            id: 5,
            events: &events,
            analysis: &a,
            lines: None,
        };
        let (found, _) = findings("/m/a.mkv", &video(), &[track]);
        let f = &found[0];
        assert_eq!(f.original, "partial: 1 frame late, in sync, 1 frame late");
        assert_eq!(
            f.suggestion,
            "shift 1 frame earlier: start – 0:00:08.04, 0:00:40.20 – end"
        );
        assert_eq!(f.reason, "cuts: 200 times, the offset changing 2 times");
        let fix = f.timing.as_ref().unwrap();
        assert_eq!(
            fix.stretches,
            [
                // Of the two lines, the second starts nearer the stretch's middle (0:00:05.12).
                FixStretch {
                    from_ms: None,
                    to_ms: Some(at(4, 1)),
                    frames: 1,
                    first: Some(line_ref(&events[0])),
                    last: Some(line_ref(&events[1])),
                    frame_ms: Some(8000),
                },
                FixStretch {
                    from_ms: Some(at(10, 5)),
                    to_ms: Some(at(11, 0)),
                    frames: 0,
                    first: None,
                    last: None,
                    frame_ms: None,
                },
                FixStretch {
                    from_ms: Some(at(20, 5)),
                    to_ms: None,
                    frames: 1,
                    first: Some(line_ref(&events[4])),
                    last: Some(line_ref(&events[4])),
                    frame_ms: Some(42_000),
                },
            ]
        );
        assert_eq!(fix.unshifted, [line_ref(&events[3])]);
        let starts: Vec<i64> = f.occurrences.iter().map(|o| o.start_ms).collect();
        assert_eq!(starts, [at(3, 5), at(20, 5)]);
    }

    #[test]
    fn an_early_stretch_opens_on_the_frame_before_the_cut() {
        // Ends a frame before a cut, at 0:00:23.96: the cut is 0:00:24, its frame before 23.96.
        let events = [event(at(10, 5), at(12, -1))];
        let a = analysis(Verdict::Shifted(-1), vec![Some(0)]);
        let track = Track {
            id: 5,
            events: &events,
            analysis: &a,
            lines: None,
        };
        let (found, _) = findings("/m/a.mkv", &video(), &[track]);
        assert_eq!(found[0].suggestion, "shift 1 frame later");
        let fix = found[0].timing.as_ref().unwrap();
        assert_eq!(fix.stretches[0].frame_ms, Some(23_960));
    }

    #[test]
    fn a_track_following_another_rests_on_their_shared_lines() {
        let events = [event(at(10, 25), at(12, 25))];
        let own = analysis(Verdict::TooFew, vec![None]);
        let follows = Lines::Follows(Follow {
            source: 2,
            gap: 0,
            shared: Shared {
                times: 34,
                counts: crate::timing::wide::Hits::from([(0, 34)]),
            },
            verdict: Verdict::Shifted(1),
            each: vec![Some(0)],
            unshifted: Vec::new(),
        });
        let track = Track {
            id: 4,
            events: &events,
            analysis: &own,
            lines: Some(&follows),
        };
        let (found, _) = findings("/m/a.mkv", &video(), &[track]);
        let f = &found[0];
        assert_eq!(
            (f.original.as_str(), f.reason.as_str()),
            (
                "1 frame late",
                "shares 34 times with track 2, all at the same frame"
            )
        );
        let fix = f.timing.as_ref().unwrap();
        assert_eq!(
            fix.basis,
            Basis::Lines {
                source: 2,
                shared: 34,
                at_gap: 34,
                gap: 0
            }
        );
        // No end or start of its own sits a frame off a cut: nothing to open on.
        assert_eq!(fix.stretches[0].frame_ms, None);
        assert!(f.occurrences.is_empty(), "{:?}", f.occurrences);
    }

    #[test]
    fn a_track_in_sync_or_contradicted_by_its_shared_lines_gets_no_finding() {
        let events = [event(at(10, 5), at(11, 1))];
        let in_sync = analysis(Verdict::InSync, vec![Some(0)]);
        let late = analysis(Verdict::Shifted(1), vec![Some(0)]);
        let disagrees = Lines::Disagrees {
            source: 5,
            says: Verdict::InSync,
        };
        let tracks = [
            Track {
                id: 3,
                events: &events,
                analysis: &in_sync,
                lines: None,
            },
            Track {
                id: 6,
                events: &events,
                analysis: &late,
                lines: Some(&disagrees),
            },
        ];
        let (found, notes) = findings("/m/a.mkv", &video(), &tracks);
        assert!(found.is_empty(), "{found:?}");
        assert_eq!(
            notes,
            [
                "track 6: its times against the cuts say 1 frame late, its lines shared with track 5 say in sync: no fix"
            ]
        );
    }

    #[test]
    fn an_unclear_track_whose_times_point_two_ways_gets_a_note_and_no_finding() {
        let events: Vec<Event> = (0..20)
            .map(|n| event(at(3 * n, 0), at(3 * n + 1, 0)))
            .collect();
        let mut a = analysis(Verdict::Unclear, vec![None; 20]);
        a.rivals = vec![Rival {
            ours: (-2, 135),
            theirs: (24, 134),
            span: None,
        }];
        let track = Track {
            id: 3,
            events: &events,
            analysis: &a,
            lines: None,
        };
        let (found, notes) = findings("/m/a.mkv", &video(), &[track]);
        assert!(found.is_empty(), "{found:?}");
        assert_eq!(
            notes,
            ["track 3: unclear: 135 times on cuts at -2, 134 at +24"]
        );
    }

    #[test]
    fn a_track_a_second_off_on_short_shots_opens_on_the_cut_its_lines_are_timed_to() {
        // Every shot under two seconds: a time a second off its cut is nearer another one.
        let cuts = synthetic::short_cuts(1200);
        let video = synthetic::yuru(&cuts);
        let cut_ms: Vec<i64> = cuts.iter().map(|&c| synthetic::ms(c)).collect();
        for late in [24, -24] {
            let events = synthetic::track(&cuts, late);
            let a = analyse(&video, &events);
            let track = Track {
                id: 3,
                events: &events,
                analysis: &a,
                lines: None,
            };
            let (found, notes) = findings("/m/a.mkv", &video, &[track]);
            assert!(notes.is_empty(), "{late}: {notes:?}");
            let [f] = found.as_slice() else {
                panic!("{late}: {found:?}")
            };
            let [s] = f.timing.as_ref().unwrap().stretches.as_slice() else {
                panic!("{late}: {f:?}")
            };
            assert_eq!(s.frames, late);
            let shown = s.frame_ms.expect("a line at the stretch's offset");
            // Late, the cut's own frame; early, the frame before it.
            let on_or_before_a_cut = if late > 0 {
                cut_ms.contains(&shown)
            } else {
                cut_ms.iter().any(|&c| (c - 42 - shown).abs() <= 1)
            };
            assert!(on_or_before_a_cut, "{late}: {shown}");
            // From a line near the middle, where each time is nearer another cut than its own,
            // not from an end of the track, where no other cut is.
            let middle = cut_ms[0].midpoint(cut_ms[cut_ms.len() - 1]);
            assert!(
                (shown - middle).abs() < 5_000,
                "{late}: {shown}, middle {middle}"
            );
        }
    }

    #[test]
    fn a_track_flagged_for_part_of_it_does_not_follow_its_twins_and_keeps_its_note() {
        let cuts = synthetic::cuts(500);
        let video = synthetic::yuru(&cuts);
        // Shots from 9:00 to 15:00 five seconds late; the same lines in track 5 all on the cuts.
        let flagged = synthetic::track_by(&cuts, |cut| {
            if (540_000..900_000).contains(&synthetic::ms(cut)) {
                120
            } else {
                0
            }
        });
        let on = synthetic::track(&cuts, 0);
        let (a3, a5) = (analyse(&video, &flagged), analyse(&video, &on));
        assert_eq!(a3.verdict, Verdict::Unclear);
        assert_eq!(
            a3.rivals.iter().map(|r| r.span).collect::<Vec<_>>(),
            [Some((540_000, 900_000))]
        );
        let said = shared::lines_of(&video, &[(3, &flagged, &a3), (5, &on, &a5)]);
        assert_eq!(said[0], None);
        let tracks = [
            Track {
                id: 3,
                events: &flagged,
                analysis: &a3,
                lines: said[0].as_ref(),
            },
            Track {
                id: 5,
                events: &on,
                analysis: &a5,
                lines: said[1].as_ref(),
            },
        ];
        let (found, notes) = findings("/m/a.mkv", &video, &tracks);
        assert_eq!(found, []);
        let [note] = notes.as_slice() else {
            panic!("{notes:?}")
        };
        assert!(
            note.starts_with("track 3: unclear: 0:09:00.00 – 0:15:00.00: "),
            "{note}"
        );
    }

    #[test]
    fn a_track_a_second_late_after_its_first_third_says_where_and_follows_no_twins() {
        let cuts = synthetic::cuts(500);
        let video = synthetic::yuru(&cuts);
        // Its twins in track 5 all on the cuts: following them would move the whole track.
        let third = cuts[cuts.len() / 3];
        let split = synthetic::track_by(&cuts, |cut| if cut < third { 0 } else { 24 });
        let on = synthetic::track(&cuts, 0);
        let (a3, a5) = (analyse(&video, &split), analyse(&video, &on));
        assert_eq!(a3.verdict, Verdict::Unclear);
        let &[r] = a3.rivals.as_slice() else {
            panic!("{:?}", a3.rivals);
        };
        assert!(r.span.is_some(), "{r:?}");
        assert_eq!((r.ours.0, r.theirs.0), (0, 24), "{r:?}");
        let said = shared::lines_of(&video, &[(3, &split, &a3), (5, &on, &a5)]);
        assert_eq!(said[0], None);
        let tracks = [
            Track {
                id: 3,
                events: &split,
                analysis: &a3,
                lines: said[0].as_ref(),
            },
            Track {
                id: 5,
                events: &on,
                analysis: &a5,
                lines: said[1].as_ref(),
            },
        ];
        let (found, notes) = findings("/m/a.mkv", &video, &tracks);
        assert_eq!(found, []);
        let [note] = notes.as_slice() else {
            panic!("{notes:?}")
        };
        assert!(note.starts_with("track 3: unclear: "), "{note}");
    }

    #[test]
    fn a_findings_evidence_is_measured_around_its_analysis_centre_or_off_shared_lines_its_shift() {
        // A keyframe 3 frames after the one at 0:22.
        let mut keyframes: Vec<u64> = (0..=900).map(|i| i * 2_000_000_000).collect();
        keyframes.push(22_120_000_000);
        keyframes.sort_unstable();
        let video = Video::unjudged(40_000_000, keyframes);
        let events = [
            // Ends 2 frames after the keyframe at 0:04.
            event(at(1, 10), at(2, 2)),
            // Starts nearest the middle and ends 2 frames after the keyframe at 0:22, but a frame
            // before the next one: measured around 0, as the analysis counted, it is a frame early.
            event(at(10, 10), at(11, 2)),
            // Ends 20 frames after a keyframe.
            event(at(19, 10), at(19, 20)),
        ];
        let own = Analysis {
            centre: 0,
            ..analysis(Verdict::Shifted(2), vec![Some(0); 3])
        };
        let follows = Lines::Follows(Follow {
            source: 2,
            gap: 0,
            shared: Shared {
                times: 34,
                counts: crate::timing::wide::Hits::from([(0, 34)]),
            },
            verdict: Verdict::Shifted(2),
            each: vec![Some(0); 3],
            unshifted: Vec::new(),
        });
        let too_few = analysis(Verdict::TooFew, vec![None; 3]);
        let tracks = [
            Track {
                id: 3,
                events: &events,
                analysis: &own,
                lines: None,
            },
            Track {
                id: 4,
                events: &events,
                analysis: &too_few,
                lines: Some(&follows),
            },
        ];
        let (found, _) = findings("/m/a.mkv", &video, &tracks);
        let shown: Vec<(i64, Option<i64>)> = found
            .iter()
            .map(|f| {
                let fix = f.timing.as_ref().unwrap();
                (f.occurrences[0].start_ms, fix.stretches[0].frame_ms)
            })
            .collect();
        // Off shared lines, the stretch's own shift is all there is to measure around.
        assert_eq!(shown, [(at(1, 10), Some(4000)), (at(10, 10), Some(22_000))]);
    }

    #[test]
    fn evidence_from_times_at_either_end_of_time_does_not_overflow() {
        // Ends a frame after keyframes 1 and 0.
        let late = event(at(1, 0), at(1, 1));
        let early = event(-1000, at(0, 1));
        // A corrupt BlockDuration: from before 0 to the end of i64.
        let corrupt = event(-1000, i64::MAX);
        let whole = Stretch {
            from_ms: None,
            to_ms: None,
            frames: 1,
        };
        let got = evidence(&video(), &[&late, &corrupt], &whole, whole.frames);
        assert_eq!(got, Some((&late, at(1, 1))));
        // A stretch at the end of time: its middle is i64::MAX, and a line starts before 0.
        let last = Stretch {
            from_ms: Some(i64::MAX),
            to_ms: Some(i64::MAX),
            frames: 1,
        };
        let got = evidence(&video(), &[&early, &late], &last, last.frames);
        assert_eq!(got, Some((&late, at(1, 1))));
    }

    #[test]
    fn evidence_nearest_the_middle_rounds_the_middle_toward_the_stretchs_start() {
        // Both end a frame after a keyframe; the stretch's middle is -501 ms, nearer the first.
        let first = event(-1001, at(0, 1));
        let second = event(0, at(1, 1));
        let s = Stretch {
            from_ms: Some(-1001),
            to_ms: Some(0),
            frames: 1,
        };
        let got = evidence(&video(), &[&first, &second], &s, s.frames);
        assert_eq!(got, Some((&first, at(0, 1))));
    }

    #[test]
    fn an_unclear_track_with_multiple_rivals_gets_a_note_per_rival() {
        let events: Vec<Event> = (0..20)
            .map(|n| event(at(3 * n, 0), at(3 * n + 1, 0)))
            .collect();
        let r1 = Rival {
            ours: (0, 2),
            theirs: (120, 50),
            span: Some((180_000, 540_000)),
        };
        let r2 = Rival {
            ours: (0, 1),
            theirs: (-80, 42),
            span: Some((900_000, 1_260_000)),
        };
        let mut a = analysis(Verdict::Unclear, vec![None; 20]);
        a.rivals = vec![r1, r2];
        let track = Track {
            id: 3,
            events: &events,
            analysis: &a,
            lines: None,
        };
        let (found, notes) = findings("/m/a.mkv", &video(), &[track]);
        assert!(found.is_empty(), "{found:?}");
        assert_eq!(
            notes,
            [
                format!("track 3: unclear: {}", rival_words(&r1)),
                format!("track 3: unclear: {}", rival_words(&r2)),
            ]
        );
    }
}
