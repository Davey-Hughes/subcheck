//! Two-model ASR placement stability comparison and disagreement aggregation.

use std::collections::{HashMap, VecDeque};

use subcheck_core::asr::place::{PlacePlan, PlacedCue, PlacementClass};

/// Per-class agreement metrics between primary and comparison placed cue starts.
#[derive(Debug, Clone, PartialEq)]
pub struct ClassBucket {
    pub label: &'static str,
    pub count: usize,
    pub within_100ms_pct: f64,
    pub over_500ms_pct: f64,
    pub median_abs_ms: f64,
}

/// Before-vs-after distance distribution against the comparison model's placed starts.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HeldOutBuckets {
    pub count: usize,
    pub lt_150ms_pct: f64,
    pub lt_300ms_pct: f64,
    pub gt_500ms_pct: f64,
}

/// Single matched cue disagreement recorded for verbose reporting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Disagreement {
    pub episode: String,
    pub track_name: String,
    pub cue_index: usize,
    pub class: PlacementClass,
    pub primary_ms: i64,
    pub compare_ms: i64,
    pub delta_ms: i64,
    pub text_preview: String,
}

/// Aggregated stability comparison across all matched tracks and episodes.
#[derive(Debug, Clone, PartialEq)]
pub struct StabilitySummary {
    pub buckets: Vec<ClassBucket>,
    pub before_vs_compare: Option<HeldOutBuckets>,
    pub after_vs_compare: Option<HeldOutBuckets>,
    pub worst: Vec<Disagreement>,
}

#[derive(Debug, Clone)]
struct MatchedRecord {
    old_start_ms: i64,
    disagreement: Disagreement,
}

/// Accumulates matched primary/comparison cue pairs across tracks.
#[derive(Debug, Default)]
pub struct StabilityAccumulator {
    records: Vec<MatchedRecord>,
}

impl StabilityAccumulator {
    /// Create an empty accumulator.
    pub fn new() -> Self {
        Self::default()
    }

    /// Match cues between `primary` and `compare`, returning the matched cue count.
    ///
    /// Uses `index` when cue counts and `(old_start_ms, old_end_ms, text_preview)` match across the
    /// track, falling back to `(old_start_ms, old_end_ms, text_preview)` queues so differing ASS
    /// stage-3 style drops never pair unrelated cues.
    pub fn add_track(
        &mut self,
        episode: &str,
        track_name: &str,
        primary: &PlacePlan,
        compare: &PlacePlan,
    ) -> usize {
        let compare_by_index: HashMap<usize, &PlacedCue> =
            compare.cues.iter().map(|c| (c.index, c)).collect();
        let all_match_by_index = primary.cues.len() == compare.cues.len()
            && compare_by_index.len() == compare.cues.len()
            && primary.cues.iter().all(|a| {
                compare_by_index
                    .get(&a.index)
                    .is_some_and(|b| cue_identity(a) == cue_identity(b))
            });

        let mut matched = 0;
        if all_match_by_index {
            for a in &primary.cues {
                let b = compare_by_index[&a.index];
                self.push_pair(episode, track_name, a, b);
                matched += 1;
            }
        } else {
            let mut by_key: HashMap<(i64, i64, &str), VecDeque<&PlacedCue>> = HashMap::new();
            for c in &compare.cues {
                by_key.entry(cue_identity(c)).or_default().push_back(c);
            }
            for a in &primary.cues {
                let Some(queue) = by_key.get_mut(&cue_identity(a)) else {
                    continue;
                };
                let Some(b) = queue.pop_front() else {
                    continue;
                };
                self.push_pair(episode, track_name, a, b);
                matched += 1;
            }
        }
        matched
    }

    fn push_pair(&mut self, episode: &str, track_name: &str, a: &PlacedCue, b: &PlacedCue) {
        self.records.push(MatchedRecord {
            old_start_ms: a.old_start_ms,
            disagreement: Disagreement {
                episode: episode.to_owned(),
                track_name: track_name.to_owned(),
                cue_index: a.index,
                class: a.class,
                primary_ms: a.new_start_ms,
                compare_ms: b.new_start_ms,
                delta_ms: a.new_start_ms.saturating_sub(b.new_start_ms),
                text_preview: a.text_preview.clone(),
            },
        });
    }

    /// Summarize per-class stability, dialogue held-out buckets, and top-`top_n` disagreements.
    pub fn summarize(&self, top_n: usize) -> StabilitySummary {
        const CLASSES: [(PlacementClass, &str); 5] = [
            (PlacementClass::VadConfirmed, "VAD-confirmed"),
            (PlacementClass::WordOnly, "word-only"),
            (PlacementClass::GapFilled, "gap-filled"),
            (PlacementClass::Shifted, "shifted"),
            (PlacementClass::Sound, "sound"),
        ];

        let mut buckets: Vec<ClassBucket> = CLASSES
            .iter()
            .map(|&(class, label)| {
                let deltas = self
                    .records
                    .iter()
                    .filter(|r| r.disagreement.class == class)
                    .map(|r| {
                        r.disagreement
                            .primary_ms
                            .abs_diff(r.disagreement.compare_ms)
                    });
                build_class_bucket(label, deltas)
            })
            .collect();

        let all_deltas = self.records.iter().map(|r| {
            r.disagreement
                .primary_ms
                .abs_diff(r.disagreement.compare_ms)
        });
        buckets.push(build_class_bucket("all", all_deltas));

        let before_vs_compare = held_out_buckets(
            self.records
                .iter()
                .filter(|r| r.disagreement.class != PlacementClass::Sound)
                .map(|r| r.old_start_ms.abs_diff(r.disagreement.compare_ms)),
        );
        let after_vs_compare = held_out_buckets(
            self.records
                .iter()
                .filter(|r| r.disagreement.class != PlacementClass::Sound)
                .map(|r| {
                    r.disagreement
                        .primary_ms
                        .abs_diff(r.disagreement.compare_ms)
                }),
        );

        let mut worst: Vec<Disagreement> = self
            .records
            .iter()
            .map(|r| r.disagreement.clone())
            .collect();
        worst.sort_by(|a, b| {
            b.delta_ms
                .unsigned_abs()
                .cmp(&a.delta_ms.unsigned_abs())
                .then_with(|| a.episode.cmp(&b.episode))
                .then_with(|| a.track_name.cmp(&b.track_name))
                .then_with(|| a.cue_index.cmp(&b.cue_index))
        });
        worst.truncate(top_n);

        StabilitySummary {
            buckets,
            before_vs_compare,
            after_vs_compare,
            worst,
        }
    }
}

fn cue_identity(cue: &PlacedCue) -> (i64, i64, &str) {
    (cue.old_start_ms, cue.old_end_ms, cue.text_preview.as_str())
}

#[allow(clippy::cast_precision_loss)]
fn build_class_bucket(label: &'static str, deltas: impl Iterator<Item = u64>) -> ClassBucket {
    let mut abs_deltas: Vec<u64> = deltas.collect();
    let count = abs_deltas.len();
    if count == 0 {
        return ClassBucket {
            label,
            count: 0,
            within_100ms_pct: 0.0,
            over_500ms_pct: 0.0,
            median_abs_ms: 0.0,
        };
    }

    abs_deltas.sort_unstable();
    let within_100 = abs_deltas.iter().filter(|&&d| d <= 100).count();
    let over_500 = abs_deltas.iter().filter(|&&d| d > 500).count();
    let total = count as f64;
    let median_abs_ms = if count % 2 == 1 {
        abs_deltas[count / 2] as f64
    } else {
        f64::midpoint(
            abs_deltas[count / 2 - 1] as f64,
            abs_deltas[count / 2] as f64,
        )
    };

    ClassBucket {
        label,
        count,
        within_100ms_pct: (within_100 as f64) * 100.0 / total,
        over_500ms_pct: (over_500 as f64) * 100.0 / total,
        median_abs_ms,
    }
}

#[allow(clippy::cast_precision_loss)]
fn held_out_buckets(distances: impl Iterator<Item = u64>) -> Option<HeldOutBuckets> {
    let mut count = 0_usize;
    let mut lt_150 = 0_usize;
    let mut lt_300 = 0_usize;
    let mut gt_500 = 0_usize;

    for dist in distances {
        count += 1;
        if dist < 150 {
            lt_150 += 1;
        }
        if dist < 300 {
            lt_300 += 1;
        }
        if dist > 500 {
            gt_500 += 1;
        }
    }

    if count == 0 {
        return None;
    }

    let total = count as f64;
    Some(HeldOutBuckets {
        count,
        lt_150ms_pct: (lt_150 as f64) * 100.0 / total,
        lt_300ms_pct: (lt_300 as f64) * 100.0 / total,
        gt_500ms_pct: (gt_500 as f64) * 100.0 / total,
    })
}

#[cfg(test)]
mod tests {
    use subcheck_core::asr::place::{PlaceSummary, PlacedCue};

    use super::*;

    fn empty_summary(total_cues: usize) -> PlaceSummary {
        PlaceSummary {
            total_cues,
            total_words: 0,
            matched_words: 0,
            word_match_pct: 100,
            has_vad: true,
            median_move_ms: 0,
            p90_move_ms: 0,
            max_move_ms: 0,
            vad_confirmed: 0,
            word_only: 0,
            gap_filled: 0,
            shifted: 0,
            sound: 0,
            flagged: 0,
        }
    }

    fn cue(
        index: usize,
        class: PlacementClass,
        old_start_ms: i64,
        new_start_ms: i64,
        text: &str,
    ) -> PlacedCue {
        PlacedCue {
            index,
            old_start_ms,
            old_end_ms: old_start_ms + 1000,
            new_start_ms,
            new_end_ms: new_start_ms + 1000,
            class,
            flags: Vec::new(),
            move_ms: new_start_ms - old_start_ms,
            text_preview: text.to_string(),
        }
    }

    #[test]
    fn stability_buckets_and_held_out_and_worst_disagreements() {
        // 5 dialogue cues across VadConfirmed, WordOnly, GapFilled, Shifted + 1 Sound cue.
        let primary = PlacePlan {
            summary: empty_summary(6),
            cues: vec![
                cue(0, PlacementClass::VadConfirmed, 1000, 1200, "vad 1"),
                cue(1, PlacementClass::VadConfirmed, 3000, 3400, "vad 2"),
                cue(2, PlacementClass::WordOnly, 5000, 5200, "word"),
                cue(3, PlacementClass::GapFilled, 7000, 7600, "gap"),
                cue(4, PlacementClass::Shifted, 9000, 9100, "shifted"),
                cue(5, PlacementClass::Sound, 11000, 11000, "[music]"),
            ],
            flagged_order: Vec::new(),
        };

        let compare = PlacePlan {
            summary: empty_summary(6),
            cues: vec![
                // VadConfirmed: |1200 - 1220| = 20 ms (<=100); before |1000 - 1220| = 220 (<300)
                cue(0, PlacementClass::VadConfirmed, 1000, 1220, "vad 1"),
                // VadConfirmed: |3400 - 3320| = 80 ms (<=100); before |3000 - 3320| = 320
                cue(1, PlacementClass::VadConfirmed, 3000, 3320, "vad 2"),
                // WordOnly: |5200 - 5450| = 250 ms; before |5000 - 5450| = 450
                cue(2, PlacementClass::WordOnly, 5000, 5450, "word"),
                // GapFilled: |7600 - 7000| = 600 ms (>500); before |7000 - 7000| = 0 (<150)
                cue(3, PlacementClass::GapFilled, 7000, 7000, "gap"),
                // Shifted: |9100 - 9700| = 600 ms (>500); before |9000 - 9700| = 700 (>500)
                cue(4, PlacementClass::Shifted, 9000, 9700, "shifted"),
                // Sound: |11000 - 11010| = 10 ms (<=100); excluded from held-out dialogue
                cue(5, PlacementClass::Sound, 11000, 11010, "[music]"),
            ],
            flagged_order: Vec::new(),
        };

        let mut acc = StabilityAccumulator::new();
        let matched = acc.add_track("ep01.mkv", "English", &primary, &compare);
        assert_eq!(matched, 6);

        let summary = acc.summarize(3);
        assert_eq!(summary.buckets.len(), 6);

        let vad = &summary.buckets[0];
        assert_eq!(vad.label, "VAD-confirmed");
        assert_eq!(vad.count, 2);
        assert!((vad.within_100ms_pct - 100.0).abs() < 1e-9);
        assert!((vad.over_500ms_pct - 0.0).abs() < 1e-9);
        assert!((vad.median_abs_ms - 50.0).abs() < 1e-9);

        let word = &summary.buckets[1];
        assert_eq!(word.label, "word-only");
        assert_eq!(word.count, 1);
        assert!((word.within_100ms_pct - 0.0).abs() < 1e-9);
        assert!((word.median_abs_ms - 250.0).abs() < 1e-9);

        let gap = &summary.buckets[2];
        assert_eq!(gap.label, "gap-filled");
        assert_eq!(gap.count, 1);
        assert!((gap.over_500ms_pct - 100.0).abs() < 1e-9);
        assert!((gap.median_abs_ms - 600.0).abs() < 1e-9);

        let shifted = &summary.buckets[3];
        assert_eq!(shifted.label, "shifted");
        assert_eq!(shifted.count, 1);
        assert!((shifted.over_500ms_pct - 100.0).abs() < 1e-9);

        let sound = &summary.buckets[4];
        assert_eq!(sound.label, "sound");
        assert_eq!(sound.count, 1);
        assert!((sound.within_100ms_pct - 100.0).abs() < 1e-9);

        let all = &summary.buckets[5];
        assert_eq!(all.label, "all");
        assert_eq!(all.count, 6);
        // Sorted abs deltas: [10, 20, 80, 250, 600, 600] -> median = (80 + 250) / 2 = 165.0
        assert!((all.median_abs_ms - 165.0).abs() < 1e-9);
        assert!((all.within_100ms_pct - 50.0).abs() < 1e-9);
        assert!((all.over_500ms_pct - (200.0 / 6.0)).abs() < 1e-9);

        let before = summary.before_vs_compare.expect("before held-out");
        assert_eq!(before.count, 5);
        // Before distances: [220, 320, 450, 0, 700] -> <150: 1/5 (20%), <300: 2/5 (40%), >500: 1/5 (20%)
        assert!((before.lt_150ms_pct - 20.0).abs() < 1e-9);
        assert!((before.lt_300ms_pct - 40.0).abs() < 1e-9);
        assert!((before.gt_500ms_pct - 20.0).abs() < 1e-9);

        let after = summary.after_vs_compare.expect("after held-out");
        assert_eq!(after.count, 5);
        // After distances: [20, 80, 250, 600, 600] -> <150: 2/5 (40%), <300: 3/5 (60%), >500: 2/5 (40%)
        assert!((after.lt_150ms_pct - 40.0).abs() < 1e-9);
        assert!((after.lt_300ms_pct - 60.0).abs() < 1e-9);
        assert!((after.gt_500ms_pct - 40.0).abs() < 1e-9);

        assert_eq!(summary.worst.len(), 3);
        assert_eq!(summary.worst[0].cue_index, 3);
        assert_eq!(summary.worst[0].delta_ms, 600);
        assert_eq!(summary.worst[1].cue_index, 4);
        assert_eq!(summary.worst[1].delta_ms, -600);
        assert_eq!(summary.worst[2].cue_index, 2);
        assert_eq!(summary.worst[2].delta_ms, -250);
    }

    #[test]
    fn stability_handles_empty_or_non_overlapping_cues() {
        let empty = StabilityAccumulator::new().summarize(10);
        assert_eq!(empty.buckets.len(), 6);
        assert!(
            empty
                .buckets
                .iter()
                .all(|b| b.count == 0 && b.median_abs_ms == 0.0)
        );
        assert!(empty.before_vs_compare.is_none());
        assert!(empty.after_vs_compare.is_none());
        assert_eq!(empty.worst, Vec::new());

        let primary = PlacePlan {
            summary: empty_summary(1),
            cues: vec![cue(0, PlacementClass::VadConfirmed, 1000, 1200, "a")],
            flagged_order: Vec::new(),
        };
        let compare = PlacePlan {
            summary: empty_summary(1),
            cues: vec![cue(1, PlacementClass::VadConfirmed, 1000, 1200, "b")],
            flagged_order: Vec::new(),
        };
        let mut acc = StabilityAccumulator::new();
        assert_eq!(acc.add_track("ep.mkv", "en", &primary, &compare), 0);
        let summary = acc.summarize(10);
        assert!(summary.buckets.iter().all(|b| b.count == 0));
        assert!(summary.before_vs_compare.is_none());
        assert!(summary.after_vs_compare.is_none());
        assert_eq!(summary.worst, Vec::new());
    }

    #[test]
    fn add_track_matches_by_cue_identity_when_dropped_cue_shifts_indices() {
        let primary = PlacePlan {
            summary: empty_summary(4),
            cues: vec![
                cue(0, PlacementClass::VadConfirmed, 1000, 1200, "line one"),
                cue(
                    1,
                    PlacementClass::WordOnly,
                    3000,
                    3100,
                    "style dropped in cmp",
                ),
                cue(2, PlacementClass::VadConfirmed, 8000, 8200, "line three"),
                cue(3, PlacementClass::VadConfirmed, 8000, 8250, "line three"),
            ],
            flagged_order: Vec::new(),
        };
        let compare = PlacePlan {
            summary: empty_summary(3),
            cues: vec![
                cue(0, PlacementClass::VadConfirmed, 1000, 1210, "line one"),
                // Cue at 3000 ms was dropped by ASS stage-3 filtering, shifting indices 2,3 -> 1,2.
                cue(1, PlacementClass::VadConfirmed, 8000, 8230, "line three"),
                cue(2, PlacementClass::VadConfirmed, 8000, 8260, "line three"),
            ],
            flagged_order: Vec::new(),
        };

        let mut acc = StabilityAccumulator::new();
        let matched = acc.add_track("ep01.mkv", "English", &primary, &compare);
        assert_eq!(matched, 3);

        let summary = acc.summarize(10);
        let all = summary.buckets.last().expect("all bucket");
        assert_eq!(all.count, 3);
        // Deltas are |-10|, |-30|, |-10| -> none over 500 ms (no bogus 5s pairing).
        assert!((all.within_100ms_pct - 100.0).abs() < 1e-9);
        assert!((all.over_500ms_pct - 0.0).abs() < 1e-9);
        assert!((all.median_abs_ms - 10.0).abs() < 1e-9);
    }
}
