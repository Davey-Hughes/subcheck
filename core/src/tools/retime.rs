//! ASR retime preview report generation and preflight configuration checks shared by CLI and GUI.

use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use crate::asr::place::{PlaceOutcome, PlacePlan, PlaceSummary};
use crate::asr::provider::AsrProvider;
use crate::asr::run::{TrackNote, TrackRetimeReport};
use crate::asr::whisper::ensure_regular_file;
use crate::asr::{self, PlaceConfig};
use crate::settings::{AsrBackend, AsrSettings, Settings};
use crate::subs::Kind;
use crate::{audio, text};

/// Preflight status for `[asr]` configuration before starting an ASR retime preview.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RetimePreflight {
    pub ready: bool,
    pub backend_label: Option<String>,
    pub error: Option<String>,
}

/// Check whether `config.toml` has a valid `[asr]` configuration, with the model files it names
/// in place and an ffmpeg to be found, without spawning subprocesses.
pub fn preflight() -> RetimePreflight {
    preflight_from_result(Settings::load(), std::env::var_os("PATH").as_deref())
}

/// `path` is PATH, where an ffmpeg named without a directory is looked for.
pub(crate) fn preflight_from_result(
    settings: Result<Settings, String>,
    path: Option<&OsStr>,
) -> RetimePreflight {
    let settings = match settings {
        Ok(s) => s,
        Err(err) => {
            return RetimePreflight {
                ready: false,
                backend_label: None,
                error: Some(err),
            };
        }
    };
    let Some(asr) = &settings.asr else {
        return RetimePreflight {
            ready: false,
            backend_label: None,
            error: Some(format!(
                "{}: [asr] is not configured; add an [asr] table to preview ASR retiming",
                settings.path.display()
            )),
        };
    };
    // What a run would stop on before its first file (`prepare`), found here so the tool is not
    // offered as ready: a model file that is not there, or no ffmpeg. Not `provider.ready()`
    // itself, which for a server runs its key command, nor `audio::decode::check`, which runs
    // ffmpeg: this is asked each time the tool's window opens.
    let blocked = asr::provider::from_settings(asr)
        .err()
        .or_else(|| missing_model(asr))
        .or_else(|| {
            let ffmpeg = asr.ffmpeg.as_deref().unwrap_or(Path::new("ffmpeg"));
            (!can_be_found(ffmpeg, path)).then(|| {
                format!(
                    "{} not found: install ffmpeg, or set ffmpeg under [asr] in {} to where it is",
                    ffmpeg.display(),
                    settings.path.display()
                )
            })
        });
    if let Some(err) = blocked {
        return RetimePreflight {
            ready: false,
            backend_label: None,
            error: Some(err),
        };
    }
    RetimePreflight {
        ready: true,
        backend_label: Some(asr.backend_label()),
        error: None,
    }
}

/// The first model file `[asr]` names that is not a file to read, said as `provider.ready()`
/// says it when a run starts. A command or a server has no model of its own on disk, only the
/// VAD model it may be given.
fn missing_model(asr: &AsrSettings) -> Option<String> {
    let (model, vad_model) = match &asr.backend {
        AsrBackend::Whisper(entry) => (Some(&entry.model), &entry.vad_model),
        AsrBackend::Command(entry) => (None, &entry.vad_model),
        AsrBackend::Server(entry) => (None, &entry.vad_model),
    };
    let files = [
        (model, "whisper model"),
        (vad_model.as_ref(), "whisper VAD model"),
    ];
    files
        .into_iter()
        .find_map(|(file, kind)| ensure_regular_file(file?, kind).err())
}

/// Whether starting `program` would find it, asked without starting it: where it says when its
/// name has a slash in it, else in each directory of `path`, as `Command` looks. A file with any
/// execute bit counts, whoever the bit is for: better to offer a run that then says why it
/// cannot start than to refuse one that would have.
fn can_be_found(program: &Path, path: Option<&OsStr>) -> bool {
    let runs = |file: &Path| {
        std::fs::metadata(file)
            .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
    };
    if program.as_os_str().as_bytes().contains(&b'/') {
        return runs(program);
    }
    // With PATH unset, the C library searches these.
    let path = path.unwrap_or(OsStr::new("/usr/bin:/bin"));
    std::env::split_paths(path).any(|dir| runs(&dir.join(program)))
}

/// Prepared runner parameters loaded from `[asr]` settings and validated on disk.
pub struct PreparedRetime {
    pub ffmpeg: PathBuf,
    pub provider: Box<dyn AsrProvider>,
    pub cfg: PlaceConfig,
}

/// Load settings, verify `ffmpeg`, construct the ASR provider, and verify `provider.ready()`.
pub fn prepare(
    ffmpeg_override: Option<PathBuf>,
    missing_hint: &str,
) -> Result<PreparedRetime, String> {
    prepare_from_settings(Settings::load(), ffmpeg_override, missing_hint)
}

pub(crate) fn prepare_from_settings(
    settings: Result<Settings, String>,
    ffmpeg_override: Option<PathBuf>,
    missing_hint: &str,
) -> Result<PreparedRetime, String> {
    let settings = settings?;
    let Some(asr) = &settings.asr else {
        return Err(format!(
            "{}: [asr] is not configured; add an [asr] table to {missing_hint}",
            settings.path.display()
        ));
    };
    let ffmpeg = ffmpeg_override
        .or_else(|| asr.ffmpeg.clone())
        .unwrap_or_else(|| PathBuf::from("ffmpeg"));
    // Check ffmpeg before provider.ready() so missing ffmpeg does not invoke api_key_cmd.
    audio::decode::check(ffmpeg.as_os_str())?;
    let provider = asr::provider::from_settings(asr)?;
    provider.ready()?;
    Ok(PreparedRetime {
        ffmpeg,
        provider,
        cfg: asr.place_config(),
    })
}

/// Analyze one MKV file for ASR retime preview (uncancellable CLI convenience wrapper).
pub fn analyze_file(
    path: &Path,
    langs: &[String],
    ffmpeg: &OsStr,
    provider: &dyn AsrProvider,
    cfg: &PlaceConfig,
) -> Result<asr::run::FileRetimeReport, String> {
    asr::run::analyze_file(path, langs, ffmpeg, provider, cfg)
}

/// Effective ASR retime verdict category for UI badges, filtering, and summary counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RetimeVerdictKind {
    Retimed,
    AlreadyAligned,
    Skipped,
    UnsupportedFormat,
    NoDialogue,
    NoMatchingAudio,
    ReadError,
}

/// A subset subtitle track paired to a primary track during ASR retiming.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RetimePairedTrack {
    pub track_id: usize,
    pub track_name: String,
}

/// One flagged cue entry for inspector display.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RetimeCueItem {
    pub cue_number: usize,
    pub old_range: String,
    pub new_range: String,
    pub old_start_ms: i64,
    pub new_start_ms: i64,
    pub move_ms: i64,
    pub reason: String,
    pub text_preview: String,
}

/// Structured ASR retime preview report for one subtitle track.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrackRetimeItem {
    pub track_id: usize,
    pub track_name: String,
    pub sid: Option<usize>,
    pub verdict_kind: RetimeVerdictKind,
    pub verdict_label: String,
    pub is_issue: bool,
    pub detail: Option<String>,
    pub paired_tracks: Vec<RetimePairedTrack>,
    pub audio_track_id: Option<usize>,
    pub audio_aid: Option<usize>,
    pub audio_name: Option<String>,
    pub word_match_pct: Option<u8>,
    pub matched_words: Option<usize>,
    pub total_words: Option<usize>,
    pub has_vad: Option<bool>,
    pub total_cues: Option<usize>,
    pub untouched_blocks: usize,
    pub median_move_ms: Option<i64>,
    pub p90_move_ms: Option<i64>,
    pub max_move_ms: Option<i64>,
    pub vad_confirmed: Option<usize>,
    pub word_only: Option<usize>,
    pub gap_filled: Option<usize>,
    pub shifted: Option<usize>,
    pub sound: Option<usize>,
    pub flagged_count: usize,
    pub sample_ms: Option<i64>,
    pub skip_reason: Option<String>,
    pub flagged_cues: Vec<RetimeCueItem>,
}

/// Structured ASR retime preview report for one MKV file, including CLI-equivalent renderings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileRetimeReport {
    pub path: String,
    pub label: String,
    pub truncated_warning: Option<String>,
    pub error: Option<String>,
    pub tracks: Vec<TrackRetimeItem>,
    pub rendered_text: String,
    pub rendered_verbose_text: String,
}

/// Convert a core [`asr::run::FileRetimeReport`] into a structured [`FileRetimeReport`].
pub fn report_from_analyzed(
    path: &Path,
    label: &str,
    analyzed: &asr::run::FileRetimeReport,
) -> FileRetimeReport {
    let mut tracks: Vec<TrackRetimeItem> = analyzed
        .tracks
        .iter()
        .map(track_item_from_report)
        .chain(analyzed.notes.iter().map(track_item_from_note))
        .collect();
    tracks.sort_by_key(|t| t.track_id);
    FileRetimeReport {
        path: path.to_string_lossy().into_owned(),
        label: label.to_string(),
        truncated_warning: analyzed.truncated.map(|t| t.warning(path)),
        error: None,
        tracks,
        rendered_text: asr::run::render(label, analyzed, false),
        rendered_verbose_text: asr::run::render(label, analyzed, true),
    }
}

/// Build a [`FileRetimeReport`] representing a file-level read/open error.
pub fn report_from_error(path: &Path, label: &str, error: String) -> FileRetimeReport {
    let rendered = format!("{label}\n  error: {error}\n");
    FileRetimeReport {
        path: path.to_string_lossy().into_owned(),
        label: label.to_string(),
        truncated_warning: None,
        error: Some(error),
        tracks: Vec::new(),
        rendered_text: rendered.clone(),
        rendered_verbose_text: rendered,
    }
}

fn map_paired_tracks(paired: &[(usize, String)]) -> Vec<RetimePairedTrack> {
    paired
        .iter()
        .map(|(track_id, track_name)| RetimePairedTrack {
            track_id: *track_id,
            track_name: track_name.clone(),
        })
        .collect()
}

fn flagged_cues_from_plan(kind: Kind, plan: &PlacePlan) -> Vec<RetimeCueItem> {
    let fmt_ts = match kind {
        Kind::Srt => text::timestamp_ms,
        Kind::Ass | Kind::Ssa => text::timestamp,
    };
    plan.flagged_order
        .iter()
        .filter_map(|&ci| {
            let cue = plan.cues.get(ci)?;
            let duration_ms = (cue.new_end_ms - cue.new_start_ms).max(0);
            let reason = if cue.flags.is_empty() {
                asr::run::placement_class_label(cue.class).to_owned()
            } else {
                asr::run::format_cue_flags(&cue.flags, duration_ms)
            };
            Some(RetimeCueItem {
                cue_number: cue.index + 1,
                old_range: format!("{}–{}", fmt_ts(cue.old_start_ms), fmt_ts(cue.old_end_ms)),
                new_range: format!("{}–{}", fmt_ts(cue.new_start_ms), fmt_ts(cue.new_end_ms)),
                old_start_ms: cue.old_start_ms,
                new_start_ms: cue.new_start_ms,
                move_ms: cue.move_ms,
                reason,
                text_preview: cue.text_preview.clone(),
            })
        })
        .collect()
}

fn summary_track_item(
    t: &TrackRetimeReport,
    verdict_kind: RetimeVerdictKind,
    verdict_label: &str,
    is_issue: bool,
    detail: String,
    s: &PlaceSummary,
    flagged_cues: Vec<RetimeCueItem>,
) -> TrackRetimeItem {
    let sample_ms = flagged_cues
        .first()
        .map(|c| c.new_start_ms)
        .or(t.first_cue_ms);
    TrackRetimeItem {
        track_id: t.track_id,
        track_name: t.track_name.clone(),
        sid: t.sid,
        verdict_kind,
        verdict_label: verdict_label.to_string(),
        is_issue,
        detail: Some(detail),
        paired_tracks: map_paired_tracks(&t.paired_tracks),
        audio_track_id: Some(t.audio_track_id),
        audio_aid: t.audio_aid,
        audio_name: Some(t.audio_name.clone()),
        word_match_pct: Some(s.word_match_pct),
        matched_words: Some(s.matched_words),
        total_words: Some(s.total_words),
        has_vad: Some(s.has_vad),
        total_cues: Some(s.total_cues),
        untouched_blocks: t.untouched_blocks,
        median_move_ms: Some(s.median_move_ms),
        p90_move_ms: Some(s.p90_move_ms),
        max_move_ms: Some(s.max_move_ms),
        vad_confirmed: Some(s.vad_confirmed),
        word_only: Some(s.word_only),
        gap_filled: Some(s.gap_filled),
        shifted: Some(s.shifted),
        sound: Some(s.sound),
        flagged_count: s.flagged,
        sample_ms,
        skip_reason: None,
        flagged_cues,
    }
}

fn track_item_from_report(t: &TrackRetimeReport) -> TrackRetimeItem {
    match &t.outcome {
        PlaceOutcome::Retimed(plan) => {
            let s = &plan.summary;
            let vad = asr::run::vad_label(s.has_vad);
            summary_track_item(
                t,
                RetimeVerdictKind::Retimed,
                "retimed",
                true,
                format!(
                    "{}% word match, {vad} · median {} ms · {} flagged",
                    s.word_match_pct, s.median_move_ms, s.flagged
                ),
                s,
                flagged_cues_from_plan(t.kind, plan),
            )
        }
        PlaceOutcome::AlreadyAligned(s) => {
            let vad = asr::run::vad_label(s.has_vad);
            summary_track_item(
                t,
                RetimeVerdictKind::AlreadyAligned,
                "already aligned",
                false,
                format!(
                    "{}% word match, {vad} · median {} ms",
                    s.word_match_pct, s.median_move_ms
                ),
                s,
                Vec::new(),
            )
        }
        PlaceOutcome::Skipped {
            word_match_pct,
            matched_words,
            reason,
        } => TrackRetimeItem {
            track_id: t.track_id,
            track_name: t.track_name.clone(),
            sid: t.sid,
            verdict_kind: RetimeVerdictKind::Skipped,
            verdict_label: "skipped".to_string(),
            is_issue: true,
            detail: Some(format!(
                "{word_match_pct}% word match · {matched_words} matched"
            )),
            paired_tracks: map_paired_tracks(&t.paired_tracks),
            audio_track_id: Some(t.audio_track_id),
            audio_aid: t.audio_aid,
            audio_name: Some(t.audio_name.clone()),
            word_match_pct: Some(*word_match_pct),
            matched_words: Some(*matched_words),
            total_words: None,
            has_vad: None,
            total_cues: None,
            untouched_blocks: t.untouched_blocks,
            median_move_ms: None,
            p90_move_ms: None,
            max_move_ms: None,
            vad_confirmed: None,
            word_only: None,
            gap_filled: None,
            shifted: None,
            sound: None,
            flagged_count: 0,
            sample_ms: t.first_cue_ms,
            skip_reason: Some(reason.clone()),
            flagged_cues: Vec::new(),
        },
    }
}

fn track_item_from_note(note: &TrackNote) -> TrackRetimeItem {
    let (track_id, track_name, verdict_kind, verdict_label, is_issue, reason) = match note {
        TrackNote::UnsupportedFormat {
            track_id,
            track_name,
        } => (
            *track_id,
            track_name.clone(),
            RetimeVerdictKind::UnsupportedFormat,
            "unsupported format".to_string(),
            false,
            "unsupported subtitle format".to_string(),
        ),
        TrackNote::NoDialogue {
            track_id,
            track_name,
        } => (
            *track_id,
            track_name.clone(),
            RetimeVerdictKind::NoDialogue,
            "no dialogue".to_string(),
            false,
            "no retimable dialogue; signs/songs only".to_string(),
        ),
        TrackNote::NoMatchingAudio {
            track_id,
            track_name,
            language,
        } => (
            *track_id,
            track_name.clone(),
            RetimeVerdictKind::NoMatchingAudio,
            "no matching audio".to_string(),
            false,
            format!("no matching audio track for {language}"),
        ),
        TrackNote::ReadFailed {
            track_id,
            track_name,
            error,
        } => (
            *track_id,
            track_name.clone(),
            RetimeVerdictKind::ReadError,
            "read error".to_string(),
            true,
            format!("cannot read: {error}"),
        ),
    };
    TrackRetimeItem {
        track_id,
        track_name,
        sid: None,
        verdict_kind,
        verdict_label,
        is_issue,
        detail: Some(reason.clone()),
        paired_tracks: Vec::new(),
        audio_track_id: None,
        audio_aid: None,
        audio_name: None,
        word_match_pct: None,
        matched_words: None,
        total_words: None,
        has_vad: None,
        total_cues: None,
        untouched_blocks: 0,
        median_move_ms: None,
        p90_move_ms: None,
        max_move_ms: None,
        vad_confirmed: None,
        word_only: None,
        gap_filled: None,
        shifted: None,
        sound: None,
        flagged_count: 0,
        sample_ms: None,
        skip_reason: Some(reason),
        flagged_cues: Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::time::{Duration, Instant};

    use super::*;
    use crate::asr::PlaceConfig;
    use crate::asr::command::CommandProvider;
    use crate::asr::place::{
        CueFlag, PlaceOutcome, PlacePlan, PlaceSummary, PlacedCue, PlacementClass,
    };
    use crate::asr::run::{
        self, FileRetimeReport as RawFileRetimeReport, TrackNote, TrackRetimeReport,
    };
    use crate::group;
    use crate::settings::{CommandAsrEntry, Settings};
    use crate::subs::Kind;
    use crate::test_support::script;
    use crate::tools::{ToolEvent, ToolRun};

    #[test]
    fn preflight_reports_unconfigured_invalid_and_configured() {
        let missing = Settings::parse(
            Path::new("/c/config.toml"),
            "[llm.local]\ncommand = \"true\"\n",
        );
        let unconfigured = preflight_from_result(missing, None);
        assert!(!unconfigured.ready);
        assert_eq!(unconfigured.backend_label, None);
        let err = unconfigured.error.unwrap();
        assert!(
            err.contains("config.toml") && err.contains("[asr]"),
            "{err}"
        );

        let invalid = preflight_from_result(Err("/c/config.toml: line 1: bad toml".into()), None);
        assert!(!invalid.ready);
        assert_eq!(invalid.backend_label, None);
        assert_eq!(
            invalid.error.as_deref(),
            Some("/c/config.toml: line 1: bad toml")
        );

        // An ffmpeg to find, in a directory of the test's own standing in for PATH.
        let dir = tempfile::tempdir().unwrap();
        script(dir.path(), "ffmpeg", "exit 0\n");
        let configured_settings = Settings::parse(
            Path::new("/c/config.toml"),
            "[asr]\ncommand = \"fake-asr\"\n",
        );
        let configured = preflight_from_result(configured_settings, Some(dir.path().as_os_str()));
        assert!(configured.ready);
        assert_eq!(configured.backend_label.as_deref(), Some("cmd:fake-asr"));
        assert_eq!(configured.error, None);
    }

    /// Preflight's answer for an `[asr]` table, with `path` as PATH.
    fn preflight_of(asr: &str, path: &Path) -> RetimePreflight {
        let settings = Settings::parse(Path::new("/c/config.toml"), asr);
        preflight_from_result(settings, Some(path.as_os_str()))
    }

    #[test]
    fn preflight_is_not_ready_without_an_ffmpeg_to_find() {
        let dir = tempfile::tempdir().unwrap();
        let (bin, empty) = (dir.path().join("bin"), dir.path().join("empty"));
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::create_dir_all(&empty).unwrap();
        let ffmpeg = script(&bin, "ffmpeg", "exit 0\n");
        // A file of that name that cannot be run, and a directory of that name, are not ffmpeg.
        let (unrunnable, folder) = (dir.path().join("unrunnable"), dir.path().join("folder"));
        std::fs::create_dir_all(&unrunnable).unwrap();
        std::fs::write(unrunnable.join("ffmpeg"), "").unwrap();
        std::fs::create_dir_all(folder.join("ffmpeg")).unwrap();
        let command = "[asr]\ncommand = \"fake-asr\"\n";

        // Found in any directory of PATH, after ones that do not hold it.
        let several = std::env::join_paths([&empty, &unrunnable, &folder, &bin]).unwrap();
        assert!(preflight_of(command, Path::new(&several)).ready);

        for path in [&empty, &unrunnable, &folder] {
            let blocked = preflight_of(command, path);
            assert!(!blocked.ready, "{}", path.display());
            assert_eq!(blocked.backend_label, None);
            assert_eq!(
                blocked.error.as_deref(),
                Some(
                    "ffmpeg not found: install ffmpeg, or set ffmpeg under [asr] in \
                     /c/config.toml to where it is"
                )
            );
        }

        // One the settings name is looked for where they say, not on PATH.
        let named = |ffmpeg: &Path, path: &Path| {
            preflight_of(
                &format!("{command}ffmpeg = \"{}\"\n", ffmpeg.display()),
                path,
            )
        };
        assert!(named(&ffmpeg, &empty).ready);
        let gone = dir.path().join("gone").join("ffmpeg");
        let blocked = named(&gone, &bin);
        assert!(!blocked.ready);
        let err = blocked.error.unwrap();
        assert!(
            err.starts_with(&format!("{} not found: ", gone.display())),
            "{err}"
        );

        // With no PATH at all the system's own directories are searched: no panic, and no claim
        // either way about what this machine holds.
        let unset =
            preflight_from_result(Settings::parse(Path::new("/c/config.toml"), command), None);
        assert_eq!(unset.ready, unset.error.is_none());
    }

    #[test]
    fn preflight_is_not_ready_when_a_model_file_is_missing() {
        let dir = tempfile::tempdir().unwrap();
        script(dir.path(), "ffmpeg", "exit 0\n");
        let model = dir.path().join("ggml-small.en.bin");
        let vad = dir.path().join("silero.bin");
        let whisper = format!("[asr]\nmodel = \"{}\"\n", model.display());
        let with_vad = format!(
            "[asr]\ncommand = \"fake-asr\"\nvad_model = \"{}\"\n",
            vad.display()
        );

        // Neither file is there yet. Without the `asr` feature the table itself is refused.
        for (asr, name) in [(&whisper, "ggml-small.en.bin"), (&with_vad, "silero.bin")] {
            let blocked = preflight_of(asr, dir.path());
            assert!(!blocked.ready, "{asr}");
            assert_eq!(blocked.backend_label, None);
            let err = blocked.error.unwrap();
            #[cfg(feature = "asr")]
            assert!(
                err.contains(name) && err.contains("subcheck asr fetch-models"),
                "{err}"
            );
            #[cfg(not(feature = "asr"))]
            assert!(err.contains("`asr` Cargo feature"), "{name}: {err}");
        }

        // A directory of the model's name is not the model.
        std::fs::create_dir_all(&vad).unwrap();
        let blocked = preflight_of(&with_vad, dir.path());
        assert!(!blocked.ready);
        #[cfg(feature = "asr")]
        assert_eq!(
            blocked.error,
            Some(format!("whisper VAD model {} is not a file", vad.display()))
        );

        // In place, both are ready: the weights are not loaded to say so.
        #[cfg(feature = "asr")]
        {
            std::fs::remove_dir(&vad).unwrap();
            std::fs::write(&vad, "").unwrap();
            std::fs::write(&model, "").unwrap();
            assert!(preflight_of(&whisper, dir.path()).ready);
            assert!(preflight_of(&with_vad, dir.path()).ready);
        }
    }

    #[test]
    fn preflight_asks_a_server_for_no_model_file_and_runs_no_key_command() {
        let dir = tempfile::tempdir().unwrap();
        script(dir.path(), "ffmpeg", "exit 0\n");
        let ran = dir.path().join("ran");
        let server = format!(
            "[asr]\nurl = \"http://127.0.0.1:9/v1\"\nmodel = \"whisper-1\"\n\
             api_key_cmd = \"touch '{}'\"\n",
            ran.display()
        );
        let pre = preflight_of(&server, dir.path());
        assert_eq!(pre.error, None);
        assert!(pre.ready);
        assert!(!ran.exists(), "preflight ran the key command");
    }

    fn sample_ass_plan() -> PlacePlan {
        PlacePlan {
            summary: PlaceSummary {
                total_cues: 10,
                total_words: 50,
                matched_words: 48,
                word_match_pct: 96,
                has_vad: true,
                median_move_ms: 400,
                p90_move_ms: 420,
                max_move_ms: 450,
                vad_confirmed: 7,
                word_only: 1,
                gap_filled: 1,
                shifted: 1,
                sound: 0,
                flagged: 2,
            },
            cues: vec![
                PlacedCue {
                    index: 5,
                    old_start_ms: 12_000,
                    old_end_ms: 13_500,
                    new_start_ms: 12_400,
                    new_end_ms: 12_800,
                    class: PlacementClass::Shifted,
                    flags: vec![CueFlag::UnanchoredDialogue, CueFlag::ShortDuration],
                    move_ms: 400,
                    text_preview: "Wait for me!".into(),
                },
                PlacedCue {
                    index: 6,
                    old_start_ms: 15_000,
                    old_end_ms: 16_000,
                    new_start_ms: 15_200,
                    new_end_ms: 16_200,
                    class: PlacementClass::VadConfirmed,
                    flags: Vec::new(),
                    move_ms: 200,
                    text_preview: "Fallback class".into(),
                },
            ],
            flagged_order: vec![0, 1],
        }
    }

    fn sample_srt_plan() -> PlacePlan {
        PlacePlan {
            summary: PlaceSummary {
                total_cues: 5,
                total_words: 25,
                matched_words: 25,
                word_match_pct: 100,
                has_vad: false,
                median_move_ms: 300,
                p90_move_ms: 300,
                max_move_ms: 300,
                vad_confirmed: 0,
                word_only: 5,
                gap_filled: 0,
                shifted: 0,
                sound: 0,
                flagged: 1,
            },
            cues: vec![PlacedCue {
                index: 0,
                old_start_ms: 1_234,
                old_end_ms: 2_345,
                new_start_ms: 1_534,
                new_end_ms: 2_645,
                class: PlacementClass::WordOnly,
                flags: vec![CueFlag::LargeMove],
                move_ms: 300,
                text_preview: "Hello!".into(),
            }],
            flagged_order: vec![0],
        }
    }

    fn sample_raw_retime_report() -> RawFileRetimeReport {
        let aligned_summary = PlaceSummary {
            total_cues: 12,
            total_words: 60,
            matched_words: 58,
            word_match_pct: 97,
            has_vad: false,
            median_move_ms: 12,
            p90_move_ms: 35,
            max_move_ms: 60,
            vad_confirmed: 0,
            word_only: 12,
            gap_filled: 0,
            shifted: 0,
            sound: 0,
            flagged: 0,
        };

        RawFileRetimeReport {
            truncated: None,
            tracks: vec![
                TrackRetimeReport {
                    track_id: 3,
                    track_name: "Synced".into(),
                    sid: None,
                    audio_aid: None,
                    first_cue_ms: None,
                    kind: Kind::Srt,
                    untouched_blocks: 0,
                    paired_tracks: Vec::new(),
                    audio_track_id: 0,
                    audio_name: "English".into(),
                    outcome: PlaceOutcome::AlreadyAligned(aligned_summary),
                },
                TrackRetimeReport {
                    track_id: 2,
                    track_name: "English ASS".into(),
                    sid: None,
                    audio_aid: None,
                    first_cue_ms: None,
                    kind: Kind::Ass,
                    untouched_blocks: 4,
                    paired_tracks: vec![(1, "English Signs".into())],
                    audio_track_id: 0,
                    audio_name: "English".into(),
                    outcome: PlaceOutcome::Retimed(sample_ass_plan()),
                },
                TrackRetimeReport {
                    track_id: 1,
                    track_name: "English SRT".into(),
                    sid: None,
                    audio_aid: None,
                    first_cue_ms: None,
                    kind: Kind::Srt,
                    untouched_blocks: 0,
                    paired_tracks: Vec::new(),
                    audio_track_id: 0,
                    audio_name: "English".into(),
                    outcome: PlaceOutcome::Retimed(sample_srt_plan()),
                },
                TrackRetimeReport {
                    track_id: 4,
                    track_name: "Dub mismatch".into(),
                    sid: None,
                    audio_aid: None,
                    first_cue_ms: None,
                    kind: Kind::Srt,
                    untouched_blocks: 0,
                    paired_tracks: Vec::new(),
                    audio_track_id: 0,
                    audio_name: "English".into(),
                    outcome: PlaceOutcome::Skipped {
                        word_match_pct: 48,
                        matched_words: 12,
                        reason: "48% word match (below 80%; likely wrong audio or translation)"
                            .into(),
                    },
                },
            ],
            notes: vec![
                TrackNote::NoDialogue {
                    track_id: 9,
                    track_name: "Signs ASS".into(),
                },
                TrackNote::UnsupportedFormat {
                    track_id: 5,
                    track_name: "PGS".into(),
                },
                TrackNote::ReadFailed {
                    track_id: 8,
                    track_name: "Broken".into(),
                    error: "laced block".into(),
                },
                TrackNote::NoMatchingAudio {
                    track_id: 6,
                    track_name: "French".into(),
                    language: "fre".into(),
                },
            ],
        }
    }

    #[test]
    fn report_from_analyzed_maps_all_outcomes_and_notes() {
        let raw = sample_raw_retime_report();
        let report = report_from_analyzed(Path::new("/m/episode.mkv"), "episode.mkv", &raw);
        let ids: Vec<usize> = report.tracks.iter().map(|t| t.track_id).collect();
        assert_eq!(ids, vec![1, 2, 3, 4, 5, 6, 8, 9]);

        // Track 1: SRT timestamps (millisecond precision)
        let t1 = &report.tracks[0];
        assert_eq!(t1.verdict_kind, RetimeVerdictKind::Retimed);
        assert!(t1.is_issue);
        assert_eq!(t1.flagged_cues.len(), 1);
        assert_eq!(t1.flagged_cues[0].cue_number, 1);
        assert_eq!(t1.flagged_cues[0].old_range, "0:00:01.234–0:00:02.345");
        assert_eq!(t1.flagged_cues[0].new_range, "0:00:01.534–0:00:02.645");
        assert_eq!(t1.flagged_cues[0].reason, "large move");

        // Track 2: ASS timestamps (centisecond precision), paired track, untouched_blocks
        let t2 = &report.tracks[1];
        assert_eq!(t2.verdict_kind, RetimeVerdictKind::Retimed);
        assert!(t2.is_issue);
        assert_eq!(t2.untouched_blocks, 4);
        assert_eq!(
            t2.paired_tracks,
            vec![RetimePairedTrack {
                track_id: 1,
                track_name: "English Signs".into(),
            }]
        );
        assert_eq!(t2.flagged_cues.len(), 2);
        assert_eq!(t2.flagged_cues[0].cue_number, 6);
        assert_eq!(t2.flagged_cues[0].old_range, "0:00:12.00–0:00:13.50");
        assert_eq!(t2.flagged_cues[0].new_range, "0:00:12.40–0:00:12.80");
        assert_eq!(
            t2.flagged_cues[0].reason,
            "shifted (unanchored); short (400 ms)"
        );
        assert_eq!(t2.flagged_cues[1].cue_number, 7);
        assert_eq!(t2.flagged_cues[1].reason, "VAD-confirmed");

        assert_eq!(
            report.tracks[2].verdict_kind,
            RetimeVerdictKind::AlreadyAligned
        );
        assert!(!report.tracks[2].is_issue);
        assert_eq!(report.tracks[3].verdict_kind, RetimeVerdictKind::Skipped);
        assert!(report.tracks[3].is_issue);
        assert_eq!(
            report.tracks[4].verdict_kind,
            RetimeVerdictKind::UnsupportedFormat
        );
        assert!(!report.tracks[4].is_issue);
        assert_eq!(
            report.tracks[5].verdict_kind,
            RetimeVerdictKind::NoMatchingAudio
        );
        assert!(!report.tracks[5].is_issue);
        assert_eq!(report.tracks[6].verdict_kind, RetimeVerdictKind::ReadError);
        assert!(report.tracks[6].is_issue);
        assert_eq!(report.tracks[7].verdict_kind, RetimeVerdictKind::NoDialogue);
        assert!(!report.tracks[7].is_issue);

        assert_eq!(
            report.rendered_text,
            run::render("episode.mkv", &raw, false)
        );
        assert_eq!(
            report.rendered_verbose_text,
            run::render("episode.mkv", &raw, true)
        );

        let err_report =
            report_from_error(Path::new("/m/bad.mkv"), "bad.mkv", "parse error".into());
        assert_eq!(err_report.error.as_deref(), Some("parse error"));
        assert_eq!(err_report.tracks, [] as [TrackRetimeItem; 0]);
        assert_eq!(err_report.rendered_text, "bad.mkv\n  error: parse error\n");
        assert_eq!(err_report.rendered_verbose_text, err_report.rendered_text);
    }

    fn el(id: &[u8], data: &[u8]) -> Vec<u8> {
        let mut out = id.to_vec();
        let len = data.len();
        if len < 0x7F {
            out.push(0x80 | u8::try_from(len).unwrap());
        } else {
            let v = 0x4000 | u16::try_from(len).unwrap();
            out.extend_from_slice(&v.to_be_bytes());
        }
        out.extend_from_slice(data);
        out
    }

    fn build_minimal_srt_mkv(path: &Path) {
        let ebml = el(&[0x1A, 0x45, 0xDF, 0xA3], &[]);
        let info = el(
            &[0x15, 0x49, 0xA9, 0x66],
            &el(&[0x2A, 0xD7, 0xB1], &1_000_000u32.to_be_bytes()),
        );
        let mut audio_entry = Vec::new();
        audio_entry.extend_from_slice(&el(&[0xD7], &[1]));
        audio_entry.extend_from_slice(&el(&[0x73, 0xC5], &100u64.to_be_bytes()));
        audio_entry.extend_from_slice(&el(
            &[0x83],
            &[u8::try_from(crate::mkv::TRACK_TYPE_AUDIO).unwrap()],
        ));
        audio_entry.extend_from_slice(&el(&[0x86], b"A_FLAC"));
        audio_entry.extend_from_slice(&el(&[0x22, 0xB5, 0x9C], b"eng"));
        audio_entry.extend_from_slice(&el(&[0x88], &[1]));

        let mut sub_entry = Vec::new();
        sub_entry.extend_from_slice(&el(&[0xD7], &[2]));
        sub_entry.extend_from_slice(&el(&[0x73, 0xC5], &200u64.to_be_bytes()));
        sub_entry.extend_from_slice(&el(
            &[0x83],
            &[u8::try_from(crate::mkv::TRACK_TYPE_SUBTITLE).unwrap()],
        ));
        sub_entry.extend_from_slice(&el(&[0x86], b"S_TEXT/UTF8"));
        sub_entry.extend_from_slice(&el(&[0x22, 0xB5, 0x9C], b"eng"));
        sub_entry.extend_from_slice(&el(&[0x88], &[1]));

        let mut tracks_body = el(&[0xAE], &audio_entry);
        tracks_body.extend_from_slice(&el(&[0xAE], &sub_entry));
        let tracks = el(&[0x16, 0x54, 0xAE, 0x6B], &tracks_body);

        let mut cluster_body = el(&[0xE7], &1000i64.to_be_bytes());
        let mut block_body = vec![0x82, 0x00, 0x00, 0x00];
        block_body.extend_from_slice(b"Hello world");
        let mut group_body = el(&[0xA1], &block_body);
        group_body.extend_from_slice(&el(&[0x9B], &1000u64.to_be_bytes()));
        cluster_body.extend_from_slice(&el(&[0xA0], &group_body));
        let cluster = el(&[0x1F, 0x43, 0xB6, 0x75], &cluster_body);

        let seg = el(&[0x18, 0x53, 0x80, 0x67], &[info, tracks, cluster].concat());
        std::fs::write(path, [ebml, seg].concat()).unwrap();
    }

    #[test]
    fn tool_run_retime_cancels_slow_command_and_cleans_temp_wav() {
        let dir = tempfile::tempdir().unwrap();
        let mkv_path = dir.path().join("ep.mkv");
        build_minimal_srt_mkv(&mkv_path);

        let fake_ffmpeg = script(
            dir.path(),
            "ffmpeg",
            "[ \"$1\" = -version ] && exit 0\nprintf '\\000\\000\\000\\000'\n",
        );
        let dir_marker = dir.path().join("tempwav.dir");
        let tmp_marker = dir.path().join("tempwav.dir.tmp");
        let slow_asr = script(
            dir.path(),
            "slow-asr.sh",
            &format!(
                "dirname \"$SUBCHECK_ASR_AUDIO\" > '{}' && mv '{}' '{}'\nexec sleep 30\n",
                tmp_marker.display(),
                tmp_marker.display(),
                dir_marker.display()
            ),
        );
        let provider = CommandProvider::new(
            CommandAsrEntry {
                command: format!("'{}' \"$@\"", slow_asr.display()),
                vad_model: None,
                vad_command: None,
            },
            "cmd:slow".into(),
        )
        .unwrap();

        let run = ToolRun::start_retime_with(
            vec![mkv_path],
            Vec::new(),
            fake_ffmpeg.into_os_string(),
            Box::new(provider),
            PlaceConfig::default(),
        );
        let started = run.next_event().expect("Started");
        assert!(matches!(started, ToolEvent::Started { total: 1, .. }));

        let deadline = Instant::now() + Duration::from_secs(5);
        while !dir_marker.exists() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(dir_marker.exists(), "slow ASR command never started");
        let temp_wav_dir = PathBuf::from(std::fs::read_to_string(&dir_marker).unwrap().trim());
        assert!(
            temp_wav_dir.exists(),
            "expected temp WAV dir {} to exist while running",
            temp_wav_dir.display()
        );

        let cancel_at = Instant::now();
        run.cancel();
        let mut events = Vec::new();
        while let Some(ev) = run.next_event() {
            events.push(ev);
        }
        assert!(
            cancel_at.elapsed() <= Duration::from_millis(500),
            "cancel took {:?}",
            cancel_at.elapsed()
        );
        assert_eq!(
            events,
            vec![ToolEvent::Finished {
                cancelled: true,
                failed: 0,
            }]
        );
        assert!(
            !temp_wav_dir.exists(),
            "temp WAV dir {} was not cleaned up on cancel",
            temp_wav_dir.display()
        );
        assert!(!group::ended(), "ToolRun cancel must not end global groups");
    }

    #[test]
    fn prepare_from_settings_validates_config_and_ffmpeg_order() {
        let err_cfg = prepare_from_settings(
            Settings::parse(Path::new("/c/config.toml"), ""),
            None,
            "preview ASR retiming",
        )
        .err()
        .expect("missing [asr]");
        assert!(err_cfg.contains("[asr]") && err_cfg.contains("config.toml"));

        let dir = tempfile::tempdir().unwrap();
        let key_marker = dir.path().join("api-key-ran");
        let server_cfg = Settings::parse(
            Path::new("/c/config.toml"),
            &format!(
                "[asr]\nurl = \"http://127.0.0.1:1/v1\"\nmodel = \"w\"\napi_key_cmd = \"touch '{}'\"\nffmpeg = \"/no/such/ffmpeg\"\n",
                key_marker.display()
            ),
        );
        let err_ff = prepare_from_settings(server_cfg, None, "preview ASR retiming")
            .err()
            .expect("missing ffmpeg");
        assert!(err_ff.contains("/no/such/ffmpeg"), "{err_ff}");
        assert!(
            !key_marker.exists(),
            "ffmpeg check must precede provider.ready()"
        );

        let fake_ffmpeg = script(dir.path(), "ffmpeg", "exit 0\n");
        let ok_cfg = Settings::parse(
            Path::new("/c/config.toml"),
            "[asr]\ncommand = \"true\"\nlead_ms = 200\n",
        );
        let prepared = prepare_from_settings(ok_cfg, Some(fake_ffmpeg), "preview ASR retiming")
            .expect("valid prepare");
        assert_eq!(prepared.cfg.lead_ms, 200);
        assert_eq!(prepared.provider.label(), "cmd:true");
    }

    #[test]
    fn tool_run_retime_streams_results_and_errors() {
        let dir = tempfile::tempdir().unwrap();
        let fake_ffmpeg = script(
            dir.path(),
            "ffmpeg",
            "[ \"$1\" = -version ] && exit 0\nprintf '\\000\\000\\000\\000'\n",
        );
        let provider = CommandProvider::new(
            CommandAsrEntry {
                command: "printf '{\"words\": []}'".into(),
                vad_model: None,
                vad_command: None,
            },
            "cmd:empty".into(),
        )
        .unwrap();

        let junk = dir.path().join("junk.mkv");
        std::fs::write(&junk, "not mkv").unwrap();
        let mkv_path = dir.path().join("ep.mkv");
        build_minimal_srt_mkv(&mkv_path);

        let run = ToolRun::start_retime_with(
            vec![mkv_path, junk],
            Vec::new(),
            fake_ffmpeg.into_os_string(),
            Box::new(provider),
            PlaceConfig::default(),
        );
        let started = run.next_event().expect("Started");
        assert_eq!(
            started,
            ToolEvent::Started {
                total: 2,
                warnings: Vec::new(),
                errors: Vec::new(),
            }
        );

        let mut reports = Vec::new();
        let mut finished = None;
        while let Some(ev) = run.next_event() {
            match ev {
                ToolEvent::RetimeFile { report, .. } => reports.push(report),
                ToolEvent::Finished { cancelled, failed } => finished = Some((cancelled, failed)),
                other => panic!("unexpected event {other:?}"),
            }
        }
        assert_eq!(finished, Some((false, 1)));
        assert_eq!(reports.len(), 2);
        assert_eq!(reports[0].error, None);
        assert_eq!(reports[0].tracks.len(), 1);
        assert_eq!(
            reports[0].tracks[0].verdict_kind,
            RetimeVerdictKind::Skipped
        );
        assert!(reports[1].error.is_some());
    }

    #[test]
    fn analyze_file_until_cancels_pre_and_mid_decode() {
        let dir = tempfile::tempdir().unwrap();
        let mkv_path = dir.path().join("ep.mkv");
        build_minimal_srt_mkv(&mkv_path);

        let cancelled = group::CancelScope::new();
        cancelled.cancel();
        let noop_provider = CommandProvider::new(
            CommandAsrEntry {
                command: "true".into(),
                vad_model: None,
                vad_command: None,
            },
            "cmd:noop".into(),
        )
        .unwrap();
        assert_eq!(
            crate::asr::run::analyze_file_until(
                &mkv_path,
                &[],
                std::ffi::OsStr::new("ffmpeg"),
                &noop_provider,
                &PlaceConfig::default(),
                &cancelled,
            )
            .unwrap(),
            None
        );

        let ff_marker = dir.path().join("decode.started");
        let slow_ffmpeg = script(
            dir.path(),
            "slow-ffmpeg",
            &format!("printf ok > '{}'\nexec sleep 30\n", ff_marker.display()),
        );
        let decode_scope = std::sync::Arc::new(group::CancelScope::new());
        let decode_scope_bg = std::sync::Arc::clone(&decode_scope);
        let mkv_bg = mkv_path;
        let (tx, rx) = std::sync::mpsc::channel();
        let t = std::thread::spawn(move || {
            let res = crate::asr::run::analyze_file_until(
                &mkv_bg,
                &[],
                slow_ffmpeg.as_os_str(),
                &noop_provider,
                &PlaceConfig::default(),
                &decode_scope_bg,
            );
            let _ = tx.send(res);
        });
        let deadline = Instant::now() + Duration::from_secs(5);
        while !ff_marker.exists() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(ff_marker.exists(), "slow ffmpeg never started");
        let cancel_at = Instant::now();
        decode_scope.cancel();
        let res = rx.recv_timeout(Duration::from_millis(500)).unwrap();
        assert_eq!(res.unwrap(), None);
        assert!(cancel_at.elapsed() <= Duration::from_millis(500));
        t.join().unwrap();
    }

    fn build_pgs_before_srt_mkv(path: &Path, dialogue: &[(i64, i64, &str)]) {
        let ebml = el(&[0x1A, 0x45, 0xDF, 0xA3], &[]);
        let info = el(
            &[0x15, 0x49, 0xA9, 0x66],
            &el(&[0x2A, 0xD7, 0xB1], &1_000_000u32.to_be_bytes()),
        );
        let mk_entry = |num: u8, uid: u64, kind: u64, codec: &[u8], name: &[u8]| {
            let mut e = Vec::new();
            e.extend_from_slice(&el(&[0xD7], &[num]));
            e.extend_from_slice(&el(&[0x73, 0xC5], &uid.to_be_bytes()));
            e.extend_from_slice(&el(&[0x83], &[u8::try_from(kind).unwrap()]));
            e.extend_from_slice(&el(&[0x86], codec));
            e.extend_from_slice(&el(&[0x22, 0xB5, 0x9C], b"eng"));
            e.extend_from_slice(&el(&[0x88], &[1]));
            e.extend_from_slice(&el(&[0x53, 0x6E], name));
            el(&[0xAE], &e)
        };
        let tracks = el(
            &[0x16, 0x54, 0xAE, 0x6B],
            &[
                mk_entry(1, 100, crate::mkv::TRACK_TYPE_AUDIO, b"A_FLAC", b"English"),
                mk_entry(
                    2,
                    200,
                    crate::mkv::TRACK_TYPE_SUBTITLE,
                    b"S_HDMV/PGS",
                    b"English PGS",
                ),
                mk_entry(
                    3,
                    300,
                    crate::mkv::TRACK_TYPE_SUBTITLE,
                    b"S_TEXT/UTF8",
                    b"English SRT",
                ),
            ]
            .concat(),
        );
        let mut clusters = Vec::new();
        for &(start_ms, end_ms, text) in dialogue {
            let mut body = el(&[0xE7], &start_ms.to_be_bytes());
            let mut block_body = vec![0x83, 0x00, 0x00, 0x00];
            block_body.extend_from_slice(text.as_bytes());
            let mut grp = el(&[0xA1], &block_body);
            grp.extend_from_slice(&el(
                &[0x9B],
                &u64::try_from(end_ms - start_ms).unwrap().to_be_bytes(),
            ));
            body.extend_from_slice(&el(&[0xA0], &grp));
            clusters.extend_from_slice(&el(&[0x1F, 0x43, 0xB6, 0x75], &body));
        }
        let seg = el(
            &[0x18, 0x53, 0x80, 0x67],
            &[info, tracks, clusters].concat(),
        );
        std::fs::write(path, [ebml, seg].concat()).unwrap();
    }

    fn assert_retime_fallback_sample_ms() {
        let mut zero_flagged_plan = sample_ass_plan();
        zero_flagged_plan.summary.flagged = 0;
        zero_flagged_plan.flagged_order.clear();
        let raw_fallback = RawFileRetimeReport {
            truncated: None,
            tracks: vec![
                TrackRetimeReport {
                    track_id: 2,
                    track_name: "Retimed No Flags".into(),
                    sid: Some(2),
                    audio_aid: Some(1),
                    first_cue_ms: Some(12_400),
                    kind: Kind::Ass,
                    untouched_blocks: 0,
                    paired_tracks: Vec::new(),
                    audio_track_id: 0,
                    audio_name: "English".into(),
                    outcome: PlaceOutcome::Retimed(zero_flagged_plan),
                },
                TrackRetimeReport {
                    track_id: 3,
                    track_name: "Aligned".into(),
                    sid: Some(3),
                    audio_aid: Some(1),
                    first_cue_ms: Some(5_000),
                    kind: Kind::Srt,
                    untouched_blocks: 0,
                    paired_tracks: Vec::new(),
                    audio_track_id: 0,
                    audio_name: "English".into(),
                    outcome: PlaceOutcome::AlreadyAligned(PlaceSummary {
                        total_cues: 10,
                        total_words: 50,
                        matched_words: 50,
                        word_match_pct: 100,
                        has_vad: true,
                        median_move_ms: 10,
                        p90_move_ms: 20,
                        max_move_ms: 30,
                        vad_confirmed: 10,
                        word_only: 0,
                        gap_filled: 0,
                        shifted: 0,
                        sound: 0,
                        flagged: 0,
                    }),
                },
                TrackRetimeReport {
                    track_id: 4,
                    track_name: "Skipped".into(),
                    sid: Some(4),
                    audio_aid: Some(1),
                    first_cue_ms: Some(8_000),
                    kind: Kind::Srt,
                    untouched_blocks: 0,
                    paired_tracks: Vec::new(),
                    audio_track_id: 0,
                    audio_name: "English".into(),
                    outcome: PlaceOutcome::Skipped {
                        word_match_pct: 10,
                        matched_words: 2,
                        reason: "low match".into(),
                    },
                },
            ],
            notes: vec![TrackNote::UnsupportedFormat {
                track_id: 1,
                track_name: "PGS".into(),
            }],
        };
        let fallback_report = report_from_analyzed(Path::new("/m/fb.mkv"), "fb.mkv", &raw_fallback);
        assert_eq!(fallback_report.tracks[0].sid, None);
        assert_eq!(fallback_report.tracks[0].audio_aid, None);
        assert_eq!(fallback_report.tracks[0].sample_ms, None);
        assert_eq!(fallback_report.tracks[1].flagged_cues, vec![]);
        assert_eq!(fallback_report.tracks[1].sample_ms, Some(12_400));
        assert_eq!(fallback_report.tracks[1].sid, Some(2));
        assert_eq!(fallback_report.tracks[1].audio_aid, Some(1));
        assert_eq!(fallback_report.tracks[2].flagged_cues, vec![]);
        assert_eq!(fallback_report.tracks[2].sample_ms, Some(5_000));
        assert_eq!(fallback_report.tracks[2].sid, Some(3));
        assert_eq!(fallback_report.tracks[2].audio_aid, Some(1));
        assert_eq!(fallback_report.tracks[3].sample_ms, Some(8_000));
        assert_eq!(fallback_report.tracks[3].sid, Some(4));
        assert_eq!(fallback_report.tracks[3].audio_aid, Some(1));
    }

    #[test]
    fn retime_report_populates_sid_audio_aid_cue_times_and_fallback_sample_ms() {
        let dir = tempfile::tempdir().unwrap();
        let mkv_path = dir.path().join("pgs_before_srt.mkv");
        let dialogue = [
            (1_000i64, 2_500i64, "alpha bravo charlie delta"),
            (4_000, 5_500, "echo foxtrot golf hotel"),
            (7_000, 8_500, "india juliet kilo lima"),
            (10_000, 11_500, "mike november oscar papa"),
            (13_000, 14_500, "quebec romeo sierra tango"),
            (16_000, 17_500, "uniform victor whiskey xray"),
        ];
        build_pgs_before_srt_mkv(&mkv_path, &dialogue);

        let fake_ffmpeg = script(
            dir.path(),
            "ffmpeg",
            "[ \"$1\" = -version ] && exit 0\nprintf '\\000\\000\\000\\000'\n",
        );
        let mut words = Vec::new();
        let mut speech = Vec::new();
        for (ci, &(start_ms, _end_ms, text)) in dialogue.iter().enumerate() {
            let onset = start_ms + 1_500;
            // Leave cue 0 without a VAD segment so it lands as WordOnly and triggers LargeMove.
            if ci > 0 {
                speech.push(serde_json::json!([onset, onset + 1_000]));
            }
            for (wi, w) in text.split_whitespace().enumerate() {
                let ws = onset + i64::try_from(wi).unwrap() * 220;
                words.push(serde_json::json!([ws, ws + 190, w, 0.95]));
            }
        }
        let asr_json = serde_json::json!({ "words": words, "speech": speech }).to_string();
        let asr_script = script(
            dir.path(),
            "asr.sh",
            &format!("printf '%s\\n' '{}'\n", asr_json.replace('\'', "'\\''")),
        );
        let provider = CommandProvider::new(
            CommandAsrEntry {
                command: format!("'{}' \"$@\"", asr_script.display()),
                vad_model: None,
                vad_command: None,
            },
            "cmd:mock".into(),
        )
        .unwrap();

        let raw = crate::asr::run::analyze_file_until(
            &mkv_path,
            &[],
            fake_ffmpeg.as_os_str(),
            &provider,
            &PlaceConfig::default(),
            &group::CancelScope::new(),
        )
        .unwrap()
        .unwrap();
        assert_eq!(raw.tracks.len(), 1);
        assert_eq!(raw.tracks[0].sid, Some(2));
        assert_eq!(raw.tracks[0].audio_aid, Some(1));
        assert!(raw.tracks[0].first_cue_ms.is_some());

        let report = report_from_analyzed(&mkv_path, "pgs_before_srt.mkv", &raw);
        let srt = report.tracks.iter().find(|t| t.track_id == 2).unwrap();
        assert_eq!(srt.sid, Some(2));
        assert_eq!(srt.audio_aid, Some(1));
        assert_ne!(srt.flagged_cues, [] as [RetimeCueItem; 0]);
        assert_eq!(srt.sample_ms, Some(srt.flagged_cues[0].new_start_ms));
        assert_eq!(srt.flagged_cues[0].old_start_ms, dialogue[0].0);
        assert!(srt.flagged_cues[0].new_start_ms > dialogue[0].0);

        assert_retime_fallback_sample_ms();
    }
}
