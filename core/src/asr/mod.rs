//! ASR-based per-line subtitle retiming: shared data types, configuration, and word alignment.

use serde::{Deserialize, Serialize};

pub mod align;
pub mod pair;
pub mod place;

/// Version of the ASR placement rules; bumped whenever alignment or placement semantics change.
pub const ASR_RULES_VERSION: u32 = 1;

/// One recognized word from an ASR transcript.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AsrWord {
    pub start_ms: i64,
    pub end_ms: i64,
    pub text: String,
    pub prob: f32,
}

/// One detected speech interval from VAD/ASR.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpeechSegment {
    pub start_ms: i64,
    pub end_ms: i64,
}

/// Full ASR output for a media file's audio track.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AsrOutput {
    pub words: Vec<AsrWord>,
    pub speech: Vec<SpeechSegment>,
}

/// One subtitle cue passed into ASR alignment and placement.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CueInput {
    pub index: usize,
    pub start_ms: i64,
    pub end_ms: i64,
    pub text: String,
}

/// Parameters governing two-pass word alignment and per-line cue placement.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlaceConfig {
    pub min_block: usize,
    pub local_pass: bool,
    pub local_max_gap: usize,
    pub local_max_dt_ms: i64,
    pub min_match_percent: u8,
    pub min_matched_words: usize,
    pub subst_max: usize,
    pub late_max: usize,
    pub word_ms: i64,
    pub pmin: f32,
    pub pmin_novad: f32,
    pub window_ms: i64,
    pub cap_ms: i64,
    pub weak_dev_ms: i64,
    pub win_lo_ms: i64,
    pub win_hi_ms: i64,
    pub win_hi_lowp_ms: i64,
    pub late_win_ms: i64,
    pub vad_bias_ms: i64,
    pub lead_ms: i64,
    pub lead_w_ms: i64,
    pub min_after_prev_ms: i64,
    pub min_before_next_ms: i64,
    pub gap_win_ms: i64,
    pub min_step_ms: i64,
    pub min_dur_ms: i64,
    pub cps: i64,
    pub tail_ms: i64,
    pub chain_gap_ms: i64,
    pub short_ms: i64,
    pub stretch_ms: i64,
    pub ms_per_char: i64,
}

impl Default for PlaceConfig {
    fn default() -> Self {
        Self {
            min_block: 3,
            local_pass: true,
            local_max_gap: 40,
            local_max_dt_ms: 3_000,
            min_match_percent: 80,
            min_matched_words: 20,
            subst_max: 2,
            late_max: 3,
            word_ms: 250,
            pmin: 0.5,
            pmin_novad: 0.2,
            window_ms: 30_000,
            cap_ms: 3_000,
            weak_dev_ms: 700,
            win_lo_ms: 150,
            win_hi_ms: 400,
            win_hi_lowp_ms: 700,
            late_win_ms: 1_200,
            vad_bias_ms: 100,
            lead_ms: 150,
            lead_w_ms: 50,
            min_after_prev_ms: 300,
            min_before_next_ms: 200,
            gap_win_ms: 1_000,
            min_step_ms: 300,
            min_dur_ms: 700,
            cps: 20,
            tail_ms: 300,
            chain_gap_ms: 500,
            short_ms: 500,
            stretch_ms: 600,
            ms_per_char: 90,
        }
    }
}
