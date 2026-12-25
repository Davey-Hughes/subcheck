//! Applying an ASR [`RetimeFix`] to its subtitle track and any paired subset tracks: skip
//! resolution, exact timestamp and text-fix payload verification, and `Timing::Retimed` map
//! construction.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use super::patch::{self, Fix, Outcome, Track};
use super::shift;
use crate::blocks::Block;
use crate::store::{Finding, PairedRetimeTrack, ResolvedRetime, RetimeFix, Run, State};
use crate::subs::{self, Kind};
use crate::text;

/// Error message when a track's blocks or timestamps no longer match the scanned ASR check.
pub const RECHECK: &str = "file changed since ASR check; recheck";

/// New block timestamps as `(block_index, timestamp_ticks, Some(duration_ticks))`.
pub type BlockTimes = Vec<(usize, i64, Option<u64>)>;

/// One ASR retime finding together with its fix payload and skipped primary cue indices.
#[derive(Debug, Clone, Copy)]
pub struct RetimeEntry<'a> {
    pub finding: &'a Finding,
    pub fix: &'a RetimeFix,
    pub skipped: &'a [usize],
}

impl RetimeEntry<'_> {
    /// Every track ID modified by this retime (primary track plus any paired subset tracks).
    pub fn track_ids(&self) -> impl Iterator<Item = usize> + '_ {
        std::iter::once(self.fix.track).chain(self.fix.paired.iter().map(|p| p.track))
    }
}

/// Planned result of checking one [`RetimeEntry`] against the current tracks on disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    pub outcome: Outcome,
    /// New block times per track ID (empty unless `outcome` is [`Outcome::Retimed`]).
    pub times: BTreeMap<usize, BlockTimes>,
    /// Post-retime occurrence lookup maps per track ID (populated when [`Outcome::AlreadyApplied`]).
    pub applied_maps: BTreeMap<usize, patch::TrackRetimeMap>,
}

impl Plan {
    fn by_hand(reason: impl Into<String>) -> Self {
        Self {
            outcome: Outcome::ByHand(reason.into()),
            times: BTreeMap::new(),
            applied_maps: BTreeMap::new(),
        }
    }
}

/// Accepted ASR retime findings in `run`, in run order.
pub fn fixes(run: &Run) -> Vec<RetimeEntry<'_>> {
    run.findings
        .iter()
        .filter_map(|finding| {
            let fix = finding.retime.as_deref()?;
            (run.state_of(finding.id) == State::Accepted).then(|| RetimeEntry {
                finding,
                fix,
                skipped: run
                    .decisions
                    .get(&finding.id)
                    .map_or(&[], |d| d.retime_skipped.as_slice()),
            })
        })
        .collect()
}

/// Already-applied ASR retime findings in `run` that are no longer `Accepted`, so post-retime
/// wording fixes still locate their occurrences via `Timing::Retimed`.
pub fn applied_only(run: &Run) -> Vec<RetimeEntry<'_>> {
    run.findings
        .iter()
        .filter_map(|finding| {
            let fix = finding.retime.as_deref()?;
            (run.state_of(finding.id) != State::Accepted && run.applied.contains(&finding.id)).then(
                || RetimeEntry {
                    finding,
                    fix,
                    skipped: run
                        .decisions
                        .get(&finding.id)
                        .map_or(&[], |d| d.retime_skipped.as_slice()),
                },
            )
        })
        .collect()
}

struct ExpectedCue<'a> {
    block: usize,
    style: &'a str,
    raw: &'a str,
    before_ns: (i64, i64),
    target_ns: (i64, i64),
    old_start_ms: i64,
    old_end_ms: i64,
}

struct TrackCheck {
    track_id: usize,
    all_before: bool,
    all_after: bool,
    times: BlockTimes,
    changed: usize,
    applied_map: patch::TrackRetimeMap,
}

/// Returns `Some(true)` for an exact body match, `Some(false)` when matched via an accepted text or
/// layout fix, and `None` when the block payload does not match.
fn payload_match(
    kind: Kind,
    track_id: usize,
    exp: &ExpectedCue<'_>,
    block: &Block,
    text_fixes: &[Fix<'_>],
) -> Option<bool> {
    let Ok(payload) = std::str::from_utf8(subs::c_bytes(&block.payload)) else {
        return None;
    };
    text::text_field(kind, payload)?;
    let current_body = text::raw(kind, payload).replace('\r', "");
    let expected_clean = exp.raw.replace('\r', "");
    if current_body == expected_clean {
        return Some(true);
    }
    let (expected_prefix, expected_text) = shift::fields_and_text(kind, &expected_clean);
    let (current_prefix, current_text) = shift::fields_and_text(kind, &current_body);
    let cleaned_original = text::cleaned(expected_text, kind).text;
    let matched_fix = text_fixes.iter().any(|fix| {
        if let Some(layout) = fix.layout {
            fix.finding.style == exp.style
                && layout.events.iter().any(|ev| {
                    ev.occurrence.track == track_id
                        && ev.occurrence.start_ms == exp.old_start_ms
                        && ev.occurrence.end_ms == exp.old_end_ms
                        && ev.source.replace('\r', "") == expected_clean
                        && ev.result.replace('\r', "") == current_body
                })
        } else {
            fix.finding.style == exp.style
                && current_prefix == expected_prefix
                && fix.finding.original == cleaned_original
                && fix.finding.occurrences.iter().any(|o| {
                    o.track == track_id
                        && o.start_ms == exp.old_start_ms
                        && o.end_ms == exp.old_end_ms
                })
                && patch::patch_text(expected_text, kind, &fix.finding.original, &fix.text)
                    .is_ok_and(|patched| patched.replace('\r', "") == current_text)
        }
    });
    matched_fix.then_some(false)
}

fn ns_to_scale(start_ns: i64, end_ns: i64, scale: u64) -> Result<(i64, Option<u64>), &'static str> {
    if scale == 0 || start_ns < 0 || end_ns < start_ns {
        return Err("track's TimestampScale cannot represent millisecond retime");
    }
    let scale = i128::from(scale);
    let start = i128::from(start_ns);
    let dur = i128::from(end_ns) - start;
    if start % scale != 0 || dur % scale != 0 {
        return Err("track's TimestampScale cannot represent millisecond retime");
    }
    let timestamp = i64::try_from(start / scale)
        .map_err(|_| "track's TimestampScale cannot represent millisecond retime")?;
    let duration = u64::try_from(dur / scale)
        .map_err(|_| "track's TimestampScale cannot represent millisecond retime")?;
    Ok((timestamp, Some(duration)))
}

fn augment(
    ci: usize,
    candidates: &[Vec<usize>],
    seen: &mut [usize],
    stamp: usize,
    match_of_block: &mut [Option<usize>],
    matched_for_cue: &mut [usize],
) -> bool {
    for &block_idx in &candidates[ci] {
        if seen[block_idx] == stamp {
            continue;
        }
        seen[block_idx] = stamp;
        let can_take = match match_of_block[block_idx] {
            None => true,
            Some(other_ci) => augment(
                other_ci,
                candidates,
                seen,
                stamp,
                match_of_block,
                matched_for_cue,
            ),
        };
        if can_take {
            match_of_block[block_idx] = Some(ci);
            matched_for_cue[ci] = block_idx;
            return true;
        }
    }
    false
}

fn match_ass_state(
    view: &Track<'_>,
    buckets: &HashMap<(i64, i64), Vec<usize>>,
    expected: &[ExpectedCue<'_>],
    text_fixes: &[Fix<'_>],
    after: bool,
) -> Option<Vec<usize>> {
    let mut candidates = Vec::with_capacity(expected.len());
    for exp in expected {
        let want_ns = if after { exp.target_ns } else { exp.before_ns };
        let bucket = buckets.get(&want_ns)?;
        let mut exact = Vec::new();
        let mut patched = Vec::new();
        for &block_idx in bucket {
            match payload_match(view.kind, view.id, exp, &view.blocks[block_idx], text_fixes) {
                Some(true) => exact.push(block_idx),
                Some(false) => patched.push(block_idx),
                None => {}
            }
        }
        if exact.is_empty() && patched.is_empty() {
            return None;
        }
        exact.extend(patched);
        candidates.push(exact);
    }

    let mut match_of_block = vec![None; view.blocks.len()];
    let mut matched_for_cue = vec![0; expected.len()];
    let mut seen = vec![0; view.blocks.len()];
    for ci in 0..expected.len() {
        if !augment(
            ci,
            &candidates,
            &mut seen,
            ci + 1,
            &mut match_of_block,
            &mut matched_for_cue,
        ) {
            return None;
        }
    }
    Some(matched_for_cue)
}

fn check_srt_track(
    track_id: usize,
    expected_block_count: usize,
    expected: &[ExpectedCue<'_>],
    view: &Track<'_>,
    text_fixes: &[Fix<'_>],
) -> Result<TrackCheck, &'static str> {
    if view.blocks.len() != expected.len()
        || (expected_block_count != 0 && view.blocks.len() != expected_block_count)
    {
        return Err(RECHECK);
    }

    let mut all_before = true;
    let mut all_after = true;
    let mut pairs = Vec::with_capacity(expected.len());
    let mut moved_blocks = BTreeSet::new();

    for (i, exp) in expected.iter().enumerate() {
        if exp.block != i {
            return Err(RECHECK);
        }
        let block = &view.blocks[i];
        let Some(current_ns) = shift::scope_times(block, view.scale, view.default_duration) else {
            return Err(RECHECK);
        };
        if payload_match(Kind::Srt, track_id, exp, block, text_fixes).is_none() {
            return Err(RECHECK);
        }
        all_before &= current_ns == exp.before_ns;
        all_after &= current_ns == exp.target_ns;
        pairs.push(patch::RetimePair {
            old: (exp.old_start_ms, exp.old_end_ms),
            block: i,
            style: exp.style.to_string(),
        });
        moved_blocks.insert(i);
    }

    if !all_before && !all_after {
        return Err(RECHECK);
    }

    let mut times = Vec::new();
    let mut changed = 0;
    if !all_after {
        for (i, exp) in expected.iter().enumerate() {
            if exp.target_ns != exp.before_ns {
                let (ts, dur) = ns_to_scale(exp.target_ns.0, exp.target_ns.1, view.scale)?;
                times.push((i, ts, dur));
                changed += 1;
            }
        }
    }

    Ok(TrackCheck {
        track_id,
        all_before,
        all_after,
        times,
        changed,
        applied_map: patch::TrackRetimeMap {
            pairs,
            moved_blocks,
        },
    })
}

fn check_ass_track(
    track_id: usize,
    expected_block_count: usize,
    expected: &[ExpectedCue<'_>],
    view: &Track<'_>,
    text_fixes: &[Fix<'_>],
    karaoke: bool,
) -> Result<TrackCheck, &'static str> {
    let karaoke_on_track = karaoke
        && text_fixes
            .iter()
            .any(|f| f.finding.occurrences.iter().any(|o| o.track == track_id));
    if expected_block_count != 0 && view.blocks.len() != expected_block_count && !karaoke_on_track {
        return Err(RECHECK);
    }

    let mut buckets: HashMap<(i64, i64), Vec<usize>> = HashMap::new();
    for (idx, block) in view.blocks.iter().enumerate() {
        if let Some(ns) = shift::scope_times(block, view.scale, view.default_duration) {
            buckets.entry(ns).or_default().push(idx);
        }
    }

    let matched_after = match_ass_state(view, &buckets, expected, text_fixes, true);
    let matched_before = match_ass_state(view, &buckets, expected, text_fixes, false);
    let all_after = matched_after.is_some();
    let all_before = matched_before.is_some();
    if !all_before && !all_after {
        return Err(RECHECK);
    }

    let applied_map = if let Some(matched) = matched_after {
        let pairs = expected
            .iter()
            .zip(&matched)
            .map(|(exp, &block)| patch::RetimePair {
                old: (exp.old_start_ms, exp.old_end_ms),
                block,
                style: exp.style.to_string(),
            })
            .collect();
        let moved_blocks = matched.into_iter().collect();
        patch::TrackRetimeMap {
            pairs,
            moved_blocks,
        }
    } else {
        patch::TrackRetimeMap::default()
    };

    let mut times = Vec::new();
    let mut changed = 0;
    if !all_after {
        let matched = matched_before
            .as_ref()
            .expect("checked !all_before && !all_after");
        for (exp, &block_idx) in expected.iter().zip(matched) {
            if exp.target_ns != exp.before_ns {
                let (ts, dur) = ns_to_scale(exp.target_ns.0, exp.target_ns.1, view.scale)?;
                times.push((block_idx, ts, dur));
                changed += 1;
            }
        }
        times.sort_by_key(|&(block_idx, _, _)| block_idx);
    }

    Ok(TrackCheck {
        track_id,
        all_before,
        all_after,
        times,
        changed,
        applied_map,
    })
}

fn check_track(
    track_id: usize,
    expected_kind: Kind,
    expected_block_count: usize,
    expected: &[ExpectedCue<'_>],
    views: &[Track<'_>],
    text_fixes: &[Fix<'_>],
    karaoke: bool,
) -> Result<TrackCheck, &'static str> {
    let Some(view) = views.iter().find(|v| v.id == track_id) else {
        return Err(RECHECK);
    };
    if view.kind != expected_kind {
        return Err(RECHECK);
    }
    match expected_kind {
        Kind::Srt => check_srt_track(track_id, expected_block_count, expected, view, text_fixes),
        Kind::Ass | Kind::Ssa => check_ass_track(
            track_id,
            expected_block_count,
            expected,
            view,
            text_fixes,
            karaoke,
        ),
    }
}

fn target_ns(start_ms: i64, end_ms: i64) -> Option<(i64, i64)> {
    let s = start_ms.checked_mul(1_000_000)?;
    let e = end_ms.checked_mul(1_000_000)?;
    (s >= 0 && e >= s).then_some((s, e))
}

fn build_primary_expected<'a>(
    cues: &'a [crate::store::RetimeCue],
    resolved: &[(i64, i64)],
) -> Option<Vec<ExpectedCue<'a>>> {
    let mut out = Vec::with_capacity(cues.len());
    for (cue, &(ns, ne)) in cues.iter().zip(resolved) {
        out.push(ExpectedCue {
            block: cue.block,
            style: &cue.style,
            raw: &cue.raw,
            before_ns: cue.before_ns,
            target_ns: target_ns(ns, ne)?,
            old_start_ms: cue.old_start_ms,
            old_end_ms: cue.old_end_ms,
        });
    }
    Some(out)
}

/// A paired track's cues with the times `resolved` gives them, or, where it has none, with those
/// they have: exactly, as whole milliseconds would move a cue timed finer.
fn build_paired_expected<'a>(
    cues: &'a [crate::store::PairedCue],
    resolved: Option<&[(i64, i64)]>,
) -> Option<Vec<ExpectedCue<'a>>> {
    if resolved.is_some_and(|times| times.len() != cues.len()) {
        return None;
    }
    let mut out = Vec::with_capacity(cues.len());
    for (i, cue) in cues.iter().enumerate() {
        out.push(ExpectedCue {
            block: cue.block,
            style: &cue.style,
            raw: &cue.raw,
            before_ns: cue.before_ns,
            target_ns: match resolved {
                Some(times) => target_ns(times[i].0, times[i].1)?,
                None => cue.before_ns,
            },
            old_start_ms: cue.old_start_ms,
            old_end_ms: cue.old_end_ms,
        });
    }
    Some(out)
}

/// Each of `fix`'s paired tracks, by `check`, at the times `resolved` gives it. When the superset
/// is found retimed (`applied`) a paired track may be where pairing's first rule put it instead, and
/// is then applied already.
fn check_paired<'a>(
    fix: &'a RetimeFix,
    resolved: &ResolvedRetime,
    applied: bool,
    check: impl Fn(&'a PairedRetimeTrack, &[ExpectedCue<'a>]) -> Result<TrackCheck, &'static str>,
) -> Result<Vec<TrackCheck>, &'static str> {
    let mut checks = Vec::with_capacity(fix.paired.len());
    for (paired, (_, times)) in fix.paired.iter().zip(&resolved.paired) {
        let expected = build_paired_expected(&paired.cues, times.as_deref()).ok_or(RECHECK)?;
        let mut checked = check(paired, &expected);
        if applied && !checked.as_ref().is_ok_and(|c| c.all_after) {
            let first = paired.first_rule_times(&resolved.primary, fix.grid());
            if let Some(expected) = build_paired_expected(&paired.cues, Some(&first))
                && let Ok(known) = check(paired, &expected)
                && known.all_after
            {
                checked = Ok(known);
            }
        }
        checks.push(checked?);
    }
    Ok(checks)
}

/// Verify `entry` against `views` and plan its per-track `Edits.times` or `AlreadyApplied` maps.
pub fn plan(
    entry: &RetimeEntry<'_>,
    views: &[Track<'_>],
    text_fixes: &[Fix<'_>],
    karaoke: bool,
) -> Plan {
    let resolved = match entry.fix.resolve(entry.skipped) {
        Ok(resolved) => resolved,
        Err(conflict) => {
            return Plan::by_hand(format!(
                "skipped cue conflict on cue #{} and #{}: {}",
                conflict.cue_index + 1,
                conflict.neighbour_index + 1,
                conflict.reason
            ));
        }
    };
    if resolved.primary.len() != entry.fix.cues.len()
        || resolved.paired.len() != entry.fix.paired.len()
    {
        return Plan::by_hand(RECHECK);
    }

    let expected_kind: Kind = entry.fix.kind.into();
    let Some(primary_expected) = build_primary_expected(&entry.fix.cues, &resolved.primary) else {
        return Plan::by_hand(RECHECK);
    };
    let primary_check = match check_track(
        entry.fix.track,
        expected_kind,
        entry.fix.block_count,
        &primary_expected,
        views,
        text_fixes,
        karaoke,
    ) {
        Ok(check) => check,
        Err(why) => return Plan::by_hand(why),
    };

    let check = |paired: &PairedRetimeTrack, expected: &[ExpectedCue<'_>]| {
        check_track(
            paired.track,
            expected_kind,
            paired.block_count,
            expected,
            views,
            text_fixes,
            karaoke,
        )
    };
    let paired_checks = match check_paired(entry.fix, &resolved, primary_check.all_after, check) {
        Ok(checks) => checks,
        Err(why) => return Plan::by_hand(why),
    };

    let all_after = primary_check.all_after && paired_checks.iter().all(|c| c.all_after);
    let all_before = primary_check.all_before && paired_checks.iter().all(|c| c.all_before);

    if all_after {
        let mut applied_maps = BTreeMap::new();
        applied_maps.insert(primary_check.track_id, primary_check.applied_map);
        for check in paired_checks {
            applied_maps.insert(check.track_id, check.applied_map);
        }
        return Plan {
            outcome: Outcome::AlreadyApplied,
            times: BTreeMap::new(),
            applied_maps,
        };
    }

    if !all_before {
        return Plan::by_hand(RECHECK);
    }

    let skipped = entry
        .skipped
        .iter()
        .copied()
        .filter(|&i| i < entry.fix.cues.len())
        .collect::<BTreeSet<_>>()
        .len();
    let events = primary_check.changed;
    let paired_events: usize = paired_checks.iter().map(|c| c.changed).sum();

    let mut times = BTreeMap::new();
    if !primary_check.times.is_empty() {
        times.insert(primary_check.track_id, primary_check.times);
    }
    for check in paired_checks {
        if !check.times.is_empty() {
            times.insert(check.track_id, check.times);
        }
    }

    Plan {
        outcome: Outcome::Retimed {
            events,
            skipped,
            paired_events,
        },
        times,
        applied_maps: BTreeMap::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::apply::exact::{Early, Output};
    use crate::apply::patch::Timing;
    use crate::asr::place::{PlaceSummary, PlacementClass};
    use crate::store::{PairedCue, RetimeCue, RetimeTrackKind};
    use crate::text::Occurrence;

    fn srt_block(start_ms: i64, end_ms: i64, text: &str) -> Block {
        Block {
            track: 1,
            timestamp: start_ms,
            duration: Some(u64::try_from(end_ms - start_ms).unwrap()),
            payload: text.as_bytes().to_vec(),
            position: 0,
        }
    }

    fn srt_track(id: usize, blocks: &[Block], scale: u64) -> Track<'_> {
        Track {
            id,
            kind: Kind::Srt,
            blocks,
            header: &[],
            scale,
            default_duration: None,
            timing: Timing::AsScanned,
            encodings: &[],
            exact_source: None,
            writable: Ok(Output::Text(Early::NONE)),
        }
    }

    #[allow(clippy::too_many_lines)]
    fn sample_finding() -> Finding {
        let cues = vec![
            RetimeCue {
                block: 0,
                style: String::new(),
                raw: "<i>Teh cat</i> ran.".into(),
                before_ns: (1_000_000_000, 2_500_000_000),
                after_ns: (1_400_000_000, 2_900_000_000),
                old_start_ms: 1_000,
                old_end_ms: 2_500,
                new_start_ms: 1_400,
                new_end_ms: 2_900,
                class: PlacementClass::VadConfirmed,
                flags: vec![],
                move_ms: 400,
                text_preview: String::new(),
            },
            RetimeCue {
                block: 1,
                style: String::new(),
                raw: "Second line.".into(),
                before_ns: (4_000_000_000, 5_500_000_000),
                after_ns: (4_500_000_000, 6_000_000_000),
                old_start_ms: 4_000,
                old_end_ms: 5_500,
                new_start_ms: 4_500,
                new_end_ms: 6_000,
                class: PlacementClass::WordOnly,
                flags: vec![],
                move_ms: 500,
                text_preview: String::new(),
            },
            RetimeCue {
                block: 2,
                style: String::new(),
                raw: "[door slams]".into(),
                before_ns: (8_000_000_000, 9_000_000_000),
                after_ns: (8_400_000_000, 9_400_000_000),
                old_start_ms: 8_000,
                old_end_ms: 9_000,
                new_start_ms: 8_400,
                new_end_ms: 9_400,
                class: PlacementClass::Sound,
                flags: vec![],
                move_ms: 400,
                text_preview: String::new(),
            },
        ];
        let paired = vec![PairedRetimeTrack {
            track: 1,
            name: "English Plain".into(),
            block_count: 2,
            untouched_blocks: 0,
            cues: vec![
                PairedCue {
                    block: 0,
                    style: String::new(),
                    raw: "<i>Teh cat</i> ran.".into(),
                    before_ns: (1_000_000_000, 2_500_000_000),
                    old_start_ms: 1_000,
                    old_end_ms: 2_500,
                    superset_index: 0,
                    exact_time: true,
                },
                PairedCue {
                    block: 1,
                    style: String::new(),
                    raw: "Second line.".into(),
                    before_ns: (4_000_000_000, 5_500_000_000),
                    old_start_ms: 4_000,
                    old_end_ms: 5_500,
                    superset_index: 1,
                    exact_time: true,
                },
            ],
        }];
        Finding {
            id: 10,
            file: "/m/ep01.mkv".into(),
            style: String::new(),
            original: "ASR retime".into(),
            suggestion: "retime 3 cues".into(),
            reason: "100% word match".into(),
            source: "asr".into(),
            occurrences: vec![Occurrence {
                track: 2,
                start_ms: 1_000,
                end_ms: 2_500,
            }],
            before: vec![],
            after: vec![],
            timing: None,
            retime: Some(Box::new(RetimeFix {
                track: 2,
                kind: RetimeTrackKind::Srt,
                block_count: 3,
                phase_ms: 0,
                untouched_blocks: 0,
                audio_track: 0,
                audio_name: "English".into(),
                audio_language: "eng".into(),
                lead_ms: 150,
                summary: PlaceSummary {
                    total_cues: 3,
                    total_words: 6,
                    matched_words: 6,
                    word_match_pct: 100,
                    has_vad: true,
                    median_move_ms: 400,
                    p90_move_ms: 500,
                    max_move_ms: 500,
                    vad_confirmed: 1,
                    word_only: 1,
                    gap_filled: 0,
                    shifted: 0,
                    sound: 1,
                    flagged: 0,
                },
                cues,
                flagged_order: vec![],
                paired,
            })),
        }
    }

    #[test]
    fn plan_retimes_primary_and_paired_track_atomically_with_skips() {
        let f = sample_finding();
        let fix = f.retime.as_deref().unwrap();
        let primary = [
            srt_block(1_000, 2_500, "<i>Teh cat</i> ran."),
            srt_block(4_000, 5_500, "Second line."),
            srt_block(8_000, 9_000, "[door slams]"),
        ];
        let paired = [
            srt_block(1_000, 2_500, "<i>Teh cat</i> ran."),
            srt_block(4_000, 5_500, "Second line."),
        ];
        let views = [
            srt_track(1, &paired, 1_000_000),
            srt_track(2, &primary, 1_000_000),
        ];

        let entry = RetimeEntry {
            finding: &f,
            fix,
            skipped: &[1],
        };
        let planned = plan(&entry, &views, &[], false);
        assert_eq!(
            planned.outcome,
            Outcome::Retimed {
                events: 2,
                skipped: 1,
                paired_events: 1,
            }
        );
        assert_eq!(
            planned.times[&2],
            vec![(0, 1_400, Some(1_500)), (2, 8_400, Some(1_000))]
        );
        assert_eq!(planned.times[&1], vec![(0, 1_400, Some(1_500))]);
    }

    #[test]
    fn plan_reports_already_applied_and_builds_retime_map() {
        let f = sample_finding();
        let fix = f.retime.as_deref().unwrap();
        let primary = [
            srt_block(1_400, 2_900, "<i>Teh cat</i> ran."),
            srt_block(4_000, 5_500, "Second line."),
            srt_block(8_400, 9_400, "[door slams]"),
        ];
        let paired = [
            srt_block(1_400, 2_900, "<i>Teh cat</i> ran."),
            srt_block(4_000, 5_500, "Second line."),
        ];
        let views = [
            srt_track(1, &paired, 1_000_000),
            srt_track(2, &primary, 1_000_000),
        ];
        let entry = RetimeEntry {
            finding: &f,
            fix,
            skipped: &[1],
        };
        let planned = plan(&entry, &views, &[], false);
        assert_eq!(planned.outcome, Outcome::AlreadyApplied);
        assert!(planned.times.is_empty());
        assert_eq!(
            planned.applied_maps[&2],
            patch::TrackRetimeMap {
                pairs: vec![
                    patch::RetimePair {
                        old: (1_000, 2_500),
                        block: 0,
                        style: String::new(),
                    },
                    patch::RetimePair {
                        old: (4_000, 5_500),
                        block: 1,
                        style: String::new(),
                    },
                    patch::RetimePair {
                        old: (8_000, 9_000),
                        block: 2,
                        style: String::new(),
                    },
                ],
                moved_blocks: BTreeSet::from([0, 1, 2]),
            }
        );
        assert_eq!(
            planned.applied_maps[&1],
            patch::TrackRetimeMap {
                pairs: vec![
                    patch::RetimePair {
                        old: (1_000, 2_500),
                        block: 0,
                        style: String::new(),
                    },
                    patch::RetimePair {
                        old: (4_000, 5_500),
                        block: 1,
                        style: String::new(),
                    },
                ],
                moved_blocks: BTreeSet::from([0, 1]),
            }
        );
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn plan_payload_guard_accepts_patched_text_fix_and_rejects_external_edit() {
        let f = sample_finding();
        let fix = f.retime.as_deref().unwrap();
        let typo = Finding {
            id: 1,
            file: "/m/ep01.mkv".into(),
            style: String::new(),
            original: "Teh cat ran.".into(),
            suggestion: "The cat ran.".into(),
            reason: "typo".into(),
            source: "llm".into(),
            occurrences: vec![
                Occurrence {
                    track: 1,
                    start_ms: 1_000,
                    end_ms: 2_500,
                },
                Occurrence {
                    track: 2,
                    start_ms: 1_000,
                    end_ms: 2_500,
                },
            ],
            before: vec![],
            after: vec![],
            timing: None,
            retime: None,
        };
        let text_fix = Fix {
            finding: &typo,
            text: "The cat ran.".into(),
            layout: None,
        };
        let entry = RetimeEntry {
            finding: &f,
            fix,
            skipped: &[],
        };

        // Text applied first (timestamps at before_ns, payloads patched) -> Retimed succeeds.
        let primary_before = [
            srt_block(1_000, 2_500, "<i>The cat</i> ran."),
            srt_block(4_000, 5_500, "Second line."),
            srt_block(8_000, 9_000, "[door slams]"),
        ];
        let paired_before = [
            srt_block(1_000, 2_500, "<i>The cat</i> ran."),
            srt_block(4_000, 5_500, "Second line."),
        ];
        let views_before = [
            srt_track(1, &paired_before, 1_000_000),
            srt_track(2, &primary_before, 1_000_000),
        ];
        let planned = plan(
            &entry,
            &views_before,
            std::slice::from_ref(&text_fix),
            false,
        );
        assert_eq!(
            planned.outcome,
            Outcome::Retimed {
                events: 3,
                skipped: 0,
                paired_events: 2,
            }
        );

        // Both text and retime already applied -> AlreadyApplied.
        let primary_after = [
            srt_block(1_400, 2_900, "<i>The cat</i> ran."),
            srt_block(4_500, 6_000, "Second line."),
            srt_block(8_400, 9_400, "[door slams]"),
        ];
        let paired_after = [
            srt_block(1_400, 2_900, "<i>The cat</i> ran."),
            srt_block(4_500, 6_000, "Second line."),
        ];
        let views_after = [
            srt_track(1, &paired_after, 1_000_000),
            srt_track(2, &primary_after, 1_000_000),
        ];
        assert_eq!(
            plan(&entry, &views_after, std::slice::from_ref(&text_fix), false).outcome,
            Outcome::AlreadyApplied
        );

        // Unrelated external payload edit -> ByHand(RECHECK).
        let external = [
            srt_block(1_000, 2_500, "Something completely unrelated."),
            srt_block(4_000, 5_500, "Second line."),
            srt_block(8_000, 9_000, "[door slams]"),
        ];
        let views_ext = [
            srt_track(1, &paired_before, 1_000_000),
            srt_track(2, &external, 1_000_000),
        ];
        assert_eq!(
            plan(&entry, &views_ext, std::slice::from_ref(&text_fix), false).outcome,
            Outcome::ByHand(RECHECK.into())
        );

        // Partial move (one block at after_ns, rest at before_ns) -> ByHand(RECHECK).
        let mixed = [
            srt_block(1_400, 2_900, "<i>Teh cat</i> ran."),
            srt_block(4_000, 5_500, "Second line."),
            srt_block(8_000, 9_000, "[door slams]"),
        ];
        let views_mixed = [
            srt_track(1, &paired_before, 1_000_000),
            srt_track(2, &mixed, 1_000_000),
        ];
        assert_eq!(
            plan(&entry, &views_mixed, &[], false).outcome,
            Outcome::ByHand(RECHECK.into())
        );
    }

    #[test]
    fn plan_rejects_skip_order_conflict_and_indivisible_timestamp_scale() {
        // Order conflict: cue 0 shifts later past cue 1's old_start, then skipping cue 1 inverts order.
        let mut f = sample_finding();
        {
            let fix = f.retime.as_deref_mut().unwrap();
            fix.paired.clear();
            fix.cues[0].new_start_ms = 4_500;
            fix.cues[0].new_end_ms = 5_500;
            fix.cues[0].after_ns = (4_500_000_000, 5_500_000_000);
            fix.cues[1].new_start_ms = 6_000;
            fix.cues[1].new_end_ms = 7_000;
            fix.cues[1].after_ns = (6_000_000_000, 7_000_000_000);
        }
        let primary = [
            srt_block(1_000, 2_500, "<i>Teh cat</i> ran."),
            srt_block(4_000, 5_500, "Second line."),
            srt_block(8_000, 9_000, "[door slams]"),
        ];
        let views = [srt_track(2, &primary, 1_000_000)];
        let entry = RetimeEntry {
            finding: &f,
            fix: f.retime.as_deref().unwrap(),
            skipped: &[1],
        };
        let conflict = plan(&entry, &views, &[], false);
        assert!(
            matches!(
                &conflict.outcome,
                Outcome::ByHand(msg) if msg.contains("skipped cue conflict on cue #2 and #1: cue #2 start")
            ),
            "{:?}",
            conflict.outcome
        );

        // Non-standard TimestampScale (2 ms ticks) with an odd millisecond target -> ByHand.
        let mut f2 = sample_finding();
        {
            let fix = f2.retime.as_deref_mut().unwrap();
            fix.paired.clear();
            fix.cues[0].new_start_ms = 1_401;
            fix.cues[0].new_end_ms = 2_901;
            fix.cues[0].after_ns = (1_401_000_000, 2_901_000_000);
        }
        let scale_2ms_blocks = [
            Block {
                track: 1,
                timestamp: 500,
                duration: Some(750),
                payload: b"<i>Teh cat</i> ran.".to_vec(),
                position: 0,
            },
            Block {
                track: 1,
                timestamp: 2_000,
                duration: Some(750),
                payload: b"Second line.".to_vec(),
                position: 0,
            },
            Block {
                track: 1,
                timestamp: 4_000,
                duration: Some(500),
                payload: b"[door slams]".to_vec(),
                position: 0,
            },
        ];
        let views_2ms = [srt_track(2, &scale_2ms_blocks, 2_000_000)];
        let entry2 = RetimeEntry {
            finding: &f2,
            fix: f2.retime.as_deref().unwrap(),
            skipped: &[],
        };
        let bad_scale = plan(&entry2, &views_2ms, &[], false);
        assert!(
            matches!(&bad_scale.outcome, Outcome::ByHand(msg) if msg.contains("TimestampScale")),
            "{:?}",
            bad_scale.outcome
        );
        assert!(bad_scale.times.is_empty());
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn plan_ass_handles_block_permutation_readorder_renumbering_ass_layout_and_karaoke_count() {
        use crate::store::{AssLayout, AssLayoutEvent};

        fn ass_track(id: usize, blocks: &[Block]) -> Track<'_> {
            Track {
                id,
                kind: Kind::Ass,
                blocks,
                header: b"[Script Info]\nScriptType: v4.00+\n",
                scale: 1_000_000,
                default_duration: None,
                timing: Timing::AsScanned,
                encodings: &[],
                exact_source: None,
                writable: Ok(Output::Text(Early::NONE)),
            }
        }
        let ass_block = |read_order: u32, start_ms: i64, end_ms: i64, body: &str| Block {
            track: 1,
            timestamp: start_ms,
            duration: Some(u64::try_from(end_ms - start_ms).unwrap()),
            payload: format!("{read_order},{body}").into_bytes(),
            position: 0,
        };

        let cue0_raw = r"0,Default,,0,0,0,,{\i1}Teh cat{\i0} ran.";
        let cue1_raw = r"0,Default,,0,0,0,,{\be2}Grape\Nfruit\Nwater";
        let sign_raw = r"0,Sign,,0,0,0,,{\pos(100,20)}SIGN";

        let f = Finding {
            id: 20,
            file: "/m/ep01.mkv".into(),
            style: String::new(),
            original: "ASR retime".into(),
            suggestion: "retime 2 cues".into(),
            reason: "100% word match".into(),
            source: "asr".into(),
            occurrences: vec![Occurrence {
                track: 2,
                start_ms: 1_000,
                end_ms: 2_500,
            }],
            before: vec![],
            after: vec![],
            timing: None,
            retime: Some(Box::new(RetimeFix {
                track: 2,
                kind: RetimeTrackKind::Ass,
                block_count: 3,
                phase_ms: 0,
                untouched_blocks: 1,
                audio_track: 0,
                audio_name: "English".into(),
                audio_language: "eng".into(),
                lead_ms: 150,
                summary: PlaceSummary {
                    total_cues: 2,
                    total_words: 6,
                    matched_words: 6,
                    word_match_pct: 100,
                    has_vad: true,
                    median_move_ms: 2_000,
                    p90_move_ms: 2_000,
                    max_move_ms: 2_000,
                    vad_confirmed: 2,
                    word_only: 0,
                    gap_filled: 0,
                    shifted: 0,
                    sound: 0,
                    flagged: 0,
                },
                cues: vec![
                    RetimeCue {
                        block: 0,
                        style: "Default".into(),
                        raw: cue0_raw.into(),
                        before_ns: (1_000_000_000, 2_500_000_000),
                        after_ns: (3_000_000_000, 4_500_000_000),
                        old_start_ms: 1_000,
                        old_end_ms: 2_500,
                        new_start_ms: 3_000,
                        new_end_ms: 4_500,
                        class: PlacementClass::VadConfirmed,
                        flags: vec![],
                        move_ms: 2_000,
                        text_preview: String::new(),
                    },
                    RetimeCue {
                        block: 2,
                        style: "Default".into(),
                        raw: cue1_raw.into(),
                        before_ns: (4_000_000_000, 5_500_000_000),
                        after_ns: (4_800_000_000, 6_300_000_000),
                        old_start_ms: 4_000,
                        old_end_ms: 5_500,
                        new_start_ms: 4_800,
                        new_end_ms: 6_300,
                        class: PlacementClass::VadConfirmed,
                        flags: vec![],
                        move_ms: 800,
                        text_preview: String::new(),
                    },
                ],
                flagged_order: vec![],
                paired: vec![],
            })),
        };
        let entry = RetimeEntry {
            finding: &f,
            fix: f.retime.as_deref().unwrap(),
            skipped: &[],
        };

        // 1. After-state with ReadOrder renumbered and cue 0 permuted after untouched sign at 2_000..2_800.
        let after_permuted = [
            ass_block(50, 2_000, 2_800, sign_raw),
            ass_block(51, 3_000, 4_500, cue0_raw),
            ass_block(52, 4_800, 6_300, cue1_raw),
        ];
        let planned_after = plan(&entry, &[ass_track(2, &after_permuted)], &[], false);
        assert_eq!(planned_after.outcome, Outcome::AlreadyApplied);
        assert!(planned_after.times.is_empty());
        assert_eq!(
            planned_after.applied_maps[&2],
            patch::TrackRetimeMap {
                pairs: vec![
                    patch::RetimePair {
                        old: (1_000, 2_500),
                        block: 1,
                        style: "Default".into(),
                    },
                    patch::RetimePair {
                        old: (4_000, 5_500),
                        block: 2,
                        style: "Default".into(),
                    },
                ],
                moved_blocks: BTreeSet::from([1, 2]),
            }
        );

        // 2. Payload guard accepts plain ASS patch_text + approved AssLayoutEvent (before and after).
        let typo_finding = Finding {
            id: 1,
            file: "/m/ep01.mkv".into(),
            style: "Default".into(),
            original: "Teh cat ran.".into(),
            suggestion: "The cat ran.".into(),
            reason: "typo".into(),
            source: "llm".into(),
            occurrences: vec![Occurrence {
                track: 2,
                start_ms: 1_000,
                end_ms: 2_500,
            }],
            before: vec![],
            after: vec![],
            timing: None,
            retime: None,
        };
        let layout_finding = Finding {
            id: 2,
            file: "/m/ep01.mkv".into(),
            style: "Default".into(),
            original: "Grape fruit water".into(),
            suggestion: "Grapefruit".into(),
            reason: "typo".into(),
            source: "llm".into(),
            occurrences: vec![Occurrence {
                track: 2,
                start_ms: 4_000,
                end_ms: 5_500,
            }],
            before: vec![],
            after: vec![],
            timing: None,
            retime: None,
        };
        let cue0_patched = r"0,Default,,0,0,0,,{\i1}The cat{\i0} ran.";
        let cue1_layout_result = r"0,Default,,0,0,0,,{\be2}Grape-\Nfruit";
        let approved_layout = AssLayout {
            source_rows: vec!["Grape".into(), "fruit".into(), "water".into()],
            result_rows: vec!["Grape-".into(), "fruit".into()],
            events: vec![AssLayoutEvent {
                occurrence: Occurrence {
                    track: 2,
                    start_ms: 4_000,
                    end_ms: 5_500,
                },
                source: cue1_raw.into(),
                result: cue1_layout_result.into(),
            }],
        };
        let text_fixes = [
            Fix {
                finding: &typo_finding,
                text: "The cat ran.".into(),
                layout: None,
            },
            Fix {
                finding: &layout_finding,
                text: "Grapefruit".into(),
                layout: Some(&approved_layout),
            },
        ];

        // Before-retime with patched payloads and ReadOrder renumbered -> Retimed with matched_before indices.
        let before_patched = [
            ass_block(10, 1_000, 2_500, cue0_patched),
            ass_block(11, 2_000, 2_800, sign_raw),
            ass_block(12, 4_000, 5_500, cue1_layout_result),
        ];
        let planned_before = plan(&entry, &[ass_track(2, &before_patched)], &text_fixes, false);
        assert_eq!(
            planned_before.outcome,
            Outcome::Retimed {
                events: 2,
                skipped: 0,
                paired_events: 0,
            }
        );
        assert_eq!(
            planned_before.times[&2],
            vec![(0, 3_000, Some(1_500)), (2, 4_800, Some(1_500))]
        );

        // After-retime with patched payloads and block permutation -> AlreadyApplied.
        let after_patched = [
            ass_block(80, 2_000, 2_800, sign_raw),
            ass_block(81, 3_000, 4_500, cue0_patched),
            ass_block(82, 4_800, 6_300, cue1_layout_result),
        ];
        let planned_both = plan(&entry, &[ass_track(2, &after_patched)], &text_fixes, false);
        assert_eq!(planned_both.outcome, Outcome::AlreadyApplied);

        // Changing Layer-through-Effect prefix (Layer 0 -> 1) on plain patch_text must be rejected.
        let bad_prefix = [
            ass_block(
                10,
                1_000,
                2_500,
                r"1,Default,,0,0,0,,{\i1}The cat{\i0} ran.",
            ),
            ass_block(11, 2_000, 2_800, sign_raw),
            ass_block(12, 4_000, 5_500, cue1_layout_result),
        ];
        assert_eq!(
            plan(&entry, &[ass_track(2, &bad_prefix)], &text_fixes, false).outcome,
            Outcome::ByHand(RECHECK.into())
        );

        // 3. Block-count guard rejects unexpected block addition unless karaoke && text_fix targets track.
        let extra_karaoke_letter = [
            ass_block(80, 2_000, 2_800, sign_raw),
            ass_block(81, 2_500, 2_700, r"0,OP,,0,0,0,,{\pos(200,40)}x"),
            ass_block(82, 3_000, 4_500, cue0_patched),
            ass_block(83, 4_800, 6_300, cue1_layout_result),
        ];
        assert_eq!(
            plan(
                &entry,
                &[ass_track(2, &extra_karaoke_letter)],
                &text_fixes,
                false
            )
            .outcome,
            Outcome::ByHand(RECHECK.into())
        );
        assert_eq!(
            plan(&entry, &[ass_track(2, &extra_karaoke_letter)], &[], true).outcome,
            Outcome::ByHand(RECHECK.into())
        );
        assert_eq!(
            plan(
                &entry,
                &[ass_track(2, &extra_karaoke_letter)],
                &text_fixes,
                true
            )
            .outcome,
            Outcome::AlreadyApplied
        );
    }
}
