//! External command ASR and VAD backends communicating over a temporary 16 kHz mono WAV file.

use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::Value;
use tempfile::TempDir;

use crate::asr::audio::{DecodedAudio, write_wav_16k_mono};
use crate::asr::provider::{AsrProvider, VadBackend};
use crate::asr::{AsrOutput, AsrWord, SpeechSegment};
use crate::group;
use crate::settings::CommandAsrEntry;

/// Temporary directory + WAV file registered with [`group`] for cleanup on signals and drop.
pub(crate) struct TempWav {
    dir: Option<TempDir>,
    removing: Option<group::Removing>,
    path: PathBuf,
}

impl TempWav {
    pub(crate) fn create(samples: &[f32]) -> Result<Self, String> {
        let (dir, removing) = group::create_removing_dir(|| {
            tempfile::Builder::new().prefix("subcheck-asr-").tempdir()
        })
        .map_err(|e| format!("creating temporary ASR WAV directory: {e}"))?;
        let path = dir.path().join("audio.wav");
        let guard = Self {
            dir: Some(dir),
            removing: Some(removing),
            path,
        };
        write_wav_16k_mono(&guard.path, samples)
            .map_err(|e| format!("writing temporary ASR WAV {}: {e}", guard.path.display()))?;
        Ok(guard)
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempWav {
    fn drop(&mut self) {
        let dir = self.dir.take();
        if let Some(removing) = self.removing.take() {
            removing.forget_after(|| drop(dir));
        }
    }
}

/// External shell command transcription provider.
#[derive(Debug)]
pub struct CommandProvider {
    entry: CommandAsrEntry,
    label: String,
    vad: VadBackend,
}

impl CommandProvider {
    pub fn new(entry: CommandAsrEntry, label: String) -> Result<Self, String> {
        let vad = VadBackend::from_config(entry.vad_model.clone(), entry.vad_command.clone())?;
        Ok(Self { entry, label, vad })
    }

    fn transcribe_inner(
        &self,
        audio: &DecodedAudio,
        language: Option<&str>,
        scope: Option<&group::CancelScope>,
    ) -> Result<Option<AsrOutput>, String> {
        if scope.is_some_and(group::CancelScope::is_cancelled) {
            return Ok(None);
        }
        let lang = language.map_or("", str::trim);
        if lang.contains('\0') {
            return Err(format!("ASR language contains a NUL byte ({})", self.label));
        }
        let wav = TempWav::create(&audio.samples)?;
        let Some(stdout) = run_shell_in(
            &self.entry.command,
            "subcheck-asr",
            wav.path(),
            Some(lang),
            "ASR command",
            scope,
        )?
        else {
            return Ok(None);
        };
        let (words, speech) = parse_asr_json(&stdout, audio.offset_ms)?;
        let speech = match speech {
            Some(s) => s,
            None => match self.vad.detect_in(audio, Some(wav.path()), scope)? {
                Some(s) => s,
                None => return Ok(None),
            },
        };
        Ok(Some(AsrOutput { words, speech }))
    }
}

impl AsrProvider for CommandProvider {
    fn label(&self) -> String {
        self.label.clone()
    }

    fn ready(&self) -> Result<(), String> {
        self.vad.ready()
    }

    fn transcribe(
        &self,
        audio: &DecodedAudio,
        language: Option<&str>,
    ) -> Result<AsrOutput, String> {
        self.transcribe_inner(audio, language, None)
            .map(|opt| opt.expect("uncancelled command ASR"))
    }

    fn transcribe_in(
        &self,
        audio: &DecodedAudio,
        language: Option<&str>,
        scope: Option<&group::CancelScope>,
    ) -> Result<Option<AsrOutput>, String> {
        self.transcribe_inner(audio, language, scope)
    }
}

fn shell_command(command: &str, argv0: &str, wav_path: &Path, lang: Option<&str>) -> Command {
    let mut cmd = Command::new("sh");
    cmd.args(["-c", command, argv0]).arg(wav_path);
    cmd.env("SUBCHECK_ASR_AUDIO", wav_path);
    match lang {
        Some(lang) => {
            cmd.arg(lang);
            cmd.env("SUBCHECK_ASR_LANG", lang);
        }
        None => {
            cmd.env_remove("SUBCHECK_ASR_LANG");
        }
    }
    cmd
}

fn run_shell_in(
    command: &str,
    argv0: &str,
    wav_path: &Path,
    lang: Option<&str>,
    kind: &str,
    scope: Option<&group::CancelScope>,
) -> Result<Option<String>, String> {
    let mut cmd = shell_command(command, argv0, wav_path, lang);
    let out = match scope {
        Some(scope) => group::output_in(&mut cmd, scope),
        None => group::output(&mut cmd).map(Some),
    }
    .map_err(|e| match e {
        group::Failed::Start(err) => format!("starting {kind}: {err}"),
        group::Failed::Wait(err) => format!("waiting for {kind}: {err}"),
    })?;
    let Some(out) = out else {
        return Ok(None);
    };
    if !out.status.success() {
        let said = String::from_utf8_lossy(&out.stderr);
        let last = said.lines().rev().map(str::trim).find(|l| !l.is_empty());
        return Err(format!(
            "{kind} failed ({}): {}",
            out.status,
            last.unwrap_or("it said nothing")
        ));
    }
    String::from_utf8(out.stdout)
        .map(Some)
        .map_err(|e| format!("{kind} output is not valid UTF-8: {e}"))
}

fn parse_asr_json(
    stdout: &str,
    offset_ms: i64,
) -> Result<(Vec<AsrWord>, Option<Vec<SpeechSegment>>), String> {
    let value: Value = serde_json::from_str(stdout)
        .map_err(|e| format!("parsing ASR command JSON output: {e}"))?;
    let obj = value
        .as_object()
        .ok_or_else(|| "ASR command output must be a JSON object".to_owned())?;
    let words_arr = obj
        .get("words")
        .and_then(Value::as_array)
        .ok_or_else(|| "ASR command JSON is missing a \"words\" array".to_owned())?;

    let mut words = Vec::with_capacity(words_arr.len());
    for (idx, item) in words_arr.iter().enumerate() {
        let arr = item
            .as_array()
            .ok_or_else(|| format!("ASR word[{idx}] must be [start_ms, end_ms, text, prob?]"))?;
        if !(3..=4).contains(&arr.len()) {
            return Err(format!(
                "ASR word[{idx}] has {} elements; expected 3 or 4",
                arr.len()
            ));
        }
        let raw_start = arr[0]
            .as_i64()
            .ok_or_else(|| format!("ASR word[{idx}].start_ms must be an integer"))?;
        let raw_end = arr[1]
            .as_i64()
            .ok_or_else(|| format!("ASR word[{idx}].end_ms must be an integer"))?;
        let raw_text = arr[2]
            .as_str()
            .ok_or_else(|| format!("ASR word[{idx}].text must be a string"))?;
        let prob = match arr.get(3) {
            None | Some(Value::Null) => 1.0,
            Some(v) => {
                let p = v
                    .as_f64()
                    .ok_or_else(|| format!("ASR word[{idx}].prob must be a number"))?;
                // Word confidence probabilities are in [0, 1], well within f32 range.
                #[allow(clippy::cast_possible_truncation)]
                let p = p as f32;
                if !p.is_finite() {
                    return Err(format!("ASR word[{idx}].prob must be finite"));
                }
                p
            }
        };
        let trimmed = raw_text.trim();
        if trimmed.is_empty() {
            continue;
        }
        let start_ms = raw_start.saturating_add(offset_ms);
        let end_ms = raw_end.saturating_add(offset_ms).max(start_ms);
        words.push(AsrWord {
            start_ms,
            end_ms,
            text: trimmed.to_owned(),
            prob,
        });
    }

    let speech = match obj.get("speech") {
        None | Some(Value::Null) => None,
        Some(Value::Array(arr)) => Some(parse_speech_array(arr, offset_ms, "ASR")?),
        Some(_) => return Err("ASR command JSON \"speech\" must be an array".to_owned()),
    };

    Ok((words, speech))
}

fn parse_speech_array(
    arr: &[Value],
    offset_ms: i64,
    kind: &str,
) -> Result<Vec<SpeechSegment>, String> {
    let mut speech = Vec::with_capacity(arr.len());
    for (idx, item) in arr.iter().enumerate() {
        let pair = item
            .as_array()
            .ok_or_else(|| format!("{kind} speech[{idx}] must be [start_ms, end_ms]"))?;
        if pair.len() != 2 {
            return Err(format!(
                "{kind} speech[{idx}] has {} elements; expected 2",
                pair.len()
            ));
        }
        let raw_start = pair[0]
            .as_i64()
            .ok_or_else(|| format!("{kind} speech[{idx}].start_ms must be an integer"))?;
        let raw_end = pair[1]
            .as_i64()
            .ok_or_else(|| format!("{kind} speech[{idx}].end_ms must be an integer"))?;
        let start_ms = raw_start.saturating_add(offset_ms);
        let end_ms = raw_end.saturating_add(offset_ms).max(start_ms);
        speech.push(SpeechSegment { start_ms, end_ms });
    }
    Ok(speech)
}

/// Run an external VAD command on `wav_path` and add `offset_ms` to returned speech intervals.
pub fn run_vad_command(
    command: &str,
    wav_path: &Path,
    offset_ms: i64,
) -> Result<Vec<SpeechSegment>, String> {
    run_vad_command_in(command, wav_path, offset_ms, None)
        .map(|opt| opt.expect("uncancelled VAD command"))
}

/// Cancellable variant of [`run_vad_command`], returning `Ok(None)` when `scope` cancels.
pub fn run_vad_command_in(
    command: &str,
    wav_path: &Path,
    offset_ms: i64,
    scope: Option<&group::CancelScope>,
) -> Result<Option<Vec<SpeechSegment>>, String> {
    let Some(stdout) = run_shell_in(
        command,
        "subcheck-asr-vad",
        wav_path,
        None,
        "VAD command",
        scope,
    )?
    else {
        return Ok(None);
    };
    let value: Value = serde_json::from_str(&stdout)
        .map_err(|e| format!("parsing VAD command JSON output: {e}"))?;
    match &value {
        Value::Array(arr) => parse_speech_array(arr, offset_ms, "VAD").map(Some),
        Value::Object(obj) => match obj.get("speech").and_then(Value::as_array) {
            Some(arr) => parse_speech_array(arr, offset_ms, "VAD").map(Some),
            None => Err("VAD command JSON object is missing a \"speech\" array".to_owned()),
        },
        _ => Err(
            "VAD command output must be [[start_ms, end_ms], ...] or {\"speech\": [...]}"
                .to_owned(),
        ),
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;
    use crate::asr::{AsrWord, SpeechSegment};
    use crate::settings::CommandAsrEntry;
    use crate::test_support::script;

    fn command_provider(command: &str, vad_command: Option<&str>) -> CommandProvider {
        CommandProvider::new(
            CommandAsrEntry {
                command: command.to_owned(),
                vad_model: None,
                vad_command: vad_command.map(str::to_owned),
            },
            "cmd:test".to_owned(),
        )
        .unwrap()
    }

    #[test]
    fn command_provider_passes_wav_and_lang_and_parses_compact_json() {
        let dir = tempfile::tempdir().unwrap();
        let asr_script = script(
            dir.path(),
            "asr.sh",
            r#"
if [ "$SUBCHECK_ASR_AUDIO" != "$1" ]; then
    echo "audio mismatch: env=$SUBCHECK_ASR_AUDIO arg=$1" >&2
    exit 2
fi
if [ "$SUBCHECK_ASR_LANG" != "en" ] || [ "$2" != "en" ]; then
    echo "lang mismatch: env=$SUBCHECK_ASR_LANG arg=$2" >&2
    exit 3
fi
head_bytes=$(dd if="$1" bs=4 count=1 2>/dev/null)
if [ "$head_bytes" != "RIFF" ]; then
    echo "bad wav header: $head_bytes" >&2
    exit 4
fi
printf '{"words": [[100, 350, "Hello", 0.92], [350, 700, "world"]], "speech": [[80, 750]]}\n'
"#,
        );

        let provider = command_provider(&format!("'{}' \"$@\"", asr_script.display()), None);
        assert_eq!(provider.ready(), Ok(()));
        let audio = DecodedAudio {
            samples: vec![0.0, 0.25, -0.25, 0.5],
            offset_ms: 500,
        };
        let out = provider.transcribe(&audio, Some("en")).unwrap();
        assert_eq!(out.words.len(), 2);
        assert_eq!(out.words[0].start_ms, 600);
        assert_eq!(out.words[0].end_ms, 850);
        assert_eq!(out.words[0].text, "Hello");
        assert!((out.words[0].prob - 0.92).abs() < 1e-6);
        assert_eq!(
            out.words[1],
            AsrWord {
                start_ms: 850,
                end_ms: 1200,
                text: "world".into(),
                prob: 1.0,
            }
        );
        assert_eq!(
            out.speech,
            vec![SpeechSegment {
                start_ms: 580,
                end_ms: 1250,
            }]
        );
    }

    #[test]
    fn command_provider_uses_vad_command_when_speech_omitted() {
        let dir = tempfile::tempdir().unwrap();
        let asr_script = script(
            dir.path(),
            "asr.sh",
            r#"printf '{"words": [[100, 300, "Hi"]]}\n'"#,
        );
        let vad_array_script = script(
            dir.path(),
            "vad-array.sh",
            r#"
[ "$SUBCHECK_ASR_AUDIO" = "$1" ] || exit 2
[ "$(dd if="$1" bs=4 count=1 2>/dev/null)" = "RIFF" ] || exit 3
[ -z "${SUBCHECK_ASR_LANG+x}" ] || exit 4
printf '[[90, 320]]\n'
"#,
        );
        let vad_object_script = script(
            dir.path(),
            "vad-object.sh",
            r#"
[ "$SUBCHECK_ASR_AUDIO" = "$1" ] || exit 2
[ -z "${SUBCHECK_ASR_LANG+x}" ] || exit 4
printf '{"speech": [[90, 320]]}\n'
"#,
        );

        let cleared_envs: Vec<_> =
            shell_command("true", "subcheck-asr-vad", Path::new("/tmp/x.wav"), None)
                .get_envs()
                .map(|(k, v)| (k.to_os_string(), v.map(std::ffi::OsStr::to_os_string)))
                .collect();
        assert!(
            cleared_envs
                .iter()
                .any(|(k, v)| k == "SUBCHECK_ASR_LANG" && v.is_none()),
            "expected SUBCHECK_ASR_LANG removal in {cleared_envs:?}"
        );

        let audio = DecodedAudio {
            samples: vec![0.0; 160],
            offset_ms: 50,
        };

        let p1 = command_provider(
            &format!("'{}' \"$@\"", asr_script.display()),
            Some(&format!("'{}' \"$@\"", vad_array_script.display())),
        );
        let out1 = p1.transcribe(&audio, None).unwrap();
        assert_eq!(
            out1.words,
            vec![AsrWord {
                start_ms: 150,
                end_ms: 350,
                text: "Hi".into(),
                prob: 1.0,
            }]
        );
        assert_eq!(
            out1.speech,
            vec![SpeechSegment {
                start_ms: 140,
                end_ms: 370,
            }]
        );

        let p2 = command_provider(
            &format!("'{}' \"$@\"", asr_script.display()),
            Some(&format!("'{}' \"$@\"", vad_object_script.display())),
        );
        let out2 = p2.transcribe(&audio, Some("en")).unwrap();
        assert_eq!(out2.speech, out1.speech);
    }

    #[test]
    fn command_provider_cleans_up_temp_wav_on_failure_and_bad_json() {
        let dir = tempfile::tempdir().unwrap();
        let marker_fail = dir.path().join("fail-wav-path");
        let fail_script = script(
            dir.path(),
            "fail.sh",
            &format!(
                "printf '%s' \"$SUBCHECK_ASR_AUDIO\" > '{}'\necho boom >&2\nexit 1\n",
                marker_fail.display()
            ),
        );
        let marker_bad = dir.path().join("bad-wav-path");
        let bad_json_script = script(
            dir.path(),
            "bad-json.sh",
            &format!(
                "printf '%s' \"$SUBCHECK_ASR_AUDIO\" > '{}'\nprintf 'not-json'\n",
                marker_bad.display()
            ),
        );

        let audio = DecodedAudio {
            samples: vec![0.1, -0.1],
            offset_ms: 0,
        };

        let p_fail = command_provider(&format!("'{}' \"$@\"", fail_script.display()), None);
        let err = p_fail.transcribe(&audio, Some("en")).unwrap_err();
        assert!(err.contains("boom"), "{err}");
        let recorded_fail = std::fs::read_to_string(&marker_fail).unwrap();
        assert_ne!(recorded_fail, "");
        assert!(
            !Path::new(&recorded_fail).exists(),
            "temp WAV left behind after command failure: {recorded_fail}"
        );

        let p_bad = command_provider(&format!("'{}' \"$@\"", bad_json_script.display()), None);
        assert!(p_bad.transcribe(&audio, Some("en")).is_err());
        let recorded_bad = std::fs::read_to_string(&marker_bad).unwrap();
        assert_ne!(recorded_bad, "");
        assert!(
            !Path::new(&recorded_bad).exists(),
            "temp WAV left behind after bad JSON: {recorded_bad}"
        );

        let err_nul = p_bad.transcribe(&audio, Some("en\0bad")).unwrap_err();
        assert!(err_nul.contains("NUL"), "{err_nul}");
        assert!(run_vad_command("echo boom >&2; exit 2", Path::new("/tmp/x.wav"), 0).is_err());
        assert!(run_vad_command("printf '\"bad\"'", Path::new("/tmp/x.wav"), 0).is_err());
        assert!(run_vad_command("printf '{}'", Path::new("/tmp/x.wav"), 0).is_err());
        assert!(parse_asr_json(r#"{"words": [[10, 20]]}"#, 0).is_err());
        assert!(parse_asr_json(r#"{"words": [], "speech": [[10]]}"#, 0).is_err());
    }
}
