//! ASR provider trait, optional VAD dispatch, and settings-driven backend construction.

use std::path::{Path, PathBuf};

use crate::asr::audio::DecodedAudio;
use crate::asr::command::{CommandProvider, TempWav, run_vad_command_in};
use crate::asr::server::ServerProvider;
#[cfg(feature = "asr")]
use crate::asr::whisper::{WhisperProvider, default_threads, ensure_regular_file, run_silero_vad};
use crate::asr::{AsrOutput, SpeechSegment};
use crate::group;
use crate::settings::{AsrBackend, AsrSettings};

/// Transcription backend producing MKV-aligned word timestamps and optional speech intervals.
pub trait AsrProvider: Send + Sync {
    fn label(&self) -> String;
    fn ready(&self) -> Result<(), String>;
    fn transcribe(&self, audio: &DecodedAudio, language: Option<&str>)
    -> Result<AsrOutput, String>;
    fn transcribe_in(
        &self,
        audio: &DecodedAudio,
        language: Option<&str>,
        scope: Option<&group::CancelScope>,
    ) -> Result<Option<AsrOutput>, String> {
        if scope.is_some_and(group::CancelScope::is_cancelled) {
            return Ok(None);
        }
        self.transcribe(audio, language).map(Some)
    }
}

/// Optional standalone voice-activity detector paired with an ASR backend.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VadBackend {
    None,
    Silero { model: PathBuf, threads: usize },
    Command(String),
}

#[cfg(not(feature = "asr"))]
fn no_asr_feature_error(what: &str) -> String {
    format!(
        "{what} cannot be used because subcheck was built without the `asr` Cargo feature; \
         configure `command` or `url` under [asr], or rebuild with `--features asr`"
    )
}

impl VadBackend {
    pub(crate) fn from_config(
        vad_model: Option<PathBuf>,
        vad_command: Option<String>,
    ) -> Result<Self, String> {
        match (vad_model, vad_command) {
            (Some(_), Some(_)) => Err("vad_model and vad_command cannot both be set".into()),
            (Some(model), None) => {
                #[cfg(feature = "asr")]
                {
                    Ok(Self::Silero {
                        model,
                        threads: default_threads(),
                    })
                }
                #[cfg(not(feature = "asr"))]
                {
                    let _ = model;
                    Err(no_asr_feature_error("Silero `vad_model`"))
                }
            }
            (None, Some(cmd)) => Ok(Self::Command(cmd)),
            (None, None) => Ok(Self::None),
        }
    }

    /// Check that any configured local VAD model file is accessible before scanning.
    pub fn ready(&self) -> Result<(), String> {
        match self {
            Self::None | Self::Command(_) => Ok(()),
            Self::Silero { model, threads } => {
                #[cfg(feature = "asr")]
                {
                    if *threads == 0 {
                        return Err("whisper VAD threads must be at least 1".into());
                    }
                    ensure_regular_file(model, "whisper VAD model")
                }
                #[cfg(not(feature = "asr"))]
                {
                    let _ = (model, threads);
                    Err(no_asr_feature_error("Silero `vad_model`"))
                }
            }
        }
    }

    /// Run speech-interval detection, reusing `wav_path` when an external command already wrote one.
    pub fn detect(
        &self,
        audio: &DecodedAudio,
        wav_path: Option<&Path>,
    ) -> Result<Vec<SpeechSegment>, String> {
        self.detect_in(audio, wav_path, None)
            .map(|opt| opt.expect("uncancelled VAD detection"))
    }

    /// Cancellable variant of [`Self::detect`], returning `Ok(None)` when `scope` cancels.
    pub fn detect_in(
        &self,
        audio: &DecodedAudio,
        wav_path: Option<&Path>,
        scope: Option<&group::CancelScope>,
    ) -> Result<Option<Vec<SpeechSegment>>, String> {
        if scope.is_some_and(group::CancelScope::is_cancelled) {
            return Ok(None);
        }
        match self {
            Self::None => Ok(Some(Vec::new())),
            Self::Silero { model, threads } => {
                #[cfg(feature = "asr")]
                {
                    run_silero_vad(model, &audio.samples, audio.offset_ms, *threads).map(Some)
                }
                #[cfg(not(feature = "asr"))]
                {
                    let _ = (model, threads, audio, wav_path);
                    Err(no_asr_feature_error("Silero `vad_model`"))
                }
            }
            Self::Command(command) => {
                if let Some(path) = wav_path {
                    return run_vad_command_in(command, path, audio.offset_ms, scope);
                }
                let wav = TempWav::create(&audio.samples)?;
                run_vad_command_in(command, wav.path(), audio.offset_ms, scope)
            }
        }
    }
}

#[cfg(feature = "asr")]
impl AsrProvider for WhisperProvider {
    fn label(&self) -> String {
        WhisperProvider::label(self).to_owned()
    }

    fn ready(&self) -> Result<(), String> {
        WhisperProvider::ready(self)
    }

    fn transcribe(
        &self,
        audio: &DecodedAudio,
        language: Option<&str>,
    ) -> Result<AsrOutput, String> {
        WhisperProvider::transcribe(self, audio, language)
    }

    fn transcribe_in(
        &self,
        audio: &DecodedAudio,
        language: Option<&str>,
        scope: Option<&group::CancelScope>,
    ) -> Result<Option<AsrOutput>, String> {
        WhisperProvider::transcribe_in(self, audio, language, scope)
    }
}

/// Construct the configured ASR provider from `[asr]` settings without loading model weights.
pub fn from_settings(settings: &AsrSettings) -> Result<Box<dyn AsrProvider>, String> {
    let label = settings.backend_label();
    match &settings.backend {
        AsrBackend::Whisper(entry) => {
            #[cfg(feature = "asr")]
            {
                Ok(Box::new(WhisperProvider::new(entry.clone(), label)?))
            }
            #[cfg(not(feature = "asr"))]
            {
                let _ = (entry, label);
                Err(no_asr_feature_error("local whisper ASR"))
            }
        }
        AsrBackend::Command(entry) => Ok(Box::new(CommandProvider::new(entry.clone(), label)?)),
        AsrBackend::Server(entry) => Ok(Box::new(ServerProvider::new(entry.clone(), label)?)),
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;
    use crate::asr::audio::DecodedAudio;
    use crate::settings::Settings;

    #[test]
    fn from_settings_builds_command_and_server_regardless_of_asr_feature() {
        let cmd_cfg = Settings::parse(
            Path::new("/c/config.toml"),
            "[asr]\ncommand = \"fake-asr\"\nvad_command = \"fake-vad\"\n",
        )
        .unwrap()
        .asr
        .unwrap();
        let cmd_provider = from_settings(&cmd_cfg).unwrap();
        assert_eq!(cmd_provider.label(), "cmd:fake-asr+vad:fake-vad");
        assert_eq!(cmd_provider.ready(), Ok(()));

        let srv_cfg = Settings::parse(
            Path::new("/c/config.toml"),
            "[asr]\nurl = \"http://127.0.0.1:8000/v1\"\nmodel = \"whisper-1\"\n",
        )
        .unwrap()
        .asr
        .unwrap();
        let srv_provider = from_settings(&srv_cfg).unwrap();
        assert_eq!(
            srv_provider.label(),
            "server:whisper-1@http://127.0.0.1:8000/v1"
        );
        assert_eq!(srv_provider.ready(), Ok(()));

        #[cfg(feature = "asr")]
        {
            let whisper_cfg = Settings::parse(
                Path::new("/c/config.toml"),
                "[asr]\nmodel = \"/nonexistent/ggml-small.en.bin\"\n",
            )
            .unwrap()
            .asr
            .unwrap();
            let whisper = from_settings(&whisper_cfg).unwrap();
            assert_eq!(whisper.label(), "whisper:ggml-small.en");
            let err = whisper.ready().unwrap_err();
            assert!(err.contains("ggml-small.en.bin"), "{err}");
        }
    }

    #[cfg(not(feature = "asr"))]
    #[test]
    fn from_settings_reports_clear_error_without_asr_feature_for_whisper_and_vad_model() {
        use std::path::PathBuf;

        use crate::settings::{
            AsrBackend, AsrSettings, CommandAsrEntry, KeySource, ServerAsrEntry,
        };

        let whisper_cfg = Settings::parse(
            Path::new("/c/config.toml"),
            "[asr]\nmodel = \"/models/ggml-small.en.bin\"\n",
        )
        .unwrap()
        .asr
        .unwrap();
        let err = from_settings(&whisper_cfg)
            .err()
            .expect("whisper should fail");
        assert!(err.contains("without the `asr` Cargo feature"), "{err}");

        let server_vad_cfg = AsrSettings {
            enabled: true,
            backend: AsrBackend::Server(ServerAsrEntry {
                url: "http://127.0.0.1:8000/v1".into(),
                model: "whisper-1".into(),
                key: KeySource::None,
                vad_model: Some(PathBuf::from("/models/silero.bin")),
                vad_command: None,
                timeout: None,
            }),
            lead_ms: None,
            min_match_percent: None,
            ffmpeg: None,
        };
        let err = from_settings(&server_vad_cfg)
            .err()
            .expect("server vad_model should fail");
        assert!(err.contains("without the `asr` Cargo feature"), "{err}");

        let cmd_vad_cfg = AsrSettings {
            enabled: true,
            backend: AsrBackend::Command(CommandAsrEntry {
                command: "fake-asr".into(),
                vad_model: Some(PathBuf::from("/models/silero.bin")),
                vad_command: None,
            }),
            lead_ms: None,
            min_match_percent: None,
            ffmpeg: None,
        };
        let err = from_settings(&cmd_vad_cfg)
            .err()
            .expect("command vad_model should fail");
        assert!(err.contains("without the `asr` Cargo feature"), "{err}");

        let silero = VadBackend::Silero {
            model: PathBuf::from("/models/silero.bin"),
            threads: 1,
        };
        let err = silero.ready().unwrap_err();
        assert!(err.contains("without the `asr` Cargo feature"), "{err}");
    }

    #[test]
    fn vad_backend_ready_checks_silero_path_or_accepts_none_and_command() {
        assert_eq!(VadBackend::None.ready(), Ok(()));
        assert_eq!(VadBackend::Command("my-vad".into()).ready(), Ok(()));
        let empty = DecodedAudio {
            samples: Vec::new(),
            offset_ms: 0,
        };
        assert_eq!(VadBackend::None.detect(&empty, None), Ok(Vec::new()));

        let cancelled = group::CancelScope::new();
        cancelled.cancel();
        assert_eq!(
            VadBackend::Command("false".into()).detect_in(&empty, None, Some(&cancelled)),
            Ok(None)
        );

        #[cfg(feature = "asr")]
        {
            let dir = tempfile::tempdir().unwrap();
            let missing = dir.path().join("missing-vad.bin");
            let err = VadBackend::Silero {
                model: missing,
                threads: 1,
            }
            .ready()
            .unwrap_err();
            assert!(err.contains("missing-vad.bin"), "{err}");

            let err = VadBackend::Silero {
                model: dir.path().to_path_buf(),
                threads: 1,
            }
            .ready()
            .unwrap_err();
            assert!(err.contains("not a file"), "{err}");

            let file = dir.path().join("silero.bin");
            std::fs::write(&file, b"").unwrap();
            assert_eq!(
                VadBackend::Silero {
                    model: file.clone(),
                    threads: 1,
                }
                .ready(),
                Ok(())
            );
            assert!(
                VadBackend::Silero {
                    model: file,
                    threads: 0,
                }
                .ready()
                .is_err()
            );
        }
    }
}
