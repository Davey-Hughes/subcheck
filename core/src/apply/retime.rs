//! Applying an ASR [`RetimeFix`] to its SRT track and any paired subset tracks: skip resolution,
//! exact timestamp and text-fix payload verification, and `Timing::Retimed` map construction.

use std::collections::{BTreeMap, BTreeSet};

use super::patch::{self, Fix, Outcome, Track};
use super::shift;
use crate::blocks::Block;
use crate::store::{Finding, RetimeFix, Run, State};
use crate::subs::{self, Kind};
use crate::text;

/// Error message when a track's blocks or timestamps no longer match the scanned ASR check.
pub const RECHECK: &str = "file changed since ASR check; recheck";

/// Scanned `(old_start_ms, old_end_ms)` paired with resolved `(new_start_ms, new_end_ms)`.
pub type RetimePairs = Vec<patch::RetimePair>;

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
    pub applied_maps: BTreeMap<usize, RetimePairs>,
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
    raw: &'a str,
    before_ns: (i64, i64),
    target_ns: (i64, i64),
    old_start_ms: i64,
    old_end_ms: i64,
    new_start_ms: i64,
    new_end_ms: i64,
}

struct TrackCheck {
    track_id: usize,
    all_before: bool,
    all_after: bool,
    times: BlockTimes,
    changed: usize,
    pairs: RetimePairs,
}

fn payload_matches(
    track_id: usize,
    expected_raw: &str,
    old_start_ms: i64,
    old_end_ms: i64,
    block: &Block,
    text_fixes: &[Fix<'_>],
) -> bool {
    let Ok(payload) = std::str::from_utf8(subs::c_bytes(&block.payload)) else {
        return false;
    };
    let current_raw = payload.replace('\r', "");
    if current_raw == expected_raw.replace('\r', "") {
        return true;
    }
    let cleaned_original = text::cleaned(expected_raw, Kind::Srt).text;
    text_fixes.iter().any(|fix| {
        fix.finding.style.is_empty()
            && fix.finding.original == cleaned_original
            && fix.finding.occurrences.iter().any(|o| {
                o.track == track_id && o.start_ms == old_start_ms && o.end_ms == old_end_ms
            })
            && patch::patch_text(expected_raw, Kind::Srt, &fix.finding.original, &fix.text)
                .is_ok_and(|patched| patched.replace('\r', "") == current_raw)
    })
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

fn check_track(
    track_id: usize,
    expected: &[ExpectedCue<'_>],
    views: &[Track<'_>],
    text_fixes: &[Fix<'_>],
) -> Result<TrackCheck, &'static str> {
    let Some(view) = views.iter().find(|v| v.id == track_id) else {
        return Err(RECHECK);
    };
    if view.kind != Kind::Srt || view.blocks.len() != expected.len() {
        return Err(RECHECK);
    }

    let mut all_before = true;
    let mut all_after = true;
    let mut pairs = Vec::with_capacity(expected.len());

    for (i, exp) in expected.iter().enumerate() {
        if exp.block != i {
            return Err(RECHECK);
        }
        let block = &view.blocks[i];
        let Some(current_ns) = shift::scope_times(block, view.scale, view.default_duration) else {
            return Err(RECHECK);
        };
        if !payload_matches(
            track_id,
            exp.raw,
            exp.old_start_ms,
            exp.old_end_ms,
            block,
            text_fixes,
        ) {
            return Err(RECHECK);
        }
        all_before &= current_ns == exp.before_ns;
        all_after &= current_ns == exp.target_ns;
        pairs.push((
            (exp.old_start_ms, exp.old_end_ms),
            (exp.new_start_ms, exp.new_end_ms),
        ));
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
        pairs,
    })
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
            raw: &cue.raw,
            before_ns: cue.before_ns,
            target_ns: target_ns(ns, ne)?,
            old_start_ms: cue.old_start_ms,
            old_end_ms: cue.old_end_ms,
            new_start_ms: ns,
            new_end_ms: ne,
        });
    }
    Some(out)
}

fn build_paired_expected<'a>(
    cues: &'a [crate::store::PairedCue],
    resolved: &[(i64, i64)],
) -> Option<Vec<ExpectedCue<'a>>> {
    let mut out = Vec::with_capacity(cues.len());
    for (cue, &(ns, ne)) in cues.iter().zip(resolved) {
        out.push(ExpectedCue {
            block: cue.block,
            raw: &cue.raw,
            before_ns: cue.before_ns,
            target_ns: target_ns(ns, ne)?,
            old_start_ms: cue.old_start_ms,
            old_end_ms: cue.old_end_ms,
            new_start_ms: ns,
            new_end_ms: ne,
        });
    }
    Some(out)
}

/// Verify `entry` against `views` and plan its per-track `Edits.times` or `AlreadyApplied` maps.
pub fn plan(entry: &RetimeEntry<'_>, views: &[Track<'_>], text_fixes: &[Fix<'_>]) -> Plan {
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

    let Some(primary_expected) = build_primary_expected(&entry.fix.cues, &resolved.primary) else {
        return Plan::by_hand(RECHECK);
    };
    let primary_check = match check_track(entry.fix.track, &primary_expected, views, text_fixes) {
        Ok(check) => check,
        Err(why) => return Plan::by_hand(why),
    };

    let mut paired_checks = Vec::with_capacity(entry.fix.paired.len());
    for (paired_track, (_, resolved_times)) in entry.fix.paired.iter().zip(&resolved.paired) {
        if resolved_times.len() != paired_track.cues.len() {
            return Plan::by_hand(RECHECK);
        }
        let Some(expected) = build_paired_expected(&paired_track.cues, resolved_times) else {
            return Plan::by_hand(RECHECK);
        };
        match check_track(paired_track.track, &expected, views, text_fixes) {
            Ok(check) => paired_checks.push(check),
            Err(why) => return Plan::by_hand(why),
        }
    }

    let all_after = primary_check.all_after && paired_checks.iter().all(|c| c.all_after);
    let all_before = primary_check.all_before && paired_checks.iter().all(|c| c.all_before);

    if all_after {
        let mut applied_maps = BTreeMap::new();
        applied_maps.insert(primary_check.track_id, primary_check.pairs);
        for check in paired_checks {
            applied_maps.insert(check.track_id, check.pairs);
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
    use crate::apply::exact::Early;
    use crate::apply::patch::Timing;
    use crate::asr::place::{PlaceSummary, PlacementClass};
    use crate::store::{PairedCue, PairedRetimeTrack, RetimeCue};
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
            writable: Ok(Early::NONE),
        }
    }

    #[allow(clippy::too_many_lines)]
    fn sample_finding() -> Finding {
        let cues = vec![
            RetimeCue {
                block: 0,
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
            cues: vec![
                PairedCue {
                    block: 0,
                    raw: "<i>Teh cat</i> ran.".into(),
                    before_ns: (1_000_000_000, 2_500_000_000),
                    old_start_ms: 1_000,
                    old_end_ms: 2_500,
                    superset_index: 0,
                    exact_time: true,
                },
                PairedCue {
                    block: 1,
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
        let planned = plan(&entry, &views, &[]);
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
        let planned = plan(&entry, &views, &[]);
        assert_eq!(planned.outcome, Outcome::AlreadyApplied);
        assert!(planned.times.is_empty());
        assert_eq!(
            planned.applied_maps[&2],
            vec![
                ((1_000, 2_500), (1_400, 2_900)),
                ((4_000, 5_500), (4_000, 5_500)),
                ((8_000, 9_000), (8_400, 9_400)),
            ]
        );
        assert_eq!(
            planned.applied_maps[&1],
            vec![
                ((1_000, 2_500), (1_400, 2_900)),
                ((4_000, 5_500), (4_000, 5_500)),
            ]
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
        let planned = plan(&entry, &views_before, std::slice::from_ref(&text_fix));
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
            plan(&entry, &views_after, std::slice::from_ref(&text_fix)).outcome,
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
            plan(&entry, &views_ext, std::slice::from_ref(&text_fix)).outcome,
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
            plan(&entry, &views_mixed, &[]).outcome,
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
        let conflict = plan(&entry, &views, &[]);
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
        let bad_scale = plan(&entry2, &views_2ms, &[]);
        assert!(
            matches!(&bad_scale.outcome, Outcome::ByHand(msg) if msg.contains("TimestampScale")),
            "{:?}",
            bad_scale.outcome
        );
        assert!(bad_scale.times.is_empty());
    }
}
