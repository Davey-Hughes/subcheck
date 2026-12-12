//! Same-language SRT/ASS/SSA superset/subset track-pair detection and subset cue timestamp derivation.

use std::cmp::Reverse;

use super::CueInput;
use super::align::normalize_words;
use super::place::{TrackGrid, originally_overlapped};

const TIME_TOLERANCE_MS: i64 = 1;
const FALLBACK_WINDOW_MS: i64 = 5_000;

/// Summary of one subtitle track considered for superset/subset pairing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TrackSummary<'a> {
    pub id: usize,
    pub language: &'a str,
    pub sdh: bool,
    pub cues: &'a [CueInput],
}

/// Primary track and the paired subset tracks whose times derive from it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrackGroup {
    pub primary: usize,
    pub paired: Vec<usize>,
}

/// Mapping from a subset cue to its best-matching cue in the superset track.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TwinMapping {
    pub subset_index: usize,
    pub superset_index: usize,
    pub exact_time: bool,
}

fn sorted_times(cues: &[CueInput]) -> Vec<(i64, i64)> {
    let mut times: Vec<(i64, i64)> = cues.iter().map(|c| (c.start_ms, c.end_ms)).collect();
    times.sort_unstable();
    times
}

fn has_time_match(superset_sorted: &[(i64, i64)], start_ms: i64, end_ms: i64) -> bool {
    let lo =
        superset_sorted.partition_point(|&(s, _)| s < start_ms.saturating_sub(TIME_TOLERANCE_MS));
    let hi = start_ms.saturating_add(TIME_TOLERANCE_MS);
    for &(s, e) in &superset_sorted[lo..] {
        if s > hi {
            break;
        }
        if e.abs_diff(end_ms) <= TIME_TOLERANCE_MS.unsigned_abs() {
            return true;
        }
    }
    false
}

fn count_time_matches(superset_sorted: &[(i64, i64)], subset: &[CueInput]) -> usize {
    subset
        .iter()
        .filter(|c| has_time_match(superset_sorted, c.start_ms, c.end_ms))
        .count()
}

fn has_ninety_percent_time_match(superset_sorted: &[(i64, i64)], subset: &[CueInput]) -> bool {
    !subset.is_empty()
        && count_time_matches(superset_sorted, subset).saturating_mul(10)
            >= subset.len().saturating_mul(9)
}

/// Return whether `superset` covers at least 90% of `subset`'s cue timestamps.
pub fn is_valid_subset_pair(superset: &[CueInput], subset: &[CueInput]) -> bool {
    let superset_times = sorted_times(superset);
    has_ninety_percent_time_match(&superset_times, subset)
}

fn can_pair_as_superset(sup: &TrackSummary<'_>, sub: &TrackSummary<'_>) -> bool {
    if sub.cues.is_empty() || !sup.language.eq_ignore_ascii_case(sub.language) {
        return false;
    }
    sup.cues.len() > sub.cues.len() || (sup.cues.len() == sub.cues.len() && sup.sdh && !sub.sdh)
}

/// Group same-language tracks where one superset covers at least 90% of a subset's cues.
pub fn detect_pairs(tracks: &[TrackSummary<'_>]) -> Vec<TrackGroup> {
    let mut order: Vec<usize> = (0..tracks.len()).collect();
    order.sort_by_key(|&i| {
        (
            Reverse(tracks[i].cues.len()),
            Reverse(tracks[i].sdh),
            tracks[i].id,
        )
    });

    let mut assigned = vec![false; tracks.len()];
    let mut groups = Vec::new();

    for &p_idx in &order {
        if assigned[p_idx] {
            continue;
        }
        assigned[p_idx] = true;

        let primary = &tracks[p_idx];
        let primary_times = sorted_times(primary.cues);
        let mut paired = Vec::new();

        for &s_idx in &order {
            if assigned[s_idx] {
                continue;
            }
            let candidate = &tracks[s_idx];
            if !can_pair_as_superset(primary, candidate) {
                continue;
            }
            if has_ninety_percent_time_match(&primary_times, candidate.cues) {
                assigned[s_idx] = true;
                paired.push(candidate.id);
            }
        }

        paired.sort_unstable();
        groups.push(TrackGroup {
            primary: primary.id,
            paired,
        });
    }

    groups.sort_by_key(|g| g.primary);
    groups
}

fn best_exact_time_match(
    superset: &[CueInput],
    sup_by_start: &[(i64, usize)],
    sub: &CueInput,
) -> Option<usize> {
    let lo =
        sup_by_start.partition_point(|&(s, _)| s < sub.start_ms.saturating_sub(TIME_TOLERANCE_MS));
    let hi = sub.start_ms.saturating_add(TIME_TOLERANCE_MS);
    let mut candidates = Vec::new();
    for &(s, sup_idx) in &sup_by_start[lo..] {
        if s > hi {
            break;
        }
        let sup = &superset[sup_idx];
        if sup.end_ms.abs_diff(sub.end_ms) <= TIME_TOLERANCE_MS.unsigned_abs() {
            candidates.push(sup_idx);
        }
    }

    match candidates.as_slice() {
        [] => None,
        [only] => Some(*only),
        many => {
            let sub_trimmed = sub.text.trim();
            let sub_norm = normalize_words(&sub.text);
            many.iter().copied().min_by_key(|&sup_idx| {
                let sup = &superset[sup_idx];
                let trimmed_match = sup.text.trim() == sub_trimmed;
                let norm_match = !trimmed_match && normalize_words(&sup.text) == sub_norm;
                let time_dist = sup
                    .start_ms
                    .abs_diff(sub.start_ms)
                    .saturating_add(sup.end_ms.abs_diff(sub.end_ms));
                (
                    !trimmed_match,
                    !(trimmed_match || norm_match),
                    time_dist,
                    sup_idx,
                )
            })
        }
    }
}

fn fallback_key(
    superset: &[CueInput],
    sub: &CueInput,
    sup_idx: usize,
    used: &[bool],
) -> (bool, u64, u64, usize) {
    let sup = &superset[sup_idx];
    (
        used[sup_idx],
        sup.start_ms.abs_diff(sub.start_ms),
        sup.end_ms.abs_diff(sub.end_ms),
        sup_idx,
    )
}

fn bounded_fallback_match(
    superset: &[CueInput],
    sup_by_start: &[(i64, usize)],
    sub: &CueInput,
    range: &std::ops::Range<usize>,
    used: &[bool],
) -> Option<usize> {
    if range.is_empty() {
        return None;
    }

    let win_lo = sub.start_ms.saturating_sub(FALLBACK_WINDOW_MS);
    let win_hi = sub.start_ms.saturating_add(FALLBACK_WINDOW_MS);
    let pos = sup_by_start.partition_point(|&(s, _)| s < win_lo);
    let candidates: Vec<usize> = sup_by_start[pos..]
        .iter()
        .take_while(|&&(s, _)| s <= win_hi)
        .filter_map(|&(_, sup_idx)| range.contains(&sup_idx).then_some(sup_idx))
        .collect();

    if candidates.is_empty() {
        return None;
    }

    let sub_trimmed = sub.text.trim();
    if !sub_trimmed.is_empty()
        && let Some(idx) = candidates
            .iter()
            .copied()
            .filter(|&sup_idx| superset[sup_idx].text.trim() == sub_trimmed)
            .min_by_key(|&sup_idx| fallback_key(superset, sub, sup_idx, used))
    {
        return Some(idx);
    }

    let sub_norm = normalize_words(&sub.text);
    if !sub_norm.is_empty()
        && let Some(idx) = candidates
            .iter()
            .copied()
            .filter(|&sup_idx| normalize_words(&superset[sup_idx].text) == sub_norm)
            .min_by_key(|&sup_idx| fallback_key(superset, sub, sup_idx, used))
    {
        return Some(idx);
    }

    candidates
        .iter()
        .copied()
        .min_by_key(|&sup_idx| fallback_key(superset, sub, sup_idx, used))
}

#[derive(Default)]
struct NearestBest {
    unused: Option<((u64, u64, usize), usize)>,
    any: Option<((u64, u64, usize), usize)>,
}

impl NearestBest {
    fn scan<'a>(
        &mut self,
        entries: impl IntoIterator<Item = &'a (i64, usize)>,
        superset: &[CueInput],
        sub: &CueInput,
        range: &std::ops::Range<usize>,
        used: &[bool],
    ) {
        for &(s, sup_idx) in entries {
            if let Some((best, _)) = self.unused
                && s.abs_diff(sub.start_ms) > best.0
            {
                break;
            }
            if !range.contains(&sup_idx) {
                continue;
            }
            let sup = &superset[sup_idx];
            let key = (
                sup.start_ms.abs_diff(sub.start_ms),
                sup.end_ms.abs_diff(sub.end_ms),
                sup_idx,
            );
            if !used[sup_idx] && self.unused.is_none_or(|(cur, _)| key < cur) {
                self.unused = Some((key, sup_idx));
            }
            if self.any.is_none_or(|(cur, _)| key < cur) {
                self.any = Some((key, sup_idx));
            }
        }
    }
}

fn nearest_by_start(
    superset: &[CueInput],
    sup_by_start: &[(i64, usize)],
    sub: &CueInput,
    range: &std::ops::Range<usize>,
    used: &[bool],
) -> Option<usize> {
    if range.is_empty() {
        return None;
    }

    let pos = sup_by_start.partition_point(|&(s, _)| s < sub.start_ms);
    let mut best = NearestBest::default();
    best.scan(sup_by_start[..pos].iter().rev(), superset, sub, range, used);
    best.scan(&sup_by_start[pos..], superset, sub, range, used);
    best.unused.or(best.any).map(|(_, idx)| idx)
}

fn enclosing_exact_twins(exact_twins: &[Option<usize>]) -> Vec<(Option<usize>, Option<usize>)> {
    let mut bounds = vec![(None, None); exact_twins.len()];
    let mut prev = None;
    for (twin, bound) in exact_twins.iter().zip(&mut bounds) {
        bound.0 = prev;
        if let Some(sup_idx) = *twin {
            prev = Some(sup_idx);
        }
    }
    let mut next = None;
    for (twin, bound) in exact_twins.iter().zip(&mut bounds).rev() {
        bound.1 = next;
        if let Some(sup_idx) = *twin {
            next = Some(sup_idx);
        }
    }
    bounds
}

/// Map each subset cue to its exact-time twin or nearest fallback cue in `superset`.
pub fn map_subset_twins(superset: &[CueInput], subset: &[CueInput]) -> Vec<TwinMapping> {
    if superset.is_empty() || subset.is_empty() {
        return Vec::new();
    }

    let mut sup_by_start: Vec<(i64, usize)> = superset
        .iter()
        .enumerate()
        .map(|(i, c)| (c.start_ms, i))
        .collect();
    sup_by_start.sort_unstable();

    let exact_twins: Vec<Option<usize>> = subset
        .iter()
        .map(|sub| best_exact_time_match(superset, &sup_by_start, sub))
        .collect();
    let bounds = enclosing_exact_twins(&exact_twins);

    let mut used = vec![false; superset.len()];
    for &sup_idx in exact_twins.iter().flatten() {
        used[sup_idx] = true;
    }

    let mut mappings = Vec::with_capacity(subset.len());
    let mut last_sup: Option<usize> = None;

    for (subset_index, sub) in subset.iter().enumerate() {
        if let Some(superset_index) = exact_twins[subset_index] {
            last_sup = Some(superset_index);
            mappings.push(TwinMapping {
                subset_index,
                superset_index,
                exact_time: true,
            });
            continue;
        }

        let (prev_exact, next_exact) = bounds[subset_index];
        let exact_lo = prev_exact.unwrap_or(0);
        let exact_hi = next_exact.unwrap_or(superset.len() - 1);

        let (weak, strict) = if exact_lo <= exact_hi {
            let weak_start = last_sup
                .filter(|&l| l >= exact_lo && l <= exact_hi)
                .unwrap_or(exact_lo);
            let weak_end = exact_hi + 1;
            let strict_start = prev_exact.map_or(weak_start, |p| weak_start.max(p + 1));
            let strict_end = next_exact.unwrap_or(weak_end).min(weak_end);
            (weak_start..weak_end, strict_start..strict_end)
        } else {
            (0..superset.len(), 0..superset.len())
        };

        // Prefer cues strictly between enclosing exact twins so non-exact fallbacks do not reuse and crush an exact twin.
        let superset_index = bounded_fallback_match(superset, &sup_by_start, sub, &strict, &used)
            .or_else(|| bounded_fallback_match(superset, &sup_by_start, sub, &weak, &used))
            .or_else(|| nearest_by_start(superset, &sup_by_start, sub, &strict, &used))
            .or_else(|| nearest_by_start(superset, &sup_by_start, sub, &weak, &used))
            .expect("weak monotonic range is non-empty");

        used[superset_index] = true;
        last_sup = Some(superset_index);
        mappings.push(TwinMapping {
            subset_index,
            superset_index,
            exact_time: false,
        });
    }

    mappings
}

/// Derive placed `(start_ms, end_ms)` pairs for `subset_orig` from placed `superset_times`
/// using `TrackGrid::SRT`.
pub fn derive_subset_times(
    superset_times: &[(i64, i64)],
    superset_orig: &[CueInput],
    subset_orig: &[CueInput],
    twins: &[TwinMapping],
) -> Vec<(i64, i64)> {
    derive_subset_times_on_grid(
        superset_times,
        superset_orig,
        subset_orig,
        twins,
        TrackGrid::SRT,
    )
}

/// Derive placed `(start_ms, end_ms)` pairs for `subset_orig` from placed `superset_times` on
/// `grid`, preserving originally overlapping cues when `grid.preserve_overlaps` is enabled.
pub fn derive_subset_times_on_grid(
    superset_times: &[(i64, i64)],
    superset_orig: &[CueInput],
    subset_orig: &[CueInput],
    twins: &[TwinMapping],
    grid: TrackGrid,
) -> Vec<(i64, i64)> {
    let _ = superset_orig;
    let step = grid.step_ms.max(1);
    let gap = grid.handover_gap_ms.max(0);
    let mut derived: Vec<(i64, i64)> = subset_orig
        .iter()
        .map(|c| {
            let start = grid.snap(c.start_ms);
            let dur = c.end_ms.saturating_sub(c.start_ms).max(step);
            let end = grid
                .snap(start.saturating_add(dur))
                .max(start.saturating_add(step));
            (start, end)
        })
        .collect();

    for twin in twins {
        let Some(sub) = subset_orig.get(twin.subset_index) else {
            continue;
        };
        let Some(&(sup_start, sup_end)) = superset_times.get(twin.superset_index) else {
            continue;
        };
        derived[twin.subset_index] = if twin.exact_time {
            let start = grid.snap(sup_start);
            let end = grid.snap(sup_end).max(start.saturating_add(step));
            (start, end)
        } else {
            let start = grid.snap(sup_start);
            let dur = sub.end_ms.saturating_sub(sub.start_ms).max(step);
            let end = grid
                .snap(start.saturating_add(dur))
                .max(start.saturating_add(step));
            (start, end)
        };
    }

    for i in 0..derived.len().saturating_sub(1) {
        let (start, end) = derived[i];
        let overlapped = grid.preserve_overlaps
            && originally_overlapped(
                subset_orig[i].start_ms,
                subset_orig[i].end_ms,
                subset_orig[i + 1].start_ms,
            );
        if overlapped {
            if derived[i + 1].0 < start {
                let next_dur = derived[i + 1].1.saturating_sub(derived[i + 1].0).max(step);
                let next_end = grid
                    .snap(start.saturating_add(next_dur))
                    .max(start.saturating_add(step));
                derived[i + 1] = (start, next_end);
            }
            continue;
        }

        // Need at least `step + gap` between adjacent starts so `start[i] + step <= end[i] <= start[i + 1] - gap`.
        let min_next_start = start.saturating_add(step.saturating_add(gap));
        if derived[i + 1].0 < min_next_start {
            let next_dur = derived[i + 1].1.saturating_sub(derived[i + 1].0).max(step);
            let next_start = grid.snap(min_next_start).max(min_next_start);
            let next_end = grid
                .snap(next_start.saturating_add(next_dur))
                .max(next_start.saturating_add(step));
            derived[i + 1] = (next_start, next_end);
        }
        let next_start = derived[i + 1].0;
        let limit = next_start.saturating_sub(gap);
        derived[i].1 = grid
            .snap(end.min(limit))
            .min(limit)
            .max(start.saturating_add(step));
    }

    derived
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cue(index: usize, start_ms: i64, end_ms: i64, text: &str) -> CueInput {
        CueInput {
            index,
            start_ms,
            end_ms,
            text: text.to_string(),
        }
    }

    #[test]
    fn detect_pairs_groups_sdh_superset_with_plain_subset() {
        let mut sdh_cues = Vec::new();
        let mut plain_cues = Vec::new();
        for (i, n) in (1_i64..=8).enumerate() {
            let start = n * 5_000;
            let end = start + 2_000;
            sdh_cues.push(cue(i, start, end, &format!("Line {i}")));
            let delta = if i % 2 == 0 { 1 } else { -1 };
            plain_cues.push(cue(i, start + delta, end - delta, &format!("Line {i}")));
        }
        sdh_cues.push(cue(8, 50_000, 51_500, "[door slams]"));
        sdh_cues.push(cue(9, 55_000, 56_500, "[music playing]"));

        let tracks = [
            TrackSummary {
                id: 4,
                language: "eng",
                sdh: false,
                cues: &plain_cues,
            },
            TrackSummary {
                id: 6,
                language: "eng",
                sdh: true,
                cues: &sdh_cues,
            },
        ];

        let groups = detect_pairs(&tracks);
        assert_eq!(
            groups,
            vec![TrackGroup {
                primary: 6,
                paired: vec![4],
            }]
        );
    }

    #[test]
    fn detect_pairs_does_not_pair_different_languages_or_unrelated_times() {
        let cues_a: Vec<CueInput> = (1_i64..=10)
            .enumerate()
            .map(|(i, n)| cue(i, n * 3_000, n * 3_000 + 1_500, "a"))
            .collect();
        let cues_half: Vec<CueInput> = (0_i64..10)
            .enumerate()
            .map(|(i, n)| {
                let start = if n < 5 {
                    (n + 1) * 3_000
                } else {
                    100_000 + n * 3_000
                };
                cue(i, start, start + 1_500, "b")
            })
            .collect();

        let same_lang_low_overlap = [
            TrackSummary {
                id: 1,
                language: "eng",
                sdh: true,
                cues: &cues_a,
            },
            TrackSummary {
                id: 2,
                language: "eng",
                sdh: false,
                cues: &cues_half,
            },
        ];
        assert_eq!(
            detect_pairs(&same_lang_low_overlap),
            vec![
                TrackGroup {
                    primary: 1,
                    paired: vec![],
                },
                TrackGroup {
                    primary: 2,
                    paired: vec![],
                },
            ]
        );

        let diff_lang_exact = [
            TrackSummary {
                id: 1,
                language: "eng",
                sdh: true,
                cues: &cues_a,
            },
            TrackSummary {
                id: 2,
                language: "fre",
                sdh: false,
                cues: &cues_a[..8],
            },
        ];
        assert_eq!(
            detect_pairs(&diff_lang_exact),
            vec![
                TrackGroup {
                    primary: 1,
                    paired: vec![],
                },
                TrackGroup {
                    primary: 2,
                    paired: vec![],
                },
            ]
        );
    }

    #[test]
    fn detect_pairs_prefers_more_cues_when_neither_flagged_sdh() {
        let cues_12: Vec<CueInput> = (1_i64..=12)
            .enumerate()
            .map(|(i, n)| cue(i, n * 4_000, n * 4_000 + 2_000, "x"))
            .collect();
        let cues_10 = &cues_12[..10];

        let tracks = [
            TrackSummary {
                id: 2,
                language: "eng",
                sdh: false,
                cues: cues_10,
            },
            TrackSummary {
                id: 5,
                language: "eng",
                sdh: false,
                cues: &cues_12,
            },
        ];

        assert_eq!(
            detect_pairs(&tracks),
            vec![TrackGroup {
                primary: 5,
                paired: vec![2],
            }]
        );
    }

    #[test]
    fn derive_subset_times_copies_exact_twins_and_falls_back_to_same_text_and_trims_overlap() {
        let superset_orig = vec![
            cue(0, 1_000, 3_000, "First line"),
            cue(1, 4_000, 6_000, "Shared line"),
            cue(2, 7_000, 9_000, "[footsteps]"),
            cue(3, 12_000, 14_000, "Shared line"),
            cue(4, 15_000, 17_000, "Last line"),
        ];
        let superset_times = vec![
            (1_200, 3_200),
            (4_500, 6_500),
            (7_100, 8_900),
            (12_300, 14_100),
            (15_100, 17_100),
        ];

        let subset_orig = vec![
            cue(0, 1_001, 2_999, "First line"),
            cue(1, 5_000, 16_000, "Shared line"),
            cue(2, 15_000, 17_000, "Last line"),
        ];

        let twins = map_subset_twins(&superset_orig, &subset_orig);
        assert_eq!(
            twins,
            vec![
                TwinMapping {
                    subset_index: 0,
                    superset_index: 0,
                    exact_time: true,
                },
                TwinMapping {
                    subset_index: 1,
                    superset_index: 1,
                    exact_time: false,
                },
                TwinMapping {
                    subset_index: 2,
                    superset_index: 4,
                    exact_time: true,
                },
            ]
        );

        let derived = derive_subset_times(&superset_times, &superset_orig, &subset_orig, &twins);
        assert_eq!(
            derived,
            vec![(1_200, 3_200), (4_500, 15_099), (15_100, 17_100),]
        );
    }

    #[test]
    fn map_subset_twins_prefers_matching_text_on_time_ties_and_falls_back_to_nearest_start() {
        let superset = vec![
            cue(0, 1_000, 2_000, "Other"),
            cue(1, 1_000, 2_000, "<i>Target</i>"),
            cue(2, 8_000, 9_500, "Nearby"),
        ];
        let subset = vec![
            cue(0, 1_000, 2_000, "Target"),
            cue(1, 7_500, 8_500, "Unmatched text"),
        ];

        let twins = map_subset_twins(&superset, &subset);
        assert_eq!(
            twins,
            vec![
                TwinMapping {
                    subset_index: 0,
                    superset_index: 1,
                    exact_time: true,
                },
                TwinMapping {
                    subset_index: 1,
                    superset_index: 2,
                    exact_time: false,
                },
            ]
        );
    }

    #[test]
    fn detect_pairs_equal_cue_count_pairs_only_when_sdh_differs() {
        let cues: Vec<CueInput> = (1_i64..=10)
            .enumerate()
            .map(|(i, n)| cue(i, n * 2_000, n * 2_000 + 1_000, "line"))
            .collect();

        let sdh_differs = [
            TrackSummary {
                id: 3,
                language: "eng",
                sdh: false,
                cues: &cues,
            },
            TrackSummary {
                id: 7,
                language: "eng",
                sdh: true,
                cues: &cues,
            },
        ];
        assert_eq!(
            detect_pairs(&sdh_differs),
            vec![TrackGroup {
                primary: 7,
                paired: vec![3],
            }]
        );

        let same_sdh = [
            TrackSummary {
                id: 3,
                language: "eng",
                sdh: false,
                cues: &cues,
            },
            TrackSummary {
                id: 7,
                language: "eng",
                sdh: false,
                cues: &cues,
            },
        ];
        assert_eq!(
            detect_pairs(&same_sdh),
            vec![
                TrackGroup {
                    primary: 3,
                    paired: vec![],
                },
                TrackGroup {
                    primary: 7,
                    paired: vec![],
                },
            ]
        );
    }

    #[test]
    fn map_subset_twins_matches_nearby_normalized_sdh_text_without_teleporting_to_distant_what() {
        let superset = vec![
            cue(0, 1_000, 2_000, "Intro"),
            cue(1, 3_000, 3_600, "Okay"),
            cue(2, 3_800, 4_500, "[gasps] What?"),
            cue(3, 5_000, 6_000, "Reply"),
            cue(4, 300_000, 301_000, "What?"),
        ];
        let subset = vec![
            cue(0, 1_000, 2_000, "Intro"),
            cue(1, 3_200, 4_500, "What?"),
            cue(2, 5_000, 6_000, "Reply"),
        ];

        let twins = map_subset_twins(&superset, &subset);
        assert_eq!(
            twins,
            vec![
                TwinMapping {
                    subset_index: 0,
                    superset_index: 0,
                    exact_time: true,
                },
                TwinMapping {
                    subset_index: 1,
                    superset_index: 2,
                    exact_time: false,
                },
                TwinMapping {
                    subset_index: 2,
                    superset_index: 3,
                    exact_time: true,
                },
            ]
        );

        let unbounded_twins = map_subset_twins(&superset[1..], &subset[1..2]);
        assert_eq!(
            unbounded_twins,
            vec![TwinMapping {
                subset_index: 0,
                superset_index: 1,
                exact_time: false,
            }]
        );
    }

    #[test]
    fn derive_subset_times_keeps_monotonic_non_overlapping_order_when_fallback_cues_cluster() {
        let superset_orig = vec![
            cue(0, 1_000, 2_000, "Intro"),
            cue(1, 4_000, 5_000, "First part"),
            cue(2, 5_500, 6_500, "Second part"),
            cue(3, 10_000, 11_000, "Outro"),
        ];
        let superset_times = vec![
            (1_200, 2_200),
            (4_200, 5_200),
            (5_700, 6_700),
            (10_200, 11_200),
        ];
        let subset_orig = vec![
            cue(0, 1_000, 2_000, "Intro"),
            cue(1, 4_100, 4_800, "Alpha"),
            cue(2, 4_200, 6_000, "Beta"),
            cue(3, 10_000, 11_000, "Outro"),
        ];

        let twins = map_subset_twins(&superset_orig, &subset_orig);
        assert_eq!(twins[1].superset_index, 1);
        assert_eq!(twins[2].superset_index, 2);

        let derived = derive_subset_times(&superset_times, &superset_orig, &subset_orig, &twins);
        for &(s, e) in &derived {
            assert!(s < e, "expected start < end, got ({s}, {e})");
        }
        for w in derived.windows(2) {
            assert!(w[0].1 < w[1].0, "expected end < next start, got {w:?}");
        }

        // Force two non-exact cues onto a single superset cue to exercise overlap/inversion repair.
        let single_sup = vec![cue(0, 4_000, 6_000, "Combined")];
        let two_sub = vec![
            cue(0, 4_000, 4_900, "Part 1"),
            cue(1, 4_100, 5_100, "Part 2"),
        ];
        let collapsed_twins = map_subset_twins(&single_sup, &two_sub);
        assert_eq!(collapsed_twins[0].superset_index, 0);
        assert_eq!(collapsed_twins[1].superset_index, 0);

        let collapsed_derived =
            derive_subset_times(&[(4_500, 6_500)], &single_sup, &two_sub, &collapsed_twins);
        for &(s, e) in &collapsed_derived {
            assert!(s < e, "expected start < end, got ({s}, {e})");
        }
        for w in collapsed_derived.windows(2) {
            assert!(w[0].1 < w[1].0, "expected end < next start, got {w:?}");
        }
    }

    #[test]
    fn derive_subset_times_clamps_zero_duration_malformed_last_cue_to_at_least_1ms() {
        let superset_orig = vec![
            cue(0, 1_000, 3_000, "First"),
            cue(1, 5_000, 6_000, "Second"),
        ];
        let superset_times = vec![(1_200, 3_200), (5_500, 6_500)];
        let subset_orig = vec![
            cue(0, 1_000, 3_000, "First"),
            cue(1, 5_200, 5_200, "Malformed zero"),
        ];

        let twins = map_subset_twins(&superset_orig, &subset_orig);
        let derived = derive_subset_times(&superset_times, &superset_orig, &subset_orig, &twins);
        assert_eq!(derived, vec![(1_200, 3_200), (5_500, 5_501)]);
        assert!(derived[1].1 - derived[1].0 >= 1);
    }

    #[test]
    fn map_subset_twins_uses_weak_and_nearest_by_start_beyond_5s_without_overflow() {
        // Adjacent exact twins (0 and 1) leave strict range empty -> weak range catches cue 1.
        let superset = vec![cue(0, 1_000, 2_000, "First"), cue(1, 5_000, 6_000, "Last")];
        let subset = vec![
            cue(0, 1_000, 2_000, "First"),
            cue(1, 2_200, 2_800, "Split"),
            cue(2, 5_000, 6_000, "Last"),
        ];
        let weak_twins = map_subset_twins(&superset, &subset);
        assert_eq!(weak_twins[1].superset_index, 0);

        // No cue within +/-5_000 ms of 20_000 -> falls back to nearest_by_start, preferring unused
        // and ignoring matching text outside the 5s window.
        let far_superset = vec![
            cue(0, 1_000, 2_000, "Anchor"),
            cue(1, 10_000, 11_000, "Mid A"),
            cue(2, 32_000, 33_000, "Mid B"),
            cue(3, 50_000, 51_000, "Target"),
        ];
        let far_subset = vec![
            cue(0, 1_000, 2_000, "Anchor"),
            cue(1, 20_000, 21_000, "Target"),
        ];
        let far_twins = map_subset_twins(&far_superset, &far_subset);
        assert_eq!(far_twins[1].superset_index, 1);

        // Extreme timestamps do not overflow window bounds or distance math.
        let extreme_superset = vec![cue(0, i64::MIN, i64::MIN + 500, "Start")];
        let extreme_subset = vec![cue(0, i64::MAX - 500, i64::MAX, "End")];
        let extreme_twins = map_subset_twins(&extreme_superset, &extreme_subset);
        assert_eq!(extreme_twins[0].superset_index, 0);
        assert!(!extreme_twins[0].exact_time);
    }

    #[test]
    fn derive_subset_times_on_grid_ass_snaps_fallbacks_uses_zero_handover_and_preserves_overlaps() {
        use crate::asr::place::TrackGrid;

        let grid = TrackGrid::ass(3);
        let superset_orig = vec![
            cue(0, 1_003, 2_503, "Exact line"),
            cue(1, 3_003, 4_203, "[sighs] Fallback line"),
            cue(2, 4_203, 5_603, "Next sequential"),
            cue(3, 8_003, 10_003, "Speaker A"),
            cue(4, 8_003, 9_503, "Speaker B"),
        ];
        let superset_times = vec![
            (1_403, 2_903),
            (3_403, 4_603),
            (4_203, 5_603),
            (8_403, 10_403),
            (8_403, 9_903),
        ];
        // Cue 1 has odd ms duration (1_004 ms) and is non-exact; its fallback end collides with
        // cue 2 (not originally overlapping), while cues 3 & 4 originally overlap simultaneously.
        let subset_orig = vec![
            cue(0, 1_003, 2_503, "Exact line"),
            cue(1, 3_053, 4_057, "Fallback line"),
            cue(2, 4_203, 5_603, "Next sequential"),
            cue(3, 8_003, 10_003, "Speaker A"),
            cue(4, 8_003, 9_503, "Speaker B"),
        ];
        let twins = vec![
            TwinMapping {
                subset_index: 0,
                superset_index: 0,
                exact_time: true,
            },
            TwinMapping {
                subset_index: 1,
                superset_index: 1,
                exact_time: false,
            },
            TwinMapping {
                subset_index: 2,
                superset_index: 2,
                exact_time: true,
            },
            TwinMapping {
                subset_index: 3,
                superset_index: 3,
                exact_time: true,
            },
            TwinMapping {
                subset_index: 4,
                superset_index: 4,
                exact_time: true,
            },
        ];

        let derived = derive_subset_times_on_grid(
            &superset_times,
            &superset_orig,
            &subset_orig,
            &twins,
            grid,
        );

        assert_eq!(derived[0], (1_403, 2_903));
        // Cue 1 snaps start/end onto % 10 == 3 and clamps end to cue 2's start with 0 ms gap.
        assert_eq!(derived[1].0.rem_euclid(10), 3);
        assert_eq!(derived[1].1.rem_euclid(10), 3);
        assert_eq!(derived[1], (3_403, 4_203));
        assert_eq!(derived[2], (4_203, 5_603));
        // Originally overlapping speakers keep their full overlapping durations.
        assert_eq!(derived[3], (8_403, 10_403));
        assert_eq!(derived[4], (8_403, 9_903));
        assert!(derived[3].1 > derived[4].0);
    }

    #[test]
    fn is_valid_subset_pair_checks_ninety_percent_threshold() {
        let superset: Vec<CueInput> = (1_i64..=10)
            .enumerate()
            .map(|(i, n)| cue(i, n * 3_000, n * 3_000 + 1_500, "Sup"))
            .collect();
        let nine_of_ten: Vec<CueInput> = (1_i64..=10)
            .enumerate()
            .map(|(i, n)| {
                let start = if i < 9 { n * 3_000 } else { 90_000 };
                cue(i, start, start + 1_500, "Sub")
            })
            .collect();
        let eight_of_ten: Vec<CueInput> = (1_i64..=10)
            .enumerate()
            .map(|(i, n)| {
                let start = if i < 8 { n * 3_000 } else { 90_000 + n * 2_000 };
                cue(i, start, start + 1_500, "Sub")
            })
            .collect();

        assert!(is_valid_subset_pair(&superset, &nine_of_ten));
        assert!(!is_valid_subset_pair(&superset, &eight_of_ten));
        assert!(!is_valid_subset_pair(&superset, &[]));
    }
}
