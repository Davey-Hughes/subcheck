//! `subcheck export` and `subcheck import` end to end: a scan's record taken from one database to
//! another, each test with databases in a temporary directory of its own.

use subcheck_core::test_support as common;

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use common::fixture;

fn subcheck(db: &Path, args: &[&str]) -> Output {
    let home = db.parent().unwrap();
    Command::new(env!("CARGO_BIN_EXE_subcheck"))
        .args(args)
        .env("XDG_STATE_HOME", home)
        .env("SUBCHECK_CONFIG", home.join("config.toml"))
        .env("SUBCHECK_DB", db)
        .output()
        .unwrap()
}

/// Stdout of a run that must succeed.
fn ran(db: &Path, args: &[&str]) -> String {
    let out = subcheck(db, args);
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{args:?}: {err}");
    String::from_utf8(out.stdout).unwrap()
}

/// A folder under `dir` with typos.mkv as `E01.mkv`, scanned into the database it is beside, and
/// what that database exports.
fn scanned(dir: &Path) -> (PathBuf, PathBuf) {
    let show = dir.join("there/Show");
    std::fs::create_dir_all(&show).unwrap();
    std::fs::copy(fixture("typos.mkv"), show.join("E01.mkv")).unwrap();
    let db = dir.join("there.db");
    let fake = format!("'{}'", common::fake_llm().display());
    let show_arg = show.to_str().unwrap();
    ran(&db, &["scan", "--no-tui", "--llm-cmd", &fake, show_arg]);
    let file = dir.join("exported.db");
    let said = ran(&db, &["export", file.to_str().unwrap()]);
    assert_eq!(said, format!("wrote {}\n", file.display()));
    (show, file)
}

#[test]
fn an_export_imports_into_another_database_once() {
    let dir = tempfile::tempdir().unwrap();
    let (show, file) = scanned(dir.path());
    let (here, file) = (dir.path().join("here.db"), file.to_str().unwrap());
    let show = show.to_str().unwrap();
    assert_eq!(
        ran(&here, &["import", file]),
        "imported 1 file: 2 new findings, 0 decided anew\n"
    );
    let there = dir.path().join("there.db");
    assert_eq!(ran(&here, &["list", show]), ran(&there, &["list", show]));
    assert_eq!(
        ran(&here, &["import", file]),
        "imported 1 file: 0 new findings, 0 decided anew\n"
    );
}

#[test]
fn a_file_elsewhere_is_found_under_the_paths_given_and_else_left_out() {
    let dir = tempfile::tempdir().unwrap();
    let (show, file) = scanned(dir.path());
    let moved = dir.path().join("here/Show");
    std::fs::create_dir_all(moved.parent().unwrap()).unwrap();
    std::fs::rename(&show, &moved).unwrap();
    let (here, file) = (dir.path().join("here.db"), file.to_str().unwrap());

    let out = subcheck(&here, &["import", file]);
    assert!(out.status.success());
    let left = String::from_utf8(out.stderr).unwrap();
    let there = show.join("E01.mkv");
    assert!(
        left.contains(&format!("left out {}: it is not here", there.display())),
        "{left}"
    );

    let said = ran(&here, &["import", file, moved.to_str().unwrap()]);
    let now = moved.join("E01.mkv");
    assert_eq!(
        said,
        format!(
            "{} is {}\nimported 1 file: 2 new findings, 0 decided anew\n",
            there.display(),
            now.display()
        )
    );
    let listed = ran(&here, &["list", moved.to_str().unwrap()]);
    assert!(listed.contains("before"), "{listed}");
}

#[test]
fn an_export_overwrites_nothing_and_an_import_needs_a_database() {
    let dir = tempfile::tempdir().unwrap();
    let (_, file) = scanned(dir.path());
    let there = dir.path().join("there.db");
    let before = std::fs::read(&file).unwrap();
    let again = subcheck(&there, &["export", file.to_str().unwrap()]);
    assert!(!again.status.success());
    assert_eq!(std::fs::read(&file).unwrap(), before);

    let junk = dir.path().join("junk.db");
    std::fs::write(&junk, "not a database").unwrap();
    for from in [junk, dir.path().join("missing.db")] {
        let out = subcheck(&there, &["import", from.to_str().unwrap()]);
        assert!(!out.status.success(), "{}", from.display());
    }
    assert!(!dir.path().join("missing.db").exists());
}

#[test]
fn an_imported_run_never_runs_the_command_it_names() {
    let dir = tempfile::tempdir().unwrap();
    let (show, file) = scanned(dir.path());
    let ran_it = dir.path().join("ran");
    let conn = rusqlite::Connection::open(&file).unwrap();
    let command = format!("cmd:touch '{}'; cat", ran_it.display());
    conn.execute("UPDATE scans SET backend = ?1", [&command])
        .unwrap();
    let name: String = conn
        .query_row("SELECT name FROM scans", [], |r| r.get(0))
        .unwrap();
    drop(conn);
    let here = dir.path().join("here.db");
    ran(&here, &["import", file.to_str().unwrap()]);
    let show = show.to_str().unwrap();
    let resume = ["scan", "--no-tui", "--run", &name, "--force", show];
    let out = subcheck(&here, &resume);
    let err = String::from_utf8(out.stderr).unwrap();
    assert!(!ran_it.exists(), "the command ran: {err}");
    assert!(!out.status.success(), "{err}");
    assert!(
        err.contains(&format!("run {name} came by import")) && err.contains("--llm-cmd"),
        "{err}"
    );

    // Taken on to a third computer, it still names none; and given a command, the run goes on
    // with that.
    let (again, third) = (dir.path().join("again.db"), dir.path().join("third.db"));
    ran(&here, &["export", again.to_str().unwrap()]);
    ran(&third, &["import", again.to_str().unwrap()]);
    assert!(!subcheck(&third, &resume).status.success());
    assert!(!ran_it.exists());
    let fake = format!("'{}'", common::fake_llm().display());
    let mut given = resume.to_vec();
    given.extend(["--llm-cmd", &fake]);
    ran(&third, &given);
    assert!(!ran_it.exists());
}

#[test]
fn an_export_that_fails_leaves_nothing_and_can_be_made_again() {
    let dir = tempfile::tempdir().unwrap();
    scanned(dir.path());
    let there = dir.path().join("there.db");
    let to = dir.path().join("out/records.db");
    std::fs::create_dir(to.parent().unwrap()).unwrap();
    // Room for the index of the log SQLite keeps beside a database (32 KiB), not for a copy.
    let out = Command::new("sh")
        .args([
            "-c",
            "trap '' XFSZ; ulimit -f 64; exec \"$0\" export \"$1\"",
        ])
        .arg(env!("CARGO_BIN_EXE_subcheck"))
        .arg(&to)
        .env("SUBCHECK_DB", &there)
        // The limit would cut short the profile a coverage run has it write, beside the others.
        .env("LLVM_PROFILE_FILE", dir.path().join("cut.profraw"))
        .output()
        .unwrap();
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success());
    assert!(err.contains(&format!("writing {}", to.display())), "{err}");
    let beside = std::fs::read_dir(to.parent().unwrap()).unwrap().count();
    assert_eq!(beside, 0);
    ran(&there, &["export", to.to_str().unwrap()]);
    let beside = std::fs::read_dir(to.parent().unwrap()).unwrap().count();
    assert_eq!((to.exists(), beside), (true, 1));
}

#[test]
fn an_export_goes_to_the_file_named_whatever_sqlite_makes_of_the_name() {
    let dir = tempfile::tempdir().unwrap();
    scanned(dir.path());
    for name in [":memory:", "file:odd.db?mode=memory"] {
        let out = Command::new(env!("CARGO_BIN_EXE_subcheck"))
            .args(["export", name])
            .current_dir(dir.path())
            .env("SUBCHECK_DB", dir.path().join("there.db"))
            .output()
            .unwrap();
        assert!(out.status.success());
        assert!(dir.path().join(name).exists(), "{name}");
    }
}

#[test]
fn a_folder_that_cannot_be_read_is_named_as_such() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let (show, file) = scanned(dir.path());
    let locked = dir.path().join("locked");
    std::fs::rename(show.parent().unwrap(), &locked).unwrap();
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
    // Root reads it all the same.
    let readable = std::fs::read_dir(&locked).is_ok();
    let here = dir.path().join("here.db");
    let paths = [file.to_str().unwrap(), locked.to_str().unwrap()];
    let out = subcheck(&here, &["import", paths[0], paths[1]]);
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o700)).unwrap();
    if readable {
        return;
    }
    let err = String::from_utf8(out.stderr).unwrap();
    assert!(
        err.contains(&format!("warning: {}: skipped: ", locked.display())),
        "{err}"
    );
    assert!(!err.contains("name the folder"), "{err}");
}

#[test]
fn a_file_left_out_says_why() {
    let dir = tempfile::tempdir().unwrap();
    let (show, file) = scanned(dir.path());
    let here = dir.path().join("here.db");
    let file = file.to_str().unwrap();
    let episode = show.join("E01.mkv");
    // Two copies of it here, neither at its path.
    for copy in ["a/Show", "b/Show"] {
        let copy = dir.path().join("copies").join(copy);
        std::fs::create_dir_all(&copy).unwrap();
        std::fs::copy(&episode, copy.join("E01.mkv")).unwrap();
    }
    std::fs::remove_file(&episode).unwrap();
    let copies = dir.path().join("copies");
    let out = subcheck(&here, &["import", file, copies.to_str().unwrap()]);
    let err = String::from_utf8(out.stderr).unwrap();
    let left = format!("left out {}: ", episode.display());
    assert!(
        err.contains(&format!("{left}more than one file here could be it")),
        "{err}"
    );
    assert!(!err.contains("name the folder"), "{err}");
    // Another file at its path.
    std::fs::write(&episode, "another").unwrap();
    let out = subcheck(&here, &["import", file]);
    let err = String::from_utf8(out.stderr).unwrap();
    assert!(
        err.contains(&format!(
            "{left}a file of its name is here with another size"
        )),
        "{err}"
    );
}

#[test]
fn a_file_of_its_name_in_another_show_leaves_the_advice_to_name_the_folder() {
    let dir = tempfile::tempdir().unwrap();
    let (show, file) = scanned(dir.path());
    let (here, file) = (dir.path().join("here.db"), file.to_str().unwrap());
    let other = dir.path().join("here/Other Show");
    std::fs::create_dir_all(&other).unwrap();
    std::fs::copy(fixture("srt.mkv"), other.join("E01.mkv")).unwrap();
    let fake = format!("'{}'", common::fake_llm().display());
    let other = other.to_str().unwrap();
    ran(&here, &["scan", "--no-tui", "--llm-cmd", &fake, other]);
    let episode = show.join("E01.mkv");
    let advice = |at_its_path: bool| {
        let out = subcheck(&here, &["import", file]);
        let err = String::from_utf8(out.stderr).unwrap();
        assert!(err.contains("is here with another size"), "{err}");
        assert_eq!(err.contains("name the folder"), !at_its_path, "{err}");
    };
    std::fs::remove_file(&episode).unwrap();
    advice(false);
    std::fs::write(&episode, "another").unwrap();
    advice(true);
}

#[test]
fn what_a_terminal_would_act_on_is_written_out() {
    let dir = tempfile::tempdir().unwrap();
    let show = dir.path().join("there/Show\u{1b}[2J");
    std::fs::create_dir_all(&show).unwrap();
    std::fs::copy(fixture("typos.mkv"), show.join("E01.mkv")).unwrap();
    let there = dir.path().join("there.db");
    let fake = format!("'{}'", common::fake_llm().display());
    let show_arg = show.to_str().unwrap();
    let scan = ["scan", "--no-tui", "--llm-cmd", &fake, show_arg];
    let out = subcheck(&there, &scan);
    assert!(out.status.success());
    let file = dir.path().join("exported.db");
    let file = file.to_str().unwrap();
    ran(&there, &["export", file]);
    // Sets the clipboard, in most terminals.
    let conn = rusqlite::Connection::open(file).unwrap();
    let clipboard = "\u{1b}]52;c;eA==\u{7}";
    conn.execute("UPDATE findings SET reason = ?1", [clipboard])
        .unwrap();
    drop(conn);
    let here = dir.path().join("here.db");
    let mut said = vec![out, subcheck(&here, &["import", file])];
    let listed = subcheck(&here, &["list", "--mpv", show_arg]);
    let text = String::from_utf8_lossy(&listed.stdout).into_owned();
    assert!(text.contains(r"why: \u{1b}]52;c;eA==\u{7}"), "{text}");
    assert!(text.contains(r"Show\u{1b}[2J/E01.mkv"), "{text}");
    said.push(listed);
    for args in [
        &[
            "scan",
            "--no-tui",
            "--force",
            "--llm-cmd",
            "false",
            show_arg,
        ][..],
        &["scan", "--dry-run", "--force", show_arg],
        &["timing", show_arg],
        &["apply", "--dry-run", show_arg],
        &["list", "/none\u{1b}[2J"],
        // Left out, as it is not here any more.
        &["import", file],
    ] {
        if args[0] == "import" {
            std::fs::remove_file(show.join("E01.mkv")).unwrap();
        }
        let db = dir.path().join(if args[0] == "import" {
            "third.db"
        } else {
            "here.db"
        });
        said.push(subcheck(&db, args));
    }
    for (n, out) in said.iter().enumerate() {
        let text = [&out.stdout[..], &out.stderr].concat();
        assert!(!text.is_empty(), "{n}");
        assert!(
            !text.contains(&0x1b),
            "{n}: {}",
            String::from_utf8_lossy(&text)
        );
    }
}

#[test]
fn an_import_names_what_it_left_out_though_nobody_reads_its_stdout() {
    let dir = tempfile::tempdir().unwrap();
    let (show, file) = scanned(dir.path());
    std::fs::remove_file(show.join("E01.mkv")).unwrap();
    let (reader, writer) = std::io::pipe().unwrap();
    drop(reader);
    let out = Command::new(env!("CARGO_BIN_EXE_subcheck"))
        .arg("import")
        .arg(&file)
        .env("SUBCHECK_DB", dir.path().join("here.db"))
        .stdout(writer)
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap()
        .wait_with_output()
        .unwrap();
    let err = String::from_utf8(out.stderr).unwrap();
    assert!(out.status.success(), "{err}");
    assert!(err.contains("it is not here"), "{err}");
}
