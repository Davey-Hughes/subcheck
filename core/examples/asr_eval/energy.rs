//! Model-free speech-band energy envelope and cue-onset alignment metrics.

use std::f64::consts::PI;

use rustfft::FftPlanner;
use rustfft::num_complex::Complex;
use subcheck_core::asr::audio::{DecodedAudio, SAMPLE_RATE};
use subcheck_core::asr::place::{PlacedCue, PlacementClass};

pub const FRAME_STEP_MS: i64 = 10;
pub const PAUSE_GAP_MS: i64 = 500;
pub const WINDOW_HALF_MS: i64 = 500;

const WINDOW_LEN: usize = 256;
// 16_000 Hz / 256 samples = 62.5 Hz/bin -> bins 4..=56 span 250..=3500 Hz.
const MIN_SPEECH_BIN: usize = 4;
const MAX_SPEECH_BIN: usize = 56;
const HALF_FRAMES: usize = 50;
const HALF_FRAMES_I64: i64 = WINDOW_HALF_MS / FRAME_STEP_MS;
const _: () = assert!(HALF_FRAMES_I64 == 50);
const SLICE_LEN: usize = HALF_FRAMES * 2 + 1;
const MIN_ENERGY_SPAN: f64 = 1e-12;

/// Per-frame 250–3500 Hz energy sampled every [`FRAME_STEP_MS`] from decoded 16 kHz mono audio.
#[derive(Debug, Clone, PartialEq)]
pub struct EnergyEnvelope {
    pub offset_ms: i64,
    pub frames: Vec<f64>,
}

/// Summary onset statistics aggregated across after-pause dialogue cues.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EnergyStats {
    pub cue_count: usize,
    pub half_rise_ms: f64,
    pub steepest_rise: f64,
    pub iqr_ms: f64,
}

/// Accumulates normalized cue-centered energy windows across one or more tracks.
#[derive(Debug, Clone, Default)]
pub struct EnergyPool {
    slices: Vec<[f64; SLICE_LEN]>,
    steepest_offsets_ms: Vec<f64>,
}

impl EnergyPool {
    /// Create an empty cue pool.
    pub fn new() -> Self {
        Self::default()
    }

    /// Add all after-pause, in-bounds, non-silent cues from one track's timings.
    pub fn add_cues(
        &mut self,
        envelope: &EnergyEnvelope,
        starts_ms: &[i64],
        prev_ends_ms: &[Option<i64>],
    ) {
        for (idx, &start_ms) in starts_ms.iter().enumerate() {
            let prev_end = prev_ends_ms.get(idx).copied().flatten();
            if let Some(prev) = prev_end
                && start_ms.saturating_sub(prev) < PAUSE_GAP_MS
            {
                continue;
            }

            let Some(window) = extract_window(envelope, start_ms) else {
                continue;
            };
            let Some((normalized, steepest_offset_ms)) = normalize_window(window) else {
                continue;
            };

            self.slices.push(normalized);
            self.steepest_offsets_ms.push(steepest_offset_ms);
        }
    }

    /// Merge another pool's normalized cue slices into this pool.
    pub fn extend(&mut self, other: &Self) {
        self.slices.extend_from_slice(&other.slices);
        self.steepest_offsets_ms
            .extend_from_slice(&other.steepest_offsets_ms);
    }

    /// Compute aggregate onset timing metrics, or `None` when no usable cues exist.
    #[allow(clippy::cast_precision_loss)]
    pub fn stats(&self) -> Option<EnergyStats> {
        let cue_count = self.slices.len();
        if cue_count == 0 {
            return None;
        }

        let mut mean = [0.0_f64; SLICE_LEN];
        for slice in &self.slices {
            for (dst, &val) in mean.iter_mut().zip(slice.iter()) {
                *dst += val;
            }
        }
        let inv_count = 1.0 / (cue_count as f64);
        for val in &mut mean {
            *val *= inv_count;
        }

        let half = HALF_FRAMES;
        let (pre_min_idx, lo) = mean[..=half]
            .iter()
            .copied()
            .enumerate()
            .rev()
            .min_by(|(_, a), (_, b)| a.total_cmp(b))?;
        let hi = mean[half..]
            .iter()
            .copied()
            .fold(f64::NEG_INFINITY, f64::max);
        let span = hi - lo;
        if !span.is_finite() || span <= MIN_ENERGY_SPAN {
            return None;
        }

        let mut norm_mean = [0.0_f64; SLICE_LEN];
        for (dst, &val) in norm_mean.iter_mut().zip(mean.iter()) {
            *dst = (val - lo) / span;
        }

        let half_rise_ms = find_half_rise_ms(&norm_mean, pre_min_idx)?;
        let steepest_rise = norm_mean
            .windows(2)
            .map(|pair| pair[1] - pair[0])
            .fold(f64::NEG_INFINITY, f64::max);

        let mut sorted_offsets = self.steepest_offsets_ms.clone();
        sorted_offsets.sort_by(f64::total_cmp);
        let iqr_ms =
            percentile_linear(&sorted_offsets, 0.75) - percentile_linear(&sorted_offsets, 0.25);

        Some(EnergyStats {
            cue_count,
            half_rise_ms,
            steepest_rise,
            iqr_ms,
        })
    }
}

/// Extract the 250–3500 Hz speech-band energy envelope at 10 ms steps from 16 kHz audio.
#[allow(clippy::cast_precision_loss)]
pub fn compute_speech_envelope(audio: &DecodedAudio) -> EnergyEnvelope {
    let hop = usize::try_from(i64::from(SAMPLE_RATE) * FRAME_STEP_MS / 1000)
        .expect("10 ms hop at 16 kHz fits usize");

    let hann: [f64; WINDOW_LEN] = std::array::from_fn(|i| {
        0.5 * (1.0 - (2.0 * PI * (i as f64) / ((WINDOW_LEN - 1) as f64)).cos())
    });

    let mut planner = FftPlanner::<f64>::new();
    let fft = planner.plan_fft_forward(WINDOW_LEN);
    let mut buffer = vec![Complex::new(0.0, 0.0); WINDOW_LEN];
    let mut frames = Vec::with_capacity(audio.samples.len().div_ceil(hop));

    let mut pos = 0;
    while pos < audio.samples.len() {
        for (i, slot) in buffer.iter_mut().enumerate() {
            let sample = pos
                .checked_add(i)
                .and_then(|idx| audio.samples.get(idx))
                .copied()
                .unwrap_or(0.0);
            *slot = Complex::new(f64::from(sample) * hann[i], 0.0);
        }
        fft.process(&mut buffer);

        let band_power: f64 = buffer[MIN_SPEECH_BIN..=MAX_SPEECH_BIN]
            .iter()
            .map(Complex::norm_sqr)
            .sum();
        frames.push(band_power);
        pos += hop;
    }

    EnergyEnvelope {
        offset_ms: audio.offset_ms,
        frames,
    }
}

/// Evaluate speech-band onset statistics for a single track's cue start timestamps.
#[cfg(test)]
pub fn evaluate_cues(
    envelope: &EnergyEnvelope,
    starts_ms: &[i64],
    prev_ends_ms: &[Option<i64>],
) -> Option<EnergyStats> {
    let mut pool = EnergyPool::new();
    pool.add_cues(envelope, starts_ms, prev_ends_ms);
    pool.stats()
}

/// Build before-retiming and after-retiming cue pools for dialogue cues in a [`PlacePlan`](subcheck_core::asr::place::PlacePlan).
pub fn before_after_pools(
    envelope: &EnergyEnvelope,
    cues: &[PlacedCue],
) -> (EnergyPool, EnergyPool) {
    let mut before_starts = Vec::new();
    let mut before_prev_ends = Vec::new();
    let mut after_starts = Vec::new();
    let mut after_prev_ends = Vec::new();

    for (idx, cue) in cues.iter().enumerate() {
        if cue.class == PlacementClass::Sound {
            continue;
        }
        let prev = idx.checked_sub(1).map(|p| &cues[p]);
        before_starts.push(cue.old_start_ms);
        before_prev_ends.push(prev.map(|p| p.old_end_ms));
        after_starts.push(cue.new_start_ms);
        after_prev_ends.push(prev.map(|p| p.new_end_ms));
    }

    let mut before = EnergyPool::new();
    before.add_cues(envelope, &before_starts, &before_prev_ends);

    let mut after = EnergyPool::new();
    after.add_cues(envelope, &after_starts, &after_prev_ends);

    (before, after)
}

fn extract_window(envelope: &EnergyEnvelope, start_ms: i64) -> Option<&[f64]> {
    let dt_ms = start_ms.checked_sub(envelope.offset_ms)?;
    let center = dt_ms
        .checked_add(FRAME_STEP_MS / 2)?
        .div_euclid(FRAME_STEP_MS);
    let start_idx = usize::try_from(center.checked_sub(HALF_FRAMES_I64)?).ok()?;
    let end_idx = start_idx.checked_add(SLICE_LEN)?;
    envelope.frames.get(start_idx..end_idx)
}

#[allow(clippy::cast_precision_loss)]
fn normalize_window(window: &[f64]) -> Option<([f64; SLICE_LEN], f64)> {
    if !window.iter().all(|v| v.is_finite()) {
        return None;
    }
    let min_val = window.iter().copied().fold(f64::INFINITY, f64::min);
    let max_val = window.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let span = max_val - min_val;
    if !span.is_finite() || span <= MIN_ENERGY_SPAN {
        return None;
    }

    let mut norm = [0.0_f64; SLICE_LEN];
    for (dst, &val) in norm.iter_mut().zip(window.iter()) {
        *dst = (val - min_val) / span;
    }

    let (steepest_idx, _) = norm
        .windows(2)
        .map(|pair| pair[1] - pair[0])
        .enumerate()
        .max_by(|(_, a), (_, b)| a.total_cmp(b))?;
    let steepest_offset_ms =
        ((steepest_idx as f64) - (HALF_FRAMES as f64) + 0.5) * (FRAME_STEP_MS as f64);

    Some((norm, steepest_offset_ms))
}

#[allow(clippy::cast_precision_loss)]
fn find_half_rise_ms(norm_mean: &[f64; SLICE_LEN], start_idx: usize) -> Option<f64> {
    for idx in start_idx..(SLICE_LEN - 1) {
        let v0 = norm_mean[idx];
        let v1 = norm_mean[idx + 1];
        if v1 >= 0.5 {
            let dv = v1 - v0;
            let frac = if dv.abs() > MIN_ENERGY_SPAN {
                (0.5 - v0) / dv
            } else {
                0.0
            };
            let frame_pos = (idx as f64) + frac;
            return Some((frame_pos - (HALF_FRAMES as f64)) * (FRAME_STEP_MS as f64));
        }
    }
    None
}

#[allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss
)]
fn percentile_linear(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    if sorted.len() == 1 {
        return sorted[0];
    }
    let pos = p * ((sorted.len() - 1) as f64);
    let lo = pos.floor() as usize;
    let hi = pos.ceil() as usize;
    let frac = pos - (lo as f64);
    sorted[lo] + frac * (sorted[hi] - sorted[lo])
}

#[cfg(test)]
#[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
mod tests {
    use std::f64::consts::PI;

    use subcheck_core::asr::audio::SAMPLE_RATE;
    use subcheck_core::asr::place::PlacementClass;

    use super::*;

    fn sine_wave(freq_hz: f64, duration_ms: i64, offset_ms: i64) -> DecodedAudio {
        let count = usize::try_from(duration_ms * i64::from(SAMPLE_RATE) / 1000).unwrap();
        let samples = (0..count)
            .map(|i| {
                let t = i as f64 / f64::from(SAMPLE_RATE);
                (2.0 * PI * freq_hz * t).sin() as f32
            })
            .collect();
        DecodedAudio { samples, offset_ms }
    }

    fn mean_frame_power(env: &EnergyEnvelope) -> f64 {
        let sum: f64 = env.frames.iter().sum();
        sum / env.frames.len() as f64
    }

    fn stepped_episode(cue_starts_ms: &[i64], step_delay_ms: i64, total_ms: i64) -> DecodedAudio {
        let total_samples = usize::try_from(total_ms * i64::from(SAMPLE_RATE) / 1000).unwrap();
        let mut samples = vec![0.0_f32; total_samples];
        for &cue_start in cue_starts_ms {
            let on_start_ms = cue_start + step_delay_ms;
            let on_end_ms = on_start_ms + 700;
            let s0 = usize::try_from(on_start_ms * i64::from(SAMPLE_RATE) / 1000).unwrap();
            let s1 = usize::try_from(on_end_ms * i64::from(SAMPLE_RATE) / 1000).unwrap();
            for (idx, sample) in samples[s0..s1.min(total_samples)].iter_mut().enumerate() {
                let t = (s0 + idx) as f64 / f64::from(SAMPLE_RATE);
                *sample = (2.0 * PI * 1000.0 * t).sin() as f32;
            }
        }
        DecodedAudio {
            samples,
            offset_ms: 0,
        }
    }

    #[test]
    fn speech_envelope_detects_speech_band_and_rejects_out_of_band() {
        let p_1k = mean_frame_power(&compute_speech_envelope(&sine_wave(1000.0, 500, 0)));
        let p_100 = mean_frame_power(&compute_speech_envelope(&sine_wave(100.0, 500, 0)));
        let p_6k = mean_frame_power(&compute_speech_envelope(&sine_wave(6000.0, 500, 0)));

        assert!(p_1k > 100.0, "expected strong 1 kHz power, got {p_1k}");
        assert!(
            p_100 < p_1k * 0.01,
            "100 Hz power {p_100} should be < 1% of {p_1k}"
        );
        assert!(
            p_6k < p_1k * 0.01,
            "6000 Hz power {p_6k} should be < 1% of {p_1k}"
        );
    }

    #[test]
    fn evaluate_cues_measures_half_rise_slope_and_zero_iqr_on_clean_step() {
        let cue_starts: Vec<i64> = (0..10).map(|i| 2000 + i * 3000).collect();
        let prev_ends: Vec<Option<i64>> = cue_starts
            .iter()
            .enumerate()
            .map(|(i, &s)| (i > 0).then_some(s - 1500))
            .collect();
        let audio = stepped_episode(&cue_starts, 150, 32_000);
        let env = compute_speech_envelope(&audio);

        let stats = evaluate_cues(&env, &cue_starts, &prev_ends).expect("expected stats");
        assert_eq!(stats.cue_count, 10);
        assert!(
            (130.0..=170.0).contains(&stats.half_rise_ms),
            "half_rise_ms={}",
            stats.half_rise_ms
        );
        assert!(
            stats.steepest_rise > 0.3,
            "steepest_rise={}",
            stats.steepest_rise
        );
        assert!(stats.iqr_ms <= 10.0, "iqr_ms={}", stats.iqr_ms);
    }

    #[test]
    fn evaluate_cues_jittered_starts_widen_iqr_and_lower_slope() {
        let aligned: Vec<i64> = (0..10).map(|i| 2000 + i * 3000).collect();
        let prev_ends: Vec<Option<i64>> = aligned
            .iter()
            .enumerate()
            .map(|(i, &s)| (i > 0).then_some(s - 1500))
            .collect();
        let audio = stepped_episode(&aligned, 150, 32_000);
        let env = compute_speech_envelope(&audio);

        let aligned_stats = evaluate_cues(&env, &aligned, &prev_ends).expect("aligned stats");

        let jitters = [-250, -190, -130, -70, -20, 30, 80, 140, 200, 250];
        let jittered: Vec<i64> = aligned.iter().zip(jitters).map(|(s, j)| s + j).collect();
        let jittered_stats = evaluate_cues(&env, &jittered, &prev_ends).expect("jittered stats");

        assert!(
            jittered_stats.iqr_ms > aligned_stats.iqr_ms,
            "expected higher iqr: jittered={} aligned={}",
            jittered_stats.iqr_ms,
            aligned_stats.iqr_ms
        );
        assert!(
            jittered_stats.steepest_rise < aligned_stats.steepest_rise,
            "expected lower slope: jittered={} aligned={}",
            jittered_stats.steepest_rise,
            aligned_stats.steepest_rise
        );
    }

    #[test]
    fn evaluate_cues_honors_audio_offset_and_pause_gap_and_boundaries() {
        // Shift audio to begin at offset_ms = 200; cue 0 at 2000 ms sits at sample offset 1800 ms.
        let mut audio = stepped_episode(&[1800, 4800], 150, 8000);
        audio.offset_ms = 200;
        let env = compute_speech_envelope(&audio);

        // Cue 0 (2000): valid. Cue 1 (5000) with prev_end = 4600 (gap 400 < 500): excluded.
        // Cue 2 (100): out of bounds on left. Cue 3 (9000): out of bounds on right.
        let query_starts = [2000, 5000, 100, 9000];
        let query_prev = [None, Some(4600), None, Some(6000)];
        let stats = evaluate_cues(&env, &query_starts, &query_prev).expect("one valid cue");
        assert_eq!(stats.cue_count, 1);
        assert!((130.0..=170.0).contains(&stats.half_rise_ms));

        // All-silent window should be skipped without NaN and return None.
        let silent = DecodedAudio {
            samples: vec![0.0; 16_000 * 4],
            offset_ms: 0,
        };
        let silent_env = compute_speech_envelope(&silent);
        assert!(evaluate_cues(&silent_env, &[2000], &[None]).is_none());

        // Empty pool returns None.
        assert!(EnergyPool::new().stats().is_none());
    }

    #[test]
    fn before_after_pools_and_extend_aggregate_across_tracks() {
        let make_cue =
            |index: usize, old_start: i64, new_start: i64, class: PlacementClass| PlacedCue {
                index,
                old_start_ms: old_start,
                old_end_ms: old_start + 700,
                new_start_ms: new_start,
                new_end_ms: new_start + 700,
                class,
                flags: Vec::new(),
                move_ms: new_start - old_start,
                text_preview: format!("cue {index}"),
            };

        let first_audio = stepped_episode(&[2000, 5000], 150, 8000);
        let first_env = compute_speech_envelope(&first_audio);
        let first_cues = vec![
            make_cue(0, 1800, 2000, PlacementClass::VadConfirmed),
            make_cue(1, 5200, 5000, PlacementClass::WordOnly),
            make_cue(2, 6000, 6000, PlacementClass::Sound),
        ];
        let (before_first, after_first) = before_after_pools(&first_env, &first_cues);

        let second_audio = stepped_episode(&[2000], 150, 5000);
        let second_env = compute_speech_envelope(&second_audio);
        let second_cues = vec![make_cue(0, 1750, 2000, PlacementClass::VadConfirmed)];
        let (before_second, after_second) = before_after_pools(&second_env, &second_cues);

        let mut before_total = EnergyPool::new();
        before_total.extend(&before_first);
        before_total.extend(&before_second);

        let mut after_total = EnergyPool::new();
        after_total.extend(&after_first);
        after_total.extend(&after_second);

        let before_stats = before_total.stats().expect("before stats");
        let after_stats = after_total.stats().expect("after stats");

        assert_eq!(before_stats.cue_count, 3);
        assert_eq!(after_stats.cue_count, 3);
        assert!((130.0..=170.0).contains(&after_stats.half_rise_ms));
        assert!(after_stats.iqr_ms <= 10.0);
        assert!(before_stats.iqr_ms > after_stats.iqr_ms);
    }

    #[test]
    fn stats_tie_breaks_pre_start_minimum_to_latest_frame() {
        let mut frames = vec![0.0_f64; SLICE_LEN];
        // Pre-start (0..=HALF_FRAMES) has a flat minimum of 0.0 up to frame HALF_FRAMES - 5,
        // then ramps up across frame HALF_FRAMES. If tie-breaking picked frame 0 instead of
        // the latest pre-start minimum (HALF_FRAMES - 5), the half-rise search would still
        // pass through the ramp, so put an earlier sub-0.5 bump at frame 2 to distinguish them:
        // frame 2 = 0.6, frames 3..=45 = 0.0 (tied minimum), frame 50 = 0.5, frames 51.. = 1.0.
        frames[2] = 0.6;
        frames[HALF_FRAMES] = 0.5;
        for slot in &mut frames[(HALF_FRAMES + 1)..] {
            *slot = 1.0;
        }
        let env = EnergyEnvelope {
            offset_ms: 0,
            frames,
        };
        let cue_start_ms = (HALF_FRAMES_I64) * FRAME_STEP_MS;
        let stats = evaluate_cues(&env, &[cue_start_ms], &[None]).expect("valid stats");
        assert!(
            stats.half_rise_ms.abs() < 1e-9,
            "expected half_rise_ms near 0.0 (anchored at latest pre-start min), got {}",
            stats.half_rise_ms
        );
    }
}
