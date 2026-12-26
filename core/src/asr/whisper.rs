//! Local whisper.cpp ASR transcription and Silero VAD backend.

use std::path::Path;

use crate::asr::AsrWord;
#[cfg(feature = "asr")]
use crate::asr::audio::DecodedAudio;
#[cfg(feature = "asr")]
use crate::asr::{AsrOutput, SpeechSegment, while_polling};
#[cfg(feature = "asr")]
use crate::group;
use crate::settings::KNOWN_DTW_PRESETS;
#[cfg(feature = "asr")]
use crate::settings::WhisperAsrEntry;

/// Alignment-head preset used by whisper.cpp DTW token timestamps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DtwPreset {
    TinyEn,
    Tiny,
    BaseEn,
    Base,
    SmallEn,
    Small,
    MediumEn,
    Medium,
    LargeV1,
    LargeV2,
    LargeV3,
    LargeV3Turbo,
    TopMost(i32),
}

const DEFAULT_TOP_MOST: i32 = 4;

// Ordered from most specific to least specific so `large-v3-turbo` matches before `large-v3` and
// `.en` variants match before their multilingual counterparts when inferring from a filename.
const PRESET_NAMES: &[(&str, DtwPreset)] = &[
    ("large-v3-turbo", DtwPreset::LargeV3Turbo),
    ("large-v3", DtwPreset::LargeV3),
    ("large-v2", DtwPreset::LargeV2),
    ("large-v1", DtwPreset::LargeV1),
    ("medium.en", DtwPreset::MediumEn),
    ("medium", DtwPreset::Medium),
    ("small.en", DtwPreset::SmallEn),
    ("small", DtwPreset::Small),
    ("base.en", DtwPreset::BaseEn),
    ("base", DtwPreset::Base),
    ("tiny.en", DtwPreset::TinyEn),
    ("tiny", DtwPreset::Tiny),
    ("top-most", DtwPreset::TopMost(DEFAULT_TOP_MOST)),
];

/// Parse a configured `dtw_preset` string (case-insensitively) into [`DtwPreset`].
pub fn parse_dtw_preset(name: &str) -> Result<DtwPreset, String> {
    let lower = name.to_ascii_lowercase();
    PRESET_NAMES
        .iter()
        .find_map(|&(key, preset)| (key == lower).then_some(preset))
        .ok_or_else(|| {
            format!(
                "unknown dtw_preset {name:?}; expected one of: {}",
                KNOWN_DTW_PRESETS.join(", ")
            )
        })
}

/// Infer a [`DtwPreset`] from a GGML model filename, falling back to [`DtwPreset::TopMost(4)`].
pub fn infer_dtw_preset(model_path: &Path) -> DtwPreset {
    let file_name = model_path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    PRESET_NAMES
        .iter()
        .filter(|&&(key, _)| key != "top-most")
        .find_map(|&(key, preset)| file_name.contains(key).then_some(preset))
        .unwrap_or(DtwPreset::TopMost(DEFAULT_TOP_MOST))
}

/// Default CPU thread count for local Whisper and Silero VAD, capped at 8.
pub fn default_threads() -> usize {
    std::thread::available_parallelism()
        .map_or(4, std::num::NonZeroUsize::get)
        .clamp(1, 8)
}

/// Non-special Whisper token with millisecond timestamps ready for word reconstruction.
#[derive(Debug, Clone, PartialEq)]
pub struct DtwToken {
    pub text: String,
    pub t0_ms: i64,
    pub t1_ms: i64,
    pub t_dtw_ms: Option<i64>,
    pub prob: f32,
}

fn flush_word_group(group: &[&DtwToken], prev_dtw_ms: &mut i64, words: &mut Vec<AsrWord>) {
    let Some(last) = group.last() else {
        return;
    };
    let raw_text: String = group.iter().map(|t| t.text.as_str()).collect();
    let trimmed = raw_text.trim();
    // DTW places `t_dtw` at token completion; trailing punctuation absorbs following silence, so
    // the last alphanumeric token's `t_dtw` anchors the spoken word boundary better than punctuation.
    let alnum_dtw = group
        .iter()
        .rev()
        .find(|t| t.text.chars().any(char::is_alphanumeric))
        .and_then(|t| t.t_dtw_ms);
    let end_ms = alnum_dtw.or(last.t_dtw_ms).unwrap_or(last.t1_ms);

    if trimmed.is_empty() {
        *prev_dtw_ms = (*prev_dtw_ms).max(end_ms);
        return;
    }

    let start_ms = (*prev_dtw_ms).min(end_ms);
    *prev_dtw_ms = end_ms;

    // A single word contains far fewer tokens than f32's 24-bit integer precision limit.
    #[allow(clippy::cast_precision_loss)]
    let prob = group.iter().map(|t| t.prob).sum::<f32>() / group.len() as f32;
    words.push(AsrWord {
        start_ms,
        end_ms,
        text: trimmed.to_owned(),
        prob,
    });
}

/// Group Whisper tokens into word-level [`AsrWord`] entries using DTW token end times.
pub fn reconstruct_dtw_words(seg_start_ms: i64, tokens: &[DtwToken]) -> Vec<AsrWord> {
    let mut words = Vec::new();
    let mut prev_dtw_ms = seg_start_ms;
    let mut group: Vec<&DtwToken> = Vec::new();

    for tok in tokens {
        if !group.is_empty()
            && (tok.text.starts_with(char::is_whitespace)
                || group.iter().all(|t| t.text.trim().is_empty()))
        {
            flush_word_group(&group, &mut prev_dtw_ms, &mut words);
            group.clear();
        }
        group.push(tok);
    }
    flush_word_group(&group, &mut prev_dtw_ms, &mut words);
    words
}

/// Whether this binary was compiled with a whisper.cpp GPU backend feature.
pub const fn has_gpu_backend() -> bool {
    cfg!(any(
        feature = "asr-vulkan",
        feature = "asr-metal",
        feature = "asr-cuda"
    ))
}

/// Validated runtime GPU parameters applied when initializing a whisper.cpp context.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GpuConfig {
    pub use_gpu: bool,
    pub gpu_device: i32,
}

/// Resolve `[asr]` GPU settings against whether a GPU backend is compiled in.
pub fn resolve_gpu_config(
    compiled_gpu: bool,
    use_gpu: Option<bool>,
    gpu_device: Option<u32>,
) -> Result<GpuConfig, String> {
    if use_gpu == Some(false) && gpu_device.is_some() {
        return Err("gpu_device cannot be set when use_gpu is false".to_owned());
    }
    let has_device = gpu_device.is_some();
    let device = match gpu_device {
        Some(d) => {
            i32::try_from(d).map_err(|_| "gpu_device exceeds maximum device index".to_owned())?
        }
        None => 0,
    };
    if !compiled_gpu {
        if use_gpu == Some(true) {
            return Err(
                "whisper GPU acceleration is not compiled in (rebuild with --features asr-vulkan, asr-metal, or asr-cuda, or set use_gpu = false)"
                    .to_owned(),
            );
        }
        if has_device {
            return Err(
                "gpu_device requires whisper GPU acceleration, which is not compiled in (rebuild with --features asr-vulkan, asr-metal, or asr-cuda)"
                    .to_owned(),
            );
        }
        return Ok(GpuConfig {
            use_gpu: false,
            gpu_device: 0,
        });
    }
    let use_gpu = use_gpu.unwrap_or(true);
    Ok(GpuConfig {
        use_gpu,
        gpu_device: if use_gpu { device } else { 0 },
    })
}

#[cfg(feature = "asr")]
fn ensure_logging_hooks() {
    static INSTALL: std::sync::Once = std::sync::Once::new();
    // Redirect whisper.cpp/ggml native logs before creating any context so terminal UIs stay clean.
    INSTALL.call_once(whisper_rs::install_logging_hooks);
}

/// Check that the model file `path` is there. One that is not is nearly always one that was never
/// downloaded, so the message says what fetches the models, by the names the command and the apps
/// give it, where the system's own words would be a bare "No such file or directory".
#[cfg(not(target_family = "wasm"))]
pub(crate) fn ensure_regular_file(path: &Path, kind: &str) -> Result<(), String> {
    let meta = std::fs::metadata(path).map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            format!(
                "{kind} {} was not found: `subcheck asr fetch-models` (Tools ▸ Download ASR \
                 Models… in the app) downloads the default models and shows the [asr] settings \
                 that point at them",
                path.display()
            )
        } else {
            format!("{kind} {}: {e}", path.display())
        }
    })?;
    if !meta.is_file() {
        return Err(format!("{kind} {} is not a file", path.display()));
    }
    Ok(())
}

#[cfg(feature = "asr")]
fn dtw_mode(preset: DtwPreset) -> whisper_rs::DtwMode<'static> {
    use whisper_rs::{DtwMode, DtwModelPreset};
    let model_preset = match preset {
        DtwPreset::TinyEn => DtwModelPreset::TinyEn,
        DtwPreset::Tiny => DtwModelPreset::Tiny,
        DtwPreset::BaseEn => DtwModelPreset::BaseEn,
        DtwPreset::Base => DtwModelPreset::Base,
        DtwPreset::SmallEn => DtwModelPreset::SmallEn,
        DtwPreset::Small => DtwModelPreset::Small,
        DtwPreset::MediumEn => DtwModelPreset::MediumEn,
        DtwPreset::Medium => DtwModelPreset::Medium,
        DtwPreset::LargeV1 => DtwModelPreset::LargeV1,
        DtwPreset::LargeV2 => DtwModelPreset::LargeV2,
        DtwPreset::LargeV3 => DtwModelPreset::LargeV3,
        DtwPreset::LargeV3Turbo => DtwModelPreset::LargeV3Turbo,
        DtwPreset::TopMost(n_top) => return DtwMode::TopMost { n_top },
    };
    DtwMode::ModelPreset { model_preset }
}

/// Detect speech intervals in 16 kHz mono samples using a GGML Silero VAD model.
#[cfg(feature = "asr")]
pub fn run_silero_vad(
    vad_model: &Path,
    samples: &[f32],
    offset_ms: i64,
    threads: usize,
) -> Result<Vec<SpeechSegment>, String> {
    ensure_logging_hooks();
    ensure_regular_file(vad_model, "whisper VAD model")?;
    if threads == 0 {
        return Err("whisper VAD threads must be at least 1".to_owned());
    }
    let n_threads = std::ffi::c_int::try_from(threads).unwrap_or(std::ffi::c_int::MAX);
    let path_str = vad_model.to_str().ok_or_else(|| {
        format!(
            "whisper VAD model {} is not valid UTF-8",
            vad_model.display()
        )
    })?;
    if path_str.contains('\0') {
        return Err(format!(
            "whisper VAD model {} contains a NUL byte",
            vad_model.display()
        ));
    }

    let mut cparams = whisper_rs::WhisperVadContextParams::new();
    cparams.set_n_threads(n_threads);
    cparams.set_use_gpu(false);

    let mut vctx = whisper_rs::WhisperVadContext::new(path_str, cparams)
        .map_err(|e| format!("loading whisper VAD model {}: {e}", vad_model.display()))?;
    if samples.is_empty() {
        return Ok(Vec::new());
    }
    if std::ffi::c_int::try_from(samples.len()).is_err() {
        return Err("audio sample buffer exceeds whisper sample limit".to_owned());
    }

    let mut vparams = whisper_rs::WhisperVadParams::new();
    vparams.set_threshold(0.5);
    vparams.set_min_speech_duration(100);
    vparams.set_min_silence_duration(150);
    vparams.set_speech_pad(0);
    vparams.set_samples_overlap(0.0);

    let segments = vctx
        .segments_from_samples(vparams, samples)
        .map_err(|e| format!("running Silero VAD {}: {e}", vad_model.display()))?;

    // Centisecond timestamps from finite audio tracks easily fit in i64 milliseconds.
    #[allow(clippy::cast_possible_truncation)]
    let to_ms = |cs: f32| ((f64::from(cs) * 10.0).round() as i64).saturating_add(offset_ms);

    Ok(segments
        .map(|s| {
            let start_ms = to_ms(s.start);
            let end_ms = to_ms(s.end).max(start_ms);
            SpeechSegment { start_ms, end_ms }
        })
        .collect())
}

/// Local whisper.cpp transcription provider with lazy weight loading and optional Silero VAD.
#[cfg(feature = "asr")]
#[derive(Debug)]
pub struct WhisperProvider {
    entry: WhisperAsrEntry,
    label: String,
    dtw_preset: DtwPreset,
    threads: usize,
    gpu: GpuConfig,
    ctx: std::sync::Mutex<Option<whisper_rs::WhisperContext>>,
}

/// Run `work` with a flag that turns true once `scope` is cancelled, for a callback that must own
/// what it reads: whisper-rs takes only a `'static` closure, and the scope is borrowed. A thread
/// that lives as long as `work` copies the scope's state across.
#[cfg(feature = "asr")]
fn with_abort_flag<T>(
    scope: &group::CancelScope,
    work: impl FnOnce(std::sync::Arc<std::sync::atomic::AtomicBool>) -> T,
) -> T {
    use std::sync::atomic::{AtomicBool, Ordering};

    let abort = std::sync::Arc::new(AtomicBool::new(scope.is_cancelled()));
    let follow = || {
        let cancelled = scope.is_cancelled();
        if cancelled {
            abort.store(true, Ordering::SeqCst);
        }
        cancelled
    };
    while_polling(follow, || work(std::sync::Arc::clone(&abort)))
}

/// Transcribe `audio`, or return `Ok(None)` when `scope` is cancelled before or during the run.
#[cfg(feature = "asr")]
fn transcribe_with_context(
    ctx: &whisper_rs::WhisperContext,
    label: &str,
    threads: usize,
    audio: &DecodedAudio,
    language: Option<&str>,
    scope: Option<&group::CancelScope>,
) -> Result<Option<Vec<AsrWord>>, String> {
    if std::ffi::c_int::try_from(audio.samples.len()).is_err() {
        return Err(format!(
            "audio sample buffer exceeds whisper sample limit ({label})"
        ));
    }

    let mut state = ctx
        .create_state()
        .map_err(|e| format!("creating whisper state ({label}): {e}"))?;

    let mut fparams = whisper_rs::FullParams::new(whisper_rs::SamplingStrategy::BeamSearch {
        beam_size: 5,
        patience: -1.0,
    });
    let n_threads = std::ffi::c_int::try_from(threads).unwrap_or(std::ffi::c_int::MAX);
    fparams.set_n_threads(n_threads);
    fparams.set_language(language);
    // Keep decoder prompt context empty across 30 s windows so hallucinations cannot propagate.
    // Built-in VAD stays disabled here; Silero VAD is run independently for onset alignment.
    fparams.set_no_context(true);
    fparams.set_n_max_text_ctx(0);
    fparams.set_token_timestamps(true);
    fparams.set_print_special(false);
    fparams.set_print_progress(false);
    fparams.set_print_realtime(false);
    fparams.set_print_timestamps(false);

    // One `full` call covers the whole track, so a cancel has to reach inside it: whisper.cpp asks
    // the abort callback between the steps of each encoder and decoder pass on the CPU, and after
    // each pass on a GPU, and fails the call when it says yes.
    let ran = match scope {
        Some(scope) => with_abort_flag(scope, |abort| {
            // whisper-rs 0.16 hands whisper.cpp a pointer to a `Box<dyn FnMut() -> bool>` but
            // calls it as the closure type it was given, so the two must be the same type.
            let asked: Box<dyn FnMut() -> bool> =
                Box::new(move || abort.load(std::sync::atomic::Ordering::SeqCst));
            fparams.set_abort_callback_safe(asked);
            state.full(fparams, &audio.samples)
        }),
        None => state.full(fparams, &audio.samples),
    };
    if scope.is_some_and(group::CancelScope::is_cancelled) {
        return Ok(None);
    }
    ran.map_err(|e| format!("running whisper transcription ({label}): {e}"))?;

    let eot = ctx.token_eot();
    let mut words = Vec::new();
    for seg in state.as_iter() {
        let seg_start_ms = seg
            .start_timestamp()
            .saturating_mul(10)
            .saturating_add(audio.offset_ms);
        let mut tokens = Vec::new();
        for idx in 0..seg.n_tokens() {
            let Some(tok) = seg.get_token(idx) else {
                continue;
            };
            if tok.token_id() >= eot {
                continue;
            }
            let text = tok
                .to_str_lossy()
                .map_err(|e| format!("reading whisper token ({label}): {e}"))?
                .into_owned();
            let td = tok.token_data();
            tokens.push(DtwToken {
                text,
                t0_ms: td.t0.saturating_mul(10).saturating_add(audio.offset_ms),
                t1_ms: td.t1.saturating_mul(10).saturating_add(audio.offset_ms),
                t_dtw_ms: (td.t_dtw >= 0)
                    .then(|| td.t_dtw.saturating_mul(10).saturating_add(audio.offset_ms)),
                prob: td.p,
            });
        }
        words.extend(reconstruct_dtw_words(seg_start_ms, &tokens));
    }
    Ok(Some(words))
}

#[cfg(feature = "asr")]
fn silero_vad_in(
    vad_model: Option<&Path>,
    audio: &DecodedAudio,
    threads: usize,
    scope: Option<&group::CancelScope>,
) -> Result<Option<Vec<SpeechSegment>>, String> {
    if scope.is_some_and(group::CancelScope::is_cancelled) {
        return Ok(None);
    }
    match vad_model {
        Some(path) => run_silero_vad(path, &audio.samples, audio.offset_ms, threads).map(Some),
        None => Ok(Some(Vec::new())),
    }
}

#[cfg(feature = "asr")]
impl WhisperProvider {
    /// Construct a [`WhisperProvider`] without loading GGML weights until [`Self::transcribe`].
    pub fn new(entry: WhisperAsrEntry, label: String) -> Result<Self, String> {
        let dtw_preset = match entry.dtw_preset.as_deref() {
            Some(name) => parse_dtw_preset(name)?,
            None => infer_dtw_preset(&entry.model),
        };
        let threads = entry.threads.unwrap_or_else(default_threads);
        if threads == 0 {
            return Err("whisper threads must be at least 1".to_owned());
        }
        let gpu = resolve_gpu_config(has_gpu_backend(), entry.use_gpu, entry.gpu_device)?;
        Ok(Self {
            entry,
            label,
            dtw_preset,
            threads,
            gpu,
            ctx: std::sync::Mutex::new(None),
        })
    }

    /// Stable label identifying this Whisper provider configuration.
    pub fn label(&self) -> &str {
        &self.label
    }

    /// Verify that the configured Whisper model and optional VAD model exist as regular files.
    pub fn ready(&self) -> Result<(), String> {
        ensure_regular_file(&self.entry.model, "whisper model")?;
        if let Some(vad_model) = &self.entry.vad_model {
            ensure_regular_file(vad_model, "whisper VAD model")?;
        }
        Ok(())
    }

    /// Transcribe `audio` using lazily loaded GGML weights and run Silero VAD if configured.
    pub fn transcribe(
        &self,
        audio: &DecodedAudio,
        language: Option<&str>,
    ) -> Result<AsrOutput, String> {
        self.transcribe_in(audio, language, None)
            .map(|opt| opt.expect("uncancelled whisper ASR"))
    }

    /// Cancellable variant of [`Self::transcribe`], returning `Ok(None)` when `scope` cancels.
    pub fn transcribe_in(
        &self,
        audio: &DecodedAudio,
        language: Option<&str>,
        scope: Option<&group::CancelScope>,
    ) -> Result<Option<AsrOutput>, String> {
        if scope.is_some_and(group::CancelScope::is_cancelled) {
            return Ok(None);
        }
        let lang = language.map(str::trim).filter(|s| !s.is_empty());
        if lang.is_some_and(|l| l.contains('\0')) {
            return Err(format!(
                "whisper language contains a NUL byte ({})",
                self.label
            ));
        }

        ensure_logging_hooks();

        let mut guard = self
            .ctx
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if scope.is_some_and(group::CancelScope::is_cancelled) {
            return Ok(None);
        }
        if guard.is_none() {
            ensure_regular_file(&self.entry.model, "whisper model")?;
            let mut cparams = whisper_rs::WhisperContextParameters::new();
            cparams.use_gpu(self.gpu.use_gpu);
            // whisper.cpp disables DTW token timestamps when flash attention is enabled.
            cparams.flash_attn(false);
            cparams.gpu_device(self.gpu.gpu_device);
            cparams.dtw_parameters(whisper_rs::DtwParameters {
                mode: dtw_mode(self.dtw_preset),
                ..Default::default()
            });
            let loaded = whisper_rs::WhisperContext::new_with_params(&self.entry.model, cparams)
                .map_err(|e| {
                    format!(
                        "loading whisper model {} ({}): {e}",
                        self.entry.model.display(),
                        self.label
                    )
                })?;
            *guard = Some(loaded);
        }

        let words = if audio.samples.is_empty() {
            Vec::new()
        } else {
            let ctx = guard.as_ref().expect("context initialized above");
            let Some(words) =
                transcribe_with_context(ctx, &self.label, self.threads, audio, lang, scope)?
            else {
                return Ok(None);
            };
            words
        };
        drop(guard);

        let Some(speech) =
            silero_vad_in(self.entry.vad_model.as_deref(), audio, self.threads, scope)?
        else {
            return Ok(None);
        };

        Ok(Some(AsrOutput { words, speech }))
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;
    use crate::settings::KNOWN_DTW_PRESETS;

    #[test]
    fn parse_dtw_preset_accepts_every_known_name_and_rejects_unknown() {
        let expected = [
            ("tiny.en", DtwPreset::TinyEn),
            ("tiny", DtwPreset::Tiny),
            ("base.en", DtwPreset::BaseEn),
            ("base", DtwPreset::Base),
            ("small.en", DtwPreset::SmallEn),
            ("small", DtwPreset::Small),
            ("medium.en", DtwPreset::MediumEn),
            ("medium", DtwPreset::Medium),
            ("large-v1", DtwPreset::LargeV1),
            ("large-v2", DtwPreset::LargeV2),
            ("large-v3", DtwPreset::LargeV3),
            ("large-v3-turbo", DtwPreset::LargeV3Turbo),
            ("top-most", DtwPreset::TopMost(4)),
        ];
        assert_eq!(KNOWN_DTW_PRESETS.len(), expected.len());
        for (&known, &(name, preset)) in KNOWN_DTW_PRESETS.iter().zip(&expected) {
            assert_eq!(known, name);
            assert_eq!(parse_dtw_preset(name), Ok(preset));
            assert_eq!(
                parse_dtw_preset(&name.to_ascii_uppercase()),
                Ok(preset),
                "case-insensitive parse failed for {name}"
            );
        }
        assert_eq!(parse_dtw_preset("top-most"), Ok(DtwPreset::TopMost(4)));
        let err = parse_dtw_preset("huge").unwrap_err();
        assert!(err.contains("huge"), "{err}");
    }

    #[test]
    fn infer_dtw_preset_matches_model_filenames_in_specificity_order() {
        let cases = [
            ("ggml-small.en-q5_1.bin", DtwPreset::SmallEn),
            ("ggml-small-q8_0.bin", DtwPreset::Small),
            ("ggml-large-v3-turbo-q5_0.bin", DtwPreset::LargeV3Turbo),
            ("ggml-large-v3.bin", DtwPreset::LargeV3),
            ("ggml-large-v2.bin", DtwPreset::LargeV2),
            ("ggml-large-v1.bin", DtwPreset::LargeV1),
            ("ggml-medium.en.bin", DtwPreset::MediumEn),
            ("ggml-medium.bin", DtwPreset::Medium),
            ("ggml-base.en.bin", DtwPreset::BaseEn),
            ("ggml-base.bin", DtwPreset::Base),
            ("ggml-tiny.en.bin", DtwPreset::TinyEn),
            ("ggml-tiny.bin", DtwPreset::Tiny),
            ("custom-finetune.bin", DtwPreset::TopMost(4)),
            ("/models/tiny/custom-finetune.bin", DtwPreset::TopMost(4)),
            ("/models/GGML-SMALL.EN-Q5_1.BIN", DtwPreset::SmallEn),
        ];
        for (path, expected) in cases {
            assert_eq!(
                infer_dtw_preset(Path::new(path)),
                expected,
                "failed for {path}"
            );
        }
    }

    #[test]
    fn default_threads_is_bounded_between_one_and_eight() {
        let threads = default_threads();
        assert!((1..=8).contains(&threads), "got {threads}");
    }

    #[test]
    fn reconstruct_dtw_words_uses_prev_dtw_and_last_alnum_end() {
        let tok = |text: &str, t0_ms: i64, t1_ms: i64, t_dtw_ms: Option<i64>, prob: f32| DtwToken {
            text: text.to_owned(),
            t0_ms,
            t1_ms,
            t_dtw_ms,
            prob,
        };

        assert_eq!(reconstruct_dtw_words(1000, &[]), Vec::<AsrWord>::new());

        let tokens = [
            tok(" Hel", 1000, 1120, Some(1100), 0.9),
            tok("lo", 1120, 1260, Some(1250), 0.6),
            tok(",", 1260, 1620, Some(1600), 0.3),
            tok(" world", 1300, 1520, Some(1500), 0.8),
            tok(".", 1520, 1820, Some(1800), 0.4),
            tok("   ", 1600, 1700, Some(1650), 1.0),
            tok(" next", 1700, 1850, Some(1900), 0.95),
            tok(" fallback", 1850, 1700, None, 0.5),
            tok(" ...", 2000, 2200, None, 0.25),
        ];
        let words = reconstruct_dtw_words(1000, &tokens);
        assert_eq!(words.len(), 5, "got {words:?}");

        assert_eq!(words[0].text, "Hello,");
        assert_eq!(words[0].start_ms, 1000);
        assert_eq!(words[0].end_ms, 1250);
        assert!((words[0].prob - 0.6).abs() < 1e-6, "prob={}", words[0].prob);

        assert_eq!(words[1].text, "world.");
        assert_eq!(words[1].start_ms, 1250);
        assert_eq!(words[1].end_ms, 1500);
        assert!((words[1].prob - 0.6).abs() < 1e-6, "prob={}", words[1].prob);

        // Whitespace-only token group advances prev_dtw to 1650 without emitting an empty word.
        assert_eq!(words[2].text, "next");
        assert_eq!(words[2].start_ms, 1650);
        assert_eq!(words[2].end_ms, 1900);

        // Missing t_dtw_ms falls back to t1_ms (1700) and start_ms is clamped <= end_ms.
        assert_eq!(words[3].text, "fallback");
        assert_eq!(words[3].start_ms, 1700);
        assert_eq!(words[3].end_ms, 1700);
        assert!(words[3].start_ms <= words[3].end_ms);

        // Non-alphanumeric word with missing t_dtw_ms falls back to t1_ms.
        assert_eq!(words[4].text, "...");
        assert_eq!(words[4].start_ms, 1700);
        assert_eq!(words[4].end_ms, 2200);

        // Leading whitespace-only token before an unspaced word advances prev_dtw cleanly.
        let lead_ws = [
            tok(" ", 1000, 1100, Some(1080), 0.1),
            tok("start", 1100, 1300, Some(1280), 0.9),
        ];
        let lead_words = reconstruct_dtw_words(1000, &lead_ws);
        assert_eq!(lead_words.len(), 1);
        assert_eq!(lead_words[0].text, "start");
        assert_eq!(lead_words[0].start_ms, 1080);
        assert_eq!(lead_words[0].end_ms, 1280);
        assert!((lead_words[0].prob - 0.9).abs() < 1e-6);
    }

    #[cfg(feature = "asr")]
    #[test]
    fn a_missing_model_file_says_what_downloads_the_models() {
        let dir = tempfile::tempdir().unwrap();
        let missing_model = dir.path().join("missing-model.bin");
        let p_missing_model = WhisperProvider::new(
            WhisperAsrEntry {
                model: missing_model.clone(),
                vad_model: None,
                threads: Some(2),
                dtw_preset: None,
                use_gpu: None,
                gpu_device: None,
            },
            "whisper:test".to_owned(),
        )
        .unwrap();
        let err = p_missing_model.ready().unwrap_err();
        assert_eq!(
            err,
            format!(
                "whisper model {} was not found: `subcheck asr fetch-models` (Tools ▸ Download \
                 ASR Models… in the app) downloads the default models and shows the [asr] \
                 settings that point at them",
                missing_model.display()
            )
        );
        // A scan that got past the check says the same when it comes to load the model.
        let silence = DecodedAudio {
            samples: vec![0.0; 1600],
            offset_ms: 0,
        };
        assert_eq!(p_missing_model.transcribe(&silence, Some("en")), Err(err));
        // Anything else that is wrong with the path keeps the system's reason.
        let under_a_file = dir.path().join("a-file").join("model.bin");
        std::fs::write(dir.path().join("a-file"), b"").unwrap();
        let err = ensure_regular_file(&under_a_file, "whisper model").unwrap_err();
        assert!(
            err.starts_with(&format!("whisper model {}: ", under_a_file.display()))
                && !err.contains("fetch-models"),
            "{err}"
        );
    }

    #[cfg(feature = "asr")]
    #[test]
    fn whisper_provider_ready_checks_model_and_vad_paths() {
        let dir = tempfile::tempdir().unwrap();
        let missing_model = dir.path().join("missing-model.bin");
        let missing_vad = dir.path().join("missing-vad.bin");

        let p_missing_model = WhisperProvider::new(
            WhisperAsrEntry {
                model: missing_model.clone(),
                vad_model: None,
                threads: Some(2),
                dtw_preset: None,
                use_gpu: None,
                gpu_device: None,
            },
            "whisper:test".to_owned(),
        )
        .unwrap();
        assert_eq!(p_missing_model.label(), "whisper:test");
        let err = p_missing_model.ready().unwrap_err();
        assert!(err.contains("missing-model.bin"), "{err}");

        let existing_model = dir.path().join("ggml-tiny.en.bin");
        std::fs::write(&existing_model, b"").unwrap();

        let p_missing_vad = WhisperProvider::new(
            WhisperAsrEntry {
                model: existing_model.clone(),
                vad_model: Some(missing_vad.clone()),
                threads: None,
                dtw_preset: Some("tiny.en".to_owned()),
                use_gpu: None,
                gpu_device: None,
            },
            "whisper:test".to_owned(),
        )
        .unwrap();
        let err = p_missing_vad.ready().unwrap_err();
        assert!(
            err.starts_with(&format!(
                "whisper VAD model {} was not found: `subcheck asr fetch-models`",
                missing_vad.display()
            )),
            "{err}"
        );

        let existing_vad = dir.path().join("silero-vad.bin");
        std::fs::write(&existing_vad, b"").unwrap();

        let p_empty_files = WhisperProvider::new(
            WhisperAsrEntry {
                model: existing_model,
                vad_model: Some(existing_vad.clone()),
                threads: Some(1),
                dtw_preset: None,
                use_gpu: None,
                gpu_device: None,
            },
            "whisper:test".to_owned(),
        )
        .unwrap();
        assert_eq!(p_empty_files.ready(), Ok(()));

        let audio = DecodedAudio {
            samples: vec![0.0; 1600],
            offset_ms: 0,
        };
        assert!(p_empty_files.transcribe(&audio, Some("en")).is_err());
        assert!(p_empty_files.transcribe(&audio, Some("en\0bad")).is_err());
        assert!(run_silero_vad(&existing_vad, &audio.samples, 0, 1).is_err());
        assert!(run_silero_vad(&missing_vad, &audio.samples, 0, 1).is_err());
        assert!(
            WhisperProvider::new(
                WhisperAsrEntry {
                    model: dir.path().join("m.bin"),
                    vad_model: None,
                    threads: Some(0),
                    dtw_preset: None,
                    use_gpu: None,
                    gpu_device: None,
                },
                "whisper:zero".to_owned(),
            )
            .is_err()
        );

        for name in KNOWN_DTW_PRESETS {
            let preset = parse_dtw_preset(name).unwrap();
            let mode = dtw_mode(preset);
            match preset {
                DtwPreset::TopMost(expected) => {
                    assert!(
                        matches!(mode, whisper_rs::DtwMode::TopMost { n_top } if n_top == expected)
                    );
                }
                _ => {
                    assert!(matches!(mode, whisper_rs::DtwMode::ModelPreset { .. }));
                }
            }
        }

        check_whisper_provider_gpu_validation(&dir.path().join("m.bin"));
    }

    #[cfg(feature = "asr")]
    fn check_whisper_provider_gpu_validation(model: &Path) {
        let new_provider = |use_gpu, gpu_device| {
            WhisperProvider::new(
                WhisperAsrEntry {
                    model: model.to_path_buf(),
                    vad_model: None,
                    threads: None,
                    dtw_preset: None,
                    use_gpu,
                    gpu_device,
                },
                "whisper:gpu-test".to_owned(),
            )
        };

        let err_false_device = new_provider(Some(false), Some(0)).unwrap_err();
        assert!(
            err_false_device.contains("gpu_device"),
            "{err_false_device}"
        );

        if has_gpu_backend() {
            assert!(new_provider(Some(true), Some(0)).is_ok());
            assert!(new_provider(Some(false), None).is_ok());
        } else {
            let err_use_gpu = new_provider(Some(true), None).unwrap_err();
            assert!(err_use_gpu.contains("asr-vulkan"), "{err_use_gpu}");

            let err_device = new_provider(None, Some(0)).unwrap_err();
            assert!(err_device.contains("asr-vulkan"), "{err_device}");
        }
    }

    #[test]
    fn resolve_gpu_config_handles_cpu_and_gpu_builds_and_errors() {
        assert_eq!(
            has_gpu_backend(),
            cfg!(any(
                feature = "asr-vulkan",
                feature = "asr-metal",
                feature = "asr-cuda"
            ))
        );

        assert_eq!(
            resolve_gpu_config(false, None, None),
            Ok(GpuConfig {
                use_gpu: false,
                gpu_device: 0,
            })
        );
        assert_eq!(
            resolve_gpu_config(false, Some(false), None),
            Ok(GpuConfig {
                use_gpu: false,
                gpu_device: 0,
            })
        );
        let err = resolve_gpu_config(false, Some(true), None).unwrap_err();
        assert!(
            err.contains("--features asr-vulkan, asr-metal, or asr-cuda")
                && err.contains("use_gpu = false"),
            "{err}"
        );
        let err = resolve_gpu_config(false, None, Some(1)).unwrap_err();
        assert!(
            err.contains("--features asr-vulkan, asr-metal, or asr-cuda")
                && err.contains("gpu_device"),
            "{err}"
        );
        let err = resolve_gpu_config(false, Some(false), Some(0)).unwrap_err();
        assert!(
            err.contains("gpu_device") && err.contains("use_gpu"),
            "{err}"
        );

        assert_eq!(
            resolve_gpu_config(true, None, None),
            Ok(GpuConfig {
                use_gpu: true,
                gpu_device: 0,
            })
        );
        assert_eq!(
            resolve_gpu_config(true, Some(true), None),
            Ok(GpuConfig {
                use_gpu: true,
                gpu_device: 0,
            })
        );
        assert_eq!(
            resolve_gpu_config(true, None, Some(2)),
            Ok(GpuConfig {
                use_gpu: true,
                gpu_device: 2,
            })
        );
        assert_eq!(
            resolve_gpu_config(true, Some(true), Some(3)),
            Ok(GpuConfig {
                use_gpu: true,
                gpu_device: 3,
            })
        );
        assert_eq!(
            resolve_gpu_config(true, Some(false), None),
            Ok(GpuConfig {
                use_gpu: false,
                gpu_device: 0,
            })
        );
        let err = resolve_gpu_config(true, Some(false), Some(0)).unwrap_err();
        assert!(err.contains("gpu_device"), "{err}");
        let err = resolve_gpu_config(true, Some(true), Some(u32::MAX)).unwrap_err();
        assert!(err.contains("gpu_device"), "{err}");
    }

    #[cfg(feature = "asr")]
    #[test]
    fn whisper_provider_transcribe_in_skips_vad_when_cancelled() {
        let dir = tempfile::tempdir().unwrap();
        let model = dir.path().join("ggml-tiny.en.bin");
        let missing_vad = dir.path().join("missing-vad.bin");
        std::fs::write(&model, b"").unwrap();

        let provider = WhisperProvider::new(
            WhisperAsrEntry {
                model,
                vad_model: Some(missing_vad.clone()),
                threads: Some(1),
                dtw_preset: None,
                use_gpu: None,
                gpu_device: None,
            },
            "whisper:test".to_owned(),
        )
        .unwrap();
        let audio = DecodedAudio {
            samples: vec![0.0; 1600],
            offset_ms: 0,
        };
        let cancelled = group::CancelScope::new();
        cancelled.cancel();

        assert_eq!(
            provider
                .transcribe_in(&audio, Some("en"), Some(&cancelled))
                .unwrap(),
            None
        );
        assert_eq!(
            crate::asr::provider::AsrProvider::transcribe_in(
                &provider,
                &audio,
                Some("en"),
                Some(&cancelled),
            )
            .unwrap(),
            None
        );
        assert_eq!(
            silero_vad_in(Some(&missing_vad), &audio, 1, Some(&cancelled)).unwrap(),
            None
        );
        assert_eq!(
            silero_vad_in(None, &audio, 1, None).unwrap(),
            Some(Vec::new())
        );
    }
    #[cfg(feature = "asr")]
    #[test]
    fn with_abort_flag_follows_the_scope_while_the_work_runs() {
        use std::sync::atomic::Ordering;
        use std::time::{Duration, Instant};

        let scope = group::CancelScope::new();
        assert_eq!(
            with_abort_flag(&scope, |abort| (abort.load(Ordering::SeqCst), 7)),
            (false, 7)
        );

        // A cancel that arrives while the work runs reaches the flag the work holds.
        let seen = with_abort_flag(&scope, |abort| {
            scope.cancel();
            let deadline = Instant::now() + Duration::from_secs(30);
            while !abort.load(Ordering::SeqCst) && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(1));
            }
            abort.load(Ordering::SeqCst)
        });
        assert!(seen);

        // A scope cancelled beforehand says so from the first look.
        assert!(with_abort_flag(&scope, |abort| abort.load(Ordering::SeqCst)));

        // Work that panics is over too. On a thread of its own, so that a wait without end fails.
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let ended = std::panic::catch_unwind(|| {
                with_abort_flag(&group::CancelScope::new(), |_| panic!("the work's bug"))
            });
            let _ = tx.send(ended.is_err());
        });
        assert_eq!(rx.recv_timeout(Duration::from_secs(20)), Ok(true));
    }
}
