//! A scan run by review's screen (`review::jobs::scan`), its messages fed to the model as the
//! screen's loop feeds them: findings join the list as each file is done and a file checked again
//! keeps its findings until then, and rows decided before a file's findings arrive pass their
//! decisions on, to the store too. And `scan --no-tui`, which keeps to the log.

use subcheck_core::test_support as common;

use std::collections::{HashMap, VecDeque};
use std::path::Path;
use std::process::{Command, Output};
use std::sync::mpsc;
use std::time::Duration;

use common::fixture;
use crossterm::event::KeyCode;
use subcheck_cli::mpv::Player;
use subcheck_cli::tui::run_effect;
use subcheck_cli::tui::screen::{self, Msg, Screen};
use subcheck_core::llm::Backend;
use subcheck_core::review::jobs;
use subcheck_core::review::model::Review;
use subcheck_core::review::progress::{Scan, Stage};
use subcheck_core::review::runner::{Runner, opening};
use subcheck_core::review::update::Input;
use subcheck_core::scan::{self, Event, Planned};
use subcheck_core::store::{Decision, Selector, State, Store};

/// The loop's inner part: a message, then every effect it leads to, run for real.
fn send(m: &mut Review, s: &mut Screen, msg: Msg, runner: &mut Runner<Msg>, player: &mut Player) {
    let now = jiff::Timestamp::now();
    let mut queue: VecDeque<_> = screen::update(m, s, msg, now).into();
    while let Some(effect) = queue.pop_front() {
        if let Some(input) = run_effect(effect, runner, player) {
            queue.extend(screen::update(m, s, input.into(), now));
        }
    }
}

/// A runner writing through a connection of its own to `store`'s database, which each test reads
/// back through `store`, its jobs sending to `tx`.
fn runner_on(store: &Store, tx: &mpsc::Sender<Msg>) -> Runner<Msg> {
    // Where apply would write its tracks: no test here starts apply, so nothing goes there. And
    // the settings file a recheck reads: none is there, which reads as one with no entries, so the
    // developer's own is never read.
    Runner::new(store.reopen().unwrap(), "/no-state".into(), tx.clone())
        .with_settings_at("/no-settings/config.toml".into())
}

/// A database of its own, in a directory that goes with it.
fn store() -> (tempfile::TempDir, Store) {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open_at(&dir.path().join("subcheck.db")).unwrap();
    (dir, store)
}

#[test]
fn a_scan_on_the_screen_fills_the_list_and_passes_decisions_on() {
    let (_db, mut store) = store();
    let dir = tempfile::tempdir().unwrap();
    let (e01, e02) = (
        dir.path().join("Show - E01.mkv"),
        dir.path().join("Show - E02.mkv"),
    );
    for f in [&e01, &e02] {
        std::fs::copy(fixture("typos.mkv"), f).unwrap();
    }
    let fake = common::fake_llm();
    let backend = Backend::shell(&format!("'{}'", fake.display()));
    let opts = scan::Options {
        chunk_lines: None,
        backend,
        jobs: 1,
        langs: vec![scan::DEFAULT_LANG.to_string()],
        force: false,
        verbose: false,
        into: None,
        asr: None,
    };
    let Planned::Scan(plan) = scan::plan(
        &[dir.path().to_path_buf()],
        &opts,
        &mut store,
        &mut std::io::sink(),
    )
    .unwrap() else {
        panic!("nothing to check");
    };
    let name = plan.scan().name.clone();
    let mut model = Review::new(opening(&store, &plan).unwrap(), HashMap::new());
    let mut screen = Screen::default();
    let mut player = Player::new(dir.path().join("no-mpv"), dir.path().join("mpv.sock"));
    let (tx, rx) = mpsc::channel();
    let mut runner = runner_on(&store, &tx);
    jobs::scan(plan, opts, store.reopen().unwrap(), tx.clone()).unwrap();

    let mut accepted = false;
    loop {
        let msg = rx
            .recv_timeout(Duration::from_mins(1))
            .expect("the scan goes on");
        let ended = matches!(msg, Msg::Input(Input::ScanEnded(_)));
        let e01_done =
            matches!(&msg, Msg::Input(Input::Scan(Event::Finished { path, .. })) if *path == e01);
        send(&mut model, &mut screen, msg, &mut runner, &mut player);
        if e01_done {
            // E01's two findings are rows of their own: accept both before E02's arrive (they may
            // be in the channel already, behind this one). E01's alone so far: were E02's here too,
            // there would be no late join to see.
            assert_eq!(model.run.findings.len(), 2);
            assert_eq!(model.rows.len(), 2);
            model.selected = 0;
            for _ in 0..2 {
                send(
                    &mut model,
                    &mut screen,
                    Msg::Key(KeyCode::Char('a')),
                    &mut runner,
                    &mut player,
                );
            }
            accepted = true;
        }
        if ended {
            break;
        }
    }
    assert!(accepted);
    // E02's findings joined E01's rows and took their decisions.
    assert_eq!(model.run.findings.len(), 4);
    assert!(model.rows.iter().all(|r| r.members.len() == 2));
    let run = store.view(&Selector::Run(name)).unwrap();
    assert_eq!(run.findings.len(), 4);
    assert!(
        run.findings
            .iter()
            .all(|f| run.state_of(f.id) == State::Accepted)
    );
    let stages: Vec<&Stage> = model.progress.files.iter().map(|f| &f.stage).collect();
    assert_eq!(stages, [&Stage::Done { findings: 2 }; 2]);
    assert!(matches!(
        &model.progress.scan,
        Scan::Ended(jobs::JobEnd::Done(s)) if s.findings == 4
    ));
}

#[test]
fn a_file_whose_llm_check_stands_shows_the_timing_check_alone() {
    let (_db, mut store) = store();
    let (_dir, file) = common::copied("timing.mkv");
    let fake = common::fake_llm();
    let options = |into| {
        let backend = Backend::shell(&format!("'{}'", fake.display()));
        scan::Options {
            chunk_lines: None,
            backend,
            jobs: 1,
            langs: vec![scan::DEFAULT_LANG.to_string()],
            force: false,
            verbose: false,
            into,
            asr: None,
        }
    };
    let plan = |store: &mut Store, opts: &scan::Options| {
        let planned = scan::plan(
            std::slice::from_ref(&file),
            opts,
            store,
            &mut std::io::sink(),
        );
        match planned.unwrap() {
            Planned::Scan(plan) => plan,
            Planned::Nothing(_) => panic!("nothing to check"),
        }
    };
    let opts = options(None);
    let first = plan(&mut store, &opts);
    let name = first.scan().name.clone();
    scan::execute(first, &opts, &mut store, &mut std::io::sink(), &|_| {}).unwrap();
    // The timing check as rules of a later version would leave it: no longer fresh.
    rusqlite::Connection::open(store.path())
        .unwrap()
        .execute("UPDATE checks SET version = 0 WHERE kind = 'timing'", [])
        .unwrap();

    // `--run` makes the timing check again, on the screen.
    let opts = options(Some(name));
    let adding = plan(&mut store, &opts);
    assert_eq!(adding.todo()[0].1, [subcheck_core::store::Check::Timing]);
    let mut model = Review::new(opening(&store, &adding).unwrap(), HashMap::new());
    let mut screen = Screen::default();
    assert_eq!(
        model.run.findings.len(),
        2,
        "its earlier timing findings, until the new ones are saved"
    );
    let dir = tempfile::tempdir().unwrap();
    let mut player = Player::new(dir.path().join("no-mpv"), dir.path().join("mpv.sock"));
    let (tx, rx) = mpsc::channel();
    let mut runner = runner_on(&store, &tx);
    jobs::scan(adding, opts, store.reopen().unwrap(), tx.clone()).unwrap();
    loop {
        let msg = rx
            .recv_timeout(Duration::from_mins(1))
            .expect("the scan goes on");
        let ended = matches!(msg, Msg::Input(Input::ScanEnded(_)));
        send(&mut model, &mut screen, msg, &mut runner, &mut player);
        if ended {
            break;
        }
    }
    let labels: Vec<String> = model.progress.files.iter().map(|f| f.label('⠙')).collect();
    assert_eq!(labels, ["✓ timing only · 2 findings"]);
    assert_eq!(model.run.findings.len(), 2);
}

#[test]
fn a_skipped_files_findings_are_on_the_screen_from_the_start() {
    let (_db, mut store) = store();
    let dir = tempfile::tempdir().unwrap();
    let (e01, e02) = (
        dir.path().join("Show - E01.mkv"),
        dir.path().join("Show - E02.mkv"),
    );
    std::fs::copy(fixture("typos.mkv"), &e01).unwrap();
    let fake = common::fake_llm();
    let opts = || {
        let backend = Backend::shell(&format!("'{}'", fake.display()));
        scan::Options {
            chunk_lines: None,
            backend,
            jobs: 1,
            langs: vec![scan::DEFAULT_LANG.to_string()],
            force: false,
            verbose: false,
            into: None,
            asr: None,
        }
    };
    let plan = |store: &mut Store, opts: &scan::Options| {
        let planned = scan::plan(
            &[dir.path().to_path_buf()],
            opts,
            store,
            &mut std::io::sink(),
        );
        match planned.unwrap() {
            Planned::Scan(plan) => plan,
            Planned::Nothing(_) => panic!("nothing to check"),
        }
    };
    let first_opts = opts();
    let first = plan(&mut store, &first_opts);
    scan::execute(
        first,
        &first_opts,
        &mut store,
        &mut std::io::sink(),
        &|_| {},
    )
    .unwrap();

    // A second file joins; E01 is unchanged, so this scan skips it and checks E02 alone.
    std::fs::copy(fixture("typos.mkv"), &e02).unwrap();
    let second_opts = opts();
    let second = plan(&mut store, &second_opts);
    let todo: Vec<&Path> = second.todo().iter().map(|(p, _)| p.as_path()).collect();
    assert_eq!(todo, [e02.as_path()]);
    let run = opening(&store, &second).unwrap();
    assert_eq!(run.findings.len(), 2, "E01's findings, before any event");
    assert!(run.findings.iter().all(|f| Path::new(&f.file) == e01));
}

/// `subcheck scan` as a process, stdout and stderr pipes, with core/tests/fake-llm.sh as its LLM,
/// `state` as XDG_STATE_HOME, `state/subcheck.db` as SUBCHECK_DB and `state/config.toml`, never
/// written, as SUBCHECK_CONFIG, so the developer's own settings file is not read.
fn scan_cli(state: &Path, args: &[&str]) -> Output {
    let fake = common::fake_llm();
    Command::new(env!("CARGO_BIN_EXE_subcheck"))
        .arg("scan")
        .args(args)
        .arg("--llm-cmd")
        .arg(format!("'{}'", fake.display()))
        .env("XDG_STATE_HOME", state)
        .env("SUBCHECK_DB", state.join("subcheck.db"))
        .env("SUBCHECK_CONFIG", state.join("config.toml"))
        .output()
        .unwrap()
}

#[test]
fn no_tui_prints_the_log_a_scan_on_a_pipe_prints() {
    let dir = tempfile::tempdir().unwrap();
    for ep in ["E01", "E02"] {
        let to = dir.path().join(format!("Show - {ep}.mkv"));
        std::fs::copy(fixture("typos.mkv"), to).unwrap();
    }
    let arg = dir.path().to_string_lossy().into_owned();
    // Each in a state directory of its own, so neither finds the files checked already: the run's
    // name, the time it started, is all that may differ.
    let scanned = |extra: &[&str]| {
        let state = tempfile::tempdir().unwrap();
        let mut args = vec![arg.as_str()];
        args.extend(extra);
        let out = scan_cli(state.path(), &args);
        let db = Store::open_at(&state.path().join("subcheck.db")).unwrap();
        let name = db.view(&Selector::Newest).unwrap().name;
        let text = |b: Vec<u8>| String::from_utf8(b).unwrap().replace(&name, "<run>");
        (out.status.code(), text(out.stdout), text(out.stderr))
    };
    let piped = scanned(&[]);
    assert_eq!(scanned(&["--no-tui"]), piped);
    let (code, out, err) = piped;
    assert_eq!((code, out.as_str()), (Some(0), ""));
    assert_eq!(
        err,
        "[1/2] Show - E01.mkv: 4 lines, 2 findings\n\
         [2/2] Show - E02.mkv: 4 lines, 2 findings\n\
         run <run>: 2 files, 2 checked, 0 failed, 0 unchanged since an earlier scan; 4 findings\n\
         Review them with: subcheck review <run> (or print them: subcheck list <run>)\n"
    );
}

fn fake_llm() -> Backend {
    let fake = common::fake_llm();
    Backend::shell(&format!("'{}'", fake.display()))
}

fn options(backend: Backend, force: bool) -> scan::Options {
    scan::Options {
        chunk_lines: None,
        backend,
        jobs: 1,
        langs: vec![scan::DEFAULT_LANG.to_string()],
        force,
        verbose: false,
        into: None,
        asr: None,
    }
}

/// `file` scanned with core/tests/fake-llm.sh to the end, and its first finding
/// rejected: that finding.
fn scanned_and_rejected(store: &mut Store, file: &Path) -> subcheck_core::store::Finding {
    let opts = options(fake_llm(), false);
    let Planned::Scan(plan) =
        scan::plan(&[file.to_path_buf()], &opts, store, &mut std::io::sink()).unwrap()
    else {
        panic!("nothing to check");
    };
    let name = plan.scan().name.clone();
    scan::execute(plan, &opts, store, &mut std::io::sink(), &|_| {}).unwrap();
    let first = store.view(&Selector::Run(name)).unwrap().findings.remove(0);
    store
        .decide(&[Decision {
            finding: first.id,
            state: State::Rejected,
            edited: None,
            layout: None,
            at: jiff::Timestamp::now(),
            retime_skipped: Vec::new(),
        }])
        .unwrap();
    first
}

/// `file` checked again (`--force`) on the screen, from `opening` to the scan's end, with
/// `before_job` run between planning and starting it: the model, and the IDs it opened with.
fn checked_again(
    store: &mut Store,
    file: &Path,
    before_job: impl FnOnce(),
    mut on_msg: impl FnMut(&Review, &Msg),
) -> (Review, Vec<u64>) {
    let opts = options(fake_llm(), true);
    let Planned::Scan(plan) =
        scan::plan(&[file.to_path_buf()], &opts, store, &mut std::io::sink()).unwrap()
    else {
        panic!("nothing to check");
    };
    let mut model = Review::new(opening(store, &plan).unwrap(), HashMap::new());
    let mut screen = Screen::default();
    let opened: Vec<u64> = model.run.findings.iter().map(|f| f.id).collect();
    before_job();
    let dir = tempfile::tempdir().unwrap();
    let mut player = Player::new(dir.path().join("no-mpv"), dir.path().join("mpv.sock"));
    let (tx, rx) = mpsc::channel();
    let mut runner = runner_on(store, &tx);
    jobs::scan(plan, opts, store.reopen().unwrap(), tx.clone()).unwrap();
    loop {
        let msg = rx
            .recv_timeout(Duration::from_mins(1))
            .expect("the scan goes on");
        let ended = matches!(msg, Msg::Input(Input::ScanEnded(_)));
        let seen = msg.clone();
        send(&mut model, &mut screen, msg, &mut runner, &mut player);
        on_msg(&model, &seen);
        if ended {
            break;
        }
    }
    (model, opened)
}

#[test]
fn a_file_checked_again_keeps_its_findings_until_its_new_ones_are_saved() {
    let (_db, mut store) = store();
    let (_dir, file) = common::copied("typos.mkv");
    let first = scanned_and_rejected(&mut store, &file);
    let mut while_reading: Option<Vec<u64>> = None;
    let (model, opened) = checked_again(
        &mut store,
        &file,
        || {},
        |m, msg| {
            if matches!(msg, Msg::Input(Input::Scan(Event::Reading(_)))) {
                while_reading = Some(m.run.findings.iter().map(|f| f.id).collect());
            }
        },
    );
    assert!(
        opened.contains(&first.id),
        "the earlier findings, from the start"
    );
    assert_eq!(
        while_reading.as_ref(),
        Some(&opened),
        "still the earlier check's while it reads"
    );
    assert!(
        !model.run.findings.iter().any(|f| opened.contains(&f.id)),
        "the earlier ones went once the new ones were saved"
    );
    let back = model
        .run
        .findings
        .iter()
        .find(|f| f.original == first.original)
        .expect("the rejected line came back");
    assert_eq!(model.run.state_of(back.id), State::Rejected);
}

#[test]
fn a_check_made_again_that_fails_keeps_the_files_findings() {
    let (_db, mut store) = store();
    let (_dir, file) = common::copied("typos.mkv");
    let first = scanned_and_rejected(&mut store, &file);
    // The file goes bad between planning and reading: its check fails.
    let (model, opened) = checked_again(
        &mut store,
        &file,
        || std::fs::write(&file, b"not a Matroska file").unwrap(),
        |_, _| {},
    );
    assert!(
        opened.contains(&first.id),
        "the earlier findings, from the start"
    );
    let ids: Vec<u64> = model.run.findings.iter().map(|f| f.id).collect();
    assert_eq!(ids, opened);
    assert_eq!(model.run.state_of(first.id), State::Rejected);
    assert!(matches!(model.progress.files[0].stage, Stage::Failed(_)));
}

#[test]
fn c_checks_a_file_again_and_a_decision_on_a_finding_that_comes_back_is_kept() {
    let (_db, mut store) = store();
    let (_dir, file) = common::copied("typos.mkv");
    let first = scanned_and_rejected(&mut store, &file);
    let run = store.view(&Selector::Newest).unwrap();
    let mut model = Review::new(run, HashMap::new());
    let mut screen = Screen::default();
    let dir = tempfile::tempdir().unwrap();
    let mut player = Player::new(dir.path().join("no-mpv"), dir.path().join("mpv.sock"));
    let (tx, rx) = mpsc::channel();
    let mut runner = runner_on(&store, &tx);
    for key in [KeyCode::Tab, KeyCode::Char('c')] {
        send(
            &mut model,
            &mut screen,
            Msg::Key(key),
            &mut runner,
            &mut player,
        );
    }
    let asked = screen::status(&model).unwrap();
    assert!(
        asked.starts_with("check ") && asked.ends_with("? y/n"),
        "{asked}"
    );
    send(
        &mut model,
        &mut screen,
        Msg::Key(KeyCode::Char('y')),
        &mut runner,
        &mut player,
    );
    assert!(model.progress.running());
    loop {
        let msg = rx
            .recv_timeout(Duration::from_mins(1))
            .expect("the check goes on");
        let ended = matches!(msg, Msg::Input(Input::ScanEnded(_)));
        send(&mut model, &mut screen, msg, &mut runner, &mut player);
        if ended {
            break;
        }
    }
    assert!(matches!(
        &model.progress.scan,
        Scan::Ended(jobs::JobEnd::Done(_))
    ));
    let back = model
        .run
        .findings
        .iter()
        .find(|f| f.original == first.original)
        .expect("the rejected line came back");
    assert_ne!(back.id, first.id);
    assert_eq!(model.run.state_of(back.id), State::Rejected);
}
