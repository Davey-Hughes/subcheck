//! Apply run by review's screen (`review::jobs::apply`), its messages fed to the model as the
//! screen's loop feeds them: `D` marks what apply would do and writes nothing; `A`, once
//! confirmed, makes the fixes, shows them applied from the store, and moves the file's checks with
//! it, so the next scan has nothing to check.

use subcheck_core::test_support as common;

use std::collections::{HashMap, VecDeque};
use std::path::Path;
use std::process::Command;
use std::sync::mpsc;
use std::time::Duration;

use crossterm::event::KeyCode;
use subcheck_cli::mpv::Player;
use subcheck_cli::tui::run_effect;
use subcheck_cli::tui::screen::{self, Msg, Screen};
use subcheck_core::llm::Backend;
use subcheck_core::review::model::Review;
use subcheck_core::review::runner::Runner;
use subcheck_core::review::update::Input;
use subcheck_core::scan::{self, Planned};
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

/// The review, its screen, and what their loop works with; `store`, a connection of the test's own
/// to the runner's database, to read back what the screen wrote.
struct Tui {
    m: Review,
    screen: Screen,
    store: Store,
    runner: Runner<Msg>,
    player: Player,
    rx: mpsc::Receiver<Msg>,
}

impl Tui {
    fn key(&mut self, c: char) {
        self.send(Msg::Key(KeyCode::Char(c)));
    }

    fn send(&mut self, msg: Msg) {
        send(
            &mut self.m,
            &mut self.screen,
            msg,
            &mut self.runner,
            &mut self.player,
        );
    }

    /// Feed the screen apply's messages until it ends.
    fn until_applied(&mut self) {
        loop {
            let msg = self
                .rx
                .recv_timeout(Duration::from_mins(1))
                .expect("apply goes on");
            let ended = matches!(msg, Msg::Input(Input::ApplyEnded(_)));
            self.send(msg);
            if ended {
                return;
            }
        }
    }

    /// Each finding's mark, in the list's order of findings.
    fn marks(&self) -> Vec<Option<&'static str>> {
        (0..self.m.run.findings.len())
            .map(|i| self.m.mark(i))
            .collect()
    }
}

fn ass_line_break_episode(dir: &Path, file: &Path) -> (Tui, Decision) {
    let db = dir.join("subcheck.db");
    let state = dir.join("state");
    std::fs::copy(common::fixture("ass-line-break.mkv"), file).unwrap();
    let scanned = Command::new(env!("CARGO_BIN_EXE_subcheck"))
        .arg("scan")
        .arg(file)
        .arg("--llm-cmd")
        .arg(format!("'{}'", common::fake_llm().display()))
        .env("XDG_STATE_HOME", &state)
        .env("SUBCHECK_DB", &db)
        .env("SUBCHECK_CONFIG", dir.join("config.toml"))
        .env("FAKE_LLM_REPLY", "L1\tGrapefruit\tJoin the word")
        .env("FAKE_LLM_LOG", dir.join("llm-calls.log"))
        .output()
        .unwrap();
    assert!(
        scanned.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&scanned.stdout),
        String::from_utf8_lossy(&scanned.stderr)
    );
    let mut store = Store::open_at(&db).unwrap();
    let run = store.view(&Selector::Newest).unwrap();
    let [finding] = run.findings.as_slice() else {
        panic!("expected one finding, got {:?}", run.findings);
    };
    assert_eq!(finding.style, "Sign");
    let prior = Decision {
        finding: finding.id,
        state: State::Rejected,
        edited: None,
        layout: None,
        at: jiff::Timestamp::now(),
        retime_skipped: Vec::new(),
    };
    store.decide(std::slice::from_ref(&prior)).unwrap();
    let (tx, rx) = mpsc::channel();
    let tui = Tui {
        m: Review::new(store.view(&Selector::Newest).unwrap(), HashMap::new()),
        screen: Screen::default(),
        runner: Runner::new(store.reopen().unwrap(), state, tx),
        store,
        player: Player::new(dir.join("no-mpv"), dir.join("mpv.sock")),
        rx,
    };
    (tui, prior)
}

#[test]
fn ass_line_break_from_terminal_review() {
    if !common::have_mkvmerge() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("Show - E07.mkv");
    let (mut s, prior) = ass_line_break_episode(dir.path(), &file);
    s.send(Msg::Resize(100, 20));

    let read_layout = |s: &mut Tui| {
        let msg = s.rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(matches!(msg, Msg::Input(Input::LineBreakRead { .. })));
        s.send(msg);
    };
    let open_preview = |s: &mut Tui| {
        s.key('l');
        assert_eq!(
            screen::status(&s.m).as_deref(),
            Some("Reading the file for a line-break preview…")
        );
        read_layout(s);
        let preview = s.m.line_break_preview().expect("a real layout offer");
        assert_eq!((preview.events, preview.tracks), (28, 2));
        assert_eq!(preview.source_rows, ["Grape", "fruit", "water"]);
        assert_eq!(preview.result_rows, ["Grape-", "fruit"]);
        preview.id
    };
    let stored =
        |s: &Tui| s.store.view(&Selector::Newest).unwrap().decisions[&prior.finding].clone();

    let cancelled = open_preview(&mut s);
    s.send(Msg::Key(KeyCode::Esc));
    assert!(s.m.line_break_preview().is_none());
    assert_eq!(stored(&s), prior);

    let confirm = |s: &mut Tui, previous| {
        let offer = open_preview(s);
        assert_ne!(offer, previous);
        s.key('y');
        assert!(s.m.line_break_preview().is_none());
        assert_eq!(stored(s).state, State::Rejected);
        read_layout(s);
        let saved = stored(s);
        assert_eq!((saved.state, saved.edited), (State::Accepted, None));
        let layout = saved
            .layout
            .expect("the decision stores the approved layout");
        (offer, layout)
    };
    let (confirmed, accepted) = confirm(&mut s, cancelled);
    assert_eq!(accepted.source_rows, ["Grape", "fruit", "water"]);
    assert_eq!(accepted.result_rows, ["Grape-", "fruit"]);
    assert_eq!(accepted.events.len(), 28);
    s.key('u');
    let undone = stored(&s);
    assert_eq!(
        (undone.state, undone.edited, undone.layout),
        (prior.state, None, None)
    );
    assert_eq!(confirm(&mut s, confirmed).1, accepted);

    let original = std::fs::read(&file).unwrap();
    let tracks = [1, 2].map(|id| ass_track(&file, id));
    s.key('D');
    s.until_applied();
    assert_eq!(s.marks(), [Some("would apply")]);
    assert_eq!(std::fs::read(&file).unwrap(), original);
    assert!(s.store.view(&Selector::Newest).unwrap().applied.is_empty());
    assert!(!subcheck_core::apply::backup_path(&file).exists());

    s.key('A');
    assert_eq!(
        screen::status(&s.m).as_deref(),
        Some("apply 1 fix in 1 file, keeping each .orig? y/n")
    );
    s.key('y');
    s.until_applied();
    assert_eq!(s.marks(), [Some("applied")]);
    assert_ne!(std::fs::read(&file).unwrap(), original);
    assert_eq!(
        std::fs::read(subcheck_core::apply::backup_path(&file)).unwrap(),
        original
    );
    assert_eq!(s.store.view(&Selector::Newest).unwrap().applied.len(), 1);
    for (id, before) in [1, 2].into_iter().zip(tracks) {
        let raw = r"Grape\Nfruit \Nwater";
        assert_eq!(before.matches(raw).count(), 14);
        assert_eq!(
            dialogue(&ass_track(&file, id)),
            dialogue(&before.replace(raw, r"Grape-\Nfruit")),
        );
    }
}

fn ass_track(file: &Path, id: usize) -> String {
    let (mkv, layout) = subcheck_core::mkv::open(file).unwrap();
    let mut out = Vec::new();
    subcheck_core::subs::extract(&mkv, &layout, &layout.tracks[id], false, &mut out).unwrap();
    String::from_utf8(out).unwrap()
}

fn dialogue(ass: &str) -> Vec<&str> {
    ass.lines()
        .filter(|line| line.starts_with("Dialogue: "))
        .collect()
}

#[test]
fn d_then_a_on_the_screen() {
    if !common::have_mkvmerge() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open_at(&dir.path().join("subcheck.db")).unwrap();
    let file = dir.path().join("Show - E01.mkv");
    std::fs::copy(common::fixture("typos.mkv"), &file).unwrap();
    // The fake LLM finds "befor" (a plain fix) and "trough" (in per-letter karaoke, left by hand
    // without --karaoke).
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
        std::slice::from_ref(&file),
        &opts,
        &mut store,
        &mut std::io::sink(),
    )
    .unwrap() else {
        panic!("nothing to check");
    };
    scan::execute(plan, &opts, &mut store, &mut std::io::sink(), &|_| {}).unwrap();
    let run = store.view(&Selector::Newest).unwrap();
    let accepted: Vec<Decision> = run
        .findings
        .iter()
        .map(|f| Decision {
            finding: f.id,
            state: State::Accepted,
            edited: None,
            layout: None,
            at: jiff::Timestamp::now(),
            retime_skipped: Vec::new(),
        })
        .collect();
    store.decide(&accepted).unwrap();
    let (tx, rx) = mpsc::channel();
    let mut s = Tui {
        m: Review::new(store.view(&Selector::Newest).unwrap(), HashMap::new()),
        screen: Screen::default(),
        runner: Runner::new(store.reopen().unwrap(), dir.path().join("state"), tx),
        store,
        player: Player::new(dir.path().join("no-mpv"), dir.path().join("mpv.sock")),
        rx,
    };
    let stamp = scan::file_stamp(&file).unwrap();

    // D: what apply would do, and nothing written.
    s.key('D');
    s.until_applied();
    assert_eq!(s.marks(), [Some("would apply"), Some("would be by hand")]);
    assert_eq!(scan::file_stamp(&file).unwrap(), stamp);
    assert!(s.store.view(&Selector::Newest).unwrap().applied.is_empty());

    // A, then y: made, and shown applied from the store.
    s.key('A');
    assert_eq!(
        screen::status(&s.m).as_deref(),
        Some("apply 2 fixes in 1 file, keeping each .orig? y/n")
    );
    s.key('y');
    s.until_applied();
    assert_eq!(s.marks(), [Some("applied"), Some("by hand")]);
    assert_eq!(s.store.view(&Selector::Newest).unwrap().applied.len(), 1);
    assert_eq!(
        s.m.progress.files[0].label('⠙'),
        "✓ swapped · 1 applied · 1 by hand"
    );
    let now = scan::file_stamp(&file).unwrap();
    assert_ne!(now, stamp);
    assert_eq!((s.m.run.files[0].size, s.m.run.files[0].mtime), now);
    assert!(dir.path().join("Show - E01.mkv.orig").exists());
    // The swapped file's checks moved with it.
    assert!(matches!(
        scan::plan(
            std::slice::from_ref(&file),
            &opts,
            &mut s.store,
            &mut std::io::sink()
        )
        .unwrap(),
        Planned::Nothing(_)
    ));
}
