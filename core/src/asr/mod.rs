//! ASR-based per-line subtitle retiming: shared data types, configuration, and word alignment.

use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::Thread;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::settings::Settings;

pub mod align;
pub mod ass;
pub mod audio;
pub mod command;
#[cfg(not(target_family = "wasm"))]
pub mod models;
pub mod pair;
pub mod place;
pub mod provider;
pub mod run;
pub mod server;
pub mod whisper;

/// CLI or API toggle controlling whether ASR retiming runs during a scan.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AsrToggle {
    Default,
    On,
    Off,
    Only,
}

/// Resolved ASR execution mode for a scan.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AsrMode {
    Off,
    WithLlm,
    AsrOnly,
}

/// Resolve how ASR runs for a scan from `[asr]` settings and the caller's [`AsrToggle`].
pub fn resolve_mode(settings: &Settings, toggle: AsrToggle) -> Result<AsrMode, String> {
    match (&settings.asr, toggle) {
        (_, AsrToggle::Off) | (None, AsrToggle::Default) => Ok(AsrMode::Off),
        (None, AsrToggle::On | AsrToggle::Only) => Err(format!(
            "{}: ASR requested, but [asr] is not configured",
            settings.path.display()
        )),
        (Some(asr), AsrToggle::Default) => Ok(if asr.enabled {
            AsrMode::WithLlm
        } else {
            AsrMode::Off
        }),
        (Some(_), AsrToggle::On) => Ok(AsrMode::WithLlm),
        (Some(_), AsrToggle::Only) => Ok(AsrMode::AsrOnly),
    }
}

/// How often a running check looks for a cancel.
const CANCEL_POLL: Duration = Duration::from_millis(50);

/// Run `work` while a thread calls `seen`, every [`CANCEL_POLL`], until it returns `true` or the
/// work is over. Work that panics is over too: the thread is joined before the panic goes on, so a
/// thread still waiting for a cancel would hold it up for good.
pub(crate) fn while_polling<T>(seen: impl Fn() -> bool + Sync, work: impl FnOnce() -> T) -> T {
    struct Over<'a> {
        finished: &'a AtomicBool,
        watcher: &'a Thread,
    }

    impl Drop for Over<'_> {
        fn drop(&mut self) {
            self.finished.store(true, Ordering::Release);
            self.watcher.unpark();
        }
    }

    let finished = AtomicBool::new(false);
    std::thread::scope(|threads| {
        let watcher = threads.spawn(|| {
            while !finished.load(Ordering::Acquire) && !seen() {
                std::thread::park_timeout(CANCEL_POLL);
            }
        });
        let _over = Over {
            finished: &finished,
            watcher: watcher.thread(),
        };
        work()
    })
}

/// Version of the ASR placement rules; bumped whenever alignment or placement semantics change.
pub const ASR_RULES_VERSION: u32 = 2;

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

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;
    use crate::settings::Settings;

    #[test]
    fn resolve_mode_handles_absent_enabled_disabled_and_overrides() {
        let absent = Settings::parse(Path::new("/c/config.toml"), "").unwrap();
        assert_eq!(resolve_mode(&absent, AsrToggle::Default), Ok(AsrMode::Off));
        assert_eq!(resolve_mode(&absent, AsrToggle::Off), Ok(AsrMode::Off));
        for toggle in [AsrToggle::On, AsrToggle::Only] {
            let err = resolve_mode(&absent, toggle).unwrap_err();
            assert!(
                err.contains("/c/config.toml") && err.contains("[asr]") && !err.contains('\n'),
                "{err:?}"
            );
        }

        let enabled =
            Settings::parse(Path::new("/c/config.toml"), "[asr]\nmodel = \"/m.bin\"\n").unwrap();
        assert_eq!(
            resolve_mode(&enabled, AsrToggle::Default),
            Ok(AsrMode::WithLlm)
        );
        assert_eq!(resolve_mode(&enabled, AsrToggle::On), Ok(AsrMode::WithLlm));
        assert_eq!(resolve_mode(&enabled, AsrToggle::Off), Ok(AsrMode::Off));
        assert_eq!(
            resolve_mode(&enabled, AsrToggle::Only),
            Ok(AsrMode::AsrOnly)
        );

        let disabled = Settings::parse(
            Path::new("/c/config.toml"),
            "[asr]\nenabled = false\nmodel = \"/m.bin\"\n",
        )
        .unwrap();
        assert_eq!(
            resolve_mode(&disabled, AsrToggle::Default),
            Ok(AsrMode::Off)
        );
        assert_eq!(resolve_mode(&disabled, AsrToggle::On), Ok(AsrMode::WithLlm));
        assert_eq!(resolve_mode(&disabled, AsrToggle::Off), Ok(AsrMode::Off));
        assert_eq!(
            resolve_mode(&disabled, AsrToggle::Only),
            Ok(AsrMode::AsrOnly)
        );
    }
}
