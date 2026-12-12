//! End-to-end CLI tests for `subcheck asr fetch-models`.

use std::ffi::OsStr;
use std::fs;
use std::path::Path;
use std::process::{Command, Output};

use subcheck_cli::asr_models::{SILERO_VAD, WHISPER_SMALL_EN, resolve_dest_dir};
use tempfile::tempdir;

fn run_subcheck(args: impl IntoIterator<Item = impl AsRef<OsStr>>) -> Output {
    Command::new(env!("CARGO_BIN_EXE_subcheck"))
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn asr_help_lists_fetch_models() {
    let out = run_subcheck(["asr", "--help"]);
    assert_eq!(out.status.code(), Some(0));
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("fetch-models"), "{stdout}");

    let out = run_subcheck(["asr", "fetch-models", "--help"]);
    assert_eq!(out.status.code(), Some(0));
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("--dir"), "{stdout}");
    assert!(stdout.contains("--vad-only"), "{stdout}");
    assert!(stdout.contains("--force"), "{stdout}");
}

#[test]
fn fetch_models_rejects_corrupt_existing_file_without_force() {
    let dir = tempdir().unwrap();
    let model_path = dir.path().join(WHISPER_SMALL_EN.filename);
    fs::write(&model_path, b"not a valid model").unwrap();

    let out = run_subcheck([
        OsStr::new("asr"),
        OsStr::new("fetch-models"),
        OsStr::new("--dir"),
        dir.path().as_os_str(),
    ]);
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(String::from_utf8_lossy(&out.stdout), "");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains(WHISPER_SMALL_EN.filename), "{stderr}");
    assert!(stderr.contains("--force"), "{stderr}");
    assert_eq!(fs::read(&model_path).unwrap(), b"not a valid model");
}

#[test]
fn fetch_models_vad_only_ignores_whisper_and_checks_vad_file() {
    let dir = tempdir().unwrap();
    fs::write(
        dir.path().join(WHISPER_SMALL_EN.filename),
        b"corrupt whisper",
    )
    .unwrap();
    fs::write(dir.path().join(SILERO_VAD.filename), b"corrupt vad").unwrap();

    let out = run_subcheck([
        OsStr::new("asr"),
        OsStr::new("fetch-models"),
        OsStr::new("--dir"),
        dir.path().as_os_str(),
        OsStr::new("--vad-only"),
    ]);
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(String::from_utf8_lossy(&out.stdout), "");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains(SILERO_VAD.filename), "{stderr}");
    assert!(!stderr.contains(WHISPER_SMALL_EN.filename), "{stderr}");
}

#[test]
fn fetch_models_rejects_dir_pointing_to_regular_file() {
    let dir = tempdir().unwrap();
    let file = dir.path().join("not-a-dir");
    fs::write(&file, b"hello").unwrap();

    let out = run_subcheck([
        OsStr::new("asr"),
        OsStr::new("fetch-models"),
        OsStr::new("--dir"),
        file.as_os_str(),
    ]);
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(String::from_utf8_lossy(&out.stdout), "");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("regular file"), "{stderr}");
}

#[test]
fn fetch_models_errors_when_home_unset_and_no_dir() {
    let out = Command::new(env!("CARGO_BIN_EXE_subcheck"))
        .args(["asr", "fetch-models"])
        .env_remove("HOME")
        .env_remove("XDG_DATA_HOME")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(String::from_utf8_lossy(&out.stdout), "");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("HOME"), "{stderr}");
}

#[test]
fn fetch_models_resolves_relative_dir_to_absolute_for_snippet() {
    let resolved = resolve_dest_dir(Some(Path::new("relative-models"))).unwrap();
    assert!(resolved.is_absolute(), "{resolved:?}");
    assert!(resolved.ends_with("relative-models"), "{resolved:?}");

    let dir = tempdir().unwrap();
    let file = dir.path().join("file.bin");
    fs::write(&file, b"data").unwrap();
    let err = resolve_dest_dir(Some(&file)).unwrap_err();
    assert!(err.contains("regular file"), "{err}");
}
