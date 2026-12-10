//! End-to-end `subcheck scan --asr/--no-asr/--asr-only` + `subcheck list` + `subcheck apply`
//! integration tests over real `mkvmerge` MKVs, real `ffmpeg`, a stub ASR command, and
//! `common::FakeServer`.

use subcheck_core::test_support as common;

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use common::{have_ffmpeg, have_mkvmerge, script};
use subcheck_core::blocks;
use subcheck_core::mkv;
use subcheck_core::store::{
    self, Basis, Check, Decision, Finding, FixStretch, LineRef, Selector, State, Store, TimingFix,
};

struct Env {
    state: tempfile::TempDir,
}

impl Env {
    fn new() -> Self {
        Self {
            state: tempfile::tempdir().unwrap(),
        }
    }

    fn db_path(&self) -> PathBuf {
        self.state.path().join("subcheck.db")
    }

    fn config_path(&self) -> PathBuf {
        self.state.path().join("config.toml")
    }

    fn write_config(&self, body: &str) {
        std::fs::write(self.config_path(), body).unwrap();
    }

    fn run(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_subcheck"))
            .args(args)
            .env("XDG_STATE_HOME", self.state.path())
            .env("SUBCHECK_DB", self.db_path())
            .env("SUBCHECK_CONFIG", self.config_path())
            .output()
            .unwrap()
    }

    fn store(&self) -> Store {
        Store::open_at(&self.db_path()).unwrap()
    }
}

fn fmt_srt(ms: i64) -> String {
    format!(
        "{:02}:{:02}:{:02},{:03}",
        ms / 3_600_000,
        ms / 60_000 % 60,
        ms / 1_000 % 60,
        ms % 1_000
    )
}

fn srt_text(cues: &[(i64, i64, &str)]) -> String {
    let mut out = String::new();
    for (idx, &(s, e, text)) in cues.iter().enumerate() {
        let _ = write!(
            out,
            "{}\n{} --> {}\n{}\n\n",
            idx + 1,
            fmt_srt(s),
            fmt_srt(e),
            text
        );
    }
    out
}

/// Build an MKV with 1 silent English audio track (track 0), an optional paired plain English SRT
/// subset track (track 1), and a primary English SDH SRT track (track 2, or track 1 if unpaired).
/// Returns `(mkv_path, asr_json_payload)` where every dialogue cue in `sdh_cues` is shifted by
/// `shift_ms` in the ASR transcript.
fn build_paired_mkv(
    dir: &Path,
    name: &str,
    plain_cues: Option<&[(i64, i64, &str)]>,
    sdh_cues: &[(i64, i64, &str)],
    shift_ms: i64,
) -> (PathBuf, String) {
    let audio_path = dir.join(format!("{name}.flac"));
    let max_end_ms = sdh_cues
        .iter()
        .map(|(_, e, _)| *e + shift_ms.max(0))
        .max()
        .unwrap_or(10_000);
    let dur_secs = ((max_end_ms + 3_000) / 1_000).max(5).to_string();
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
            &dur_secs,
            "-c:a",
            "flac",
        ])
        .arg(&audio_path)
        .status()
        .unwrap();
    assert!(ffmpeg_status.success(), "creating silent FLAC failed");

    let sdh_path = dir.join(format!("{name}.sdh.srt"));
    std::fs::write(&sdh_path, srt_text(sdh_cues)).unwrap();

    let mkv_path = dir.join(format!("{name}.mkv"));
    let mut cmd = Command::new("mkvmerge");
    cmd.args([
        "--quiet",
        "--deterministic",
        "2026",
        "--timestamp-scale",
        "1000000",
        "-o",
    ])
    .arg(&mkv_path)
    .args(["--language", "0:eng", "--track-name", "0:English"])
    .arg(&audio_path);

    if let Some(plain) = plain_cues {
        let plain_path = dir.join(format!("{name}.plain.srt"));
        std::fs::write(&plain_path, srt_text(plain)).unwrap();
        cmd.args(["--language", "0:eng", "--track-name", "0:English Plain"])
            .arg(&plain_path);
    }

    cmd.args(["--language", "0:eng", "--track-name", "0:English SDH"])
        .arg(&sdh_path);

    let status = cmd.status().unwrap();
    assert!(status.success(), "mkvmerge failed");

    let mut words_json = Vec::new();
    let mut speech_json = Vec::new();
    for &(s, _e, text) in sdh_cues {
        // Skip sound-effect-only SDH cues from ASR speech so they interpolate/shift with neighbors.
        if text.starts_with('[') && text.ends_with(']') {
            continue;
        }
        let plain = subcheck_core::text::cleaned(text, subcheck_core::subs::Kind::Srt).text;
        let onset = s + shift_ms + 150;
        speech_json.push(format!("[{onset}, {}]", onset + 1_000));
        for (wi, raw_word) in plain.split_whitespace().enumerate() {
            let clean = raw_word.trim_matches(|c: char| !c.is_alphanumeric());
            if clean.is_empty() {
                continue;
            }
            let ws = onset + i64::try_from(wi).unwrap() * 220;
            words_json.push(format!("[{ws}, {}, \"{clean}\", 0.95]", ws + 190));
        }
    }

    let json_payload = format!(
        "{{\"words\": [{}], \"speech\": [{}]}}",
        words_json.join(", "),
        speech_json.join(", ")
    );
    (mkv_path, json_payload)
}

fn write_asr_script(dir: &Path, name: &str, json_payload: &str, marker: Option<&Path>) -> PathBuf {
    let touch = marker
        .map(|m| format!("touch '{}'\n", m.display()))
        .unwrap_or_default();
    script(
        dir,
        name,
        &format!("{touch}printf '%s\\n' '{json_payload}'\n"),
    )
}

fn read_srt_track(mkv_path: &Path, track_id: usize) -> Vec<(i64, i64, String)> {
    let (r, layout) = mkv::open(mkv_path).unwrap();
    let track = layout.tracks.iter().find(|t| t.id == track_id).unwrap();
    let read = blocks::read_tracks(&r, &layout, &[track.number], true).unwrap();
    read[0]
        .blocks
        .iter()
        .map(|b| {
            let start_ms = b.timestamp;
            let end_ms = start_ms + i64::try_from(b.duration.unwrap()).unwrap();
            let raw = b.payload.split(|&c| c == 0).next().unwrap_or(&[]);
            let text = String::from_utf8_lossy(raw).replace('\r', "");
            (start_ms, end_ms, text)
        })
        .collect()
}

fn accept_findings(db: &mut Store, ids: &[u64]) {
    let at = jiff::Timestamp::now();
    let decisions: Vec<Decision> = ids
        .iter()
        .map(|&finding| Decision {
            finding,
            state: State::Accepted,
            edited: None,
            layout: None,
            retime_skipped: Vec::new(),
            at,
        })
        .collect();
    db.decide(&decisions).unwrap();
}

#[test]
fn scan_asr_only_then_list_then_apply_remuxes_paired_srt_tracks_and_is_idempotent() {
    if !have_mkvmerge() || !have_ffmpeg() {
        return;
    }
    let env = Env::new();
    let work = tempfile::tempdir().unwrap();

    let plain_cues = [
        (1_000_i64, 2_500_i64, "alpha bravo charlie delta"),
        (4_000, 5_500, "echo foxtrot golf hotel"),
        (7_000, 8_500, "india juliet kilo lima"),
        (10_000, 11_500, "mike november oscar papa"),
        (13_000, 14_500, "quebec romeo sierra tango"),
    ];
    let sdh_cues = [
        (1_000_i64, 2_500_i64, "alpha bravo charlie delta"),
        (4_000, 5_500, "echo foxtrot golf hotel"),
        (6_000, 6_800, "[door slams]"),
        (7_000, 8_500, "india juliet kilo lima"),
        (10_000, 11_500, "mike november oscar papa"),
        (13_000, 14_500, "quebec romeo sierra tango"),
    ];
    let (mkv, payload) = build_paired_mkv(work.path(), "ep01", Some(&plain_cues), &sdh_cues, 400);
    let asr_script = write_asr_script(work.path(), "asr.sh", &payload, None);
    env.write_config(&format!(
        "[asr]\ncommand = \"'{}' \\\"$@\\\"\"\n",
        asr_script.display()
    ));

    let scan_out = env.run(&["scan", "--no-tui", "--asr-only", mkv.to_str().unwrap()]);
    assert!(
        scan_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&scan_out.stderr)
    );

    let mut db = env.store();
    let scan = db.newest_scan().unwrap().expect("newest scan");
    assert_eq!(scan.header.backend, "asr");
    assert!(scan.header.asr_backend.is_some());
    let run = db.run_view(&scan).unwrap();
    assert_eq!(run.findings.len(), 1);
    let retime_finding = &run.findings[0];
    let fix = retime_finding.retime.as_deref().expect("RetimeFix stored");
    assert_eq!(fix.track, 2);
    assert_eq!(fix.paired.len(), 1);
    assert_eq!(fix.paired[0].track, 1);

    let list_out = env.run(&["list"]);
    assert!(list_out.status.success());
    let list_stdout = String::from_utf8_lossy(&list_out.stdout);
    assert!(list_stdout.contains("track 2"), "{list_stdout}");
    assert!(list_stdout.contains("ASR"), "{list_stdout}");

    accept_findings(&mut db, &[retime_finding.id]);
    let dry = env.run(&["apply", "--dry-run"]);
    assert!(
        dry.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&dry.stderr)
    );
    let dry_stdout = String::from_utf8_lossy(&dry.stdout);
    assert!(dry_stdout.contains("cues moved"), "{dry_stdout}");
    assert!(dry_stdout.contains("paired"), "{dry_stdout}");
    assert!(dry_stdout.contains("to apply 1"), "{dry_stdout}");

    let applied = env.run(&["apply"]);
    assert!(
        applied.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&applied.stderr)
    );
    let applied_stdout = String::from_utf8_lossy(&applied.stdout);
    assert!(applied_stdout.contains("applied 1"), "{applied_stdout}");
    assert!(applied_stdout.contains("1 remuxed"), "{applied_stdout}");
    assert!(work.path().join("ep01.mkv.orig").exists());

    let primary_after = read_srt_track(&mkv, 2);
    let paired_after = read_srt_track(&mkv, 1);
    assert_eq!(primary_after[0].0, 1_400);
    assert_eq!(paired_after[0].0, 1_400);
    assert_eq!(primary_after.len(), sdh_cues.len());
    assert_eq!(paired_after.len(), plain_cues.len());

    let rerun = env.run(&["apply"]);
    assert!(
        rerun.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&rerun.stderr)
    );
    let rerun_stdout = String::from_utf8_lossy(&rerun.stdout);
    assert!(rerun_stdout.contains("already applied 1"), "{rerun_stdout}");
    assert!(rerun_stdout.contains("0 remuxed"), "{rerun_stdout}");
}

#[test]
fn scan_asr_defers_llm_ready_on_already_llm_scanned_folder() {
    if !have_mkvmerge() || !have_ffmpeg() {
        return;
    }
    let env = Env::new();
    let work = tempfile::tempdir().unwrap();

    let cues = [
        (1_000_i64, 2_500_i64, "alpha bravo charlie delta"),
        (4_000, 5_500, "echo foxtrot golf hotel"),
        (7_000, 8_500, "india juliet kilo lima"),
        (10_000, 11_500, "mike november oscar papa"),
        (13_000, 14_500, "quebec romeo sierra tango"),
    ];
    let (mkv, payload) = build_paired_mkv(work.path(), "ep01", None, &cues, 400);
    let asr_script = write_asr_script(work.path(), "asr.sh", &payload, None);

    let fake = common::FakeServer::llm(&["m"]);
    env.write_config(&format!(
        "[llm.srv]\nurl = \"{}\"\nmodel = \"m\"\n\n[asr]\nenabled = false\ncommand = \"'{}' \\\"$@\\\"\"\n",
        fake.url,
        asr_script.display()
    ));
    let first = env.run(&["scan", "--no-tui", "--llm", "srv", mkv.to_str().unwrap()]);
    assert!(
        first.status.success(),
        "first scan stderr: {}",
        String::from_utf8_lossy(&first.stderr)
    );

    // Server goes offline; adding `--asr` must not contact it because `Check::Llm` is already fresh.
    let closed = common::closed_port_url();
    env.write_config(&format!(
        "[llm.srv]\nurl = \"{closed}\"\nmodel = \"m\"\n\n[asr]\nenabled = false\ncommand = \"'{}' \\\"$@\\\"\"\n",
        asr_script.display()
    ));

    let second = env.run(&[
        "scan",
        "--no-tui",
        "--llm",
        "srv",
        "--asr",
        mkv.to_str().unwrap(),
    ]);
    assert!(
        second.status.success(),
        "second scan stderr: {}",
        String::from_utf8_lossy(&second.stderr)
    );
    let db = env.store();
    let shown = db
        .view(&Selector::parse(&[mkv.to_string_lossy().into_owned()]).unwrap())
        .unwrap();
    assert!(
        shown.findings.iter().any(|f| f.retime.is_some()),
        "expected ASR finding: {:?}",
        shown.findings
    );

    let third = env.run(&[
        "scan",
        "--no-tui",
        "--llm",
        "srv",
        "--asr",
        mkv.to_str().unwrap(),
    ]);
    assert!(
        third.status.success(),
        "third scan stderr: {}",
        String::from_utf8_lossy(&third.stderr)
    );
    let third_stderr = String::from_utf8_lossy(&third.stderr);
    assert!(third_stderr.contains("Nothing to check"), "{third_stderr}");
}

#[test]
#[allow(clippy::too_many_lines)]
fn scan_asr_toggle_flags_and_run_overrides() {
    if !have_mkvmerge() || !have_ffmpeg() {
        return;
    }
    let env = Env::new();
    let work = tempfile::tempdir().unwrap();

    let cues = [
        (1_000_i64, 2_500_i64, "alpha bravo charlie delta"),
        (4_000, 5_500, "echo foxtrot golf hotel"),
        (7_000, 8_500, "india juliet kilo lima"),
        (10_000, 11_500, "mike november oscar papa"),
        (13_000, 14_500, "quebec romeo sierra tango"),
    ];
    let (mkv, payload) = build_paired_mkv(work.path(), "ep01", None, &cues, 400);

    env.write_config("[llm.local]\ncommand = \"true\"\n");
    for flag in ["--asr", "--asr-only"] {
        let mut args = vec!["scan", "--no-tui", flag];
        if flag == "--asr" {
            args.extend(["--llm", "local"]);
        }
        args.push(mkv.to_str().unwrap());
        let out = env.run(&args);
        assert!(!out.status.success(), "expected failure for {flag}");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(stderr.contains("config.toml"), "{flag}: {stderr}");
        assert!(stderr.contains("[asr]"), "{flag}: {stderr}");
    }

    let marker = work.path().join("asr-ran");
    let asr_script = write_asr_script(work.path(), "asr.sh", &payload, Some(&marker));
    let fake_llm = script(work.path(), "fake-llm.sh", "printf 'NONE\\n'\n");
    env.write_config(&format!(
        "[llm.local]\ncommand = \"'{}'\"\n\n[asr]\nenabled = true\ncommand = \"'{}' \\\"$@\\\"\"\n",
        fake_llm.display(),
        asr_script.display()
    ));
    let no_asr = env.run(&[
        "scan",
        "--no-tui",
        "--llm",
        "local",
        "--no-asr",
        mkv.to_str().unwrap(),
    ]);
    assert!(
        no_asr.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&no_asr.stderr)
    );
    assert!(!marker.exists(), "--no-asr must not invoke ASR provider");

    // Failed preflight on `--run --asr-only` must leave the existing LLM-only run untouched.
    let db = env.store();
    let run_name = db.newest_scan().unwrap().unwrap().name;
    let extra_mkv = work.path().join("extra.mkv");
    std::fs::copy(&mkv, &extra_mkv).unwrap();
    let bad_ffmpeg = env.run(&[
        "scan",
        "--no-tui",
        "--run",
        &run_name,
        "--asr-only",
        "--ffmpeg",
        "/nonexistent/ffmpeg",
        extra_mkv.to_str().unwrap(),
    ]);
    assert!(
        !bad_ffmpeg.status.success(),
        "expected failure when ffmpeg is missing"
    );
    let scan_after_fail = db.scan_named(&run_name).unwrap().unwrap();
    assert_eq!(
        scan_after_fail.header.asr_backend, None,
        "failed preflight must not stamp scans.asr_backend on an existing LLM run"
    );
    assert_eq!(
        db.run_view(&scan_after_fail).unwrap().files.len(),
        1,
        "failed preflight must not add files to an existing run"
    );

    let failing_llm = script(work.path(), "fail-llm.sh", "exit 42\n");
    env.write_config(&format!(
        "[llm.local]\ncommand = \"'{}'\"\n\n[asr]\nenabled = true\ncommand = \"'{}' \\\"$@\\\"\"\n",
        failing_llm.display(),
        asr_script.display()
    ));
    let resumed = env.run(&[
        "scan",
        "--no-tui",
        "--run",
        &run_name,
        "--asr-only",
        mkv.to_str().unwrap(),
    ]);
    assert!(
        resumed.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&resumed.stderr)
    );
    assert!(
        marker.exists(),
        "ASR provider should run on --run --asr-only"
    );
    let run_after = db
        .run_view(&db.scan_named(&run_name).unwrap().unwrap())
        .unwrap();
    assert!(
        run_after.findings.iter().any(|f| f.retime.is_some()),
        "expected ASR finding on resumed run"
    );
}

#[test]
#[allow(clippy::too_many_lines)]
fn apply_handles_text_and_retime_combined_and_separate_in_both_orders() {
    if !have_mkvmerge() || !have_ffmpeg() {
        return;
    }

    let cases = [
        ("combined", 400_i64, false, false),
        ("text_then_retime", 400_i64, true, false),
        // >5 s shift proves `Timing::Retimed` exact lookup rather than ±5 s external fallback.
        ("retime_then_text", 7_000_i64, false, true),
    ];

    for (label, shift_ms, text_first, retime_first) in cases {
        let env = Env::new();
        let work = tempfile::tempdir().unwrap();
        let cues = [
            (1_000_i64, 2_500_i64, "<i>Teh cat</i> ran quickly"),
            (4_000, 5_500, "echo foxtrot golf hotel"),
            (7_000, 8_500, "india juliet kilo lima"),
            (10_000, 11_500, "mike november oscar papa"),
            (13_000, 14_500, "quebec romeo sierra tango"),
        ];
        let (mkv, payload) = build_paired_mkv(work.path(), label, None, &cues, shift_ms);
        let asr_script = write_asr_script(work.path(), "asr.sh", &payload, None);
        let llm_script = script(
            work.path(),
            "llm.sh",
            "printf 'L1\\tThe cat ran quickly\\ttypo\\n'\n",
        );
        env.write_config(&format!(
            "[llm.local]\ncommand = \"'{}'\"\n\n[asr]\nenabled = true\ncommand = \"'{}' \\\"$@\\\"\"\n",
            llm_script.display(),
            asr_script.display()
        ));

        let scan_out = env.run(&["scan", "--no-tui", "--llm", "local", mkv.to_str().unwrap()]);
        assert!(
            scan_out.status.success(),
            "{label} scan stderr: {}",
            String::from_utf8_lossy(&scan_out.stderr)
        );

        let mut db = env.store();
        let run = db.run_view(&db.newest_scan().unwrap().unwrap()).unwrap();
        let text_id = run
            .findings
            .iter()
            .find(|f| f.retime.is_none() && f.timing.is_none())
            .expect("LLM typo finding")
            .id;
        let retime_id = run
            .findings
            .iter()
            .find(|f| f.retime.is_some())
            .expect("ASR retime finding")
            .id;

        if text_first {
            accept_findings(&mut db, &[text_id]);
            let a1 = env.run(&["apply", "--no-backup"]);
            assert!(
                a1.status.success(),
                "{label} a1: {}",
                String::from_utf8_lossy(&a1.stderr)
            );
            accept_findings(&mut db, &[retime_id]);
            let a2 = env.run(&["apply", "--no-backup"]);
            assert!(
                a2.status.success(),
                "{label} a2: {}",
                String::from_utf8_lossy(&a2.stderr)
            );
        } else if retime_first {
            accept_findings(&mut db, &[retime_id]);
            let a1 = env.run(&["apply", "--no-backup"]);
            assert!(
                a1.status.success(),
                "{label} a1: {}",
                String::from_utf8_lossy(&a1.stderr)
            );
            accept_findings(&mut db, &[text_id]);
            let a2 = env.run(&["apply", "--no-backup"]);
            assert!(
                a2.status.success(),
                "{label} a2: {}",
                String::from_utf8_lossy(&a2.stderr)
            );
        } else {
            accept_findings(&mut db, &[text_id, retime_id]);
            let a1 = env.run(&["apply", "--no-backup"]);
            assert!(
                a1.status.success(),
                "{label} a1: {}",
                String::from_utf8_lossy(&a1.stderr)
            );
            let s1 = String::from_utf8_lossy(&a1.stdout);
            assert!(s1.contains("applied 2"), "{label}: {s1}");
            assert!(s1.contains("1 remuxed"), "{label}: {s1}");
        }

        let after = read_srt_track(&mkv, 1);
        assert_eq!(after[0].0, 1_000 + shift_ms, "{label}: {after:?}");
        assert_eq!(
            after[0].2, "<i>The cat</i> ran quickly",
            "{label}: {after:?}"
        );

        let idempotent = env.run(&["apply", "--no-backup"]);
        assert!(
            idempotent.status.success(),
            "{label} idempotent: {}",
            String::from_utf8_lossy(&idempotent.stderr)
        );
        let out = String::from_utf8_lossy(&idempotent.stdout);
        assert!(out.contains("already applied 2"), "{label}: {out}");
        assert!(out.contains("0 remuxed"), "{label}: {out}");
    }
}

#[test]
#[allow(clippy::too_many_lines)]
fn apply_refuses_frame_shift_and_asr_retime_conflict_on_same_track() {
    if !have_mkvmerge() || !have_ffmpeg() {
        return;
    }
    let env = Env::new();
    let work = tempfile::tempdir().unwrap();

    let cues = [
        (1_000_i64, 2_500_i64, "alpha bravo charlie delta"),
        (4_000, 5_500, "echo foxtrot golf hotel"),
        (7_000, 8_500, "india juliet kilo lima"),
        (10_000, 11_500, "mike november oscar papa"),
        (13_000, 14_500, "quebec romeo sierra tango"),
    ];
    let (mkv, payload) = build_paired_mkv(work.path(), "conflict", None, &cues, 400);
    let asr_script = write_asr_script(work.path(), "asr.sh", &payload, None);
    env.write_config(&format!(
        "[asr]\ncommand = \"'{}' \\\"$@\\\"\"\n",
        asr_script.display()
    ));

    let scan_out = env.run(&["scan", "--no-tui", "--asr-only", mkv.to_str().unwrap()]);
    assert!(
        scan_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&scan_out.stderr)
    );

    let mut db = env.store();
    let scan = db.newest_scan().unwrap().unwrap();
    let run = db.run_view(&scan).unwrap();
    let retime_id = run.findings[0].id;
    let file_str = run.files[0].path.clone();
    let (size, mtime) = subcheck_core::scan::file_stamp(&mkv).unwrap();
    let timing_finding = Finding {
        id: 0,
        file: file_str.clone(),
        style: String::new(),
        original: "0:00:01.00".into(),
        suggestion: "0:00:01.04".into(),
        reason: "frame shift".into(),
        source: "timing".into(),
        occurrences: vec![],
        before: vec![],
        after: vec![],
        timing: Some(TimingFix {
            track: 1,
            frame_ns: 40_000_000,
            stretches: vec![FixStretch {
                from_ms: None,
                to_ms: None,
                frames: 1,
                first: Some(LineRef {
                    start_ms: 1_000,
                    end_ms: 2_500,
                    raw: "alpha bravo charlie delta".into(),
                }),
                last: None,
                frame_ms: None,
            }],
            unshifted: vec![],
            scope: None,
            basis: Basis::Cuts {
                times: 1,
                agreeing: 1,
                windows: 1,
            },
        }),
        retime: None,
    };
    let saved = db
        .save(
            &store::Attempt {
                scan: scan.id,
                path: &file_str,
                size,
                mtime,
                tracks: &[],
                truncated: None,
                at: jiff::Timestamp::now(),
            },
            vec![store::Made {
                with: store::CheckedWith {
                    check: Check::Timing,
                    backend: String::new(),
                    langs: vec!["eng".into()],
                    prompt_version: 0,
                },
                lines: 0,
                findings: vec![timing_finding],
            }],
        )
        .unwrap();
    let timing_id = saved.findings[0].id;
    accept_findings(&mut db, &[retime_id, timing_id]);

    let dry = env.run(&["apply", "--dry-run"]);
    assert!(
        dry.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&dry.stderr)
    );
    let stdout = String::from_utf8_lossy(&dry.stdout);
    let conflict_msg = "by hand: both frame-shift timing and ASR retime accepted on track 1";
    assert_eq!(
        stdout.matches(conflict_msg).count(),
        2,
        "expected conflict message on both findings:\n{stdout}"
    );
    assert!(stdout.contains("by hand 2"), "{stdout}");
    assert!(stdout.contains("0 remuxed"), "{stdout}");
}
