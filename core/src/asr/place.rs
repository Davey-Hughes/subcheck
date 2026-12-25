//! Per-line subtitle placement engine, qualification gate, and review risk flagging.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use super::align::{align_words, normalize_words, visible_chars};
use super::{AsrOutput, CueInput, PlaceConfig};

const SENTINEL_MIN_MS: i64 = i64::MIN / 2;
const DEGENERATE_MIN_WORD_MS: i64 = 40;
const CHAIN_SOURCE_GAP_MS: i64 = 5;
const ALREADY_ALIGNED_MEDIAN_MS: i64 = 50;
const ALREADY_ALIGNED_P90_MS: i64 = 150;
const TEXT_PREVIEW_CHARS: usize = 60;
const OVERLAP_TOLERANCE_MS: i64 = 250;
const SIMULTANEOUS_START_MS: i64 = 300;

/// Timestamp quantization and overlap policy for a subtitle track format.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TrackGrid {
    /// Timestamp quantization step in ms: 1 for SRT, 10 for ASS/SSA.
    pub step_ms: i64,
    /// Sub-step phase offset in ms: 0 for SRT, 0..=9 (`exact::Early`) for ASS/SSA.
    pub phase_ms: i64,
    /// Gap between back-to-back sequential cues: 1 ms for SRT, 0 ms for ASS/SSA.
    pub handover_gap_ms: i64,
    /// Preserve original overlaps between adjacent cues instead of clamping them apart.
    pub preserve_overlaps: bool,
}

impl TrackGrid {
    pub const SRT: Self = Self {
        step_ms: 1,
        phase_ms: 0,
        handover_gap_ms: 1,
        preserve_overlaps: false,
    };

    /// Grid for ASS/SSA tracks (10 ms centiseconds with optional `exact::Early` phase).
    pub fn ass(phase_ms: i64) -> Self {
        Self {
            step_ms: 10,
            phase_ms: phase_ms.rem_euclid(10),
            handover_gap_ms: 0,
            preserve_overlaps: true,
        }
    }

    /// Snap `ms` onto the nearest grid point at or above `phase_ms` (or `0` for SRT).
    pub fn snap(self, ms: i64) -> i64 {
        if self.step_ms <= 1 {
            return ms.max(0);
        }
        let offset = ms - self.phase_ms;
        let snapped =
            (offset + self.step_ms / 2).div_euclid(self.step_ms) * self.step_ms + self.phase_ms;
        snapped.max(self.phase_ms)
    }
}

/// Whether two originally adjacent cues overlapped or started nearly simultaneously.
pub(crate) fn originally_overlapped(prev_start: i64, prev_end: i64, curr_start: i64) -> bool {
    prev_end > curr_start + OVERLAP_TOLERANCE_MS || curr_start - prev_start < SIMULTANEOUS_START_MS
}

/// Placement method used for an individual subtitle cue.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PlacementClass {
    VadConfirmed,
    WordOnly,
    GapFilled,
    Shifted,
    Sound,
}

/// Review risk flag explaining why a placed cue deserves manual spot-checking.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum CueFlag {
    LowConfWordOnly,
    StretchedWordOnly,
    UnanchoredDialogue,
    OutlierDemoted,
    WeakDemoted,
    GapFilled,
    LargeMove,
    ShortDuration,
}

/// Retiming decision and risk metadata for a single subtitle cue.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlacedCue {
    pub index: usize,
    pub old_start_ms: i64,
    pub old_end_ms: i64,
    pub new_start_ms: i64,
    pub new_end_ms: i64,
    pub class: PlacementClass,
    pub flags: Vec<CueFlag>,
    pub move_ms: i64,
    pub text_preview: String,
}

/// Track-level placement statistics and class counts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlaceSummary {
    pub total_cues: usize,
    pub total_words: usize,
    pub matched_words: usize,
    pub word_match_pct: u8,
    pub has_vad: bool,
    pub median_move_ms: i64,
    pub p90_move_ms: i64,
    pub max_move_ms: i64,
    pub vad_confirmed: usize,
    pub word_only: usize,
    pub gap_filled: usize,
    pub shifted: usize,
    pub sound: usize,
    pub flagged: usize,
}

/// Full per-line retiming plan produced for a qualifying, shifted track.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlacePlan {
    pub summary: PlaceSummary,
    pub cues: Vec<PlacedCue>,
    pub flagged_order: Vec<usize>,
}

/// Outcome of running ASR per-line placement on a subtitle track.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum PlaceOutcome {
    Skipped {
        word_match_pct: u8,
        matched_words: usize,
        reason: String,
    },
    AlreadyAligned(PlaceSummary),
    Retimed(PlacePlan),
}

/// Conflict preventing a requested per-cue skip combination from preserving valid cue ordering.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkipConflict {
    pub cue_index: usize,
    pub neighbour_index: usize,
    pub reason: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AnchorKind {
    Word,
    Subst,
    Late,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DemoteReason {
    Outlier,
    Weak,
}

#[derive(Debug, Clone, Copy)]
struct Anchor {
    kind: AnchorKind,
    r_ms: i64,
    next_ws_ms: i64,
    prob: f32,
    stretched: Option<(i64, i64)>,
    degenerate: bool,
}

#[derive(Debug, Clone)]
struct CueState {
    is_sound: bool,
    anchor: Option<Anchor>,
    we_ms: Option<i64>,
    new_start_ms: Option<i64>,
    used_vad_idx: Option<usize>,
    class: PlacementClass,
    confident: bool,
    demoted: Option<DemoteReason>,
    lm_ms: i64,
}

struct FlattenedTrack {
    sub_words: Vec<String>,
    owner: Vec<usize>,
    first_word: Vec<Option<usize>>,
    last_word: Vec<Option<usize>>,
    asr_words: Vec<String>,
    asr_times: Vec<(i64, i64, f32)>,
}

fn flatten_inputs(cues: &[CueInput], asr: &AsrOutput) -> FlattenedTrack {
    let mut sub_words = Vec::new();
    let mut owner = Vec::new();
    let mut first_word = vec![None; cues.len()];
    let mut last_word = vec![None; cues.len()];

    for (ci, cue) in cues.iter().enumerate() {
        for word in normalize_words(&cue.text) {
            let idx = sub_words.len();
            sub_words.push(word);
            owner.push(ci);
            first_word[ci].get_or_insert(idx);
            last_word[ci] = Some(idx);
        }
    }

    let mut asr_words = Vec::with_capacity(asr.words.len());
    let mut asr_times = Vec::with_capacity(asr.words.len());
    for word in &asr.words {
        for tok in normalize_words(&word.text) {
            asr_words.push(tok);
            asr_times.push((word.start_ms, word.end_ms, word.prob));
        }
    }

    FlattenedTrack {
        sub_words,
        owner,
        first_word,
        last_word,
        asr_words,
        asr_times,
    }
}

fn qualification_skip_reason(
    total_words: usize,
    matched_words: usize,
    cfg: &PlaceConfig,
) -> (u8, Option<String>) {
    let word_match_pct = matched_words
        .saturating_mul(100)
        .checked_div(total_words)
        .map_or(0, |pct| u8::try_from(pct.min(100)).unwrap_or(100));

    if total_words == 0 {
        return (0, Some("no spoken words in subtitle track".to_string()));
    }

    let min_pct = usize::from(cfg.min_match_percent);
    if matched_words.saturating_mul(100) < total_words.saturating_mul(min_pct) {
        return (
            word_match_pct,
            Some(format!(
                "{word_match_pct}% word match (below {}%; likely wrong audio or translation)",
                cfg.min_match_percent
            )),
        );
    }

    if matched_words < cfg.min_matched_words {
        return (
            word_match_pct,
            Some(format!(
                "only {matched_words} matched words (below minimum {})",
                cfg.min_matched_words
            )),
        );
    }

    (word_match_pct, None)
}

fn compute_prev_speech_ends(
    cue_count: usize,
    flat: &FlattenedTrack,
    matched: &BTreeMap<usize, usize>,
) -> Vec<i64> {
    let mut prev_speech_ends = Vec::with_capacity(cue_count);
    let mut run = SENTINEL_MIN_MS;
    for ci in 0..cue_count {
        prev_speech_ends.push(run);
        if let (Some(f), Some(l)) = (flat.first_word[ci], flat.last_word[ci]) {
            for i in f..=l {
                if let Some(&b) = matched.get(&i) {
                    run = run.max(flat.asr_times[b].1);
                }
            }
        }
    }
    prev_speech_ends
}

fn has_degenerate_starts(
    mi: &[usize],
    matched: &BTreeMap<usize, usize>,
    asr_times: &[(i64, i64, f32)],
) -> bool {
    let mut starts = [0_i64; 3];
    for (count, &sub_idx) in mi.iter().take(3).enumerate() {
        let (s, e, _) = asr_times[matched[&sub_idx]];
        if e - s < DEGENERATE_MIN_WORD_MS || starts[..count].contains(&s) {
            return true;
        }
        starts[count] = s;
    }
    false
}

fn find_cue_anchor(
    first_sub: usize,
    mi: &[usize],
    matched: &BTreeMap<usize, usize>,
    used_b: &[bool],
    flat: &FlattenedTrack,
    cfg: &PlaceConfig,
) -> Option<Anchor> {
    let first_matched = mi[0];
    let asr_match = matched[&first_matched];
    let unmatched = first_matched - first_sub;

    let (kind, anchor_asr, missing) = if unmatched == 0 {
        (AnchorKind::Word, asr_match, 0)
    } else if unmatched <= cfg.subst_max
        && asr_match >= unmatched
        && (1..=unmatched).all(|offset| !used_b[asr_match - offset])
        && matched
            .range(..first_sub)
            .map(|(_, &prev_b)| prev_b)
            .max()
            .is_none_or(|prev_b| asr_match - unmatched > prev_b)
    {
        (AnchorKind::Subst, asr_match - unmatched, 0)
    } else if unmatched <= cfg.late_max {
        (AnchorKind::Late, asr_match, unmatched)
    } else {
        return None;
    };

    let (word_start, word_end, prob) = flat.asr_times[anchor_asr];
    let missing_i64 = i64::try_from(missing).unwrap_or(i64::MAX);
    let r_ms = word_start - cfg.word_ms * missing_i64;
    let next_ws_ms = if kind != AnchorKind::Late && anchor_asr + 1 < flat.asr_times.len() {
        flat.asr_times[anchor_asr + 1].0
    } else {
        word_start + 50
    };

    let dur = word_end - word_start;
    let word_chars = i64::try_from(flat.asr_words[anchor_asr].chars().count()).unwrap_or(i64::MAX);
    let stretch_limit = cfg.stretch_ms.max(cfg.ms_per_char * word_chars);
    let stretched = if kind != AnchorKind::Late && dur > stretch_limit {
        let est = dur.min(cfg.ms_per_char * word_chars + 100);
        Some((word_end, est))
    } else {
        None
    };

    let degenerate = has_degenerate_starts(mi, matched, &flat.asr_times);

    Some(Anchor {
        kind,
        r_ms,
        next_ws_ms,
        prob,
        stretched,
        degenerate,
    })
}

fn find_cue_end_word(
    mi: &[usize],
    last_idx: usize,
    matched: &BTreeMap<usize, usize>,
    used_b: &[bool],
    asr_times: &[(i64, i64, f32)],
    subst_max: usize,
) -> Option<i64> {
    let k2 = *mi.last()?;
    let j2 = matched[&k2];
    let u2 = last_idx - k2;
    if u2 == 0 {
        return Some(asr_times[j2].1);
    }

    let next_bound_ok = matched
        .range((last_idx + 1)..)
        .map(|(_, &b)| b)
        .min()
        .is_none_or(|next_b| j2 + u2 < next_b);
    if u2 <= subst_max
        && j2 + u2 < asr_times.len()
        && (1..=u2).all(|x| !used_b[j2 + x])
        && next_bound_ok
    {
        return Some(asr_times[j2 + u2].1);
    }
    None
}

fn build_cue_states(
    cue_count: usize,
    flat: &FlattenedTrack,
    matched: &BTreeMap<usize, usize>,
    cfg: &PlaceConfig,
) -> Vec<CueState> {
    let mut used_b = vec![false; flat.asr_times.len()];
    for &b in matched.values() {
        used_b[b] = true;
    }

    let mut states = Vec::with_capacity(cue_count);
    for ci in 0..cue_count {
        let (Some(f), Some(l)) = (flat.first_word[ci], flat.last_word[ci]) else {
            states.push(CueState {
                is_sound: true,
                anchor: None,
                we_ms: None,
                new_start_ms: None,
                used_vad_idx: None,
                class: PlacementClass::Sound,
                confident: false,
                demoted: None,
                lm_ms: 0,
            });
            continue;
        };

        let mi: Vec<usize> = (f..=l).filter(|i| matched.contains_key(i)).collect();
        let (anchor, we_ms) = if mi.is_empty() {
            (None, None)
        } else {
            let anchor = find_cue_anchor(f, &mi, matched, &used_b, flat, cfg);
            let we = find_cue_end_word(&mi, l, matched, &used_b, &flat.asr_times, cfg.subst_max);
            (anchor, we)
        };

        states.push(CueState {
            is_sound: false,
            anchor,
            we_ms,
            new_start_ms: None,
            used_vad_idx: None,
            class: PlacementClass::Shifted,
            confident: false,
            demoted: None,
            lm_ms: 0,
        });
    }
    states
}

fn snap_to_vad_and_word_only(
    states: &mut [CueState],
    prev_speech_ends: &[i64],
    vad_onsets: &[i64],
    cfg: &PlaceConfig,
) {
    for (ci, state) in states.iter_mut().enumerate() {
        let Some(anchor) = state.anchor else {
            continue;
        };

        let r = anchor.r_ms;
        let mut target = r + cfg.vad_bias_ms;
        let (mut lo, hi) = if anchor.kind == AnchorKind::Late {
            (r - cfg.late_win_ms, anchor.next_ws_ms + cfg.vad_bias_ms)
        } else if let Some((wend, est)) = anchor.stretched {
            target = wend - est + cfg.vad_bias_ms;
            (r - cfg.win_lo_ms, wend + cfg.vad_bias_ms)
        } else if anchor.degenerate || anchor.prob < cfg.pmin {
            (
                r - cfg.win_lo_ms,
                (r + cfg.win_hi_lowp_ms).min(anchor.next_ws_ms + cfg.vad_bias_ms),
            )
        } else {
            (
                r - cfg.win_lo_ms,
                (r + cfg.win_hi_ms).min(anchor.next_ws_ms + cfg.vad_bias_ms),
            )
        };
        lo = lo.max(prev_speech_ends[ci]);

        let best_idx = if lo <= hi {
            let start = vad_onsets.partition_point(|&v| v < lo);
            let end = vad_onsets.partition_point(|&v| v <= hi);
            (start..end).min_by_key(|&idx| (vad_onsets[idx] - target).abs())
        } else {
            None
        };

        if let Some(v_idx) = best_idx {
            state.used_vad_idx = Some(v_idx);
            state.new_start_ms = Some(vad_onsets[v_idx] - cfg.lead_ms);
            state.class = PlacementClass::VadConfirmed;
            state.confident = true;
        } else if anchor.kind == AnchorKind::Late
            || anchor.degenerate
            || anchor.prob < cfg.pmin_novad
        {
            state.demoted = Some(DemoteReason::Weak);
            state.we_ms = None;
        } else {
            let base = match anchor.stretched {
                Some((wend, est)) => wend - est,
                None => r,
            };
            state.new_start_ms = Some(base - cfg.lead_w_ms);
            state.class = PlacementClass::WordOnly;
            state.confident = anchor.prob >= cfg.pmin && anchor.stretched.is_none();
        }
    }
}

fn median_i64(values: &mut [i64]) -> i64 {
    if values.is_empty() {
        return 0;
    }
    values.sort_unstable();
    let mid = values.len() / 2;
    if values.len() % 2 == 1 {
        values[mid]
    } else {
        let sum = i128::from(values[mid - 1]) + i128::from(values[mid]);
        i64::try_from(sum / 2).unwrap_or(values[mid])
    }
}

fn local_median_offset(ci: usize, cues: &[CueInput], states: &[CueState], window_ms: i64) -> i64 {
    let t = cues[ci].start_ms;
    let mut local: Vec<i64> = states
        .iter()
        .enumerate()
        .filter_map(|(k, st)| {
            if k == ci || !st.confident {
                return None;
            }
            let ns = st.new_start_ms?;
            ((cues[k].start_ms - t).abs() <= window_ms).then_some(ns - cues[k].start_ms)
        })
        .collect();
    if !local.is_empty() {
        return median_i64(&mut local);
    }

    let mut global: Vec<i64> = states
        .iter()
        .enumerate()
        .filter_map(|(k, st)| {
            if k == ci || !st.confident {
                return None;
            }
            st.new_start_ms.map(|ns| ns - cues[k].start_ms)
        })
        .collect();
    median_i64(&mut global)
}

fn filter_outliers_and_weak(cues: &[CueInput], states: &mut [CueState], cfg: &PlaceConfig) {
    let lm0: Vec<i64> = (0..cues.len())
        .map(|ci| local_median_offset(ci, cues, states, cfg.window_ms))
        .collect();

    for (ci, state) in states.iter_mut().enumerate() {
        if let Some(ns) = state.new_start_ms
            && (ns - (cues[ci].start_ms + lm0[ci])).abs() > cfg.cap_ms
        {
            state.new_start_ms = None;
            state.used_vad_idx = None;
            state.confident = false;
            state.demoted = Some(DemoteReason::Outlier);
            state.we_ms = None;
            state.class = PlacementClass::Shifted;
        }
    }

    for ci in 0..cues.len() {
        states[ci].lm_ms = local_median_offset(ci, cues, states, cfg.window_ms);
    }

    for (ci, state) in states.iter_mut().enumerate() {
        let Some(ns) = state.new_start_ms else {
            continue;
        };
        let Some(anchor) = state.anchor else {
            continue;
        };
        let unsure = anchor.prob < cfg.pmin || anchor.stretched.is_some() || anchor.degenerate;
        if state.used_vad_idx.is_none()
            && unsure
            && (ns - (cues[ci].start_ms + state.lm_ms)).abs() > cfg.weak_dev_ms
        {
            state.new_start_ms = None;
            state.confident = false;
            state.demoted = Some(DemoteReason::Weak);
            state.we_ms = None;
            state.class = PlacementClass::Shifted;
        }
    }
}

fn fill_gaps(
    cues: &[CueInput],
    states: &mut [CueState],
    prev_speech_ends: &[i64],
    vad_onsets: &[i64],
    cfg: &PlaceConfig,
) {
    let mut used_vad = vec![false; vad_onsets.len()];
    for st in states.iter() {
        if let Some(v_idx) = st.used_vad_idx {
            used_vad[v_idx] = true;
        }
    }

    let mut ci = 0;
    while ci < states.len() {
        if states[ci].new_start_ms.is_some() {
            ci += 1;
            continue;
        }
        let mut j = ci;
        while j < states.len() && states[j].new_start_ms.is_none() {
            j += 1;
        }

        if ci > 0 && j < states.len() {
            let run: Vec<usize> = (ci..j).filter(|&k| !states[k].is_sound).collect();
            if !run.is_empty() {
                let left = ci - 1;
                let left_ns = states[left].new_start_ms.unwrap_or(SENTINEL_MIN_MS);
                let prev_end = prev_speech_ends[ci]
                    .max(states[left].we_ms.unwrap_or(SENTINEL_MIN_MS))
                    .max(left_ns);
                let next_start = states[j].new_start_ms.unwrap_or(i64::MAX);

                let lo = prev_end + cfg.min_after_prev_ms;
                let hi = next_start - cfg.min_before_next_ms;

                if lo <= hi {
                    let start = vad_onsets.partition_point(|&v| v < lo);
                    let end = vad_onsets.partition_point(|&v| v <= hi);
                    let candidates: Vec<usize> =
                        (start..end).filter(|&v_idx| !used_vad[v_idx]).collect();

                    if candidates.len() == run.len()
                        && run.iter().zip(&candidates).all(|(&k, &v_idx)| {
                            let expected = cues[k].start_ms + states[k].lm_ms;
                            (vad_onsets[v_idx] - cfg.lead_ms - expected).abs() <= cfg.gap_win_ms
                        })
                    {
                        for (&k, &v_idx) in run.iter().zip(&candidates) {
                            used_vad[v_idx] = true;
                            states[k].used_vad_idx = Some(v_idx);
                            states[k].new_start_ms = Some(vad_onsets[v_idx] - cfg.lead_ms);
                            states[k].class = PlacementClass::GapFilled;
                            states[k].demoted = None;
                        }
                    }
                }
            }
        }
        ci = j;
    }
}

fn shift_remaining(cues: &[CueInput], states: &mut [CueState]) {
    for (ci, state) in states.iter_mut().enumerate() {
        if state.new_start_ms.is_none() {
            state.new_start_ms = Some(cues[ci].start_ms + state.lm_ms);
            state.class = if state.is_sound {
                PlacementClass::Sound
            } else {
                PlacementClass::Shifted
            };
        }
    }
}

fn source_track_chains(cues: &[CueInput], preserve_overlaps: bool) -> bool {
    let mut total_gaps = 0_usize;
    let mut chained = 0_usize;
    for w in cues.windows(2) {
        if preserve_overlaps && originally_overlapped(w[0].start_ms, w[0].end_ms, w[1].start_ms) {
            continue;
        }
        total_gaps += 1;
        if w[1].start_ms - w[0].end_ms <= CHAIN_SOURCE_GAP_MS {
            chained += 1;
        }
    }
    if total_gaps == 0 {
        return false;
    }
    chained.saturating_mul(10) >= total_gaps.saturating_mul(3)
}

/// Each cue's new start and end, and whether making room for the next cue took more than half of
/// the time the cue was going to be shown: a sound label that ran on over the dialogue, say, on a
/// track whose cues cannot overlap. Such a cue is flagged, so that review shows it.
fn finalize_timings(
    cues: &[CueInput],
    states: &[CueState],
    cfg: &PlaceConfig,
    grid: TrackGrid,
) -> Vec<(i64, i64, bool)> {
    let mut starts: Vec<i64> = states
        .iter()
        .enumerate()
        .map(|(ci, st)| grid.snap(st.new_start_ms.unwrap_or(cues[ci].start_ms)))
        .collect();

    let step = grid.step_ms.max(1);
    let min_step = ((cfg.min_step_ms + step - 1) / step) * step;
    for i in 1..starts.len() {
        if grid.preserve_overlaps
            && originally_overlapped(cues[i - 1].start_ms, cues[i - 1].end_ms, cues[i].start_ms)
        {
            starts[i] = starts[i].max(starts[i - 1]);
        } else {
            starts[i] = starts[i].max(starts[i - 1] + min_step);
        }
    }

    let mut ends: Vec<i64> = cues
        .iter()
        .enumerate()
        .map(|(ci, cue)| {
            let start = starts[ci];
            let state = &states[ci];
            let raw_end = if let Some(we) = state.we_ms
                && !matches!(state.class, PlacementClass::Shifted | PlacementClass::Sound)
            {
                let vis = i64::try_from(visible_chars(&cue.text)).unwrap_or(i64::MAX);
                let reading_ms = vis.saturating_mul(1_000) / cfg.cps.max(1);
                let min_dur = cfg.min_dur_ms.max(reading_ms);
                (we + cfg.tail_ms).max(start + min_dur)
            } else {
                start + (cue.end_ms - cue.start_ms).max(1)
            };
            grid.snap(raw_end).max(start + step)
        })
        .collect();

    let chains = source_track_chains(cues, grid.preserve_overlaps);
    let mut cut_short = vec![false; ends.len()];
    for i in 0..ends.len().saturating_sub(1) {
        if grid.preserve_overlaps
            && originally_overlapped(cues[i].start_ms, cues[i].end_ms, cues[i + 1].start_ms)
        {
            continue;
        }
        let next_start = starts[i + 1];
        let limit = next_start - grid.handover_gap_ms;
        if ends[i] > limit || (chains && next_start - ends[i] < cfg.chain_gap_ms) {
            let meant = ends[i] - starts[i];
            ends[i] = limit.max(starts[i] + step);
            cut_short[i] = (ends[i] - starts[i]).saturating_mul(2) < meant;
        }
    }

    starts
        .into_iter()
        .zip(ends)
        .zip(cut_short)
        .map(|((start, end), cut)| (start, end, cut))
        .collect()
}

fn collect_flags(
    state: &CueState,
    (start_ms, end_ms, cut_short): (i64, i64, bool),
    move_ms: i64,
    cfg: &PlaceConfig,
) -> Vec<CueFlag> {
    let mut flags = Vec::new();
    let abs_move = move_ms.abs();

    match state.class {
        PlacementClass::WordOnly => {
            if abs_move >= 300
                && let Some(anchor) = state.anchor
            {
                if anchor.prob < cfg.pmin {
                    flags.push(CueFlag::LowConfWordOnly);
                }
                if anchor.stretched.is_some() {
                    flags.push(CueFlag::StretchedWordOnly);
                }
            }
        }
        PlacementClass::Shifted => match state.demoted {
            Some(DemoteReason::Outlier) => flags.push(CueFlag::OutlierDemoted),
            Some(DemoteReason::Weak) => flags.push(CueFlag::WeakDemoted),
            None => flags.push(CueFlag::UnanchoredDialogue),
        },
        PlacementClass::GapFilled => flags.push(CueFlag::GapFilled),
        PlacementClass::VadConfirmed | PlacementClass::Sound => {}
    }

    if state.class != PlacementClass::VadConfirmed && abs_move >= 1_000 {
        flags.push(CueFlag::LargeMove);
    }

    if cut_short || end_ms - start_ms < cfg.short_ms {
        flags.push(CueFlag::ShortDuration);
    }

    flags
}

const fn flag_tier(flag: CueFlag) -> u8 {
    match flag {
        CueFlag::OutlierDemoted => 6,
        CueFlag::WeakDemoted => 5,
        CueFlag::UnanchoredDialogue => 4,
        CueFlag::LowConfWordOnly | CueFlag::StretchedWordOnly => 3,
        CueFlag::ShortDuration | CueFlag::LargeMove => 2,
        CueFlag::GapFilled => 1,
    }
}

fn make_text_preview(text: &str, strip_ass: bool) -> String {
    let owned;
    let source = if strip_ass {
        owned = crate::text::cleaned(text, crate::subs::Kind::Ass).text;
        owned.as_str()
    } else {
        text
    };
    let collapsed = source.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.chars().count() <= TEXT_PREVIEW_CHARS {
        return collapsed;
    }
    let mut out: String = collapsed.chars().take(TEXT_PREVIEW_CHARS - 1).collect();
    out.push('\u{2026}');
    out
}

fn build_placed_cues(
    cues: &[CueInput],
    states: &[CueState],
    times: &[(i64, i64, bool)],
    cfg: &PlaceConfig,
    strip_ass: bool,
) -> (Vec<PlacedCue>, Vec<usize>) {
    let mut placed = Vec::with_capacity(cues.len());
    let mut flagged_order = Vec::new();

    for (ci, cue) in cues.iter().enumerate() {
        let (new_start_ms, new_end_ms, _) = times[ci];
        let move_ms = new_start_ms - cue.start_ms;
        let flags = collect_flags(&states[ci], times[ci], move_ms, cfg);
        if !flags.is_empty() {
            flagged_order.push(ci);
        }
        placed.push(PlacedCue {
            index: cue.index,
            old_start_ms: cue.start_ms,
            old_end_ms: cue.end_ms,
            new_start_ms,
            new_end_ms,
            class: states[ci].class,
            flags,
            move_ms,
            text_preview: make_text_preview(&cue.text, strip_ass),
        });
    }

    flagged_order.sort_by_key(|&ci| {
        let c = &placed[ci];
        let tier = c.flags.iter().copied().map(flag_tier).max().unwrap_or(0);
        (Reverse(tier), Reverse(c.move_ms.abs()), c.index, ci)
    });

    (placed, flagged_order)
}

fn build_summary(
    placed: &[PlacedCue],
    flagged: usize,
    total_words: usize,
    matched_words: usize,
    word_match_pct: u8,
    has_vad: bool,
) -> PlaceSummary {
    let mut vad_confirmed = 0;
    let mut word_only = 0;
    let mut gap_filled = 0;
    let mut shifted = 0;
    let mut sound = 0;
    let mut abs_moves = Vec::with_capacity(placed.len());

    for c in placed {
        abs_moves.push(c.move_ms.abs());
        match c.class {
            PlacementClass::VadConfirmed => vad_confirmed += 1,
            PlacementClass::WordOnly => word_only += 1,
            PlacementClass::GapFilled => gap_filled += 1,
            PlacementClass::Shifted => shifted += 1,
            PlacementClass::Sound => sound += 1,
        }
    }

    abs_moves.sort_unstable();
    let (median_move_ms, p90_move_ms, max_move_ms) = if abs_moves.is_empty() {
        (0, 0, 0)
    } else {
        let p90 = abs_moves[(abs_moves.len() * 9) / 10];
        let max = *abs_moves.last().unwrap_or(&0);
        let med = median_i64(&mut abs_moves);
        (med, p90, max)
    };

    PlaceSummary {
        total_cues: placed.len(),
        total_words,
        matched_words,
        word_match_pct,
        has_vad,
        median_move_ms,
        p90_move_ms,
        max_move_ms,
        vad_confirmed,
        word_only,
        gap_filled,
        shifted,
        sound,
        flagged,
    }
}

/// Count `(total_words, matched_words)` per cue index for ASS secondary-style filtering.
pub(crate) fn align_cue_word_counts(
    cues: &[CueInput],
    asr: &AsrOutput,
    cfg: &PlaceConfig,
) -> Vec<(usize, usize)> {
    let flat = flatten_inputs(cues, asr);
    let cue_starts: Vec<i64> = cues.iter().map(|c| c.start_ms).collect();
    let matched = align_words(
        &flat.sub_words,
        &flat.asr_words,
        &flat.owner,
        &cue_starts,
        &flat.asr_times,
        cfg,
    );
    let mut counts = vec![(0_usize, 0_usize); cues.len()];
    for (sub_idx, &ci) in flat.owner.iter().enumerate() {
        counts[ci].0 += 1;
        if matched.contains_key(&sub_idx) {
            counts[ci].1 += 1;
        }
    }
    counts
}

/// Align subtitle cues to ASR word timestamps and VAD speech onsets and compute new cue times.
pub fn place_track(cues: &[CueInput], asr: &AsrOutput, cfg: &PlaceConfig) -> PlaceOutcome {
    place_track_with_grid(cues, asr, cfg, TrackGrid::SRT)
}

/// Align subtitle cues to ASR word timestamps and VAD speech onsets using the track's timestamp grid.
pub fn place_track_with_grid(
    cues: &[CueInput],
    asr: &AsrOutput,
    cfg: &PlaceConfig,
    grid: TrackGrid,
) -> PlaceOutcome {
    let flat = flatten_inputs(cues, asr);
    let cue_starts: Vec<i64> = cues.iter().map(|c| c.start_ms).collect();
    let matched = align_words(
        &flat.sub_words,
        &flat.asr_words,
        &flat.owner,
        &cue_starts,
        &flat.asr_times,
        cfg,
    );

    let total_words = flat.sub_words.len();
    let matched_words = matched.len();
    let (word_match_pct, skip_reason) = qualification_skip_reason(total_words, matched_words, cfg);
    if let Some(reason) = skip_reason {
        return PlaceOutcome::Skipped {
            word_match_pct,
            matched_words,
            reason,
        };
    }

    let mut vad_onsets: Vec<i64> = asr.speech.iter().map(|s| s.start_ms).collect();
    vad_onsets.sort_unstable();
    vad_onsets.dedup();
    let has_vad = !vad_onsets.is_empty();

    let prev_speech_ends = compute_prev_speech_ends(cues.len(), &flat, &matched);
    let mut states = build_cue_states(cues.len(), &flat, &matched, cfg);

    snap_to_vad_and_word_only(&mut states, &prev_speech_ends, &vad_onsets, cfg);
    filter_outliers_and_weak(cues, &mut states, cfg);
    fill_gaps(cues, &mut states, &prev_speech_ends, &vad_onsets, cfg);
    shift_remaining(cues, &mut states);

    let times = finalize_timings(cues, &states, cfg, grid);
    let (placed, flagged_order) = build_placed_cues(cues, &states, &times, cfg, grid.step_ms > 1);
    let summary = build_summary(
        &placed,
        flagged_order.len(),
        total_words,
        matched_words,
        word_match_pct,
        has_vad,
    );

    if summary.median_move_ms < ALREADY_ALIGNED_MEDIAN_MS
        && summary.p90_move_ms < ALREADY_ALIGNED_P90_MS
    {
        return PlaceOutcome::AlreadyAligned(summary);
    }

    PlaceOutcome::Retimed(PlacePlan {
        summary,
        cues: placed,
        flagged_order,
    })
}

fn skip_conflict_pair(skip_set: &BTreeSet<usize>, left: usize, right: usize) -> (usize, usize) {
    if skip_set.contains(&left) && !skip_set.contains(&right) {
        (left, right)
    } else {
        (right, left)
    }
}

fn resolve_with_skip_set(
    cues: &[PlacedCue],
    skip_set: &BTreeSet<usize>,
    grid: TrackGrid,
) -> Result<Vec<(i64, i64)>, SkipConflict> {
    let step = grid.step_ms.max(1);
    let mut times: Vec<(i64, i64)> = cues
        .iter()
        .enumerate()
        .map(|(i, c)| {
            if skip_set.contains(&i) {
                (c.old_start_ms, c.old_end_ms)
            } else {
                (c.new_start_ms, c.new_end_ms)
            }
        })
        .collect();

    for i in 1..times.len() {
        let overlapped = grid.preserve_overlaps
            && originally_overlapped(
                cues[i - 1].old_start_ms,
                cues[i - 1].old_end_ms,
                cues[i].old_start_ms,
            );
        let crosses = if overlapped {
            times[i].0 < times[i - 1].0
        } else {
            times[i].0 <= times[i - 1].0
        };
        if crosses {
            let (cue_index, neighbour_index) = skip_conflict_pair(skip_set, i - 1, i);
            return Err(SkipConflict {
                cue_index,
                neighbour_index,
                reason: format!(
                    "cue #{} start ({} ms) crosses cue #{} start ({} ms)",
                    cue_index + 1,
                    times[cue_index].0,
                    neighbour_index + 1,
                    times[neighbour_index].0
                ),
            });
        }
    }

    for i in 0..times.len().saturating_sub(1) {
        if grid.preserve_overlaps
            && originally_overlapped(
                cues[i].old_start_ms,
                cues[i].old_end_ms,
                cues[i + 1].old_start_ms,
            )
        {
            continue;
        }
        let limit = times[i + 1].0 - grid.handover_gap_ms;
        if times[i].1 > limit {
            times[i].1 = limit;
            if times[i].1 < times[i].0 + step {
                let (cue_index, neighbour_index) = skip_conflict_pair(skip_set, i, i + 1);
                return Err(SkipConflict {
                    cue_index,
                    neighbour_index,
                    reason: format!(
                        "cue #{} leaves less than {} ms between cue #{} and cue #{}",
                        cue_index + 1,
                        step,
                        i + 1,
                        i + 2
                    ),
                });
            }
        }
    }

    Ok(times)
}

fn valid_skip_set(skipped: &[usize], cue_count: usize) -> BTreeSet<usize> {
    skipped.iter().copied().filter(|&i| i < cue_count).collect()
}

/// Resolve final `(start_ms, end_ms)` timings when `skipped` cue indices revert to original times.
pub fn resolve_with_skips(
    cues: &[PlacedCue],
    skipped: &[usize],
) -> Result<Vec<(i64, i64)>, SkipConflict> {
    resolve_with_skips_on_grid(cues, skipped, TrackGrid::SRT)
}

/// Resolve final `(start_ms, end_ms)` timings on `grid` when `skipped` cue indices revert to original times.
pub fn resolve_with_skips_on_grid(
    cues: &[PlacedCue],
    skipped: &[usize],
    grid: TrackGrid,
) -> Result<Vec<(i64, i64)>, SkipConflict> {
    let skip_set = valid_skip_set(skipped, cues.len());
    resolve_with_skip_set(cues, &skip_set, grid)
}

/// Check whether toggling `candidate` in `skipped` causes an ordering or duration conflict.
pub fn skip_conflict(
    cues: &[PlacedCue],
    skipped: &[usize],
    candidate: usize,
) -> Option<SkipConflict> {
    skip_conflict_on_grid(cues, skipped, candidate, TrackGrid::SRT)
}

/// Check whether toggling `candidate` in `skipped` causes an ordering or duration conflict on `grid`.
pub fn skip_conflict_on_grid(
    cues: &[PlacedCue],
    skipped: &[usize],
    candidate: usize,
    grid: TrackGrid,
) -> Option<SkipConflict> {
    if candidate >= cues.len() {
        return None;
    }
    let mut next = valid_skip_set(skipped, cues.len());
    if !next.remove(&candidate) {
        next.insert(candidate);
    }
    resolve_with_skip_set(cues, &next, grid).err()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::asr::{AsrWord, SpeechSegment};

    fn cue(index: usize, start_ms: i64, end_ms: i64, text: &str) -> CueInput {
        CueInput {
            index,
            start_ms,
            end_ms,
            text: text.to_string(),
        }
    }

    fn asr_words_for_phrase(
        start_ms: i64,
        step_ms: i64,
        dur_ms: i64,
        prob: f32,
        text: &str,
    ) -> Vec<AsrWord> {
        text.split_whitespace()
            .enumerate()
            .map(|(i, w)| {
                let s = start_ms + i64::try_from(i).unwrap() * step_ms;
                AsrWord {
                    start_ms: s,
                    end_ms: s + dur_ms,
                    text: w.to_string(),
                    prob,
                }
            })
            .collect()
    }

    #[derive(Default)]
    struct TestTrack {
        cues: Vec<CueInput>,
        words: Vec<AsrWord>,
        speech: Vec<SpeechSegment>,
    }

    impl TestTrack {
        fn push_cue(&mut self, start_ms: i64, end_ms: i64, text: &str) -> usize {
            let idx = self.cues.len();
            self.cues.push(cue(idx, start_ms, end_ms, text));
            idx
        }

        fn push_vad(&mut self, old_start: i64, vad_onset: i64, text: &str) -> usize {
            let idx = self.push_cue(old_start, old_start + 1_500, text);
            self.words
                .extend(asr_words_for_phrase(vad_onset, 250, 220, 0.95, text));
            self.speech.push(SpeechSegment {
                start_ms: vad_onset,
                end_ms: vad_onset + 1_000,
            });
            idx
        }

        fn push_handover(
            &mut self,
            old_range: (i64, i64),
            word_start: i64,
            step_ms: i64,
            vad_onset: Option<i64>,
            text: &str,
        ) {
            self.push_cue(old_range.0, old_range.1, text);
            self.words.extend(asr_words_for_phrase(
                word_start,
                step_ms,
                step_ms - 10,
                0.95,
                text,
            ));
            if let Some(vad) = vad_onset {
                self.speech.push(SpeechSegment {
                    start_ms: vad,
                    end_ms: vad + 400,
                });
            }
        }

        fn run(self) -> PlaceOutcome {
            place_track(
                &self.cues,
                &AsrOutput {
                    words: self.words,
                    speech: self.speech,
                },
                &PlaceConfig::default(),
            )
        }
    }

    fn build_handover_fixture(chained_source: bool) -> (Vec<CueInput>, AsrOutput) {
        let gap = if chained_source { 0 } else { 1_000 };
        let mut t = TestTrack::default();
        t.push_handover((4_000, 5_000), 5_050, 80, None, "m0a m0b m0c m0d");
        t.push_handover(
            (5_000 + gap, 6_000 + gap),
            5_150,
            80,
            None,
            "m1a m1b m1c m1d",
        );
        t.push_handover(
            (10_000, 10_998),
            11_150,
            100,
            Some(11_150),
            "m2a m2b m2c m2d",
        );
        let c3_old = if chained_source { 11_000 } else { 12_000 };
        t.push_handover(
            (c3_old, c3_old + 1_200),
            12_250,
            100,
            Some(12_250),
            "m3a m3b m3c m3d",
        );
        t.push_handover(
            (16_000, 16_998),
            17_150,
            90,
            Some(17_150),
            "m4a m4b m4c m4d",
        );
        let c5_old = if chained_source { 17_000 } else { 18_000 };
        t.push_handover(
            (c5_old, c5_old + 1_200),
            17_531,
            100,
            Some(17_531),
            "m5a m5b m5c m5d",
        );
        t.push_cue(22_000, 23_500, "unanchoredline");
        t.push_handover(
            (25_000, 26_500),
            26_150,
            100,
            Some(26_150),
            "m7a m7b m7c m7d",
        );
        (
            t.cues,
            AsrOutput {
                words: t.words,
                speech: t.speech,
            },
        )
    }

    #[test]
    fn skips_track_below_80_percent_word_match() {
        let cues = vec![
            cue(0, 1_000, 2_500, "w00 w01 w02 w03"),
            cue(1, 3_000, 4_500, "w04 w05 w06 w07"),
            cue(2, 5_000, 6_500, "w08 w09 w10 w11"),
            cue(3, 7_000, 8_500, "u00 u01 u02 u03 u04 u05 u06"),
            cue(4, 9_000, 10_500, "u07 u08 u09 u10 u11 u12"),
        ];
        let asr = AsrOutput {
            words: asr_words_for_phrase(
                1_000,
                250,
                220,
                0.95,
                "w00 w01 w02 w03 w04 w05 w06 w07 w08 w09 w10 w11",
            ),
            speech: vec![SpeechSegment {
                start_ms: 1_000,
                end_ms: 7_000,
            }],
        };

        let outcome = place_track(&cues, &asr, &PlaceConfig::default());
        match outcome {
            PlaceOutcome::Skipped {
                word_match_pct,
                matched_words,
                reason,
            } => {
                assert_eq!(word_match_pct, 48);
                assert_eq!(matched_words, 12);
                assert!(reason.contains("80%"), "unexpected reason: {reason}");
            }
            other => panic!("expected Skipped, got {other:?}"),
        }
    }

    #[test]
    fn skips_track_with_fewer_than_20_matched_words() {
        let cues = vec![
            cue(0, 1_000, 2_500, "one two three four five"),
            cue(1, 4_000, 5_500, "six seven eight nine ten"),
        ];
        let mut words = asr_words_for_phrase(1_000, 250, 220, 0.95, "one two three four five");
        words.extend(asr_words_for_phrase(
            4_000,
            250,
            220,
            0.95,
            "six seven eight nine ten",
        ));
        let asr = AsrOutput {
            words,
            speech: vec![],
        };

        let outcome = place_track(&cues, &asr, &PlaceConfig::default());
        match outcome {
            PlaceOutcome::Skipped {
                word_match_pct,
                matched_words,
                ..
            } => {
                assert_eq!(word_match_pct, 100);
                assert_eq!(matched_words, 10);
            }
            other => panic!("expected Skipped, got {other:?}"),
        }
    }

    #[test]
    fn already_aligned_returns_already_aligned() {
        let deltas = [10_i64, -15, 20, -10, 5, -20];
        let mut cues = Vec::new();
        let mut words = Vec::new();
        let mut speech = Vec::new();

        for (i, &delta) in deltas.iter().enumerate() {
            let idx = i64::try_from(i).unwrap();
            let old_start = (idx + 1) * 4_000;
            let vad_onset = old_start + 150 + delta;
            let phrase = format!("c{i}w0 c{i}w1 c{i}w2 c{i}w3 c{i}w4");
            cues.push(cue(i, old_start, old_start + 1_600, &phrase));
            words.extend(asr_words_for_phrase(vad_onset, 250, 220, 0.95, &phrase));
            speech.push(SpeechSegment {
                start_ms: vad_onset,
                end_ms: vad_onset + 1_300,
            });
        }

        let outcome = place_track(&cues, &AsrOutput { words, speech }, &PlaceConfig::default());
        match outcome {
            PlaceOutcome::AlreadyAligned(summary) => {
                assert_eq!(summary.total_words, 30);
                assert_eq!(summary.matched_words, 30);
                assert_eq!(summary.word_match_pct, 100);
                assert_eq!(summary.vad_confirmed, 6);
                assert!(summary.median_move_ms < 50);
                assert!(summary.p90_move_ms < 150);
            }
            other => panic!("expected AlreadyAligned, got {other:?}"),
        }
    }

    #[test]
    fn snaps_matched_words_to_vad_onset_minus_150ms_and_handles_stretched_word() {
        let mut cues = vec![
            cue(0, 10_600, 12_200, "Hello there my good friend"),
            cue(1, 21_500, 23_200, "My cat sleeps soundly now"),
        ];
        let mut words = asr_words_for_phrase(10_000, 300, 300, 0.95, "Hello there my good friend");
        words.push(AsrWord {
            start_ms: 20_000,
            end_ms: 21_200,
            text: "My".to_string(),
            prob: 0.95,
        });
        words.extend(asr_words_for_phrase(
            21_200,
            250,
            220,
            0.95,
            "cat sleeps soundly now",
        ));
        let mut speech = vec![
            SpeechSegment {
                start_ms: 10_120,
                end_ms: 11_600,
            },
            SpeechSegment {
                start_ms: 21_080,
                end_ms: 22_300,
            },
        ];

        for i in 2..6 {
            let idx = i64::try_from(i).unwrap();
            let old_start = 26_000 + idx * 5_000;
            let vad_onset = old_start - 500;
            let phrase = format!("line{i} alpha{i} bravo{i} charlie{i}");
            cues.push(cue(i, old_start, old_start + 1_500, &phrase));
            words.extend(asr_words_for_phrase(vad_onset, 250, 220, 0.95, &phrase));
            speech.push(SpeechSegment {
                start_ms: vad_onset,
                end_ms: vad_onset + 1_000,
            });
        }

        let outcome = place_track(&cues, &AsrOutput { words, speech }, &PlaceConfig::default());
        let PlaceOutcome::Retimed(plan) = outcome else {
            panic!("expected Retimed, got {outcome:?}");
        };

        assert_eq!(plan.cues[0].new_start_ms, 9_970);
        assert_eq!(plan.cues[0].class, PlacementClass::VadConfirmed);

        assert_eq!(plan.cues[1].new_start_ms, 20_930);
        assert_eq!(plan.cues[1].class, PlacementClass::VadConfirmed);
    }

    #[test]
    fn word_only_degradation_when_vad_empty() {
        let mut cues = Vec::new();
        let mut words = Vec::new();

        for i in 0..5 {
            let idx = i64::try_from(i).unwrap();
            let old_start = (idx + 1) * 5_000;
            let word_start = old_start + 600;
            let phrase = format!("w{i}a w{i}b w{i}c w{i}d w{i}e");
            cues.push(cue(i, old_start, old_start + 1_600, &phrase));
            words.extend(asr_words_for_phrase(word_start, 250, 220, 0.95, &phrase));
        }

        let outcome = place_track(
            &cues,
            &AsrOutput {
                words,
                speech: vec![],
            },
            &PlaceConfig::default(),
        );
        let PlaceOutcome::Retimed(plan) = outcome else {
            panic!("expected Retimed, got {outcome:?}");
        };

        assert!(!plan.summary.has_vad);
        assert_eq!(plan.summary.vad_confirmed, 0);
        assert_eq!(plan.summary.word_only, 5);
        for (i, placed) in plan.cues.iter().enumerate() {
            let expected = (i64::try_from(i).unwrap() + 1) * 5_000 + 600 - 50;
            assert_eq!(placed.new_start_ms, expected);
            assert_eq!(placed.class, PlacementClass::WordOnly);
        }
    }

    #[test]
    fn demotes_degenerate_low_prob_and_local_median_outliers_and_gap_fills() {
        let mut t = TestTrack::default();
        for (i, old_start) in [10_000_i64, 14_000, 18_000].into_iter().enumerate() {
            t.push_vad(
                old_start,
                old_start + 1_150,
                &format!("anc{i} one{i} two{i} three{i}"),
            );
        }

        // Degenerate word (< 40 ms) without VAD -> WeakDemoted, shifts by +1_000 ms
        let deg_idx = t.push_cue(22_000, 23_500, "deg0 deg1 deg2 deg3");
        t.words.push(AsrWord {
            start_ms: 23_000,
            end_ms: 23_025,
            text: "deg0".to_string(),
            prob: 0.95,
        });
        t.words.extend(asr_words_for_phrase(
            23_025,
            250,
            220,
            0.95,
            "deg1 deg2 deg3",
        ));

        t.push_vad(27_000, 28_150, "anc4 one4 two4 three4");
        let outlier_idx = t.push_vad(32_000, 37_150, "out0 out1 out2 out3");
        t.push_vad(40_000, 41_150, "anc6 one6 two6 three6");

        // Low-prob (0.35) unconfirmed word > 700 ms off local median -> WeakDemoted
        let lowp_idx = t.push_cue(44_000, 45_500, "lowp0 lowp1 lowp2 lowp3");
        t.words.push(AsrWord {
            start_ms: 45_950,
            end_ms: 46_200,
            text: "lowp0".to_string(),
            prob: 0.35,
        });
        t.words.extend(asr_words_for_phrase(
            46_200,
            250,
            220,
            0.95,
            "lowp1 lowp2 lowp3",
        ));

        t.push_vad(49_000, 50_150, "anc8 one8 two8 three8");

        // Two unanchored dialogue cues with 2 unused VAD onsets in gap
        let gap1_idx = t.push_cue(52_000, 53_200, "unmatchedalpha unmatchedbeta");
        let gap2_idx = t.push_cue(55_000, 56_200, "unmatchedgamma unmatcheddelta");
        t.speech.push(SpeechSegment {
            start_ms: 53_200,
            end_ms: 54_000,
        });
        t.speech.push(SpeechSegment {
            start_ms: 56_100,
            end_ms: 57_000,
        });

        t.push_vad(59_000, 60_150, "anc11 one11 two11 three11");
        let sound_idx = t.push_cue(64_000, 65_500, "[door slams]");

        let PlaceOutcome::Retimed(plan) = t.run() else {
            panic!("expected Retimed");
        };

        assert_eq!(
            (plan.cues[deg_idx].class, plan.cues[deg_idx].new_start_ms),
            (PlacementClass::Shifted, 23_000)
        );
        assert!(plan.cues[deg_idx].flags.contains(&CueFlag::WeakDemoted));
        assert_eq!(
            (
                plan.cues[outlier_idx].class,
                plan.cues[outlier_idx].new_start_ms
            ),
            (PlacementClass::Shifted, 33_000)
        );
        assert!(
            plan.cues[outlier_idx]
                .flags
                .contains(&CueFlag::OutlierDemoted)
        );
        assert_eq!(
            (plan.cues[lowp_idx].class, plan.cues[lowp_idx].new_start_ms),
            (PlacementClass::Shifted, 45_000)
        );
        assert!(plan.cues[lowp_idx].flags.contains(&CueFlag::WeakDemoted));
        assert_eq!(
            (plan.cues[gap1_idx].class, plan.cues[gap1_idx].new_start_ms),
            (PlacementClass::GapFilled, 53_050)
        );
        assert!(plan.cues[gap1_idx].flags.contains(&CueFlag::GapFilled));
        assert_eq!(
            (plan.cues[gap2_idx].class, plan.cues[gap2_idx].new_start_ms),
            (PlacementClass::GapFilled, 55_950)
        );
        assert!(plan.cues[gap2_idx].flags.contains(&CueFlag::GapFilled));
        assert_eq!(
            (
                plan.cues[sound_idx].class,
                plan.cues[sound_idx].new_start_ms,
                plan.cues[sound_idx].new_end_ms
            ),
            (PlacementClass::Sound, 65_000, 66_500)
        );
    }

    #[test]
    fn a_cue_that_loses_most_of_its_time_to_the_next_cues_start_is_flagged_short() {
        let build = || {
            let mut t = TestTrack::default();
            for i in 0..6_i64 {
                let at = 1_000 + i * 4_000;
                t.push_vad(at, at + 650, &format!("lead{i} one{i} two{i} three{i}"));
            }
            // A label over the line spoken during it, and one that only brushes the next line.
            let label = t.push_cue(30_000, 34_000, "[band strikes up]");
            t.push_vad(31_000, 31_650, "over0 over1 over2 over3");
            let brushing = t.push_cue(40_000, 42_000, "[glass breaks]");
            t.push_vad(41_600, 42_250, "after0 after1 after2 after3");
            (t, label, brushing)
        };

        // Everything moves 500 ms later. SRT cues cannot overlap, so the label ends where the
        // line under it starts.
        let (track, label, brushing) = build();
        let PlaceOutcome::Retimed(plan) = track.run() else {
            panic!("expected Retimed");
        };
        let cut = &plan.cues[label];
        assert_eq!(
            (cut.class, cut.new_start_ms, cut.new_end_ms),
            (PlacementClass::Sound, 30_500, 31_499)
        );
        assert_eq!(plan.cues[label + 1].new_start_ms, 31_500);
        // A second of its four is left: not "under 500 ms", but most of its time is gone.
        assert_eq!(cut.flags, vec![CueFlag::ShortDuration]);
        assert!(plan.flagged_order.contains(&label));
        // Losing a little to the next start is what every handover does, and is not flagged.
        let kept = &plan.cues[brushing];
        assert_eq!((kept.new_start_ms, kept.new_end_ms), (40_500, 42_099));
        assert_eq!(kept.flags, vec![]);
        assert_eq!(plan.summary.flagged, 1);

        // ASS/SSA keeps the overlap, so nothing was cut and nothing is flagged.
        let (track, label, _) = build();
        let asr = AsrOutput {
            words: track.words,
            speech: track.speech,
        };
        let grid = TrackGrid {
            step_ms: 10,
            phase_ms: 0,
            handover_gap_ms: 0,
            preserve_overlaps: true,
        };
        let PlaceOutcome::Retimed(plan) =
            place_track_with_grid(&track.cues, &asr, &PlaceConfig::default(), grid)
        else {
            panic!("expected Retimed on the ASS grid");
        };
        assert_eq!(
            (plan.cues[label].new_start_ms, plan.cues[label].new_end_ms),
            (30_500, 34_500)
        );
        assert_eq!(plan.cues[label].flags, vec![]);
    }

    #[test]
    fn enforces_monotonic_order_ends_handover_and_flags_short_cues() {
        let (cues_chained, asr_chained) = build_handover_fixture(true);
        let PlaceOutcome::Retimed(chained_plan) =
            place_track(&cues_chained, &asr_chained, &PlaceConfig::default())
        else {
            panic!("expected Retimed for chained track");
        };

        assert_eq!(chained_plan.cues[0].new_start_ms, 5_000);
        assert_eq!(chained_plan.cues[1].new_start_ms, 5_300);
        assert_eq!(chained_plan.cues[3].new_start_ms, 12_100);
        assert_eq!(chained_plan.cues[2].new_end_ms, 12_099);
        assert_eq!(chained_plan.cues[4].new_start_ms, 17_000);
        assert_eq!(chained_plan.cues[4].new_end_ms, 17_380);
        assert!(chained_plan.cues[4].flags.contains(&CueFlag::ShortDuration));

        let pos6 = chained_plan
            .flagged_order
            .iter()
            .position(|&i| i == 6)
            .expect("cue 6 flagged");
        let pos4 = chained_plan
            .flagged_order
            .iter()
            .position(|&i| i == 4)
            .expect("cue 4 flagged");
        assert!(
            pos6 < pos4,
            "flagged_order = {:?}",
            chained_plan.flagged_order
        );

        let (cues_unchained, asr_unchained) = build_handover_fixture(false);
        let PlaceOutcome::Retimed(unchained_plan) =
            place_track(&cues_unchained, &asr_unchained, &PlaceConfig::default())
        else {
            panic!("expected Retimed for unchained track");
        };
        assert_eq!(unchained_plan.cues[3].new_start_ms, 12_100);
        assert!(unchained_plan.cues[2].new_end_ms < 12_099);
    }

    #[test]
    fn handles_subst_and_late_anchors_and_empty_track() {
        assert!(matches!(
            TestTrack::default().run(),
            PlaceOutcome::Skipped {
                word_match_pct: 0,
                matched_words: 0,
                ..
            }
        ));

        let mut t = TestTrack::default();
        t.push_cue(4_500, 6_000, "wrong0 sub0a sub0b sub0c wrongend");
        t.words.push(AsrWord {
            start_ms: 5_100,
            end_ms: 5_300,
            text: "heard0".to_string(),
            prob: 0.95,
        });
        t.words.extend(asr_words_for_phrase(
            5_300,
            250,
            220,
            0.95,
            "sub0a sub0b sub0c",
        ));
        t.words.push(AsrWord {
            start_ms: 6_050,
            end_ms: 6_250,
            text: "heardend".to_string(),
            prob: 0.95,
        });
        t.speech.push(SpeechSegment {
            start_ms: 5_150,
            end_ms: 6_300,
        });

        t.push_vad(7_000, 7_650, "mid1a mid1b mid1c mid1d");

        t.push_cue(9_500, 11_000, "missed1 late1a late1b late1c");
        t.words.extend(asr_words_for_phrase(
            10_250,
            250,
            220,
            0.95,
            "late1a late1b late1c",
        ));
        t.speech.push(SpeechSegment {
            start_ms: 10_150,
            end_ms: 11_100,
        });
        t.push_cue(14_500, 16_000, "missed2 late2a late2b late2c");
        t.words.extend(asr_words_for_phrase(
            15_250,
            250,
            220,
            0.95,
            "late2a late2b late2c",
        ));

        t.push_vad(19_500, 20_150, "anc4a anc4b anc4c anc4d");
        t.push_vad(24_500, 25_150, "anc5a anc5b anc5c anc5d");
        t.push_vad(29_500, 30_150, "anc6a anc6b anc6c anc6d");

        let PlaceOutcome::Retimed(plan) = t.run() else {
            panic!("expected Retimed");
        };
        assert_eq!(
            (plan.cues[0].class, plan.cues[0].new_start_ms),
            (PlacementClass::VadConfirmed, 5_000)
        );
        assert!(plan.cues[0].new_end_ms >= 6_550);
        assert_eq!(
            (plan.cues[2].class, plan.cues[2].new_start_ms),
            (PlacementClass::VadConfirmed, 10_000)
        );
        assert_eq!(plan.cues[3].class, PlacementClass::Shifted);
        assert!(plan.cues[3].flags.contains(&CueFlag::WeakDemoted));
    }

    #[test]
    fn handles_stacked_degenerate_and_word_only_risk_flags_and_preview() {
        let mut t = TestTrack::default();
        t.push_vad(5_000, 5_650, "anc0a anc0b anc0c anc0d");
        t.push_vad(10_000, 10_650, "anc1a anc1b anc1c anc1d");

        t.push_cue(14_500, 16_000, "stk0 stk1 stk2 stk3");
        t.words.push(AsrWord {
            start_ms: 15_000,
            end_ms: 15_100,
            text: "stk0".to_string(),
            prob: 0.95,
        });
        t.words.push(AsrWord {
            start_ms: 15_000,
            end_ms: 15_250,
            text: "stk1".to_string(),
            prob: 0.95,
        });
        t.words
            .extend(asr_words_for_phrase(15_250, 250, 220, 0.95, "stk2 stk3"));

        t.push_cue(19_500, 21_000, "lowok0 lowok1 lowok2 lowok3");
        t.words.push(AsrWord {
            start_ms: 20_050,
            end_ms: 20_250,
            text: "lowok0".to_string(),
            prob: 0.35,
        });
        t.words.extend(asr_words_for_phrase(
            20_250,
            250,
            220,
            0.95,
            "lowok1 lowok2 lowok3",
        ));

        let long_text = "my\nline has lots of extra words exceeding sixty visible characters";
        t.push_cue(24_500, 26_500, long_text);
        t.words.push(AsrWord {
            start_ms: 24_100,
            end_ms: 25_300,
            text: "my".to_string(),
            prob: 0.95,
        });
        t.words.extend(asr_words_for_phrase(
            25_300,
            200,
            180,
            0.95,
            &long_text[3..],
        ));

        t.push_vad(30_000, 30_650, "anc5a anc5b anc5c anc5d");

        let PlaceOutcome::Retimed(plan) = t.run() else {
            panic!("expected Retimed");
        };
        assert_eq!(plan.cues[2].class, PlacementClass::Shifted);
        assert!(plan.cues[2].flags.contains(&CueFlag::WeakDemoted));
        assert_eq!(
            (plan.cues[3].class, plan.cues[3].new_start_ms),
            (PlacementClass::WordOnly, 20_000)
        );
        assert!(plan.cues[3].flags.contains(&CueFlag::LowConfWordOnly));
        assert_eq!(
            (plan.cues[4].class, plan.cues[4].new_start_ms),
            (PlacementClass::WordOnly, 24_970)
        );
        assert!(plan.cues[4].flags.contains(&CueFlag::StretchedWordOnly));
        assert_eq!(plan.cues[4].text_preview.chars().count(), 60);
        assert!(plan.cues[4].text_preview.ends_with('\u{2026}'));
    }

    fn placed_cue(
        index: usize,
        old_start_ms: i64,
        old_end_ms: i64,
        new_start_ms: i64,
        new_end_ms: i64,
    ) -> PlacedCue {
        PlacedCue {
            index,
            old_start_ms,
            old_end_ms,
            new_start_ms,
            new_end_ms,
            class: PlacementClass::VadConfirmed,
            flags: Vec::new(),
            move_ms: new_start_ms - old_start_ms,
            text_preview: format!("cue {index}"),
        }
    }

    #[test]
    fn resolve_with_skips_reverts_skipped_cue_and_trims_neighbour_end_overlap() {
        let cues = vec![
            placed_cue(0, 1_000, 2_000, 2_000, 4_500),
            placed_cue(1, 3_000, 5_500, 5_000, 6_000),
            placed_cue(2, 6_000, 7_000, 5_200, 7_000),
        ];

        let resolved = resolve_with_skips(&cues, &[1, 1, 99]).expect("skip should resolve");
        assert_eq!(
            resolved,
            vec![(2_000, 2_999), (3_000, 5_199), (5_200, 7_000)]
        );
        for &(s, e) in &resolved {
            assert!(s < e, "expected start < end, got ({s}, {e})");
        }
        for w in resolved.windows(2) {
            assert!(w[0].1 < w[1].0, "expected end < next start, got {w:?}");
        }
    }

    #[test]
    fn resolve_with_skips_rejects_inverted_cue_order() {
        let prev_collision = vec![
            placed_cue(0, 1_000, 2_000, 3_000, 4_000),
            placed_cue(1, 2_500, 3_500, 4_500, 5_500),
            placed_cue(2, 6_000, 7_000, 7_000, 8_000),
        ];
        let err = resolve_with_skips(&prev_collision, &[1]).unwrap_err();
        assert_eq!(err.cue_index, 1);
        assert_eq!(err.neighbour_index, 0);
        assert_eq!(
            err.reason,
            "cue #2 start (2500 ms) crosses cue #1 start (3000 ms)"
        );

        let both_prev =
            resolve_with_skips(&prev_collision, &[0, 1]).expect("skipping both should resolve");
        assert_eq!(
            both_prev,
            vec![(1_000, 2_000), (2_500, 3_500), (7_000, 8_000)]
        );

        let next_collision = vec![
            placed_cue(0, 1_000, 2_000, 1_000, 2_000),
            placed_cue(1, 5_000, 6_000, 3_000, 4_000),
            placed_cue(2, 6_500, 7_500, 5_000, 6_000),
        ];
        let err = resolve_with_skips(&next_collision, &[1]).unwrap_err();
        assert_eq!(err.cue_index, 1);
        assert_eq!(err.neighbour_index, 2);

        let both_next =
            resolve_with_skips(&next_collision, &[1, 2]).expect("skipping both should resolve");
        assert_eq!(
            both_next,
            vec![(1_000, 2_000), (5_000, 6_000), (6_500, 7_500)]
        );

        let min_dur_collision = vec![
            placed_cue(0, 1_000, 2_000, 2_000, 2_500),
            placed_cue(1, 2_001, 3_000, 3_000, 4_000),
        ];
        let err = resolve_with_skips(&min_dur_collision, &[1]).unwrap_err();
        assert_eq!(err.cue_index, 1);
        assert_eq!(err.neighbour_index, 0);
        assert_eq!(
            err.reason,
            "cue #2 leaves less than 1 ms between cue #1 and cue #2"
        );
    }

    #[test]
    fn skip_conflict_reports_order_conflict_for_unskipped_candidate_and_none_when_safe() {
        let cues = vec![
            placed_cue(0, 1_000, 2_000, 3_000, 4_000),
            placed_cue(1, 2_500, 3_500, 4_500, 5_500),
            placed_cue(2, 6_000, 7_000, 7_000, 8_000),
        ];

        let conflict = skip_conflict(&cues, &[], 1).expect("expected conflict for cue 1");
        assert_eq!(conflict.cue_index, 1);
        assert_eq!(conflict.neighbour_index, 0);

        assert_eq!(skip_conflict(&cues, &[], 0), None);
        assert_eq!(skip_conflict(&cues, &[], 2), None);
        assert_eq!(skip_conflict(&cues, &[], 99), None);
        assert_eq!(skip_conflict(&cues, &[0], 1), None);
        assert_eq!(skip_conflict(&cues, &[0, 1], 1), None);

        let unskip_conflict =
            skip_conflict(&cues, &[0, 1], 0).expect("unskipping cue 0 leaves cue 1 colliding");
        assert_eq!(unskip_conflict.cue_index, 1);
        assert_eq!(unskip_conflict.neighbour_index, 0);
    }

    #[test]
    fn resolve_with_skips_keeps_paired_subset_locked() {
        use crate::asr::pair::{derive_subset_times, map_subset_twins};

        let superset_orig = vec![
            cue(0, 1_000, 3_000, "First line"),
            cue(1, 4_000, 6_000, "[music playing]"),
            cue(2, 7_000, 9_000, "Second line"),
            cue(3, 11_000, 13_000, "Third line"),
        ];
        let subset_orig = vec![
            cue(0, 1_000, 3_000, "First line"),
            cue(1, 7_000, 9_000, "Second line"),
            cue(2, 11_000, 13_000, "Third line"),
        ];
        let placed = vec![
            placed_cue(0, 1_000, 3_000, 2_500, 4_500),
            placed_cue(1, 4_000, 6_000, 6_500, 8_500),
            placed_cue(2, 7_000, 9_000, 8_600, 10_600),
            placed_cue(3, 11_000, 13_000, 12_500, 14_500),
        ];

        let superset_times = resolve_with_skips(&placed, &[2]).expect("skip should resolve");
        assert_eq!(superset_times[2], (7_000, 9_000));
        assert_eq!(superset_times[1], (6_500, 6_999));

        let twins = map_subset_twins(&superset_orig, &subset_orig);
        let subset_times =
            derive_subset_times(&superset_times, &superset_orig, &subset_orig, &twins).unwrap();
        assert_eq!(
            subset_times,
            vec![(2_500, 4_500), (7_000, 9_000), (12_500, 14_500)]
        );
        for &(s, e) in &subset_times {
            assert!(s < e, "expected start < end, got ({s}, {e})");
        }
        for w in subset_times.windows(2) {
            assert!(w[0].1 < w[1].0, "expected end < next start, got {w:?}");
        }
    }

    #[test]
    fn duplicate_speech_segment_onsets_do_not_confuse_snapping_or_gap_fill() {
        let mut t = TestTrack::default();
        for (i, old_start) in [10_000_i64, 14_000, 18_000, 22_000].into_iter().enumerate() {
            t.push_vad(
                old_start,
                old_start + 1_150,
                &format!("anc{i} one{i} two{i} three{i}"),
            );
            // Duplicate external VAD onset on an anchor must not leak into adjacent gaps.
            t.speech.push(SpeechSegment {
                start_ms: old_start + 1_150,
                end_ms: old_start + 2_000,
            });
        }

        let gap_idx = t.push_cue(25_000, 26_200, "unmatchedalpha unmatchedbeta");
        t.speech.push(SpeechSegment {
            start_ms: 26_150,
            end_ms: 27_000,
        });
        t.speech.push(SpeechSegment {
            start_ms: 26_150,
            end_ms: 27_050,
        });

        t.push_vad(29_000, 30_150, "anc5 one5 two5 three5");
        t.push_vad(34_000, 35_150, "anc6 one6 two6 three6");

        let PlaceOutcome::Retimed(plan) = t.run() else {
            panic!("expected Retimed");
        };
        assert_eq!(plan.cues[0].class, PlacementClass::VadConfirmed);
        assert_eq!(plan.cues[0].new_start_ms, 11_000);
        assert_eq!(plan.cues[gap_idx].class, PlacementClass::GapFilled);
        assert_eq!(plan.cues[gap_idx].new_start_ms, 26_000);
    }

    #[test]
    fn track_grid_ass_snaps_to_centiseconds_and_preserves_phase_including_near_zero() {
        assert_eq!(TrackGrid::ass(0).snap(1234), 1230);
        assert_eq!(TrackGrid::ass(0).snap(1235), 1240);
        assert_eq!(TrackGrid::ass(0).snap(-50), 0);
        assert_eq!(TrackGrid::ass(3).snap(1238), 1243);
        assert_eq!(TrackGrid::ass(3).snap(1237), 1233);
        assert_eq!(TrackGrid::ass(3).snap(-200), 3);
        assert_eq!(TrackGrid::ass(3).snap(0), 3);
        assert_eq!(TrackGrid::SRT.snap(1234), 1234);
    }

    #[test]
    fn place_track_with_grid_ass_snaps_handovers_with_zero_gap_and_strips_preview_tags() {
        let mut t = TestTrack::default();
        t.push_handover((1_003, 2_003), 2_153, 80, Some(2_153), "m0a m0b m0c m0d");
        t.push_handover((2_003, 3_203), 3_153, 80, Some(3_153), "m1a m1b m1c m1d");
        t.push_handover((6_003, 7_003), 7_153, 100, Some(7_153), "m2a m2b m2c m2d");
        t.push_handover((7_003, 8_203), 8_253, 100, Some(8_253), "m3a m3b m3c m3d");
        t.push_handover(
            (11_003, 12_003),
            12_153,
            90,
            Some(12_153),
            "m4a m4b m4c m4d",
        );
        let tagged_idx = t.push_cue(14_003, 15_003, r"{\an8\i1}Hold\Non!");

        let outcome = place_track_with_grid(
            &t.cues,
            &AsrOutput {
                words: t.words,
                speech: t.speech,
            },
            &PlaceConfig::default(),
            TrackGrid::ass(3),
        );
        let PlaceOutcome::Retimed(plan) = outcome else {
            panic!("expected Retimed, got {outcome:?}");
        };

        for c in &plan.cues {
            assert_eq!(
                c.new_start_ms % 10,
                3,
                "cue {} start {}",
                c.index,
                c.new_start_ms
            );
            assert_eq!(c.new_end_ms % 10, 3, "cue {} end {}", c.index, c.new_end_ms);
        }
        assert_eq!(plan.cues[0].new_end_ms, plan.cues[1].new_start_ms);
        assert_eq!(plan.cues[2].new_end_ms, plan.cues[3].new_start_ms);
        assert!(plan.flagged_order.contains(&tagged_idx));
        assert_eq!(plan.cues[tagged_idx].text_preview, "Hold on!");
    }

    #[test]
    fn place_track_with_grid_preserves_simultaneous_overlaps_and_ignores_them_in_chains() {
        let mut t = TestTrack::default();
        // Pair 1: overlapping end (1000..3000) vs (1100..3100) -> simultaneous start (diff 100 < 300)
        t.push_vad(1_000, 2_150, "ov0a ov0b ov0c ov0d");
        t.cues.last_mut().unwrap().end_ms = 3_000;
        t.push_vad(1_100, 2_250, "ov1a ov1b ov1c ov1d");
        t.cues.last_mut().unwrap().end_ms = 3_100;
        // Pair 2: simultaneous start within 200 ms (< 300 ms)
        t.push_vad(5_000, 6_150, "ov2a ov2b ov2c ov2d");
        t.cues.last_mut().unwrap().end_ms = 5_100;
        t.push_vad(5_200, 6_250, "ov3a ov3b ov3c ov3d");
        t.cues.last_mut().unwrap().end_ms = 7_200;
        // Normal non-chained cues afterwards; cue 4 ends ~11420 while cue 5 starts at 11800 (gap 380 < 500 chain_gap_ms).
        // If overlaps counted towards source_track_chains, 2/5 = 40% >= 30% would force cue 4's end to 11800.
        t.push_vad(9_000, 10_150, "n4a n4b n4c n4d");
        t.cues.last_mut().unwrap().end_ms = 10_000;
        t.push_vad(10_600, 11_950, "n5a n5b n5c n5d");
        t.cues.last_mut().unwrap().end_ms = 12_000;

        let outcome = place_track_with_grid(
            &t.cues,
            &AsrOutput {
                words: t.words,
                speech: t.speech,
            },
            &PlaceConfig::default(),
            TrackGrid::ass(0),
        );
        let PlaceOutcome::Retimed(plan) = outcome else {
            panic!("expected Retimed, got {outcome:?}");
        };

        // Overlapping pairs keep overlapping durations instead of being crushed to 0.3s step.
        assert!(
            plan.cues[0].new_end_ms > plan.cues[1].new_start_ms,
            "expected cue 0 end ({}) > cue 1 start ({})",
            plan.cues[0].new_end_ms,
            plan.cues[1].new_start_ms
        );
        assert!(
            plan.cues[2].new_end_ms > plan.cues[3].new_start_ms,
            "expected cue 2 end ({}) > cue 3 start ({})",
            plan.cues[2].new_end_ms,
            plan.cues[3].new_start_ms
        );
        // Normal cues were not chain-closed to 0 ms gap.
        assert!(
            plan.cues[4].new_end_ms < plan.cues[5].new_start_ms,
            "expected non-chained gap between cue 4 end ({}) and cue 5 start ({})",
            plan.cues[4].new_end_ms,
            plan.cues[5].new_start_ms
        );
    }

    #[test]
    fn resolve_with_skips_on_grid_allows_original_overlap_but_refuses_inversion_and_short_ass_gap()
    {
        let ass_grid = TrackGrid::ass(0);

        // Originally overlapping pair (1000..3000 and 1100..3100).
        // Skipping cue 1 leaves cue 1 at 1100 while cue 0 moved to 1100 (equal start allowed) -> Ok.
        let same_start = vec![
            placed_cue(0, 1_000, 3_000, 1_100, 3_100),
            placed_cue(1, 1_100, 3_100, 1_200, 3_200),
        ];
        let resolved = resolve_with_skips_on_grid(&same_start, &[1], ass_grid)
            .expect("equal start on originally overlapping pair should resolve");
        assert_eq!(resolved, vec![(1_100, 3_100), (1_100, 3_100)]);
        assert_eq!(skip_conflict_on_grid(&same_start, &[], 1, ass_grid), None);

        // Inversion on originally overlapping pair (cue 0 at 1200, skipped cue 1 at 1100) -> Err.
        let inverted = vec![
            placed_cue(0, 1_000, 3_000, 1_200, 3_200),
            placed_cue(1, 1_100, 3_100, 1_300, 3_300),
        ];
        let inv_err = resolve_with_skips_on_grid(&inverted, &[1], ass_grid).unwrap_err();
        assert_eq!(inv_err.cue_index, 1);
        assert_eq!(inv_err.neighbour_index, 0);
        assert!(skip_conflict_on_grid(&inverted, &[], 1, ass_grid).is_some());

        // Non-overlapping skip leaving < 10 ms on ASS grid -> Err with "less than 10 ms".
        let short_gap = vec![
            placed_cue(0, 1_000, 2_000, 2_000, 2_500),
            placed_cue(1, 2_005, 3_000, 3_000, 4_000),
        ];
        let short_err = resolve_with_skips_on_grid(&short_gap, &[1], ass_grid).unwrap_err();
        assert!(
            short_err.reason.contains("less than 10 ms"),
            "unexpected reason: {}",
            short_err.reason
        );
        assert!(skip_conflict_on_grid(&short_gap, &[], 1, ass_grid).is_some());
    }

    #[test]
    fn align_cue_word_counts_tallies_total_and_matched_words_per_cue() {
        let cues = vec![
            cue(0, 1_000, 2_000, "hello world"),
            cue(1, 3_000, 4_000, "completely unmatched sign"),
            cue(2, 5_000, 6_000, ""),
        ];
        let asr = AsrOutput {
            words: asr_words_for_phrase(1_100, 250, 200, 0.95, "hello world"),
            speech: Vec::new(),
        };
        let counts = align_cue_word_counts(&cues, &asr, &PlaceConfig::default());
        assert_eq!(counts, vec![(2, 2), (3, 0), (0, 0)]);
    }
}
