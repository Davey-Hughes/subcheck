//! `subcheck retime` end to end: real CLI binary, real config loading, and fake external ASR
//! provider over a real MKV + ffmpeg audio decode.

use subcheck_core::test_support as common;

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use common::{fixture, have_ffmpeg, have_mkvmerge, script};

fn subcheck(config_path: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_subcheck"))
        .args(args)
        .env("SUBCHECK_CONFIG", config_path)
        .output()
        .unwrap()
}

#[test]
fn retime_help_names_every_kind_of_track_it_retimes() {
    let dir = tempfile::tempdir().unwrap();
    let out = subcheck(&dir.path().join("config.toml"), &["retime", "--help"]);
    assert!(out.status.success());
    let help = String::from_utf8_lossy(&out.stdout);
    assert!(help.contains("on SRT and ASS/SSA tracks"), "{help}");
    assert!(
        help.contains("each SRT or ASS/SSA track's dialogue"),
        "{help}"
    );
}

#[test]
fn retime_errors_clearly_when_asr_not_configured() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = dir.path().join("config.toml");
    std::fs::write(&cfg, "[llm.local]\ncommand = \"true\"\n").unwrap();

    let out = subcheck(&cfg, &["retime", fixture("srt.mkv").to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(String::from_utf8_lossy(&out.stdout), "");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("config.toml"), "{stderr}");
    assert!(stderr.contains("[asr]"), "{stderr}");
}

fn asr_json_for_cues(cues: &[(i64, i64, &str)]) -> String {
    let mut words_json = Vec::new();
    let mut speech_json = Vec::new();
    for &(s, _, text) in cues {
        let onset = s + 400 + 150;
        speech_json.push(format!("[{onset}, {}]", onset + 1_000));
        for (wi, w) in text.split_whitespace().enumerate() {
            let ws = onset + i64::try_from(wi).unwrap() * 220;
            words_json.push(format!("[{ws}, {}, \"{w}\", 0.95]", ws + 190));
        }
    }
    format!(
        "{{\"words\": [{}], \"speech\": [{}]}}",
        words_json.join(", "),
        speech_json.join(", ")
    )
}

fn build_retime_fixture(dir: &Path, cues: &[(i64, i64, &str)]) -> (PathBuf, String) {
    let mut srt_body = String::new();

    let fmt_srt = |ms: i64| -> String {
        format!(
            "{:02}:{:02}:{:02},{:03}",
            ms / 3_600_000,
            ms / 60_000 % 60,
            ms / 1_000 % 60,
            ms % 1_000
        )
    };

    for (idx, &(s, e, text)) in cues.iter().enumerate() {
        let _ = write!(
            srt_body,
            "{}\n{} --> {}\n{}\n\n",
            idx + 1,
            fmt_srt(s),
            fmt_srt(e),
            text
        );
    }

    let srt_path = dir.join("subs.srt");
    std::fs::write(&srt_path, srt_body).unwrap();

    let audio_path = dir.join("audio.flac");
    let ffmpeg_status = Command::new("ffmpeg")
        .args([
            "-nostdin",
            "-loglevel",
            "error",
            "-y",
            "-f",
            "lavfi",
            "-i",
            "anullsrc=r=16000:cl=mono",
            "-t",
            "19",
            "-c:a",
            "flac",
        ])
        .arg(&audio_path)
        .status()
        .unwrap();
    assert!(ffmpeg_status.success(), "creating silent FLAC failed");

    let mkv_path = dir.join("episode.mkv");
    let mkvmerge_status = Command::new("mkvmerge")
        .args([
            "--quiet",
            "--deterministic",
            "2026",
            "--timestamp-scale",
            "1000000",
            "-o",
        ])
        .arg(&mkv_path)
        .args(["--language", "0:eng", "--track-name", "0:English"])
        .arg(&audio_path)
        .args(["--language", "0:eng", "--track-name", "0:English Sub"])
        .arg(&srt_path)
        .status()
        .unwrap();
    assert!(mkvmerge_status.success(), "muxing test MKV failed");

    (mkv_path, asr_json_for_cues(cues))
}

#[test]
fn retime_runs_external_command_provider_end_to_end() {
    if !have_mkvmerge() || !have_ffmpeg() {
        return;
    }

    let dir = tempfile::tempdir().unwrap();
    let cues = [
        (1_000_i64, 2_500_i64, "alpha bravo charlie delta"),
        (4_000, 5_500, "echo foxtrot golf hotel"),
        (7_000, 8_500, "india juliet kilo lima"),
        (10_000, 11_500, "mike november oscar papa"),
        (13_000, 14_500, "quebec romeo sierra tango"),
        (16_000, 17_500, "uniform victor whiskey xray"),
    ];
    let (mkv_path, json_payload) = build_retime_fixture(dir.path(), &cues);
    let asr_script = script(
        dir.path(),
        "fake-asr.sh",
        &format!(
            r#"
[ "$SUBCHECK_ASR_AUDIO" = "$1" ] || {{ echo "audio env mismatch" >&2; exit 2; }}
[ "$SUBCHECK_ASR_LANG" = "en" ] || {{ echo "lang mismatch: $SUBCHECK_ASR_LANG" >&2; exit 3; }}
[ "$(dd if="$1" bs=4 count=1 2>/dev/null)" = "RIFF" ] || {{ echo "bad WAV" >&2; exit 4; }}
printf '%s\n' '{json_payload}'
"#
        ),
    );

    let cfg = dir.path().join("config.toml");
    std::fs::write(
        &cfg,
        format!(
            "[asr]\ncommand = \"'{}' \\\"$@\\\"\"\n",
            asr_script.display()
        ),
    )
    .unwrap();

    let out = subcheck(&cfg, &["retime", mkv_path.to_str().unwrap()]);
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("episode.mkv\n"), "{stdout}");
    assert!(stdout.contains("track 1  English Sub"), "{stdout}");
    assert!(stdout.contains("retimed"), "{stdout}");
    assert!(stdout.contains("100% word match"), "{stdout}");
    assert!(stdout.contains("VAD"), "{stdout}");
    assert!(
        stdout.contains("median 400 ms / p90 400 ms / max 400 ms"),
        "{stdout}"
    );

    let verbose_out = subcheck(
        &cfg,
        &["retime", "-v", "--lang", "eng", mkv_path.to_str().unwrap()],
    );
    assert!(
        verbose_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&verbose_out.stderr)
    );
    let verbose_stdout = String::from_utf8_lossy(&verbose_out.stdout);
    assert!(
        verbose_stdout.contains("track 1  English Sub"),
        "{verbose_stdout}"
    );

    let filtered_out = subcheck(
        &cfg,
        &["retime", "--lang", "jpn", mkv_path.to_str().unwrap()],
    );
    assert!(filtered_out.status.success());
    assert_eq!(
        String::from_utf8_lossy(&filtered_out.stdout),
        "episode.mkv\n  no subtitle tracks to check\n"
    );

    // A missing file fails the run while still reporting valid files.
    let missing = dir.path().join("missing.mkv");
    let mixed = subcheck(
        &cfg,
        &[
            "retime",
            missing.to_str().unwrap(),
            mkv_path.to_str().unwrap(),
        ],
    );
    assert_eq!(mixed.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&mixed.stderr).contains("missing.mkv: no such file or directory"),
        "{}",
        String::from_utf8_lossy(&mixed.stderr)
    );
    assert!(
        String::from_utf8_lossy(&mixed.stdout).contains("episode.mkv\n"),
        "{}",
        String::from_utf8_lossy(&mixed.stdout)
    );
}

#[test]
fn retime_ends_quietly_when_its_reader_has_gone() {
    if !have_mkvmerge() || !have_ffmpeg() {
        return;
    }

    let dir = tempfile::tempdir().unwrap();
    let cues = [
        (1_000_i64, 2_500_i64, "alpha bravo charlie delta"),
        (4_000, 5_500, "echo foxtrot golf hotel"),
    ];
    let (mkv_path, json_payload) = build_retime_fixture(dir.path(), &cues);
    let asr_script = script(
        dir.path(),
        "fake-asr.sh",
        &format!("printf '%s\\n' '{json_payload}'\n"),
    );
    let cfg = dir.path().join("config.toml");
    std::fs::write(
        &cfg,
        format!(
            "[asr]\ncommand = \"'{}' \\\"$@\\\"\"\n",
            asr_script.display()
        ),
    )
    .unwrap();

    // As `subcheck retime … | head` leaves stdout once head has read its lines.
    let (reader, writer) = std::io::pipe().unwrap();
    drop(reader);
    let gone = Command::new(env!("CARGO_BIN_EXE_subcheck"))
        .args(["retime", mkv_path.to_str().unwrap()])
        .env("SUBCHECK_CONFIG", &cfg)
        .stdout(Stdio::from(writer))
        .output()
        .unwrap();
    // Not `print!`'s panic (status 101, and its message).
    assert_eq!(
        String::from_utf8_lossy(&gone.stderr),
        "",
        "{:?}",
        gone.status
    );
    assert_eq!(gone.status.code(), Some(0));
}

#[test]
fn retime_verbose_numbers_flagged_cues_one_based() {
    if !have_mkvmerge() || !have_ffmpeg() {
        return;
    }

    let dir = tempfile::tempdir().unwrap();
    let matched_cues = [
        (1_000_i64, 2_500_i64, "alpha bravo charlie delta"),
        (4_000, 5_500, "echo foxtrot golf hotel"),
        (7_000, 8_500, "india juliet kilo lima"),
        (10_000, 11_500, "mike november oscar papa"),
        (13_000, 14_500, "quebec romeo sierra tango"),
        (16_000, 17_500, "uniform victor whiskey xray"),
    ];
    let json_payload = asr_json_for_cues(&matched_cues);

    let mut flagged_cues = matched_cues.to_vec();
    flagged_cues.insert(0, (200, 900, "phantom"));
    let (flagged_mkv, _) = build_retime_fixture(dir.path(), &flagged_cues);

    let asr_script = script(
        dir.path(),
        "fake-asr-flagged.sh",
        &format!("printf '%s\\n' '{json_payload}'\n"),
    );
    let cfg = dir.path().join("config.toml");
    std::fs::write(
        &cfg,
        format!(
            "[asr]\ncommand = \"'{}' \\\"$@\\\"\"\n",
            asr_script.display()
        ),
    )
    .unwrap();

    let out = subcheck(&cfg, &["retime", "-v", flagged_mkv.to_str().unwrap()]);
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("cue #1  "),
        "expected 1-based cue #1 in verbose output:\n{stdout}"
    );
    assert!(!stdout.contains("cue 0 "), "{stdout}");
}

#[test]
fn retime_stops_before_first_file_when_ffmpeg_is_missing() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = dir.path().join("config.toml");
    std::fs::write(
        &cfg,
        "[asr]\ncommand = \"true\"\nffmpeg = \"/cfg/nonexistent-ffmpeg\"\n",
    )
    .unwrap();

    let from_cfg = subcheck(&cfg, &["retime", fixture("srt.mkv").to_str().unwrap()]);
    assert_eq!(from_cfg.status.code(), Some(1));
    assert_eq!(String::from_utf8_lossy(&from_cfg.stdout), "");
    let cfg_err = String::from_utf8_lossy(&from_cfg.stderr);
    assert!(
        cfg_err.contains("/cfg/nonexistent-ffmpeg not found"),
        "{cfg_err}"
    );

    let out = subcheck(
        &cfg,
        &[
            "retime",
            "--ffmpeg",
            "/nonexistent/ffmpeg",
            fixture("srt.mkv").to_str().unwrap(),
        ],
    );
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(String::from_utf8_lossy(&out.stdout), "");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("/nonexistent/ffmpeg not found"), "{stderr}");

    // Missing ffmpeg fails before provider.ready(), so api_key_cmd is never invoked.
    let key_marker = dir.path().join("api-key-cmd-ran");
    let key_script = script(
        dir.path(),
        "key.sh",
        &format!("touch '{}'\necho secret\n", key_marker.display()),
    );
    let server_cfg = dir.path().join("server-config.toml");
    std::fs::write(
        &server_cfg,
        format!(
            "[asr]\nurl = \"http://127.0.0.1:1/v1\"\nmodel = \"whisper-1\"\napi_key_cmd = \"'{}'\"\nffmpeg = \"/cfg/nonexistent-ffmpeg\"\n",
            key_script.display()
        ),
    )
    .unwrap();
    let server_out = subcheck(
        &server_cfg,
        &["retime", fixture("srt.mkv").to_str().unwrap()],
    );
    assert_eq!(server_out.status.code(), Some(1));
    assert!(
        !key_marker.exists(),
        "api_key_cmd ran despite missing ffmpeg"
    );
}

#[test]
fn retime_warns_on_truncated_mkv() {
    let dir = tempfile::tempdir().unwrap();
    let ffmpeg = script(dir.path(), "ffmpeg", "exit 0\n");
    let cfg = dir.path().join("config.toml");
    std::fs::write(&cfg, "[asr]\ncommand = \"true\"\n").unwrap();

    let (_copy, file) = common::copied("srt.mkv");
    let full = std::fs::metadata(&file).unwrap().len();
    common::cut(&file, full - 1);

    let out = subcheck(
        &cfg,
        &[
            "retime",
            "--ffmpeg",
            ffmpeg.to_str().unwrap(),
            file.to_str().unwrap(),
        ],
    );
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    let expected = format!(
        "warning: {}: truncated: file has {} of the {full} bytes",
        file.display(),
        full - 1
    );
    assert!(stderr.contains(&expected), "{stderr}");
}

fn build_ass_retime_fixture(dir: &Path, matched_cues: &[(i64, i64, &str)]) -> (PathBuf, String) {
    let fmt_ass = |ms: i64| -> String {
        format!(
            "{}:{:02}:{:02}.{:02}",
            ms / 3_600_000,
            ms / 60_000 % 60,
            ms / 1_000 % 60,
            ms % 1_000 / 10
        )
    };

    let mut events = String::new();
    events.push_str("Dialogue: 0,0:00:00.50,0:00:00.90,Default,,0,0,0,,{\\an8\\i1}Hold on!\n");
    for &(s, e, text) in matched_cues {
        let _ = writeln!(
            events,
            "Dialogue: 0,{},{},Default,,0,0,0,,{}",
            fmt_ass(s),
            fmt_ass(e),
            text
        );
    }
    events
        .push_str("Dialogue: 0,0:00:02.00,0:00:03.50,Default,,0,0,0,,{\\pos(320,240)}Store Sign\n");
    events.push_str("Dialogue: 0,0:00:18.00,0:00:19.50,Default,,0,0,0,,{\\k50}La {\\k50}la\n");

    let ass_path = dir.join("subs.ass");
    std::fs::write(
        &ass_path,
        format!(
            "[Script Info]\nScriptType: v4.00+\n\n[V4+ Styles]\n\
             Format: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, \
             BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, \
             BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding\n\
             Style: Default,Arial,20,&H00FFFFFF,&H000000FF,&H00000000,&H00000000,0,0,0,0,100,\
             100,0,0,1,2,0,2,10,10,10,1\n\n[Events]\n\
             Format: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\n\
             {events}"
        ),
    )
    .unwrap();

    let audio_path = dir.join("audio.flac");
    let ffmpeg_status = Command::new("ffmpeg")
        .args([
            "-nostdin",
            "-loglevel",
            "error",
            "-y",
            "-f",
            "lavfi",
            "-i",
            "anullsrc=r=16000:cl=mono",
            "-t",
            "20",
            "-c:a",
            "flac",
        ])
        .arg(&audio_path)
        .status()
        .unwrap();
    assert!(ffmpeg_status.success(), "creating silent FLAC failed");

    let mkv_path = dir.join("episode-ass.mkv");
    let mkvmerge_status = Command::new("mkvmerge")
        .args([
            "--quiet",
            "--deterministic",
            "2026",
            "--timestamp-scale",
            "1000000",
            "-o",
        ])
        .arg(&mkv_path)
        .args(["--language", "0:eng", "--track-name", "0:English"])
        .arg(&audio_path)
        .args(["--language", "0:eng", "--track-name", "0:English ASS"])
        .arg(&ass_path)
        .status()
        .unwrap();
    assert!(mkvmerge_status.success(), "muxing test ASS MKV failed");

    (mkv_path, asr_json_for_cues(matched_cues))
}

#[test]
fn retime_ass_filters_signs_and_karaoke_and_reports_centiseconds() {
    if !have_mkvmerge() || !have_ffmpeg() {
        return;
    }

    let dir = tempfile::tempdir().unwrap();
    let matched_cues = [
        (1_000_i64, 2_500_i64, "alpha bravo charlie delta"),
        (4_000, 5_500, "echo foxtrot golf hotel"),
        (7_000, 8_500, "india juliet kilo lima"),
        (10_000, 11_500, "mike november oscar papa"),
        (13_000, 14_500, "quebec romeo sierra tango"),
        (16_000, 17_500, "uniform victor whiskey xray"),
    ];
    let (mkv_path, json_payload) = build_ass_retime_fixture(dir.path(), &matched_cues);

    let asr_script = script(
        dir.path(),
        "fake-asr-ass.sh",
        &format!("printf '%s\\n' '{json_payload}'\n"),
    );
    let cfg = dir.path().join("config.toml");
    std::fs::write(
        &cfg,
        format!(
            "[asr]\ncommand = \"'{}' \\\"$@\\\"\"\n",
            asr_script.display()
        ),
    )
    .unwrap();

    let out = subcheck(&cfg, &["retime", "-v", mkv_path.to_str().unwrap()]);
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("7 cues:"), "{stdout}");
    assert!(stdout.contains("(2 non-dialogue untouched)"), "{stdout}");
    assert!(
        stdout.contains("cue #1  0:00:00.50–0:00:00.90 → 0:00:"),
        "expected ASS centisecond timestamps on cue #1:\n{stdout}"
    );
    assert!(stdout.contains("Hold on!"), "{stdout}");
    assert!(!stdout.contains("{\\an8\\i1}"), "{stdout}");
    assert!(!stdout.contains("Store Sign"), "{stdout}");
}
