//! `subcheck apply` end to end: the real binary on a copy of the apply fixture, with a run whose
//! findings are accepted; and `apply::run`'s hook, in process, on the same setup. The tests that
//! remux need mkvmerge and are skipped without it.

use subcheck_core::test_support as common;

use std::cell::RefCell;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use common::{fixture, have_mkvmerge, patch, script};
use subcheck_core::apply::patch::Outcome;
use subcheck_core::apply::{self, Event, Mode, Stage};
use subcheck_core::store::{
    AssLayout, Attempt, Basis, Check, CheckedWith, Decision, Finding, FixStretch, LineRef, Made,
    Run, RunHeader, Selector, State, Store, TimingFix,
};
use subcheck_core::text::Occurrence;
use subcheck_core::{blocks, mkv, scan::file_stamp};

/// A finding: style, original, fix, and occurrences as (track, start ms, end ms).
type Line<'a> = (&'a str, &'a str, &'a str, &'a [(usize, i64, i64)]);

/// A copy of a fixture in `media/`, a database with one run of findings for it, and the paths.
struct Setup {
    _dir: tempfile::TempDir,
    root: PathBuf,
    file: PathBuf,
}

/// The apply fixture's findings: every kind of fix, one finding not there, and one (10) that the
/// run rejects.
const APPLY_LINES: &[Line] = &[
    (
        "Default",
        "We should leave befor it rains.",
        "We should leave before it rains.",
        &[(2, 1000, 2500)],
    ),
    (
        "Default",
        "Ihave to go.",
        "I have to go.",
        &[(2, 3000, 4500)],
    ),
    (
        "Default",
        "Two rows here and teh second.",
        "Two rows here and the second.",
        &[(2, 5000, 6500)],
    ),
    (
        "Song",
        "We happen share the road",
        "We happen to share the road",
        &[(2, 9000, 10000), (3, 9000, 10000)],
    ),
    ("Sign", "Libary", "Library", &[(3, 2000, 4000)]),
    ("OP", "go trough it", "go through it", &[(3, 5000, 7000)]),
    ("", "Hello tehre", "Hello there", &[(4, 1005, 2500)]),
    (
        "",
        "A line split acros two rows",
        "A line split across two rows",
        &[(4, 3000, 4000)],
    ),
    (
        "Default",
        "Something missing.",
        "Something mising.",
        &[(2, 20000, 21000)],
    ),
    (
        "Default",
        "Nothing wrong here.",
        "Nothing wrong hear.",
        &[(2, 7000, 8500)],
    ),
];

const PGS_DTS_FIXTURE: &str = "apply-lavf-pgs-dts.mkv";
const PGS_DTS_LINES: &[Line] = &[("", "Over tehre", "Over there", &[(2, 100, 400)])];
const ZERO_ASS_FIXTURE: &str = "apply-zero-ass.mkv";
const ZERO_ASS_LINES: &[Line] = &[("Default", "Over tehre", "Over there", &[(1, 800, 1200)])];

/// Findings for `path`, their IDs for the store to give.
fn findings(path: &Path, lines: &[Line]) -> Vec<Finding> {
    lines
        .iter()
        .map(|(style, original, fix, at)| Finding {
            id: 0,
            file: path.to_string_lossy().into_owned(),
            style: (*style).into(),
            original: (*original).into(),
            suggestion: (*fix).into(),
            reason: "typo".into(),
            source: "llm".into(),
            occurrences: at
                .iter()
                .map(|&(track, start_ms, end_ms)| Occurrence {
                    track,
                    start_ms,
                    end_ms,
                })
                .collect(),
            before: vec![],
            after: vec![],
            timing: None,
            retime: None,
        })
        .collect()
}

/// `state` for finding `finding`, as review records it.
fn decided(finding: u64, state: State) -> Decision {
    Decision {
        finding,
        state,
        edited: None,
        layout: None,
        at: jiff::Timestamp::UNIX_EPOCH,
        retime_skipped: Vec::new(),
    }
}

impl Setup {
    fn copy(name: &str) -> Setup {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        std::fs::create_dir(root.join("media")).unwrap();
        let file = root.join("media").join(name);
        std::fs::copy(fixture(name), &file).unwrap();
        Setup {
            _dir: dir,
            root,
            file,
        }
    }

    /// A copy of apply.mkv with the apply findings.
    fn new() -> Setup {
        Setup::with("apply.mkv", APPLY_LINES, 10)
    }

    /// A copy of fixture `name` in `media/`, and a run of `lines` for it.
    fn with(name: &str, lines: &[Line], rejected: u64) -> Setup {
        Self::with_changed(name, lines, rejected, |_| {})
    }

    /// As [`Setup::with`], the copy changed before recording the findings.
    fn with_changed(
        name: &str,
        lines: &[Line],
        rejected: u64,
        change: impl FnOnce(&Path),
    ) -> Setup {
        let s = Self::copy(name);
        change(&s.file);
        s.with_findings(lines, rejected)
    }

    fn with_findings(self, lines: &[Line], rejected: u64) -> Setup {
        let mut store = self.store();
        let header = RunHeader {
            started: jiff::Timestamp::now(),
            backend: "claude".into(),
            command: vec![],
            prompt_version: 1,
            version: "0".into(),
            langs: vec!["eng".into()],
            asr_backend: None,
        };
        store
            .begin_scan(&header, std::slice::from_ref(&self.file))
            .unwrap();
        // The finding at `rejected`, counting from 1, rejected: the store numbers them from 1.
        let ids = self.save(&self.file, Check::Llm, findings(&self.file, lines));
        let decisions: Vec<Decision> = ids
            .iter()
            .enumerate()
            .map(|(i, &id)| {
                let rejected = u64::try_from(i + 1).unwrap() == rejected;
                decided(
                    id,
                    if rejected {
                        State::Rejected
                    } else {
                        State::Accepted
                    },
                )
            })
            .collect();
        store.decide(&decisions).unwrap();
        self
    }

    /// A copy of fixture `name` in `media/`, scanned with the fake LLM, and every finding accepted.
    fn scanned(name: &str) -> Setup {
        Setup::scanned_with(name, |_| {})
    }

    /// As [`Setup::scanned`], the copy changed by `change` before the scan.
    fn scanned_with(name: &str, change: impl FnOnce(&Path)) -> Setup {
        let s = Self::copy(name);
        change(&s.file);
        let o = s.scan();
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        let accepted: Vec<Decision> = s
            .run()
            .findings
            .iter()
            .map(|f| decided(f.id, State::Accepted))
            .collect();
        s.store().decide(&accepted).unwrap();
        s
    }

    /// `subcheck scan` of the file, with core/tests/fake-llm.sh as its LLM and a settings file
    /// that is never written, so the developer's own is not read.
    fn scan(&self) -> Output {
        self.scan_with(&[])
    }

    fn scan_with(&self, args: &[&str]) -> Output {
        self.scan_command(args, None)
    }

    fn scan_with_reply(&self, reply: Option<&str>) -> Output {
        self.scan_command(&[], reply)
    }

    fn scan_command(&self, args: &[&str], reply: Option<&str>) -> Output {
        let fake = common::fake_llm();
        let mut command = Command::new(env!("CARGO_BIN_EXE_subcheck"));
        if let Some(reply) = reply {
            command.env("FAKE_LLM_REPLY", reply);
        }
        command
            .arg("scan")
            .args(args)
            .arg(&self.file)
            .arg("--llm-cmd")
            .arg(format!("'{}'", fake.display()))
            .env("XDG_STATE_HOME", self.root.join("state"))
            .env("SUBCHECK_DB", self.db())
            .env("SUBCHECK_CONFIG", self.root.join("config.toml"))
            .env("FAKE_LLM_LOG", self.root.join("llm-calls.log"))
            .output()
            .unwrap()
    }

    /// A check of `path` of kind `check`, under the run, with `findings`: it replaces the file's
    /// check of that kind, so give a kind's findings all at once. Their decisions carry over from
    /// the check it replaces, where one has the same `CarryKey`. Returns their IDs.
    fn save(&self, path: &Path, check: Check, findings: Vec<Finding>) -> Vec<u64> {
        let mut store = self.store();
        let scan = store.newest_scan().unwrap().unwrap();
        let path = path.to_string_lossy();
        let (size, mtime) = subcheck_core::scan::file_stamp(Path::new(path.as_ref())).unwrap();
        let with = match check {
            Check::Llm => CheckedWith::new("claude", &["eng".into()], 1),
            Check::Timing => CheckedWith::timing(&["eng".into()], 1),
            Check::Asr => CheckedWith::asr("mock:asr", &["eng".into()], 1),
        };
        let attempt = Attempt {
            scan: scan.id,
            path: &path,
            size,
            mtime,
            tracks: &[],
            truncated: None,
            at: jiff::Timestamp::now(),
        };
        store.add_files(scan.id, &[path.as_ref().into()]).unwrap();
        let saved = store
            .save(
                &attempt,
                vec![Made {
                    with,
                    lines: 0,
                    findings,
                }],
            )
            .unwrap();
        saved.findings.iter().map(|f| f.id).collect()
    }

    /// More typos, for `path`, in the run, every one accepted: the file's typos all at once.
    fn add(&self, path: &Path, lines: &[Line]) {
        let ids = self.save(path, Check::Llm, findings(path, lines));
        let accepted: Vec<Decision> = ids.iter().map(|&id| decided(id, State::Accepted)).collect();
        self.store().decide(&accepted).unwrap();
    }

    /// The file's timing check made again, with its first timing finding twice: two timing fixes
    /// on one track. Both take the first's decision, carried over.
    fn twice_on_one_track(&self) {
        let mut timing: Vec<Finding> = self
            .run()
            .findings
            .into_iter()
            .filter(|f| f.timing.is_some())
            .collect();
        timing.push(timing[0].clone());
        self.save(&self.file, Check::Timing, timing);
    }

    fn db(&self) -> PathBuf {
        self.root.join("subcheck.db")
    }

    fn store(&self) -> Store {
        Store::open_at(&self.db()).unwrap()
    }

    /// The run, as the store shows it.
    fn run(&self) -> Run {
        self.store().view(&Selector::Newest).unwrap()
    }

    /// The database's checks, decisions and applied marks, counted.
    fn rows(&self) -> (i64, i64, i64) {
        rusqlite::Connection::open(self.db())
            .unwrap()
            .query_row(
                "SELECT (SELECT COUNT(*) FROM checks), (SELECT COUNT(*) FROM decisions),
                     (SELECT COUNT(*) FROM applied)",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap()
    }

    fn apply(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_subcheck"))
            .arg("apply")
            .args(args)
            .env("XDG_STATE_HOME", self.root.join("state"))
            .env("SUBCHECK_DB", self.db())
            .output()
            .unwrap()
    }
}

// Irregular cut frames from the regional timing fixture, at 25 fps.
const MIXED_CUTS: &[i64] = &[
    192, 202, 249, 317, 406, 492, 577, 632, 662, 680, 756, 808, 874, 908, 916, 932, 962, 1016,
    1056, 1111, 1160, 1176, 1212, 1268, 1281, 1348, 1433, 1524, 1571, 1661, 1756, 1805, 1862, 1935,
    2001, 2058, 2084, 2141, 2211, 2240, 2247, 2264, 2335, 2348, 2372, 2399, 2415, 2510, 2585, 2604,
    2661, 2724, 2809, 2868, 2952, 2987, 3070, 3084, 3164, 3199, 3224, 3316, 3400, 3423, 3504, 3510,
    3544, 3573, 3664, 3707, 3776, 3840, 3876, 3947, 3984, 4018, 4096, 4188, 4236, 4261, 4335, 4426,
    4482, 4563, 4644, 4716, 4773, 4803, 4868, 4908, 4917, 4944, 5007, 5071, 5116, 5154, 5210, 5265,
    5326, 5417, 5441, 5459, 5509, 5561, 5655, 5688, 5749, 5774, 5840, 5916, 6009, 6075, 6086, 6144,
    6204, 6272, 6346, 6379, 6393, 6480, 6527, 6584, 6626, 6717, 6794, 6881, 6935, 7026, 7085, 7108,
    7198, 7267, 7342, 7404, 7488, 7561, 7573, 7580, 7630, 7712, 7756, 7849, 7903, 7945, 8012, 8067,
    8136, 8197, 8254, 8344, 8407, 8421, 8451, 8485, 8535, 8592, 8640, 8693, 8737, 8817,
];
const MIXED_MOVE: &str = "move dialogue 0:00:48.56 – 0:02:28.36 2 frames earlier; keep the shared opening and ending in place";
const MIXED_TYPO: &[Line] = &[(
    "Dialogue",
    "Dialogue 1212 teh answer",
    "Dialogue 1212 the answer",
    &[(1, 48_560, 50_800)],
)];
const MIXED_APPLY: Mode = Mode::Apply {
    backup: false,
    full: false,
};
const DRAWING: &str = r"{\p1}m 0 0 l 1 1{\p0}";

fn successful(o: &Output) -> String {
    assert!(
        o.status.success(),
        "{}\n{}",
        stdout(o),
        String::from_utf8_lossy(&o.stderr)
    );
    stdout(o)
}

fn mixed_setup() -> Setup {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let cuts = MIXED_CUTS
        .iter()
        .map(|&f| mixed_seconds(f * 40))
        .collect::<Vec<_>>()
        .join(",");
    successful(
        &Command::new("ffmpeg")
            .current_dir(&root)
            .args([
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "color=s=32x32:r=25:d=354",
                "-c:v",
                "libx264",
                "-threads",
                "1",
                "-preset",
                "ultrafast",
                "-sc_threshold",
                "0",
                "-g",
                "1000",
                "-force_key_frames",
                &cuts,
                "video.mkv",
            ])
            .output()
            .unwrap(),
    );
    Setup {
        _dir: dir,
        file: root.join("mixed.mkv"),
        root,
    }
}

fn mixed_seconds(ms: i64) -> String {
    format!("{}.{:03}", ms / 1000, ms % 1000)
}

fn ass_time(ms: i64) -> String {
    format!(
        "{}:{:02}:{:02}.{:02}",
        ms / 3_600_000,
        ms / 60_000 % 60,
        ms / 1000 % 60,
        ms / 10 % 100
    )
}

type AssRow = (i64, i64, i64, &'static str, String);

fn mixed_region(style: &'static str, cuts: std::ops::Range<usize>, frames: i64) -> Vec<AssRow> {
    let (pairs, []) = MIXED_CUTS[cuts].as_chunks::<2>() else {
        panic!("each subtitle needs two cut frames");
    };
    pairs
        .iter()
        .map(|&[start, end]| {
            let text = if start == 1212 && style == "Dialogue" {
                "Dialogue 1212 teh answer".into()
            } else {
                format!("{style} {start}")
            };
            (0, (start + frames) * 40, (end + frames) * 40, style, text)
        })
        .collect()
}

fn mixed_rows() -> (Vec<AssRow>, Vec<AssRow>) {
    let opening = mixed_region("Opening", 0..12, 0);
    let dialogue = mixed_region("Dialogue", 22..70, 2);
    let ending = mixed_region("Ending", 71..81, 0);
    (
        [&opening[..], &dialogue, &ending].concat(),
        [opening, ending].concat(),
    )
}

fn ass_row((layer, start, end, style, text): &AssRow) -> String {
    format!(
        "Dialogue: {layer},{},{},{style},,0,0,0,,{text}",
        ass_time(*start),
        ass_time(*end)
    )
}

fn mux_mixed(s: &Setup, full: &[AssRow], signs: &[AssRow], cues: &str) {
    let cues = format!("0:{cues}");
    for (name, rows) in [("full.ass", full), ("signs.ass", signs)] {
        let mut rows = rows.to_vec();
        rows.sort_by_key(|r| r.1);
        let events = rows.iter().map(ass_row).collect::<Vec<_>>().join("\n");
        std::fs::write(
            s.root.join(name),
            format!(
                "[Script Info]\nScriptType: v4.00+\n\n[V4+ Styles]\n\
                 Format: Name, Fontname, Fontsize\n\
                 Style: Opening,Arial,20\nStyle: Dialogue,Arial,20\nStyle: Ending,Arial,20\n\
                 Style: Pre-dialogue,Arial,20\n\n[Events]\n\
                 Format: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\n\
                 {events}\n"
            ),
        )
        .unwrap();
    }
    successful(
        &Command::new("mkvmerge")
            .current_dir(&s.root)
            .arg("-o")
            .arg(&s.file)
            .args([
                "video.mkv",
                "--language",
                "0:eng",
                "--track-name",
                "0:Full",
                "--cues",
                &cues,
                "full.ass",
                "--language",
                "0:eng",
                "--track-name",
                "0:Signs",
                "--cues",
                &cues,
                "signs.ass",
            ])
            .output()
            .unwrap(),
    );
}

fn mixed_timing(s: &Setup) -> String {
    successful(
        &Command::new(env!("CARGO_BIN_EXE_subcheck"))
            .arg("timing")
            .arg(&s.file)
            .output()
            .unwrap(),
    )
}

fn timing_rows(s: &Setup) -> Vec<Finding> {
    s.run()
        .findings
        .into_iter()
        .filter(|f| f.source == "timing")
        .collect()
}

fn accept_mixed(s: &Setup) -> Finding {
    let scan = s.scan();
    successful(&scan);
    let [f]: [Finding; 1] = timing_rows(s)
        .try_into()
        .unwrap_or_else(|rows| panic!("{}\n{rows:?}", String::from_utf8_lossy(&scan.stderr)));
    let fix = f.timing.as_ref().unwrap();
    assert_eq!(fix.track, 1);
    let frames: Vec<_> = fix.stretches.iter().map(|stretch| stretch.frames).collect();
    assert_eq!(frames, [0, 2, 0]);
    assert!(fix.scope.is_some());
    s.store().decide(&[decided(f.id, State::Accepted)]).unwrap();
    f
}

fn assert_ass_events(file: &Path, id: usize, rows: &[AssRow]) {
    let got = track(file, id);
    let expected: Vec<_> = rows.iter().map(ass_row).collect();
    let got: Vec<_> = got
        .lines()
        .filter(|l| l.starts_with("Dialogue: "))
        .collect();
    assert_eq!(got, expected);
}

#[test]
fn mixed_timing_dialogue_is_recorded_applied_and_retried() {
    if !have_mkvmerge() || !common::have_ffmpeg() {
        return;
    }
    let s = mixed_setup();
    let (mut full, signs) = mixed_rows();
    mux_mixed(&s, &full, &signs, "all");
    let timing = mixed_timing(&s);
    assert!(timing.contains(MIXED_MOVE), "{timing}");
    assert!(!timing.contains("mkvmerge --sync 1:"), "{timing}");
    let f = accept_mixed(&s);
    assert_eq!(f.suggestion, MIXED_MOVE);
    assert_ass_events(&s.file, 1, &full);
    assert_ass_events(&s.file, 2, &signs);

    let (out, events, summary) = hooked(&s, &MIXED_APPLY);
    assert_eq!(summary.remuxed, 1, "{out}\n{events:?}");
    assert!(
        events
            .iter()
            .any(|e| matches!(e, Event::Done { outcomes, .. }
        if outcomes == &[(f.id, Outcome::Shifted { events: 24, cut: vec![] })])),
        "{out}"
    );
    for (_, start, end, style, _) in &mut full {
        if *style == "Dialogue" {
            *start -= 80;
            *end -= 80;
        }
    }
    assert_ass_events(&s.file, 1, &full);
    assert_ass_events(&s.file, 2, &signs);
    let committed = std::fs::read(&s.file).unwrap();
    let stamp = file_stamp(&s.file).unwrap();
    let (out, events, summary) = hooked(&s, &MIXED_APPLY);
    assert_eq!(summary.remuxed, 0, "{out}");
    assert!(
        events
            .iter()
            .any(|e| matches!(e, Event::Done { outcomes, remuxed: false, .. }
        if outcomes == &[(f.id, Outcome::AlreadyApplied)])),
        "{out}\n{events:?}"
    );
    assert_eq!(file_stamp(&s.file).unwrap(), stamp);
    assert_eq!(std::fs::read(&s.file).unwrap(), committed);
}

#[test]
fn mixed_timing_refuses_unsafe_or_stale_membership() {
    if !have_mkvmerge() || !common::have_ffmpeg() {
        return;
    }
    let s = mixed_setup();
    let (full, signs) = mixed_rows();
    let bridge = (1, 30_000, 49_000, "Dialogue", DRAWING.into());
    let visible = (1, 30_000, 49_000, "Dialogue", "Visible layer".into());
    let gap = (
        0,
        32_360,
        34_000,
        "Dialogue",
        "Closes the opening gap".into(),
    );
    for extra in [visible, bridge.clone(), gap] {
        mux_mixed(&s, &[&full[..], &[extra]].concat(), &signs, "all");
        let scan = successful(&s.scan());
        assert!(timing_rows(&s).is_empty(), "{scan}");
        let timing = mixed_timing(&s);
        assert!(
            !timing.contains("fix:") && !timing.contains("move dialogue"),
            "{timing}"
        );
    }

    for extra in [
        (0, 60_000, 60_100, "Dialogue", "New interior line".into()),
        bridge,
    ] {
        mux_mixed(&s, &full, &signs, "none");
        let (_, layout) = mkv::open(&s.file).unwrap();
        assert!(
            layout
                .cues
                .iter()
                .all(|cue| cue.track == layout.tracks[0].number)
        );
        accept_mixed(&s);
        mux_mixed(&s, &[&full[..], &[extra]].concat(), &signs, "none");
        let before = std::fs::read(&s.file).unwrap();
        let (out, _, summary) = hooked(&s, &MIXED_APPLY);
        assert!(out.contains("recheck timing"), "{out}");
        assert_eq!(summary.remuxed, 0, "{out}");
        assert_eq!(std::fs::read(&s.file).unwrap(), before);
    }
}

#[test]
fn mixed_timing_defers_to_same_track_text_edits() {
    if !have_mkvmerge() || !common::have_ffmpeg() {
        return;
    }
    let s = mixed_setup();
    let (mut full, signs) = mixed_rows();
    mux_mixed(&s, &full, &signs, "all");
    let original = accept_mixed(&s);
    s.add(&s.file, MIXED_TYPO);
    let (out, _, summary) = hooked(&s, &MIXED_APPLY);
    assert!(out.contains("recheck timing"), "{out}");
    assert_eq!((summary.fixed, summary.remuxed), (1, 1), "{out}");
    full[6].4 = "Dialogue 1212 the answer".into();
    assert_ass_events(&s.file, 1, &full);
    assert_ass_events(&s.file, 2, &signs);

    let run = s.run().name;
    successful(&s.scan_with(&["--run", &run]));
    assert_eq!(timing_rows(&s), std::slice::from_ref(&original));
    successful(&s.scan_with(&["--run", &run, "--force"]));
    let [fresh]: [Finding; 1] = timing_rows(&s).try_into().unwrap();
    assert_ne!(fresh.id, original.id);
    assert_ne!(fresh.timing, original.timing);
    assert_eq!(fresh.suggestion, MIXED_MOVE);
    assert!(!s.run().decisions.contains_key(&fresh.id));

    full[6].4 = "Dialogue 1212 teh answer".into();
    mux_mixed(&s, &full, &signs, "all");
    accept_mixed(&s);
    s.add(&s.file, MIXED_TYPO);
    full.push((1, 30_000, 49_000, "Dialogue", DRAWING.into()));
    mux_mixed(&s, &full, &signs, "all");
    let before = std::fs::read(&s.file).unwrap();
    let (out, _, summary) = hooked(&s, &MIXED_APPLY);
    assert!(out.contains("recheck timing"), "{out}");
    assert_eq!(
        (summary.fixed, summary.remuxed, summary.by_hand),
        (0, 0, 2),
        "{out}"
    );
    assert_eq!(std::fs::read(&s.file).unwrap(), before);
}

fn confirm_mixed_layout(s: &Setup, track: usize, row: &AssRow) -> u64 {
    let (_, start, end, style, _) = row;
    let lines = [(
        *style,
        "Grape fruit water",
        "Grapefruit",
        &[(track, *start, *end)][..],
    )];
    let [id] = s.save(&s.file, Check::Llm, findings(&s.file, &lines))[..] else {
        panic!("expected one wording finding");
    };
    let preview = approve_layout(s, id);
    assert_eq!(preview.result_rows, ["Grape-", "fruit"]);
    assert_eq!(s.run().decisions[&id].layout, Some(preview));
    id
}

#[test]
fn combined_ass_layout_and_guarded_timing_on_different_tracks_retry_without_writing() {
    if !have_mkvmerge() || !common::have_ffmpeg() {
        return;
    }
    let s = mixed_setup();
    let (mut full, mut signs) = mixed_rows();
    let tag = r"{\pos(120,70)}";
    signs.push((
        0,
        340_000,
        340_040,
        "Ending",
        format!("{tag}{ASS_LINE_SOURCE}"),
    ));
    mux_mixed(&s, &full, &signs, "all");
    let timing = accept_mixed(&s);
    let layout = confirm_mixed_layout(&s, 2, signs.last().unwrap());
    let original = std::fs::read(&s.file).unwrap();

    // Keep both decisions pending for retry even though the verified swap succeeds.
    let db = rusqlite::Connection::open(s.db()).unwrap();
    db.execute_batch(
        "CREATE TRIGGER fail_mark BEFORE INSERT ON applied
         BEGIN SELECT RAISE(ABORT, 'test mark failure'); END;",
    )
    .unwrap();
    let o = s.apply(&["--full"]);
    assert_eq!(o.status.code(), Some(1), "{o:?}");
    assert!(
        String::from_utf8_lossy(&o.stderr).contains("test mark failure"),
        "{o:?}"
    );
    assert!(
        stdout(&o).contains("remuxed, verified (full), swapped;"),
        "{o:?}"
    );
    assert!(s.run().applied.is_empty());
    for (_, start, end, style, _) in &mut full {
        if *style == "Dialogue" {
            *start -= 80;
            *end -= 80;
        }
    }
    signs.last_mut().unwrap().4 = format!("{tag}{ASS_LINE_RESULT}");
    assert_ass_events(&s.file, 1, &full);
    assert_ass_events(&s.file, 2, &signs);
    let backup = apply::backup_path(&s.file);
    let applied = std::fs::read(&s.file).unwrap();
    let stamps = (file_stamp(&s.file).unwrap(), file_stamp(&backup).unwrap());
    assert_eq!(std::fs::read(&backup).unwrap(), original);

    db.execute_batch("DROP TRIGGER fail_mark").unwrap();
    let out = successful(&s.apply(&[]));
    assert!(
        out.contains("applied 0, already applied 2, by hand 0, not found 0; 0 remuxed, 0 failed"),
        "{out}"
    );
    let run = s.run();
    assert_eq!(run.applied.len(), 2);
    assert!(run.applied.contains(&layout));
    assert!(run.applied.contains(&timing.id));
    assert_eq!(std::fs::read(&s.file).unwrap(), applied);
    assert_eq!(std::fs::read(&backup).unwrap(), original);
    assert_eq!(
        (file_stamp(&s.file).unwrap(), file_stamp(&backup).unwrap()),
        stamps
    );
}

#[test]
fn combined_guarded_timing_requests_recheck_after_a_saved_layout_on_its_track() {
    if !have_mkvmerge() || !common::have_ffmpeg() {
        return;
    }
    same_track_layout_retry(false);
}

#[test]
fn combined_saved_layout_retries_after_an_already_moved_guarded_shift() {
    if !have_mkvmerge() || !common::have_ffmpeg() {
        return;
    }
    same_track_layout_retry(true);
}

#[test]
fn combined_layout_retry_requires_exact_payload_and_the_rest_of_the_scope() {
    if !have_mkvmerge() || !common::have_ffmpeg() {
        return;
    }
    let s = mixed_setup();
    let (mut full, signs) = mixed_rows();
    let tag = r"{\pos(120,70)}";
    full[6].4 = format!("{tag}{ASS_LINE_SOURCE}");
    mux_mixed(&s, &full, &signs, "all");
    accept_mixed(&s);
    confirm_mixed_layout(&s, 1, &full[6]);

    full[6].4 = format!("{tag}{}", r"Grape-\N\Nfruit");
    for altered_sibling in [false, true] {
        if altered_sibling {
            full[6].4 = format!("{tag}{ASS_LINE_RESULT}");
            full[0].4 = "Changed held event".into();
        }
        mux_mixed(&s, &full, &signs, "all");
        let before = std::fs::read(&s.file).unwrap();
        let out = successful(&s.apply(&[]));
        assert!(out.contains("already applied 0, by hand 2"), "{out}");
        assert!(
            out.contains("recheck timing") && out.contains("0 remuxed, 0 failed"),
            "{out}"
        );
        assert!(s.run().applied.is_empty());
        assert_eq!(std::fs::read(&s.file).unwrap(), before);
        assert!(!apply::backup_path(&s.file).exists());
    }
}

fn same_track_layout_retry(moved: bool) {
    let s = mixed_setup();
    let (mut full, signs) = mixed_rows();
    let tag = r"{\pos(120,70)}";
    full[6].4 = format!("{tag}{ASS_LINE_SOURCE}");
    mux_mixed(&s, &full, &signs, "all");
    let timing = accept_mixed(&s);
    let layout = confirm_mixed_layout(&s, 1, &full[6]);
    if moved {
        for (_, start, end, style, _) in &mut full {
            if *style == "Dialogue" {
                *start -= 80;
                *end -= 80;
            }
        }
        mux_mixed(&s, &full, &signs, "all");
    }

    let original = std::fs::read(&s.file).unwrap();
    let db = rusqlite::Connection::open(s.db()).unwrap();
    db.execute_batch(
        "CREATE TRIGGER fail_mark BEFORE INSERT ON applied
         BEGIN SELECT RAISE(ABORT, 'test mark failure'); END;",
    )
    .unwrap();
    let o = s.apply(&[]);
    assert_eq!(o.status.code(), Some(1), "{o:?}");
    assert!(
        String::from_utf8_lossy(&o.stderr).contains("test mark failure"),
        "{o:?}"
    );
    let out = stdout(&o);
    assert!(out.contains("remuxed, verified (quick), swapped;"), "{out}");
    let timing_status = if moved {
        "already applied"
    } else {
        "recheck timing after text fixes"
    };
    assert!(out.contains(timing_status), "{out}");
    assert!(s.run().applied.is_empty());
    full[6].4 = format!("{tag}{ASS_LINE_RESULT}");
    assert_ass_events(&s.file, 1, &full);
    assert_ass_events(&s.file, 2, &signs);

    let backup = apply::backup_path(&s.file);
    let applied = std::fs::read(&s.file).unwrap();
    let stamps = (file_stamp(&s.file).unwrap(), file_stamp(&backup).unwrap());
    assert_eq!(std::fs::read(&backup).unwrap(), original);
    db.execute_batch("DROP TRIGGER fail_mark").unwrap();
    let out = successful(&s.apply(&[]));
    let counts = if moved {
        "already applied 2, by hand 0"
    } else {
        "already applied 1, by hand 1"
    };
    assert!(
        out.contains(counts) && out.contains("0 remuxed, 0 failed"),
        "{out}"
    );
    assert!(out.contains(timing_status), "{out}");
    let run = s.run();
    assert!(run.applied.contains(&layout));
    assert_eq!(run.applied.contains(&timing.id), moved);
    assert_eq!(std::fs::read(&s.file).unwrap(), applied);
    assert_eq!(std::fs::read(&backup).unwrap(), original);
    assert_eq!(
        (file_stamp(&s.file).unwrap(), file_stamp(&backup).unwrap()),
        stamps
    );
}

#[test]
fn mixed_timing_far_opening_reports_but_does_not_offer_a_fix() {
    if !have_mkvmerge() || !common::have_ffmpeg() {
        return;
    }
    let s = mixed_setup();
    for (opening, dialogue, before, expected) in [
        (
            -7,
            -2,
            0,
            "0:00:07.40 – 0:00:44.16 is 7 frames early; dialogue 2 frames early",
        ),
        (
            -5,
            -1,
            10,
            "0:00:30.04 – 0:01:06.24 is 5 frames early; dialogue 1 frame early",
        ),
        (
            -6,
            -1,
            0,
            "0:00:07.44 – 0:00:44.20 is 6 frames early; dialogue 1 frame early",
        ),
    ] {
        let signs = mixed_region("Opening", before..before + 20, 0);
        let full = [
            mixed_region("Pre-dialogue", 0..before, dialogue),
            mixed_region("Opening", before..before + 20, opening),
            mixed_region("Dialogue", before + 21..before + 65, dialogue),
        ]
        .concat();
        mux_mixed(&s, &full, &signs, "all");
        let note = format!("track 1: shared opening {expected}: no fix");
        let timing = mixed_timing(&s);
        assert!(
            timing.contains("but its lines shared with track 2 say"),
            "{timing}"
        );
        assert!(timing.contains(&note), "{timing}");
        assert!(
            !timing.contains("fix:") && !timing.contains("move dialogue"),
            "{timing}"
        );
        let scan = s.scan();
        successful(&scan);
        let log = String::from_utf8_lossy(&scan.stderr);
        assert!(log.contains(&note), "{log}");
        assert!(timing_rows(&s).is_empty(), "{log}");

        if opening == -7 {
            let bridge = (1, 43_000, 50_000, "Opening", DRAWING.into());
            mux_mixed(&s, &[&full[..], &[bridge]].concat(), &signs, "all");
            let timing = mixed_timing(&s);
            assert!(
                timing.contains("but its lines shared with track 2 say"),
                "{timing}"
            );
            assert!(
                !timing.contains("shared opening") && !timing.contains("fix:"),
                "{timing}"
            );
            let scan = s.scan();
            successful(&scan);
            let log = String::from_utf8_lossy(&scan.stderr);
            assert!(
                log.contains("its lines shared with track 2 say 7 frames early: no fix"),
                "{log}"
            );
            assert!(!log.contains("shared opening"), "{log}");
            assert!(timing_rows(&s).is_empty(), "{log}");
        }
    }

    let signs = mixed_region("Opening", 0..22, 0);
    let full = [
        mixed_region("Opening", 0..22, -7),
        mixed_region("Dialogue", 24..48, -2),
    ]
    .concat();
    mux_mixed(&s, &full, &signs, "all");
    let timing = mixed_timing(&s);
    assert!(timing.contains("fix: mkvmerge --sync 1:280"), "{timing}");
    assert!(!timing.contains("shared opening"), "{timing}");
    successful(&s.scan());
    let [f]: [Finding; 1] = timing_rows(&s).try_into().unwrap();
    let fix = f.timing.unwrap();
    assert_eq!(fix.track, 1);
    assert_eq!(fix.stretches[0].frames, -7);
    assert!(fix.scope.is_none());
}

/// Track `id` of `file` now, as extract writes it.
fn track(file: &Path, id: usize) -> String {
    let (r, layout) = subcheck_core::mkv::open(file).unwrap();
    let mut out = Vec::new();
    subcheck_core::subs::extract(&r, &layout, &layout.tracks[id], false, &mut out).unwrap();
    String::from_utf8(out).unwrap()
}

fn stdout(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

fn expected(id: usize, ext: &str) -> String {
    std::fs::read_to_string(fixture(&format!("expected/apply.track{id}.{ext}"))).unwrap()
}

/// `apply::run` in process on the setup's run, as `mode` says: what it wrote, every event it
/// reported, and its summary.
fn hooked(s: &Setup, mode: &Mode) -> (String, Vec<Event>, apply::Summary) {
    hooked_with(s, mode, OsStr::new("mkvmerge"))
}

/// [`hooked`], with `mkvmerge` as the mkvmerge program.
fn hooked_with(s: &Setup, mode: &Mode, mkvmerge: &OsStr) -> (String, Vec<Event>, apply::Summary) {
    let events = RefCell::new(Vec::new());
    let mut out = Vec::new();
    let summary = apply::run(
        &s.run(),
        &mut s.store(),
        &s.root.join("state"),
        mode,
        false,
        mkvmerge,
        &mut out,
        &|e| events.borrow_mut().push(e),
    )
    .unwrap();
    (
        String::from_utf8(out).unwrap(),
        events.into_inner(),
        summary,
    )
}

/// The stages `events` give `path`, in order.
fn stages(events: &[Event], path: &str) -> Vec<Stage> {
    events
        .iter()
        .filter_map(|e| match e {
            Event::Stage(p, s) if p == path => Some(*s),
            _ => None,
        })
        .collect()
}

#[test]
fn the_hook_hears_each_stage_and_gets_the_files_block_as_printed() {
    if !have_mkvmerge() {
        return;
    }
    let s = Setup::new();
    let path = s.file.to_string_lossy().into_owned();
    let (out, events, summary) = hooked(
        &s,
        &Mode::Apply {
            backup: true,
            full: false,
        },
    );
    assert_eq!(events[0], Event::Queued(vec![path.clone()]));
    assert_eq!(events[1], Event::File(path.clone()));
    assert_eq!(
        stages(&events, &path),
        [Stage::Plan, Stage::Remux, Stage::Check, Stage::Swap]
    );
    let Some(Event::Done {
        outcomes,
        remuxed,
        marked,
        restamped,
        text,
        ..
    }) = events.last()
    else {
        panic!("no Done: {events:?}");
    };
    assert!(*remuxed);
    // The summary is each fix's outcome, counted.
    let made = outcomes
        .iter()
        .filter(|(_, o)| {
            matches!(
                o,
                Outcome::Patched | Outcome::Respaced { .. } | Outcome::Shifted { .. }
            )
        })
        .count();
    assert_eq!(made, summary.fixed);
    assert_eq!(
        outcomes.len(),
        summary.fixed + summary.already + summary.by_hand + summary.not_found
    );
    // The block is all `out` got but the summary line.
    assert_eq!(
        format!("{text}{}\n", apply::summary_line(&summary, true)),
        out
    );
    let mut saved: Vec<u64> = s.run().applied.into_iter().collect();
    saved.sort_unstable();
    let mut marked = marked.clone();
    marked.sort_unstable();
    assert_eq!(marked, saved);
    assert_eq!(*restamped, Some(file_stamp(&s.file).unwrap()));
}

#[test]
fn a_dry_runs_hook_hears_the_plan_alone_and_nothing_is_marked_or_moved() {
    let s = Setup::new();
    let path = s.file.to_string_lossy().into_owned();
    let stamp = file_stamp(&s.file).unwrap();
    let (out, events, summary) = hooked(&s, &Mode::DryRun);
    assert_eq!(stages(&events, &path), [Stage::Plan]);
    let Some(Event::Done {
        remuxed,
        marked,
        restamped,
        text,
        ..
    }) = events.last()
    else {
        panic!("no Done: {events:?}");
    };
    assert!(!*remuxed);
    assert_eq!(marked.as_slice(), [] as [u64; 0]);
    assert_eq!(*restamped, None);
    assert_eq!(
        format!("{text}{}\n", apply::summary_line(&summary, false)),
        out
    );
    assert!(s.run().applied.is_empty());
    assert_eq!(file_stamp(&s.file).unwrap(), stamp);
}

#[test]
fn a_failed_files_hook_gets_why_its_block_and_the_findings_it_was_to_fix() {
    if !have_mkvmerge() {
        return;
    }
    // Typo fixes and timing fixes in one file.
    let s = Setup::scanned("timing.mkv");
    s.add(&s.file, LATE_TYPO);
    let path = s.file.to_string_lossy().into_owned();
    std::fs::write(
        subcheck_core::apply::backup_path(&s.file),
        "an earlier backup",
    )
    .unwrap();
    let (out, events, summary) = hooked(
        &s,
        &Mode::Apply {
            backup: true,
            full: false,
        },
    );
    let Some(Event::Failed {
        path: failed,
        error,
        text,
        findings,
    }) = events.last()
    else {
        panic!("no Failed: {events:?}");
    };
    assert_eq!(*failed, path);
    assert!(
        error.ends_with(".orig exists: an earlier backup is never overwritten"),
        "{error}"
    );
    // The block is all `out` got but the summary line.
    assert_eq!(
        format!("{text}{}\n", apply::summary_line(&summary, true)),
        out
    );
    let run = s.run();
    let mut accepted: Vec<u64> = run
        .findings
        .iter()
        .filter(|f| run.state_of(f.id) == State::Accepted)
        .map(|f| f.id)
        .collect();
    accepted.sort_unstable();
    let mut findings = findings.clone();
    findings.sort_unstable();
    assert_eq!(findings, accepted);
    assert!(
        run.findings
            .iter()
            .any(|f| f.timing.is_some() && findings.contains(&f.id)),
        "a timing finding among them"
    );
}

#[test]
fn mkvmerges_warning_reaches_the_hook_and_the_file_is_still_done() {
    if !have_mkvmerge() {
        return;
    }
    let s = Setup::new();
    let path = s.file.to_string_lossy().into_owned();
    // mkvmerge, but the remux (`-o` is its second argument) then warns as mkvmerge does: a line,
    // and exit status 1.
    let warns = script(
        &s.root,
        "warning-mkvmerge",
        "mkvmerge \"$@\" || exit $?\n\
         if [ \"$2\" = -o ]; then echo 'Warning: a stand-in warning'; exit 1; fi\n",
    );
    let (_, events, summary) = hooked_with(
        &s,
        &Mode::Apply {
            backup: true,
            full: false,
        },
        warns.as_os_str(),
    );
    assert!(
        events.contains(&Event::Warned {
            path: path.clone(),
            text: "Warning: a stand-in warning".into(),
        }),
        "{events:?}"
    );
    assert!(
        matches!(events.last(), Some(Event::Done { remuxed: true, .. })),
        "{events:?}"
    );
    assert_eq!(summary.failed, 0);
}

#[test]
fn a_dry_run_says_what_would_change_and_writes_nothing() {
    let s = Setup::new();
    let rows = s.rows();
    let o = s.apply(&["--dry-run"]);
    let text = stdout(&o);
    assert!(
        o.status.success(),
        "{text}{}",
        String::from_utf8_lossy(&o.stderr)
    );
    assert!(
        text.contains("  0:00:01.00  befor → before  ok\n"),
        "{text}"
    );
    assert!(
        text.contains(
            "  0:00:05.00  trough → through  by hand: per-letter karaoke (try --karaoke)\n"
        ),
        "{text}"
    );
    assert!(
        text.contains(
            "  0:00:20.00  missing. → mising.  not found: the file changed since the scan\n"
        ),
        "{text}"
    );
    assert!(
        !text.contains("hear."),
        "a rejected finding is not a fix: {text}"
    );
    // Its tracks are written as they are: none early.
    assert!(!text.contains("past the centisecond"), "{text}");
    assert!(
        text.contains(
            "    track 2: {\\i1}Ihave{\\i0} to go.\n         now: {\\i1}I have{\\i0} to go.\n"
        ),
        "{text}"
    );
    assert!(
        text.ends_with(
            "to apply 7, already applied 0, by hand 1, not found 1; 0 remuxed, 0 failed\n"
        ),
        "{text}"
    );
    assert_eq!(
        std::fs::read(&s.file).unwrap(),
        std::fs::read(fixture("apply.mkv")).unwrap()
    );
    assert_eq!(s.rows(), rows);
}

#[test]
fn apply_remuxes_checks_and_swaps_keeping_the_original() {
    if !have_mkvmerge() {
        return;
    }
    let s = Setup::new();
    let o = s.apply(&[]);
    let text = stdout(&o);
    assert!(
        o.status.success(),
        "{text}{}",
        String::from_utf8_lossy(&o.stderr)
    );
    let backup = format!("{}.orig", s.file.display());
    assert!(
        text.contains(&format!(
            "  remuxed, verified (quick), swapped; backup: {backup}\n"
        )),
        "{text}"
    );
    assert!(
        text.ends_with(
            "applied 7, already applied 0, by hand 1, not found 1; 1 remuxed, 0 failed\n"
        ),
        "{text}"
    );
    assert_eq!(
        std::fs::read(&backup).unwrap(),
        std::fs::read(fixture("apply.mkv")).unwrap()
    );
    assert_eq!(
        track(&s.file, 2),
        expected(2, "ass")
            .replace("befor it", "before it")
            .replace("Ihave", "I have")
            .replace("teh second", "the second")
            .replace("happen share", "happen to share")
    );
    assert_eq!(
        track(&s.file, 3),
        expected(3, "ass")
            .replace("Libary", "Library")
            .replace("happen share", "happen to share")
    );
    assert_eq!(
        track(&s.file, 4),
        expected(4, "srt")
            .replace("tehre", "there")
            .replace("acros ", "across ")
    );
    assert!(!subcheck_core::apply::remux_path(&s.file).exists());
    assert_eq!(s.run().applied, [1, 2, 3, 4, 5, 7, 8].into());

    // Again: every fix is in already, so nothing is remuxed, and the backup is no obstacle.
    let o = s.apply(&[]);
    let text = stdout(&o);
    assert!(o.status.success(), "{text}");
    assert!(
        text.contains("  0:00:01.00  befor → before  already applied\n"),
        "{text}"
    );
    assert!(
        text.ends_with(
            "applied 0, already applied 7, by hand 1, not found 1; 0 remuxed, 0 failed\n"
        ),
        "{text}"
    );
    let tracks = s.root.join("state/subcheck/apply");
    assert_eq!(
        std::fs::read_dir(&tracks).unwrap().count(),
        0,
        "{}",
        tracks.display()
    );
}

#[test]
fn header_values_mkvmerge_writes_its_own_way_are_no_difference() {
    if !have_mkvmerge() {
        return;
    }
    let s = Setup::new();
    let mut bytes = std::fs::read(&s.file).unwrap();
    // Track 1 (`jpn`, `ja`) tagged only `fra`, which mkvmerge writes as `fre`.
    patch(
        &mut bytes,
        b"\x22\xB5\x9C\x83jpn",
        1,
        b"\x22\xB5\x9C\x83fra",
    );
    patch(&mut bytes, b"\x22\xB5\x9D\x82ja", 1, b"\xEC\x84\0\0\0\0");
    // Track 2, a fixed one (`en` only), tagged only `fr`, which mkvmerge writes as `fre` and `fr`.
    let en = b"\x22\xB5\x9D\x82en";
    patch(&mut bytes, en, 3, b"\x22\xB5\x9C\x82fr");
    // Track 3, fixed too, tagged `iw`, a deprecated tag mkvmerge writes as `he` (and `heb`).
    patch(&mut bytes, en, 2, b"\x22\xB5\x9D\x82iw");
    // Track 4, fixed too, tagged only `xy`, which mkvmerge reads as `und` and refuses as an option.
    patch(&mut bytes, en, 1, b"\x22\xB5\x9C\x82xy");
    // Track 1's name (copied) and fixed track 3's empty, which mkvmerge leaves out; a Void keeps
    // the length.
    let empty = |left: u8| [b"\x53\x6E\x80\xEC".as_slice(), &[0x80 | left]].concat();
    let commentary = b"\x53\x6E\x8ACommentary";
    patch(&mut bytes, commentary, 1, &[empty(8), vec![0; 8]].concat());
    let name = b"\x53\x6E\x93English Signs/Songs";
    patch(&mut bytes, name, 1, &[empty(17), vec![0; 17]].concat());
    std::fs::write(&s.file, bytes).unwrap();
    let o = s.apply(&[]);
    let text = stdout(&o);
    assert!(
        o.status.success(),
        "{text}{}",
        String::from_utf8_lossy(&o.stderr)
    );
    assert!(
        text.contains("  remuxed, verified (quick), swapped;"),
        "{text}"
    );
    // mkvmerge did write them its own way, and the check took that as no change.
    let (_, layout) = subcheck_core::mkv::open(&s.file).unwrap();
    let header = |id: usize| {
        let t = &layout.tracks[id];
        (t.language.clone(), t.language_bcp47.clone(), t.name.clone())
    };
    assert_eq!(header(1), ("fre".into(), Some("fr".into()), None));
    assert_eq!(
        header(2),
        ("fre".into(), Some("fr".into()), Some("English Full".into()))
    );
    assert_eq!(header(3), ("heb".into(), Some("he".into()), None));
    assert_eq!(
        header(4),
        ("und".into(), Some("und".into()), Some("English SDH".into()))
    );
}

#[test]
fn a_file_whose_text_tracks_are_timed_by_their_default_duration_is_fixed() {
    if !have_mkvmerge() {
        return;
    }
    // The remux leaves out both tracks' DefaultDuration, the one fixed and the one not.
    let s = Setup::with(
        "timed.mkv",
        &[("", "Over tehre", "Over there", &[(0, 0, 2000)])],
        0,
    );
    let o = s.apply(&[]);
    let text = stdout(&o);
    assert!(
        o.status.success(),
        "{text}{}",
        String::from_utf8_lossy(&o.stderr)
    );
    assert!(
        text.ends_with(
            "applied 1, already applied 0, by hand 0, not found 0; 1 remuxed, 0 failed\n"
        ),
        "{text}"
    );
    let expected = |name| std::fs::read_to_string(fixture(&format!("expected/{name}"))).unwrap();
    assert_eq!(
        track(&s.file, 0),
        expected("timed.track0.srt").replace("tehre", "there")
    );
    assert_eq!(track(&s.file, 1), expected("timed.track1.ass"));
    let o = s.apply(&[]);
    assert!(
        stdout(&o).ends_with(
            "applied 0, already applied 1, by hand 0, not found 0; 0 remuxed, 0 failed\n"
        ),
        "{}",
        stdout(&o)
    );
}

#[test]
fn a_fix_on_a_track_whose_times_its_format_cannot_keep_is_left_for_a_hand_fix() {
    if !have_mkvmerge() {
        return;
    }
    // Track 0's lines last 2 s, which its .srt keeps; track 1's a 23.976 fps frame, which a remux
    // makes 42 ms and its .ass 40. The file's other fix is still made, in the one remux.
    let s = Setup::with(
        "timed.mkv",
        &[
            ("", "Over tehre", "Over there", &[(0, 0, 2000)]),
            ("Default", "Over tehre", "Over there", &[(1, 0, 41)]),
        ],
        0,
    );
    let o = s.apply(&[]);
    let text = stdout(&o);
    assert!(
        o.status.success(),
        "{text}{}",
        String::from_utf8_lossy(&o.stderr)
    );
    assert!(
        text.contains(
            "  0:00:00.00  tehre → there  by hand: track 1 cannot use exact .mks (ASS block 1: DefaultDuration 41.708333 ms is not a whole millisecond)\n"
        ),
        "{text}"
    );
    assert!(
        text.ends_with(
            "applied 1, already applied 0, by hand 1, not found 0; 1 remuxed, 0 failed\n"
        ),
        "{text}"
    );
    let expected = |name| std::fs::read_to_string(fixture(&format!("expected/{name}"))).unwrap();
    assert_eq!(
        track(&s.file, 0),
        expected("timed.track0.srt").replace("tehre", "there")
    );
    assert_eq!(track(&s.file, 1), expected("timed.track1.ass"));
}

#[test]
fn a_track_whose_every_time_is_whole_ms_past_the_centisecond_is_written_early_and_synced_back() {
    if !have_mkvmerge() {
        return;
    }
    // Every time in track 0 is 7 ms past the centisecond, which its .ass cannot hold.
    let s = Setup::with(
        "ass-sync7.mkv",
        &[(
            "Default",
            "Out of order in the file",
            "Out of order in this file",
            &[(0, 30_007, 31_007)],
        )],
        0,
    );
    let said = "  track 0: every time is 7 ms past the centisecond: its .ass is written 7 ms early and remuxed with --sync 0:7\n";
    let fixed = std::fs::read_to_string(fixture("expected/ass-sync7.track0.ass"))
        .unwrap()
        .replace("in the file", "in this file");
    // For a remux elsewhere: the command it prints puts the times back too.
    let out = s.root.join("tracks");
    let o = s.apply(&["--tracks-only", out.to_str().unwrap()]);
    let text = stdout(&o);
    assert!(o.status.success(), "{text}");
    assert!(text.contains(said), "{text}");
    let command = text.lines().find(|l| l.starts_with("  mkvmerge ")).unwrap();
    assert!(command.contains(" '--sync' '0:7' "), "{command}");
    assert_eq!(
        std::fs::read_to_string(out.join("ass-sync7.track0.ass")).unwrap(),
        fixed
    );
    // Made here, in one remux the check passes.
    let o = s.apply(&[]);
    let text = stdout(&o);
    assert!(
        o.status.success(),
        "{text}{}",
        String::from_utf8_lossy(&o.stderr)
    );
    assert!(text.contains("  0:00:30.00  the → this  ok\n"), "{text}");
    assert!(text.contains(said), "{text}");
    assert!(
        text.ends_with(
            "applied 1, already applied 0, by hand 0, not found 0; 1 remuxed, 0 failed\n"
        ),
        "{text}"
    );
    assert_eq!(track(&s.file, 0), fixed);
    // Every line starts and lasts as it did.
    let times = |file: &Path| -> Vec<(i64, Option<u64>)> {
        let (r, layout) = subcheck_core::mkv::open(file).unwrap();
        assert_eq!(layout.timestamp_scale, 1_000_000);
        let number = layout.tracks[0].number;
        subcheck_core::blocks::read_tracks(&r, &layout, &[number], true).unwrap()[0]
            .blocks
            .iter()
            .map(|b| (b.timestamp, b.duration))
            .collect()
    };
    assert_eq!(times(&s.file), times(&fixture("ass-sync7.mkv")));
    // Run again, it finds the fix in, and has nothing to write.
    let o = s.apply(&[]);
    let text = stdout(&o);
    assert!(
        text.ends_with(
            "applied 0, already applied 1, by hand 0, not found 0; 0 remuxed, 0 failed\n"
        ),
        "{text}"
    );
    assert!(!text.contains(said), "{text}");
}

#[test]
fn a_track_whose_every_time_has_no_common_offset_is_remuxed_exactly() {
    if !have_mkvmerge() {
        return;
    }
    // ass-sync7's line at 30.007 moved to 30.003 (its Cluster's timestamp), so not every time is
    // 7 ms past the centisecond: no `--sync` puts them all back.
    let s = Setup::with(
        "ass-sync7.mkv",
        &[(
            "Default",
            "Out of order in the file",
            "Out of order in this file",
            &[(0, 30_003, 31_003)],
        )],
        0,
    );
    let mut bytes = std::fs::read(&s.file).unwrap();
    patch(&mut bytes, b"\xE7\x82\x75\x37", 1, b"\xE7\x82\x75\x33");
    std::fs::write(&s.file, &bytes).unwrap();
    let read = || {
        let (r, layout) = subcheck_core::mkv::open(&s.file).unwrap();
        assert_eq!(layout.timestamp_scale, 1_000_000);
        let track = &layout.tracks[0];
        let blocks = subcheck_core::blocks::read_tracks(&r, &layout, &[track.number], true)
            .unwrap()
            .remove(0)
            .blocks;
        (track.codec_private.clone(), blocks)
    };
    let (header, mut expected) = read();
    let changed = expected.iter_mut().find(|b| b.timestamp == 30_003).unwrap();
    changed.payload = String::from_utf8(changed.payload.clone())
        .unwrap()
        .replace("in the file", "in this file")
        .into_bytes();
    let o = s.apply(&["--dry-run"]);
    let text = stdout(&o);
    assert!(o.status.success(), "{text}");
    assert_eq!(text.matches("exact .mks").count(), 1, "{text}");
    assert!(text.contains("0:00:30.003 – 0:00:31.003"), "{text}");
    assert_eq!(std::fs::read(&s.file).unwrap(), bytes);

    let o = s.apply(&[]);
    let text = stdout(&o);
    assert!(
        o.status.success(),
        "{text}{}",
        String::from_utf8_lossy(&o.stderr)
    );
    assert!(!text.contains("--sync"), "{text}");
    assert!(
        text.ends_with(
            "applied 1, already applied 0, by hand 0, not found 0; 1 remuxed, 0 failed\n"
        ),
        "{text}"
    );
    let (actual_header, actual) = read();
    assert_eq!(actual_header, header);
    let packets = |blocks: Vec<subcheck_core::blocks::Block>| {
        blocks
            .into_iter()
            .map(|b| (b.timestamp, b.duration, b.payload))
            .collect::<Vec<_>>()
    };
    assert_eq!(packets(actual), packets(expected));
    let o = s.apply(&[]);
    let text = stdout(&o);
    assert!(o.status.success(), "{text}");
    assert!(
        text.ends_with(
            "applied 0, already applied 1, by hand 0, not found 0; 0 remuxed, 0 failed\n"
        ),
        "{text}"
    );
}

const EXACT_TYPO: &str = "Teh moon ate a biscuit.";
const EXACT_FIX: &str = "The moon ate a biscuit.";
const EXACT_SIMULTANEOUS: &str = "A spoon watched.";
const EXACT_MARKER: &str = r"{\alpha&HFF&}Hidden marker.";
const EXACT_TAG: &str = "Invented source note";
const EXACT_HEADER: &str = "\
[Script Info]
ScriptType: v4.00+
PlayResX: 64
PlayResY: 64

[V4+ Styles]
Format: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding
Style: Default,Arial,10,&H00FFFFFF,&H000000FF,&H00000000,&H00000000,0,0,0,0,100,100,0,0,1,1,0,2,1,1,1,1

[Events]
Format: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text
";

fn exact_ass_setup() -> Setup {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let file = root.join("tiny.mkv");
    let video = root.join("video.mkv");
    let target = root.join("target.ass");
    let peer = root.join("peer.ass");
    let tags = root.join("tags.xml");
    successful(
        &Command::new("ffmpeg")
            .args([
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "color=c=black:s=64x64:r=24000/1001",
            ])
            .args([
                "-frames:v",
                "100",
                "-c:v",
                "libx264",
                "-threads",
                "1",
                "-g",
                "5",
                "-bf",
                "0",
            ])
            .arg(&video)
            .output()
            .unwrap(),
    );
    let typo = ass_row(&(0, 500, 700, "Default", EXACT_TYPO.into()));
    // The marker lies between video frames and comes last in ReadOrder.
    let simultaneous = ass_row(&(1, 500, 700, "Default", EXACT_SIMULTANEOUS.into()));
    let marker = ass_row(&(0, 250, 290, "Default", EXACT_MARKER.into()));
    std::fs::write(
        &target,
        format!("{EXACT_HEADER}{typo}\n{simultaneous}\n{marker}\n"),
    )
    .unwrap();
    let peer_header = EXACT_HEADER.replace("PlayResX: 64", "PlayResX: 96");
    std::fs::write(&peer, format!("{peer_header}{typo}\n")).unwrap();
    std::fs::write(
        &tags,
        format!(
            "<Tags><Tag><Simple><Name>COMMENT</Name><String>{EXACT_TAG}</String></Simple></Tag></Tags>"
        ),
    )
    .unwrap();
    successful(
        &Command::new("mkvmerge")
            .args(["--quiet", "-o"])
            .arg(&file)
            .arg(&video)
            .args(["--language", "0:eng", "--track-name", "0:Moon and spoon"])
            .args([
                "--default-track-flag",
                "0:no",
                "--forced-display-flag",
                "0:yes",
            ])
            .args([
                "--hearing-impaired-flag",
                "0:yes",
                "--compression",
                "0:zlib",
            ])
            .args(["--sync", "0:2", "--tags", &format!("0:{}", tags.display())])
            .arg(&target)
            .args([
                "--language",
                "0:eng",
                "--compression",
                "0:none",
                "--sync",
                "0:2",
            ])
            .arg(&peer)
            .output()
            .unwrap(),
    );
    let s = Setup {
        _dir: dir,
        root,
        file,
    }
    .with_findings(
        &[(
            "Default",
            EXACT_TYPO,
            EXACT_FIX,
            &[(1, 502, 702), (2, 502, 702)],
        )],
        0,
    );
    accept_exact_ass_shift(&s);
    s
}

fn accept_exact_ass_shift(s: &Setup) {
    let mut finding = findings(
        &s.file,
        &[(
            "",
            "1 frame late",
            "shift 1 frame earlier",
            &[(1, 502, 702)],
        )],
    )
    .remove(0);
    finding.source = "timing".into();
    finding.reason = "invented".into();
    let line = |layer, text| LineRef {
        raw: format!("{layer},Default,,0,0,0,,{text}"),
        start_ms: 502,
        end_ms: 702,
    };
    finding.timing = Some(TimingFix {
        track: 1,
        frame_ns: 41_708_333,
        stretches: vec![FixStretch {
            from_ms: None,
            to_ms: None,
            frames: 1,
            first: Some(line(0, EXACT_TYPO)),
            last: Some(line(1, EXACT_SIMULTANEOUS)),
            frame_ms: None,
        }],
        unshifted: vec![],
        scope: None,
        basis: Basis::Cuts {
            times: 2,
            agreeing: 0,
            windows: 0,
        },
    });
    let ids = s.save(&s.file, Check::Timing, vec![finding]);
    s.store()
        .decide(&[decided(ids[0], State::Accepted)])
        .unwrap();
}

fn assert_exact_ass_packets(file: &Path, moved: bool) -> mkv::Layout {
    let (reader, layout) = mkv::open(file).unwrap();
    assert_eq!(layout.timestamp_scale, 1_000_000);
    assert_eq!(layout.tracks.len(), 3);
    let target = &layout.tracks[1];
    let peer = &layout.tracks[2];
    let tracks =
        blocks::read_tracks(&reader, &layout, &[target.number, peer.number], true).unwrap();
    let (start, spelling) = if moved {
        (460, EXACT_FIX)
    } else {
        (502, EXACT_TYPO)
    };
    let typo = format!("0,0,Default,,0,0,0,,{spelling}");
    let marker = format!("2,0,Default,,0,0,0,,{EXACT_MARKER}");
    let simultaneous = format!("1,1,Default,,0,0,0,,{EXACT_SIMULTANEOUS}");
    for (actual, expected) in tracks.iter().zip([
        &[
            (252, Some(40), marker.as_bytes()),
            (start, Some(200), typo.as_bytes()),
            (start, Some(200), simultaneous.as_bytes()),
        ][..],
        &[(502, Some(200), typo.as_bytes())][..],
    ]) {
        let packets: Vec<_> = actual
            .blocks
            .iter()
            .map(|b| (b.timestamp, b.duration, b.payload.as_slice()))
            .collect();
        assert_eq!(packets, expected, "{}", file.display());
    }
    layout
}

fn assert_exact_ass_result(source: &mkv::Layout, file: &Path) {
    let result = assert_exact_ass_packets(file, true);
    assert_ne!(
        source.tracks[1].codec_private,
        source.tracks[2].codec_private
    );
    for (old, new) in source.tracks[1..].iter().zip(&result.tracks[1..]) {
        assert_eq!(new.codec, "S_TEXT/ASS");
        assert_eq!(new.codec_private, old.codec_private);
        assert_eq!(new.name, old.name);
        assert_eq!(new.shown_language(), old.shown_language());
        assert_eq!(new.default, old.default);
        assert_eq!(new.forced, old.forced);
        assert_eq!(new.flags, old.flags);
        assert_eq!(new.encodings, old.encodings);
    }
    assert_eq!(result.tracks[0].uid, source.tracks[0].uid);
    assert_ne!(result.tracks[1].uid, source.tracks[0].uid);
    assert_eq!(result.attachments_at, None);
    assert_eq!(result.chapters_at, None);
    let (reader, _) = mkv::open(file).unwrap();
    let header = reader.header_at(result.tags_at.unwrap()).unwrap();
    let data = reader.data(&header).unwrap();
    let (tags, notes) =
        apply::remux::track_tags_xml(&data, header.data_start, result.tracks[1].uid).unwrap();
    assert!(notes.is_empty(), "{notes:?}");
    assert!(tags.unwrap().contains(EXACT_TAG));
}

#[test]
fn exact_ass_shift_and_shared_typo() {
    if !have_mkvmerge() || !common::have_ffmpeg() {
        return;
    }
    let s = exact_ass_setup();
    let source = assert_exact_ass_packets(&s.file, false);
    let original = std::fs::read(&s.file).unwrap();
    let stamp = file_stamp(&s.file).unwrap();
    let backup = apply::backup_path(&s.file);
    let text = successful(&s.apply(&["--dry-run"]));
    assert!(
        text.contains("to apply 2, already applied 0, by hand 0, not found 0"),
        "{text}"
    );
    assert!(text.contains("Teh → The  ok"), "{text}");
    assert!(
        text.contains("shift 1 frame earlier  ok (2 events moved)"),
        "{text}"
    );
    assert_eq!(text.matches("exact .mks").count(), 1, "{text}");
    assert!(
        text.contains("0:00:00.502 – 0:00:00.702 → 0:00:00.460 – 0:00:00.660"),
        "{text}"
    );
    assert!(text.contains("remuxed with --sync 0:2"), "{text}");
    assert_eq!(std::fs::read(&s.file).unwrap(), original);
    assert_eq!(file_stamp(&s.file).unwrap(), stamp);
    assert!(!backup.exists());
    assert!(!apply::remux_path(&s.file).exists());
    assert!(!s.root.join("state/subcheck/apply").exists());
    assert_eq!(s.rows(), (2, 2, 0));

    let text = successful(&s.apply(&["--full"]));
    assert!(
        text.contains("remuxed, verified (full), swapped;"),
        "{text}"
    );
    assert!(
        text.contains("applied 2, already applied 0, by hand 0, not found 0; 1 remuxed, 0 failed"),
        "{text}"
    );
    assert_exact_ass_result(&source, &s.file);
    assert_eq!(std::fs::read(&backup).unwrap(), original);
    let run = s.run();
    assert_eq!(run.applied, run.findings.iter().map(|f| f.id).collect());
    let applied = std::fs::read(&s.file).unwrap();
    let stamps = (file_stamp(&s.file).unwrap(), file_stamp(&backup).unwrap());
    let text = successful(&s.apply(&[]));
    assert!(
        text.contains("applied 0, already applied 2, by hand 0, not found 0; 0 remuxed, 0 failed"),
        "{text}"
    );
    assert_eq!(std::fs::read(&s.file).unwrap(), applied);
    assert_eq!(std::fs::read(&backup).unwrap(), original);
    assert_eq!(
        (file_stamp(&s.file).unwrap(), file_stamp(&backup).unwrap()),
        stamps
    );
    assert_eq!(s.run().applied, run.applied);
}

fn add_foreign_ass_metadata(root: &Path, exact: &Path, peer: &Path, copied_uid: u64) {
    let foreign_tags = root.join("foreign.xml");
    let foreign_chapters = root.join("chapters.txt");
    std::fs::write(
        &foreign_tags,
        "<Tags><Tag><Simple><Name>COMMENT</Name>\
         <String>Foreign metadata</String></Simple></Tag></Tags>",
    )
    .unwrap();
    std::fs::write(
        &foreign_chapters,
        "CHAPTER01=00:00:00.000\nCHAPTER01NAME=Foreign chapter\n",
    )
    .unwrap();
    let foreign = root.join("foreign.mks");
    successful(
        &Command::new("mkvmerge")
            .args(["--quiet", "-o"])
            .arg(&foreign)
            .arg("--global-tags")
            .arg(&foreign_tags)
            .arg("--chapters")
            .arg(&foreign_chapters)
            .arg("--attach-file")
            .arg(&foreign_tags)
            .args(["--tags", &format!("0:{}", foreign_tags.display())])
            .arg(exact)
            .arg(peer)
            .output()
            .unwrap(),
    );
    successful(
        &Command::new("mkvpropedit")
            .arg(&foreign)
            .args([
                "--edit",
                "track:1",
                "--set",
                &format!("track-uid={copied_uid}"),
            ])
            .output()
            .unwrap(),
    );
    let (_, layout) = mkv::open(&foreign).unwrap();
    assert_eq!(layout.tracks[0].uid, copied_uid);
    assert_eq!(layout.tracks.len(), 2);
    assert!(layout.attachments_at.is_some() && layout.chapters_at.is_some());
    std::fs::rename(&foreign, exact).unwrap();
}

#[test]
fn exact_ass_external_check() {
    if !have_mkvmerge() || !common::have_ffmpeg() {
        return;
    }
    let s = exact_ass_setup();
    let source = assert_exact_ass_packets(&s.file, false);
    let original = std::fs::read(&s.file).unwrap();
    let stamp = file_stamp(&s.file).unwrap();
    let out = s.root.join("other tracks");
    let text = successful(&s.apply(&["--tracks-only", out.to_str().unwrap()]));
    assert!(
        text.contains("to apply 2, already applied 0, by hand 0, not found 0"),
        "{text}"
    );
    let exact = out.join("tiny.track1.mks");
    let peer = out.join("tiny.track2.ass");
    assert!(exact.is_file() && peer.is_file(), "{text}");
    let command = text
        .lines()
        .find(|l| l.starts_with("  mkvmerge "))
        .unwrap()
        .trim();
    let (exact_args, peer_args) = command.split_once(exact.to_str().unwrap()).unwrap();
    assert!(
        !exact_args.contains("'--sync'") && !exact_args.contains("'--sub-charset'"),
        "{command}"
    );
    assert!(
        peer_args.contains("'--sync' '0:2'") && peer_args.contains(peer.to_str().unwrap()),
        "{command}"
    );

    let clean = std::fs::read(&exact).unwrap();
    add_foreign_ass_metadata(&s.root, &exact, &peer, source.tracks[0].uid);
    run_remux_command(command);
    let remuxed = apply::remux_path(&s.file);
    assert_exact_ass_result(&source, &remuxed);
    let good = std::fs::read(&remuxed).unwrap();
    assert!(
        !good
            .windows(b"Foreign metadata".len())
            .any(|w| w == b"Foreign metadata")
    );
    let text = successful(&s.apply(&["--check"]));
    assert!(text.contains("checked (quick): OK"), "{text}");
    assert_eq!(s.rows(), (2, 2, 0));
    assert_eq!(std::fs::read(&s.file).unwrap(), original);
    assert_eq!(std::fs::read(&remuxed).unwrap(), good);

    // Alter a non-edited packet; external verification must compare against the plan.
    let mut changed = clean;
    patch(&mut changed, b"Hidden marker.", 1, b"Hidden market.");
    std::fs::write(&exact, changed).unwrap();
    run_remux_command(command);
    let tampered = std::fs::read(&remuxed).unwrap();
    let o = s.apply(&["--check"]);
    let text = stdout(&o);
    assert_eq!(o.status.code(), Some(1), "{text}");
    assert!(
        text.contains("track 1: exact ASS event 1 at 0:00:00.252 differs"),
        "{text}"
    );
    assert_eq!(std::fs::read(&remuxed).unwrap(), tampered);
    assert_eq!(std::fs::read(&s.file).unwrap(), original);
    assert_eq!(file_stamp(&s.file).unwrap(), stamp);
    assert!(!apply::backup_path(&s.file).exists());
    assert_eq!(s.rows(), (2, 2, 0));
}

/// The apply fixture's per-letter OP row ("go trough it", letters 20 px apart from x 200 in track
/// 3) as `--karaoke` leaves it: an h after the t, the row spread 10 px each way about its centre.
fn karaoke_row() -> String {
    use std::fmt::Write as _;
    let mut out = String::new();
    for (i, c) in "go through it".chars().enumerate() {
        let x = 190 + 20 * i;
        let c = c.to_string().replace(' ', "");
        writeln!(
            out,
            "Dialogue: 0,0:00:05.00,0:00:07.00,OP,,0,0,0,fx,{{\\an5\\pos({x},40)}}{c}"
        )
        .unwrap();
    }
    out
}

#[test]
fn karaoke_is_re_spaced_with_the_flag() {
    if !have_mkvmerge() {
        return;
    }
    let s = Setup::new();
    let dry = stdout(&s.apply(&["--dry-run", "--karaoke"]));
    assert!(
        dry.contains(
            "  0:00:05.00  trough → through  karaoke re-spaced by +20 px: check it (review, o)\n"
        ),
        "{dry}"
    );
    assert!(
        dry.contains(
            "    track 3: go trough it\n         now: go through it (karaoke letters: 1 added, 12 moved)\n"
        ),
        "{dry}"
    );
    // Remuxed elsewhere from the tracks it writes: the check needs --karaoke too, and says so.
    let out = s.root.join("tracks");
    let text = stdout(&s.apply(&["--tracks-only", out.to_str().unwrap(), "--karaoke"]));
    assert!(text.ends_with(" --check --karaoke\n"), "{text}");
    let command = text.lines().find(|l| l.starts_with("  mkvmerge ")).unwrap();
    let ran = Command::new("sh")
        .arg("-c")
        .arg(command.trim())
        .output()
        .unwrap();
    assert!(
        ran.status.success(),
        "{}",
        String::from_utf8_lossy(&ran.stdout)
    );
    let o = s.apply(&["--check", "--karaoke"]);
    assert!(o.status.success(), "{}", stdout(&o));
    assert_eq!(s.apply(&["--check"]).status.code(), Some(1));
    std::fs::remove_file(subcheck_core::apply::remux_path(&s.file)).unwrap();
    let o = s.apply(&["--karaoke"]);
    let text = stdout(&o);
    assert!(
        o.status.success(),
        "{text}{}",
        String::from_utf8_lossy(&o.stderr)
    );
    assert!(
        text.ends_with(
            "applied 8, already applied 0, by hand 0, not found 1; 1 remuxed, 0 failed\n"
        ),
        "{text}"
    );
    let before = expected(3, "ass");
    let start = before.find("Dialogue: 0,0:00:05.00").unwrap();
    let end = before.rfind("}t\n").unwrap() + 3;
    let after = format!("{}{}{}", &before[..start], karaoke_row(), &before[end..])
        .replace("Libary", "Library")
        .replace("happen share", "happen to share");
    assert_eq!(track(&s.file, 3), after);
    // In now: a second run finds it so, karaoke or not.
    let text = stdout(&s.apply(&[]));
    assert!(
        text.contains("  0:00:05.00  trough → through  already applied\n"),
        "{text}"
    );
}

#[test]
fn no_backup_keeps_nothing_and_checks_every_frame() {
    if !have_mkvmerge() {
        return;
    }
    let s = Setup::new();
    let o = s.apply(&["--no-backup"]);
    let text = stdout(&o);
    assert!(
        o.status.success(),
        "{text}{}",
        String::from_utf8_lossy(&o.stderr)
    );
    assert!(
        text.contains("  remuxed, verified (full), swapped; no backup kept\n"),
        "{text}"
    );
    assert!(!subcheck_core::apply::backup_path(&s.file).exists());
}

#[test]
fn a_dry_run_says_a_file_with_an_earlier_backup_in_the_way_would_fail() {
    let s = Setup::new();
    let backup = subcheck_core::apply::backup_path(&s.file);
    std::fs::write(&backup, "an earlier backup").unwrap();
    let o = s.apply(&["--dry-run"]);
    let text = stdout(&o);
    assert_eq!(o.status.code(), Some(1), "{text}");
    // The plan first, as for any dry run, then why apply would stop.
    assert!(
        text.contains("  0:00:01.00  befor → before  ok\n"),
        "{text}"
    );
    assert!(
        text.contains(".orig exists: an earlier backup is never overwritten\n"),
        "{text}"
    );
    assert!(text.contains("  failed: "), "{text}");
    assert!(text.ends_with("; 0 remuxed, 1 failed\n"), "{text}");
    assert_eq!(
        std::fs::read_to_string(&backup).unwrap(),
        "an earlier backup"
    );
    assert_eq!(
        std::fs::read(&s.file).unwrap(),
        std::fs::read(fixture("apply.mkv")).unwrap()
    );
    assert!(s.run().applied.is_empty());
}

#[test]
fn a_dry_run_after_apply_finds_the_fixes_in_and_does_not_fail_on_their_backup() {
    if !have_mkvmerge() {
        return;
    }
    let s = Setup::new();
    let o = s.apply(&[]);
    assert!(o.status.success(), "{}", stdout(&o));
    assert!(subcheck_core::apply::backup_path(&s.file).exists());
    let o = s.apply(&["--dry-run"]);
    let text = stdout(&o);
    assert!(o.status.success(), "{text}");
    assert!(!text.contains("failed: "), "{text}");
    assert!(text.contains("to apply 0, already applied "), "{text}");
}

#[test]
fn an_earlier_backup_is_never_overwritten() {
    if !have_mkvmerge() {
        return;
    }
    let s = Setup::new();
    let backup = subcheck_core::apply::backup_path(&s.file);
    std::fs::write(&backup, "an earlier backup").unwrap();
    let o = s.apply(&[]);
    let text = stdout(&o);
    assert_eq!(o.status.code(), Some(1), "{text}");
    assert!(
        text.contains("exists: an earlier backup is never overwritten"),
        "{text}"
    );
    assert!(text.ends_with("; 0 remuxed, 1 failed\n"), "{text}");
    assert_eq!(
        std::fs::read_to_string(&backup).unwrap(),
        "an earlier backup"
    );
    assert_eq!(
        std::fs::read(&s.file).unwrap(),
        std::fs::read(fixture("apply.mkv")).unwrap()
    );
}

#[test]
fn a_bad_remux_leaves_the_original_and_no_remux_behind() {
    let s = Setup::new();
    // Each reads no languages (`-J`), as mkvmerge reads a file it knows no tracks in.
    let known = "[ \"$1\" = --version ] && exit 0\n[ \"$1\" = -J ] && echo '{}' && exit 0\n";
    // Says it worked, but writes garbage where the remux goes (its third argument, after -o).
    let garbage = script(&s.root, "garbage", &format!("{known}echo junk > \"$3\"\n"));
    let o = s.apply(&["--mkvmerge", garbage.to_str().unwrap()]);
    let text = stdout(&o);
    assert_eq!(o.status.code(), Some(1), "{text}");
    assert!(text.contains("  failed: reading "), "{text}");
    // Fails outright.
    let fails = script(
        &s.root,
        "fails",
        &format!("{known}echo 'Error: no' >&2\nexit 2\n"),
    );
    let o = s.apply(&["--mkvmerge", fails.to_str().unwrap()]);
    let text = stdout(&o);
    assert_eq!(o.status.code(), Some(1), "{text}");
    assert!(
        text.contains("  failed: mkvmerge failed (exit status: 2): Error: no\n"),
        "{text}"
    );
    // Cannot read the original's languages: told before any remux.
    let unread = script(
        &s.root,
        "unread",
        "[ \"$1\" = --version ] && exit 0\n[ \"$1\" = -J ] && echo 'Error: cannot read' >&2 && exit 2\necho junk > \"$3\"\n",
    );
    let o = s.apply(&["--mkvmerge", unread.to_str().unwrap()]);
    let text = stdout(&o);
    assert_eq!(o.status.code(), Some(1), "{text}");
    assert!(
        text.contains("  failed: mkvmerge -J failed (exit status: 2): Error: cannot read\n"),
        "{text}"
    );
    assert_eq!(
        std::fs::read(&s.file).unwrap(),
        std::fs::read(fixture("apply.mkv")).unwrap()
    );
    assert!(!subcheck_core::apply::remux_path(&s.file).exists());
    assert!(!subcheck_core::apply::backup_path(&s.file).exists());
    let tracks = s.root.join("state/subcheck/apply");
    assert_eq!(
        std::fs::read_dir(&tracks).unwrap().count(),
        0,
        "{}",
        tracks.display()
    );
    assert_eq!(s.run().applied.len(), 0);
}

#[test]
fn a_stop_during_the_remux_leaves_no_track_file_behind() {
    use std::os::unix::process::ExitStatusExt;
    use std::process::Stdio;
    use std::time::{Duration, Instant};
    if !have_mkvmerge() {
        return;
    }
    let s = Setup::new();
    let marker = s.root.join("remuxing");
    // mkvmerge, but the remux (`-o` is its second argument) writes a marker and waits to be
    // stopped.
    let slow = script(
        &s.root,
        "slow-mkvmerge",
        &format!(
            "if [ \"$2\" = -o ]; then : > '{}'; exec sleep 60; fi\nexec mkvmerge \"$@\"\n",
            marker.display()
        ),
    );
    let mut apply = Command::new(env!("CARGO_BIN_EXE_subcheck"))
        .arg("apply")
        .args(["--mkvmerge", slow.to_str().unwrap()])
        .env("XDG_STATE_HOME", s.root.join("state"))
        .env("SUBCHECK_DB", s.db())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(30);
    while !marker.exists() {
        assert!(
            apply.try_wait().unwrap().is_none(),
            "apply ended before its remux"
        );
        assert!(Instant::now() < deadline, "the remux never started");
        std::thread::sleep(Duration::from_millis(20));
    }
    // The remux reads the fixed tracks from here: the stop comes while they are there.
    let tracks = s.root.join("state/subcheck/apply");
    assert!(std::fs::read_dir(&tracks).unwrap().count() > 0);
    let pid = rustix::process::Pid::from_child(&apply);
    rustix::process::kill_process(pid, rustix::process::Signal::INT).unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    let status = loop {
        if let Some(status) = apply.try_wait().unwrap() {
            break status;
        }
        assert!(Instant::now() < deadline, "apply did not end on SIGINT");
        std::thread::sleep(Duration::from_millis(20));
    };
    assert_eq!(status.signal(), Some(libc::SIGINT), "{status}");
    let left: Vec<_> = std::fs::read_dir(&tracks)
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert!(left.is_empty(), "left in {}: {left:?}", tracks.display());
    assert!(!subcheck_core::apply::remux_path(&s.file).exists());
    assert!(!subcheck_core::apply::backup_path(&s.file).exists());
    assert_eq!(
        std::fs::read(&s.file).unwrap(),
        std::fs::read(fixture("apply.mkv")).unwrap()
    );
}

#[test]
fn a_file_an_apply_is_at_is_refused_to_another_until_its_mkvmerge_ends_too() {
    use std::process::Stdio;
    use std::time::{Duration, Instant};
    if !have_mkvmerge() {
        return;
    }
    let s = Setup::new();
    let original = std::fs::read(&s.file).unwrap();
    let marker = s.root.join("remuxing");
    // mkvmerge, but the remux says its process and goes on until it is stopped.
    let slow = script(
        &s.root,
        "slow-mkvmerge",
        &format!(
            "if [ \"$2\" = -o ]; then echo half > \"$3\"; echo $$ > '{0}.new'; mv '{0}.new' '{0}'; \
             exec sleep 120; fi\nexec mkvmerge \"$@\"\n",
            marker.display()
        ),
    );
    let mut first = Command::new(env!("CARGO_BIN_EXE_subcheck"))
        .arg("apply")
        .args(["--mkvmerge", slow.to_str().unwrap()])
        .env("XDG_STATE_HOME", s.root.join("state"))
        .env("SUBCHECK_DB", s.db())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(30);
    while !marker.exists() {
        assert!(
            first.try_wait().unwrap().is_none(),
            "apply ended before its remux"
        );
        assert!(Instant::now() < deadline, "the remux never started");
        std::thread::sleep(Duration::from_millis(20));
    }
    let remuxed = subcheck_core::apply::remux_path(&s.file);
    let refused = |when: &str| {
        let o = s.apply(&[]);
        let text = stdout(&o);
        assert_eq!(o.status.code(), Some(1), "{when}: {text}");
        assert!(
            text.contains("  failed: another apply is working on this file\n"),
            "{when}: {text}"
        );
        assert_eq!(std::fs::read_to_string(&remuxed).unwrap(), "half\n");
        assert_eq!(std::fs::read(&s.file).unwrap(), original);
    };
    refused("while the first apply runs");
    // `kill -9`, which leaves its mkvmerge writing.
    first.kill().unwrap();
    first.wait().unwrap();
    refused("while the mkvmerge it left runs");
    let left = std::fs::read_to_string(&marker).unwrap();
    let left = rustix::process::Pid::from_raw(left.trim().parse().unwrap()).unwrap();
    rustix::process::kill_process(left, rustix::process::Signal::KILL).unwrap();
    // Free now, though the lock's file and the half remux are still there. Tried for a while: the
    // killed mkvmerge takes a moment to go.
    let deadline = Instant::now() + Duration::from_secs(10);
    let o = loop {
        let o = s.apply(&[]);
        if !stdout(&o).contains("another apply is working") || Instant::now() > deadline {
            break o;
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    let text = successful(&o);
    assert!(text.contains("swapped"), "{text}");
    assert_ne!(std::fs::read(&s.file).unwrap(), original);
    assert!(!remuxed.exists());
    let locks = s.root.join("state/subcheck/locks");
    assert_eq!(std::fs::read_dir(locks).unwrap().count(), 0);
}

#[test]
fn no_mkvmerge_stops_before_any_file() {
    let s = Setup::new();
    let o = s.apply(&["--mkvmerge", s.root.join("none").to_str().unwrap()]);
    assert_eq!(o.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&o.stderr).contains("not found: install mkvtoolnix"));
    assert_eq!(stdout(&o), "");
}

#[test]
fn an_unwritable_directory_points_to_tracks_only() {
    if !have_mkvmerge() {
        return;
    }
    if rustix::process::geteuid().is_root() {
        eprintln!("skipped: root writes anywhere");
        return;
    }
    let s = Setup::new();
    let media = s.file.parent().unwrap();
    let mode = |m| {
        std::fs::set_permissions(media, std::os::unix::fs::PermissionsExt::from_mode(m)).unwrap();
    };
    mode(0o555);
    let o = s.apply(&[]);
    mode(0o755);
    let text = stdout(&o);
    assert_eq!(o.status.code(), Some(1), "{text}");
    assert!(text.contains("(use --tracks-only)"), "{text}");
}

#[test]
fn tracks_only_then_a_remux_elsewhere_then_check_then_apply_records() {
    if !have_mkvmerge() {
        return;
    }
    let s = Setup::new();
    let out = s.root.join("tracks");
    let name = s.run().name;
    let o = s.apply(&[&name, "--tracks-only", out.to_str().unwrap()]);
    let text = stdout(&o);
    assert!(o.status.success(), "{text}");
    for (id, ext) in [(2, "ass"), (3, "ass"), (4, "srt")] {
        let wrote = out.join(format!("apply.track{id}.{ext}"));
        assert!(
            text.contains(&format!("  wrote {}\n", wrote.display())),
            "{text}"
        );
    }
    assert_eq!(
        std::fs::read(&s.file).unwrap(),
        std::fs::read(fixture("apply.mkv")).unwrap()
    );
    assert!(
        text.ends_with(&format!(
            "\nOnce they are remuxed, check them with: subcheck apply {name} --check\n"
        )),
        "{text}"
    );
    // The files under a path are named by it, quoted for the shell.
    let media = s.root.join("media");
    let other = s.root.join("other tracks");
    let text = stdout(&s.apply(&[
        media.to_str().unwrap(),
        "--tracks-only",
        other.to_str().unwrap(),
    ]));
    assert!(
        text.ends_with(&format!(
            "check them with: subcheck apply '{}' --check\n",
            media.display()
        )),
        "{text}"
    );
    // Nothing built yet.
    let o = s.apply(&["--check"]);
    assert_eq!(o.status.code(), Some(1));
    assert!(
        stdout(&o).contains("  failed: not built yet: "),
        "{}",
        stdout(&o)
    );
    // The printed command, run as given, as on the server.
    let command = text.lines().find(|l| l.starts_with("  mkvmerge ")).unwrap();
    let ran = Command::new("sh")
        .arg("-c")
        .arg(command.trim())
        .output()
        .unwrap();
    assert!(
        ran.status.success(),
        "{}",
        String::from_utf8_lossy(&ran.stdout)
    );
    let o = s.apply(&["--check"]);
    let text = stdout(&o);
    assert!(o.status.success(), "{text}");
    let remuxed = subcheck_core::apply::remux_path(&s.file);
    assert!(
        text.contains(&format!("  {} checked (quick): OK\n", remuxed.display())),
        "{text}"
    );
    assert_eq!(s.run().applied.len(), 0, "check records nothing");
    // The swap, done by hand; then apply finds every fix in and records it.
    std::fs::rename(&remuxed, &s.file).unwrap();
    let o = s.apply(&[]);
    let text = stdout(&o);
    assert!(o.status.success(), "{text}");
    assert!(
        text.ends_with(
            "applied 0, already applied 7, by hand 1, not found 1; 0 remuxed, 0 failed\n"
        ),
        "{text}"
    );
    assert_eq!(s.run().applied.len(), 7);
}

#[test]
fn after_apply_the_next_scan_leaves_the_file_alone_and_its_findings_stand() {
    if !have_mkvmerge() {
        return;
    }
    // The fake LLM finds the planted "befor" and "trough": one accepted, one rejected.
    let s = Setup::scanned("typos.mkv");
    let first = s.run();
    let typos: Vec<(u64, &str)> = first
        .findings
        .iter()
        .map(|f| (f.id, f.original.as_str()))
        .collect();
    assert_eq!(
        typos,
        [(1, "We should leave befor it rains."), (2, "go trough it")]
    );
    s.store().decide(&[decided(2, State::Rejected)]).unwrap();
    let calls = || {
        std::fs::read_to_string(s.root.join("llm-calls.log"))
            .unwrap_or_default()
            .lines()
            .count()
    };
    let asked = calls();
    let o = s.apply(&[]);
    assert!(o.status.success(), "{}", stdout(&o));
    // The swap moved the file's checks with it: nothing to check, and the LLM not asked.
    let o = s.scan();
    let err = String::from_utf8_lossy(&o.stderr).into_owned();
    assert!(o.status.success(), "{err}");
    assert!(err.contains("Nothing to check: 1 unchanged"), "{err}");
    assert_eq!(calls(), asked);
    // Both findings stand: the fixed one applied, the rejected one rejected.
    let now = s
        .store()
        .view(&Selector::Paths(vec![s.file.clone()]))
        .unwrap();
    let states: Vec<(&str, State, bool)> = now
        .findings
        .iter()
        .map(|f| {
            (
                f.original.as_str(),
                now.state_of(f.id),
                now.applied.contains(&f.id),
            )
        })
        .collect();
    assert_eq!(
        states,
        [
            ("We should leave befor it rains.", State::Accepted, true),
            ("go trough it", State::Rejected, false),
        ]
    );
}

#[test]
fn a_run_with_nothing_accepted_has_nothing_to_do() {
    let s = Setup::new();
    let rejected: Vec<Decision> = (1..=10)
        .map(|finding| decided(finding, State::Rejected))
        .collect();
    s.store().decide(&rejected).unwrap();
    let name = s.run().name;
    let o = s.apply(&[&name, "--dry-run"]);
    assert!(o.status.success());
    assert!(
        stdout(&o).starts_with("No accepted fixes in run "),
        "{}",
        stdout(&o)
    );
}

#[test]
fn files_of_one_name_get_track_files_of_their_own() {
    let s = Setup::new();
    std::fs::create_dir(s.root.join("media/b")).unwrap();
    let other = s.root.join("media/b/apply.mkv");
    std::fs::copy(fixture("apply.mkv"), &other).unwrap();
    s.add(&other, APPLY_LINES);
    let out = s.root.join("tracks");
    let o = s.apply(&["--tracks-only", out.to_str().unwrap()]);
    let text = stdout(&o);
    assert!(o.status.success(), "{text}");
    for n in [1, 2] {
        for (id, ext) in [(2, "ass"), (3, "ass"), (4, "srt")] {
            let wrote = out.join(format!("apply.{n}.track{id}.{ext}"));
            assert!(
                text.contains(&format!("  wrote {}\n", wrote.display())),
                "{text}"
            );
            assert!(wrote.exists());
        }
    }
}

#[test]
fn an_ffmpeg_file_with_cues_for_only_some_events_loses_none() {
    if !have_mkvmerge() {
        return;
    }
    let lines: &[Line] = &[(
        "Default",
        "Out of order in the file",
        "Out of order in this file",
        &[(0, 30000, 31000)],
    )];
    let s = Setup::with("ass-ffmpeg.mkv", lines, 0);
    // The last CuePoint (the event at 1:05.07) now names track 2: the Cues lead to only four of
    // the five events, and an ffmpeg file has no statistics to say they are short.
    let mut bytes = std::fs::read(&s.file).unwrap();
    let cue_track_1 = [0xF7, 0x81, 0x01];
    let last = (0..bytes.len())
        .rfind(|&i| bytes[i..].starts_with(&cue_track_1))
        .unwrap();
    bytes[last + 2] = 0x02;
    std::fs::write(&s.file, bytes).unwrap();
    let o = s.apply(&[]);
    let text = stdout(&o);
    assert!(
        o.status.success(),
        "{text}{}",
        String::from_utf8_lossy(&o.stderr)
    );
    assert_eq!(
        track(&s.file, 0),
        std::fs::read_to_string(fixture("expected/ass-ffmpeg.track0.ass"))
            .unwrap()
            .replace("in the file", "in this file")
    );
}

#[test]
fn a_file_ffmpeg_wrote_last_is_fixed_and_passes_the_quick_check() {
    if !have_mkvmerge() {
        return;
    }
    // Statistics tags ffmpeg kept from before it re-encoded the audio, and the attachment,
    // chapters and headers as ffmpeg writes them: mkvmerge's remux writes them its own way.
    let lines: &[Line] = &[(
        "Default",
        "We should leave befor it rains.",
        "We should leave before it rains.",
        &[(2, 1000, 2500)],
    )];
    let s = Setup::with("apply-ffmpeg.mkv", lines, 0);
    let o = s.apply(&[]);
    let text = stdout(&o);
    assert!(
        o.status.success(),
        "{text}{}",
        String::from_utf8_lossy(&o.stderr)
    );
    assert!(
        text.contains("  remuxed, verified (quick), swapped;"),
        "{text}"
    );
    assert_eq!(
        track(&s.file, 2),
        std::fs::read_to_string(fixture("expected/apply-ffmpeg.track2.ass"))
            .unwrap()
            .replace("befor it", "before it")
    );
}

#[test]
fn apply_inserts_a_letter_in_a_static_per_letter_ass_sign() {
    if !have_mkvmerge() {
        return;
    }
    let raw = r"N{*\fax0.492}i{*\fax0.483}g{*\fax0.480}h{*\fax0.462}h{*\fax0.453}a{*\fax0.444}w{*\fax0.435}k";
    let want = r"N{*\fax0.492}i{*\fax0.483}g{*\fax0.480}h{*\fax0.471}t{*\fax0.462}h{*\fax0.453}a{*\fax0.444}w{*\fax0.435}k";
    let s = Setup::with_changed(
        "apply.mkv",
        &[("Default", "Nighhawk", "Nighthawk", &[(2, 1000, 2500)])],
        0,
        |file| {
            let sign = file.with_file_name("sign.ass");
            let temp = file.with_file_name("temp.mkv");
            std::fs::write(
                &sign,
                expected(2, "ass").replace("We should leave befor it rains.", raw),
            )
            .unwrap();
            let o = Command::new("mkvmerge")
                .args(["--quiet", "-o"])
                .arg(&temp)
                .arg("--no-subtitles")
                .arg(file)
                .args(["--language", "0:eng"])
                .arg(&sign)
                .output()
                .unwrap();
            assert_command_succeeded(&o);
            std::fs::rename(temp, file).unwrap();
        },
    );
    let original_track = track(&s.file, 2);
    assert!(original_track.contains(raw), "{original_track}");
    let original_mkv = std::fs::read(&s.file).unwrap();

    let o = s.apply(&["--dry-run"]);
    assert_command_succeeded(&o);
    let text = stdout(&o);
    assert!(text.contains("to apply 1,"), "{text}");
    assert_eq!(std::fs::read(&s.file).unwrap(), original_mkv);

    let o = s.apply(&["--full"]);
    assert_command_succeeded(&o);
    let text = stdout(&o);
    assert!(
        text.contains("remuxed, verified (full), swapped;"),
        "{text}"
    );
    assert_eq!(track(&s.file, 2), original_track.replace(raw, want));
    assert_eq!(
        std::fs::read(apply::backup_path(&s.file)).unwrap(),
        original_mkv
    );

    let o = s.apply(&[]);
    assert_command_succeeded(&o);
    let text = stdout(&o);
    assert!(
        text.contains("applied 0, already applied 1, by hand 0, not found 0; 0 remuxed, 0 failed"),
        "{text}"
    );
}

const ASS_LINE_BREAK: &str = "ass-line-break.mkv";
const ASS_LINE_SOURCE: &str = r"Grape\Nfruit \Nwater";
const ASS_LINE_RESULT: &str = r"Grape-\Nfruit";

fn ass_line_break_setup() -> Setup {
    let s = Setup::copy(ASS_LINE_BREAK);
    assert_command_succeeded(&s.scan_with_reply(Some("L1\tGrapefruit\tJoin the word")));
    let run = s.run();
    let [finding] = run.findings.as_slice() else {
        panic!("expected one grouped finding, got {:?}", run.findings);
    };
    assert_eq!(finding.original, "Grape fruit water");
    assert_eq!(finding.suggestion, "Grapefruit");
    assert_eq!(finding.style, "Sign");
    let occurrences: Vec<_> = (0..14)
        .flat_map(|i| {
            [1, 2].map(|track| Occurrence {
                track,
                start_ms: 1000 + 40 * i,
                end_ms: 1040 + 40 * i,
            })
        })
        .collect();
    assert_eq!(finding.occurrences, occurrences);
    let per_track = [1, 2].map(|id| finding.occurrences.iter().filter(|o| o.track == id).count());
    assert_eq!((finding.occurrences.len(), per_track), (28, [14, 14]));
    s
}

fn approve_ass_line_break(s: &Setup) -> AssLayout {
    approve_layout(s, s.run().findings[0].id)
}

fn approve_layout(s: &Setup, id: u64) -> AssLayout {
    let mut store = s.store();
    let run = store.file_view(s.file.to_str().unwrap()).unwrap();
    let finding = run.findings.iter().find(|f| f.id == id).unwrap();
    let rows = s.rows();
    let stamp = file_stamp(&s.file).unwrap();
    let preview = apply::preview_layout(&run, finding).unwrap();
    assert_eq!(s.rows(), rows);
    assert_eq!(file_stamp(&s.file).unwrap(), stamp);
    store
        .decide(&[Decision {
            layout: Some(preview.clone()),
            ..decided(finding.id, State::Accepted)
        }])
        .unwrap();
    preview
}

fn dialogue(ass: &str) -> Vec<&str> {
    ass.lines()
        .filter(|l| l.starts_with("Dialogue: "))
        .collect()
}

#[test]
fn ass_line_break_normal_apply_and_check() {
    if !have_mkvmerge() {
        return;
    }
    let s = ass_line_break_setup();
    let original_mkv = std::fs::read(&s.file).unwrap();
    let originals = [1, 2].map(|id| track(&s.file, id));
    s.store()
        .decide(&[decided(s.run().findings[0].id, State::Accepted)])
        .unwrap();
    let o = s.apply(&["--dry-run"]);
    assert_command_succeeded(&o);
    let text = stdout(&o);
    assert!(text.contains("the change crosses formatting"), "{text}");
    assert!(text.contains("to apply 0,"), "{text}");
    assert_eq!(std::fs::read(&s.file).unwrap(), original_mkv);
    assert!(s.run().applied.is_empty());

    let preview = approve_ass_line_break(&s);
    assert_eq!(preview.source_rows, ["Grape", "fruit", "water"]);
    assert_eq!(preview.result_rows, ["Grape-", "fruit"]);
    for id in [1, 2] {
        let events: Vec<_> = preview
            .events
            .iter()
            .filter(|e| e.occurrence.track == id)
            .collect();
        assert_eq!(events.len(), 14);
        for (i, event) in events.into_iter().enumerate() {
            let x = 100 + 20 * id + i;
            let tag = if i % 2 == 0 {
                format!(r"\pos({x},70)")
            } else {
                format!(r"\move({x},70,{},70,0,40)", x + 10)
            };
            assert_eq!(
                event.source,
                format!("0,Sign,,0,0,0,,{{{tag}}}{ASS_LINE_SOURCE}")
            );
            assert_eq!(
                event.result,
                format!("0,Sign,,0,0,0,,{{{tag}}}{ASS_LINE_RESULT}")
            );
        }
    }
    assert_eq!(preview.events.len(), 28);
    let (text, _, summary) = hooked(&s, &Mode::DryRun);
    assert_eq!(summary.fixed, 1, "{text}");
    assert_eq!(text.matches(ASS_LINE_SOURCE).count(), 28, "{text}");
    assert_eq!(text.matches(ASS_LINE_RESULT).count(), 28, "{text}");

    let command = tracks_only_command(&s);
    run_remux_command(&command);
    let o = s.apply(&["--check"]);
    assert_command_succeeded(&o);
    assert!(stdout(&o).contains("checked (quick): OK"), "{}", stdout(&o));

    let exported = s.root.join("other tracks/ass-line-break.track1.ass");
    let ass = std::fs::read_to_string(&exported).unwrap();
    std::fs::write(
        &exported,
        ass.replacen(ASS_LINE_RESULT, r"Grape-\N\Nfruit", 1),
    )
    .unwrap();
    std::fs::remove_file(apply::remux_path(&s.file)).unwrap();
    run_remux_command(&command);
    let o = s.apply(&["--check"]);
    assert_eq!(o.status.code(), Some(1), "{}", stdout(&o));
    assert!(
        stdout(&o).contains("track 1: the event at 0:00:01.00 differs"),
        "{}",
        stdout(&o)
    );
    assert_eq!(std::fs::read(&s.file).unwrap(), original_mkv);
    assert!(s.run().applied.is_empty());
    assert!(!apply::backup_path(&s.file).exists());
    std::fs::remove_file(apply::remux_path(&s.file)).unwrap();

    let o = s.apply(&[]);
    assert_command_succeeded(&o);
    assert!(
        stdout(&o)
            .contains("applied 1, already applied 0, by hand 0, not found 0; 1 remuxed, 0 failed"),
        "{}",
        stdout(&o)
    );
    for (id, original) in [1, 2].into_iter().zip(originals) {
        assert_eq!(original.matches(ASS_LINE_SOURCE).count(), 14);
        assert_eq!(
            dialogue(&track(&s.file, id)),
            dialogue(&original.replace(ASS_LINE_SOURCE, ASS_LINE_RESULT))
        );
    }
    assert!(track(&s.file, 1).contains("Untouched sibling"));
    assert_eq!(
        std::fs::read(apply::backup_path(&s.file)).unwrap(),
        original_mkv
    );
    assert_eq!(s.run().applied.len(), 1);
}

#[test]
fn ass_line_break_retries_after_mark_failure() {
    if !have_mkvmerge() {
        return;
    }
    let s = ass_line_break_setup();
    approve_ass_line_break(&s);
    let original = std::fs::read(&s.file).unwrap();
    let db = rusqlite::Connection::open(s.db()).unwrap();
    db.execute_batch(
        "CREATE TRIGGER fail_mark BEFORE INSERT ON applied
         BEGIN SELECT RAISE(ABORT, 'test mark failure'); END;",
    )
    .unwrap();
    let o = s.apply(&[]);
    assert_eq!(o.status.code(), Some(1), "{}", stdout(&o));
    assert!(
        String::from_utf8_lossy(&o.stderr).contains("test mark failure"),
        "{o:?}"
    );
    assert!(
        stdout(&o).contains("remuxed, verified (quick), swapped;"),
        "{o:?}"
    );
    let backup = apply::backup_path(&s.file);
    assert_eq!(std::fs::read(&backup).unwrap(), original);
    let applied = std::fs::read(&s.file).unwrap();
    let stamps = (file_stamp(&s.file).unwrap(), file_stamp(&backup).unwrap());
    assert_ne!(applied, original);
    assert!(s.run().applied.is_empty());

    db.execute_batch("DROP TRIGGER fail_mark").unwrap();
    let o = s.apply(&[]);
    assert_command_succeeded(&o);
    assert!(
        stdout(&o)
            .contains("applied 0, already applied 1, by hand 0, not found 0; 0 remuxed, 0 failed"),
        "{}",
        stdout(&o)
    );
    assert_eq!(std::fs::read(&s.file).unwrap(), applied);
    assert_eq!(std::fs::read(&backup).unwrap(), original);
    assert_eq!(
        (file_stamp(&s.file).unwrap(), file_stamp(&backup).unwrap()),
        stamps
    );
    let run = s.run();
    assert_eq!(run.applied.len(), 1);
    assert!(run.applied.contains(&run.findings[0].id));
}

#[test]
fn ass_line_break_accepts_a_remux_but_refuses_a_changed_tag() {
    if !have_mkvmerge() {
        return;
    }
    for changed_tag in [false, true] {
        let s = ass_line_break_setup();
        approve_ass_line_break(&s);
        let before = file_stamp(&s.file).unwrap();
        let originals = [1, 2].map(|id| track(&s.file, id));
        let remuxed = s.root.join("replacement.mkv");
        let mut command = Command::new("mkvmerge");
        command.args(["--quiet", "-o"]).arg(&remuxed);
        if changed_tag {
            command.arg("--no-subtitles").arg(&s.file);
            for (id, ass) in [1, 2].into_iter().zip(&originals) {
                let path = s.root.join(format!("track{id}.ass"));
                let ass = if id == 1 {
                    ass.replacen(r"\pos(120,70)", r"\pos(119,70)", 1)
                } else {
                    ass.clone()
                };
                std::fs::write(&path, ass).unwrap();
                command.args(["--language", "0:eng"]).arg(&path);
            }
        } else {
            command.arg(&s.file);
        }
        assert_command_succeeded(&command.output().unwrap());
        std::fs::rename(remuxed, &s.file).unwrap();
        assert_ne!(file_stamp(&s.file).unwrap(), before);
        let replacement = std::fs::read(&s.file).unwrap();
        let o = s.apply(&[]);
        assert_command_succeeded(&o);
        let text = stdout(&o);
        let backup = apply::backup_path(&s.file);
        if changed_tag {
            assert!(text.contains("fresh line-break preview"), "{text}");
            assert!(
                text.contains("by hand 1, not found 0; 0 remuxed, 0 failed"),
                "{text}"
            );
            assert_eq!(std::fs::read(&s.file).unwrap(), replacement);
            assert!(!backup.exists());
            assert!(s.run().applied.is_empty());
        } else {
            assert!(text.contains("applied 1, already applied 0"), "{text}");
            assert_eq!(std::fs::read(backup).unwrap(), replacement);
            assert_eq!(s.run().applied.len(), 1);
        }
    }
}

fn add_ass_line_break_track_tag(s: &Setup) {
    let xml = s.root.join("tags.xml");
    std::fs::write(
        &xml,
        "<Tags><Tag><Simple><Name>COMMENT</Name><String>Test tag</String></Simple></Tag></Tags>",
    )
    .unwrap();
    let tagged = s.root.join("tagged.mkv");
    assert_command_succeeded(
        &Command::new("mkvmerge")
            .args(["--quiet", "-o"])
            .arg(&tagged)
            .args(["--tags", &format!("1:{}", xml.display())])
            .arg(&s.file)
            .output()
            .unwrap(),
    );
    std::fs::rename(tagged, &s.file).unwrap();
}

#[test]
fn ass_line_break_tracks_only_refuses_replacement_during_identification() {
    if !have_mkvmerge() {
        return;
    }
    let s = ass_line_break_setup();
    approve_ass_line_break(&s);
    let replacement = s.root.join("replacement.mkv");
    std::fs::copy(&s.file, &replacement).unwrap();
    let replacement_stamp = file_stamp(&replacement).unwrap();
    add_ass_line_break_track_tag(&s);
    assert_ne!(file_stamp(&s.file).unwrap(), replacement_stamp);
    let wrapper = script(
        &s.root,
        "replacing-mkvmerge",
        r#"
root=${0%/*}
if [ "$1" = -J ]; then
    test -s "$root/tracks/ass-line-break.track1.ass" &&
    test -s "$root/tracks/ass-line-break.track2.ass" &&
    test -s "$root/tracks/ass-line-break.track1.tags.xml" &&
    mv "$root/replacement.mkv" "$2" || exit 2
fi
exec mkvmerge "$@"
"#,
    );
    let out = s.root.join("tracks");
    std::fs::create_dir(&out).unwrap();
    let unrelated = out.join("keep.txt");
    std::fs::write(&unrelated, "keep").unwrap();
    let o = s.apply(&[
        "--tracks-only",
        out.to_str().unwrap(),
        "--mkvmerge",
        wrapper.to_str().unwrap(),
    ]);
    let text = stdout(&o);
    assert_eq!(file_stamp(&s.file).unwrap(), replacement_stamp, "{text}");
    assert_eq!(o.status.code(), Some(1), "{text}");
    assert!(text.contains("fresh line-break preview"), "{text}");
    assert!(!text.contains("  wrote "), "{text}");
    assert!(!text.contains("  mkvmerge "), "{text}");
    let remaining: Vec<_> = out.read_dir().unwrap().map(|e| e.unwrap().path()).collect();
    assert_eq!(remaining, [unrelated]);
    assert!(s.run().applied.is_empty());
}

fn assert_ass_line_break_export_collision(name: &str) {
    let s = ass_line_break_setup();
    add_ass_line_break_track_tag(&s);
    approve_ass_line_break(&s);
    let out = s.root.join("tracks");
    std::fs::create_dir(&out).unwrap();
    let collision = out.join(name);
    std::fs::write(&collision, b"existing export").unwrap();

    let o = s.apply(&["--tracks-only", out.to_str().unwrap()]);
    let text = stdout(&o);
    assert_eq!(o.status.code(), Some(1), "{text}");
    assert!(
        text.contains(&format!("failed: writing {}:", collision.display())),
        "{text}"
    );
    assert_eq!(std::fs::read(&collision).unwrap(), b"existing export");
    assert!(!text.contains("  wrote "), "{text}");
    assert!(!text.contains("  mkvmerge "), "{text}");
    let remaining: Vec<_> = out.read_dir().unwrap().map(|e| e.unwrap().path()).collect();
    assert_eq!(remaining, [collision]);
    assert!(s.run().applied.is_empty());
}

#[test]
fn ass_line_break_tracks_only_refuses_existing_subtitle() {
    if have_mkvmerge() {
        assert_ass_line_break_export_collision("ass-line-break.track1.ass");
    }
}

#[test]
fn ass_line_break_tracks_only_refuses_existing_tag() {
    if have_mkvmerge() {
        assert_ass_line_break_export_collision("ass-line-break.track1.tags.xml");
    }
}

#[test]
fn ass_line_break_tracks_only_cleans_new_subtitle_and_tag_on_later_collision() {
    if have_mkvmerge() {
        assert_ass_line_break_export_collision("ass-line-break.track2.ass");
    }
}

#[test]
fn ordinary_tracks_only_keeps_exports_when_identification_is_interrupted() {
    use std::os::unix::process::ExitStatusExt;
    if !have_mkvmerge() {
        return;
    }
    let s = Setup::new();
    let wrapper = script(
        &s.root,
        "interrupting-mkvmerge",
        r#"
mkvmerge "$@" || exit $?
if [ "$1" = -J ]; then
    kill -INT "$PPID" || exit 2
    exec sleep 10
fi
"#,
    );
    let out = s.root.join("tracks");
    std::fs::create_dir(&out).unwrap();
    let edited = out.join("apply.track2.ass");
    std::fs::write(&edited, b"old export").unwrap();
    let o = s.apply(&[
        "--tracks-only",
        out.to_str().unwrap(),
        "--mkvmerge",
        wrapper.to_str().unwrap(),
    ]);
    let text = stdout(&o);
    assert_eq!(o.status.signal(), Some(libc::SIGINT), "{o:?}");
    assert!(
        std::fs::read_to_string(&edited)
            .is_ok_and(|ass| ass.contains("We should leave before it rains.")),
        "edited export missing after interruption: {text}"
    );
    assert!(
        text.contains(&format!("  wrote {}\n", edited.display())),
        "{text}"
    );
    assert!(!text.contains("  mkvmerge "), "{text}");
}

#[test]
fn ass_line_break_refuses_source_replacement_during_apply() {
    if !have_mkvmerge() {
        return;
    }
    for stage in [Stage::Remux, Stage::Check, Stage::Swap] {
        let s = ass_line_break_setup();
        approve_ass_line_break(&s);
        let replacement = s.root.join("replacement.mkv");
        std::fs::copy(&s.file, &replacement).unwrap();
        let stamp = file_stamp(&s.file).unwrap();
        let mtime = std::fs::metadata(&s.file).unwrap().modified().unwrap();
        std::fs::File::open(&replacement)
            .unwrap()
            .set_modified(mtime + std::time::Duration::from_secs(2))
            .unwrap();
        let replacement_stamp = file_stamp(&replacement).unwrap();
        assert_ne!(stamp, replacement_stamp);
        let mut out = Vec::new();
        let summary = apply::run(
            &s.run(),
            &mut s.store(),
            &s.root.join("state"),
            &Mode::Apply {
                backup: true,
                full: false,
            },
            false,
            OsStr::new("mkvmerge"),
            &mut out,
            &|event| {
                if matches!(event, Event::Stage(_, at) if at == stage) {
                    std::fs::rename(&replacement, &s.file).unwrap();
                }
            },
        )
        .unwrap();
        let text = String::from_utf8(out).unwrap();
        assert_eq!(summary.failed, 1, "{stage:?}: {text}");
        assert!(text.contains("fresh line-break preview"), "{text}");
        assert_eq!(file_stamp(&s.file).unwrap(), replacement_stamp);
        assert!(!apply::backup_path(&s.file).exists());
        assert!(!apply::remux_path(&s.file).exists());
        assert!(s.run().applied.is_empty());
    }
}

#[test]
fn ass_line_break_refuses_same_stamp_motion_edit_during_apply() {
    if !have_mkvmerge() {
        return;
    }
    for (stage, replace, backup) in [
        (Stage::Remux, true, true),
        (Stage::Check, false, true),
        (Stage::Swap, true, true),
        (Stage::Swap, false, false),
    ] {
        let s = ass_line_break_setup();
        approve_ass_line_break(&s);
        let stamp = file_stamp(&s.file).unwrap();
        let mtime = std::fs::metadata(&s.file).unwrap().modified().unwrap();
        let mut changed = std::fs::read(&s.file).unwrap();
        let tag = br"\move(121,70,131,70,0,40)";
        let offset = changed
            .windows(tag.len())
            .position(|bytes| bytes == tag)
            .unwrap();
        changed[offset + br"\move(12".len()] = b'2';
        let replacement = s.root.join("replacement.mkv");
        let mutate = |path: &Path| {
            use std::os::unix::fs::FileExt;
            if replace {
                std::fs::copy(&s.file, path).unwrap();
            }
            let file = std::fs::OpenOptions::new().write(true).open(path).unwrap();
            let at = offset + br"\move(12".len();
            file.write_all_at(&changed[at..=at], at as u64).unwrap();
            file.set_modified(mtime).unwrap();
            assert_eq!(file_stamp(path).unwrap(), stamp);
        };
        if replace {
            mutate(&replacement);
        }
        let mut out = Vec::new();
        let summary = apply::run(
            &s.run(),
            &mut s.store(),
            &s.root.join("state"),
            &Mode::Apply {
                backup,
                full: false,
            },
            false,
            OsStr::new("mkvmerge"),
            &mut out,
            &|event| {
                if matches!(event, Event::Stage(_, at) if at == stage) {
                    if replace {
                        std::fs::rename(&replacement, &s.file).unwrap();
                    } else {
                        mutate(&s.file);
                    }
                    assert_eq!(file_stamp(&s.file).unwrap(), stamp);
                }
            },
        )
        .unwrap();
        let text = String::from_utf8(out).unwrap();
        assert_eq!(summary.failed, 1, "{stage:?}: {text}");
        assert!(text.contains("fresh line-break preview"), "{text}");
        assert_eq!(file_stamp(&s.file).unwrap(), stamp);
        assert_eq!(std::fs::read(&s.file).unwrap(), changed);
        assert!(!apply::backup_path(&s.file).exists());
        assert!(!apply::remux_path(&s.file).exists());
        assert!(s.run().applied.is_empty());
    }
}

#[test]
fn a_lavf_apply_preserves_zero_length_ass_events_on_both_tracks() {
    if !have_mkvmerge() {
        return;
    }
    let s = Setup::with(ZERO_ASS_FIXTURE, ZERO_ASS_LINES, 0);
    let before = zero_ass_blocks(&s.file);
    let durations =
        |blocks: &[blocks::Block]| blocks.iter().map(|b| b.duration).collect::<Vec<_>>();
    assert_eq!(durations(&before[0].blocks), [None, Some(400)]);
    assert_eq!(durations(&before[1].blocks), [None, Some(400), None]);

    let out = s.root.join("tracks");
    std::fs::create_dir(&out).unwrap();
    let edited = out.join("apply-zero-ass.track1.ass");
    std::fs::write(&edited, b"old edited export").unwrap();
    let exported = s.apply(&["--tracks-only", out.to_str().unwrap()]);
    assert_command_succeeded(&exported);
    let text = stdout(&exported);
    assert!(
        std::fs::read_to_string(edited)
            .unwrap()
            .contains("Over there")
    );
    let written: Vec<_> = text.lines().filter(|l| l.starts_with("  wrote ")).collect();
    assert!(written[0].ends_with("track1.ass"), "{text}");
    assert!(written[1].ends_with("track2.ass"), "{text}");
    for id in [1, 2] {
        assert!(
            out.join(format!("apply-zero-ass.track{id}.ass")).exists(),
            "{text}"
        );
        assert!(
            text.contains(&format!(
                "  track {id}: preserving zero-length ASS events\n"
            )),
            "{text}"
        );
    }
    let command = text.lines().find(|l| l.starts_with("  mkvmerge ")).unwrap();
    run_remux_command(command.trim());
    let o = s.apply(&["--check"]);
    assert_command_succeeded(&o);
    assert!(
        stdout(&o).contains(" checked (quick): OK\n"),
        "{}",
        stdout(&o)
    );
    check_full_remux(&s);
    assert!(s.run().applied.is_empty());
}

#[test]
fn an_in_place_apply_retries_with_a_stale_preservation_sidecar() {
    if !have_mkvmerge() {
        return;
    }
    let s = Setup::with(ZERO_ASS_FIXTURE, ZERO_ASS_LINES, 0);
    let before = zero_ass_blocks(&s.file);
    let durations =
        |blocks: &[blocks::Block]| blocks.iter().map(|b| b.duration).collect::<Vec<_>>();
    let tracks = s.root.join("state/subcheck/apply");
    std::fs::create_dir_all(&tracks).unwrap();
    let stale = tracks.join("apply-zero-ass.track2.ass");
    let marker = b"stale preservation sidecar";
    std::fs::write(&stale, marker).unwrap();

    let o = s.apply(&["--full"]);
    assert_command_succeeded(&o);
    let text = stdout(&o);
    assert!(
        text.contains("  remuxed, verified (full), swapped;"),
        "{text}"
    );
    assert!(
        text.ends_with(
            "applied 1, already applied 0, by hand 0, not found 0; 1 remuxed, 0 failed\n"
        ),
        "{text}"
    );
    let after = zero_ass_blocks(&s.file);
    assert_eq!(durations(&after[0].blocks), [Some(0), Some(400)]);
    assert_eq!(durations(&after[1].blocks), [Some(0), Some(400), Some(0)]);
    for (old, new) in before.iter().zip(&after) {
        for (old, new) in old.blocks.iter().zip(&new.blocks) {
            assert_eq!(old.timestamp, new.timestamp);
            let expected =
                String::from_utf8_lossy(&old.payload).replace("Over tehre", "Over there");
            assert_eq!(new.payload, expected.as_bytes());
        }
    }
    assert_eq!(s.run().applied, [1].into());
    assert_eq!(
        std::fs::read(apply::backup_path(&s.file)).unwrap(),
        std::fs::read(fixture(ZERO_ASS_FIXTURE)).unwrap()
    );
    assert_eq!(std::fs::read(&stale).unwrap(), marker);
    assert_eq!(std::fs::read_dir(&tracks).unwrap().count(), 1);

    let o = s.apply(&[]);
    assert_command_succeeded(&o);
    let text = stdout(&o);
    assert!(
        text.ends_with(
            "applied 0, already applied 1, by hand 0, not found 0; 0 remuxed, 0 failed\n"
        ),
        "{text}"
    );
}

fn zero_ass_blocks(file: &Path) -> Vec<blocks::TrackBlocks> {
    let (r, layout) = mkv::open(file).unwrap();
    assert_eq!(layout.timestamp_scale, 1_000_000);
    let numbers = [layout.tracks[1].number, layout.tracks[2].number];
    blocks::read_tracks(&r, &layout, &numbers, true).unwrap()
}

#[test]
fn a_preservation_subtitle_collision_leaves_existing_exports_untouched() {
    if !have_mkvmerge() {
        return;
    }
    for symlink in [false, true] {
        let s = Setup::with(ZERO_ASS_FIXTURE, ZERO_ASS_LINES, 0);
        let out = s.root.join("tracks");
        std::fs::create_dir(&out).unwrap();
        let ordinary = out.join("apply-zero-ass.track1.ass");
        let collision = out.join("apply-zero-ass.track2.ass");
        let target = out.join("missing-target.ass");
        std::fs::write(&ordinary, b"old edited export").unwrap();
        if symlink {
            std::os::unix::fs::symlink(&target, &collision).unwrap();
        } else {
            std::fs::write(&collision, b"user subtitle").unwrap();
        }

        let o = s.apply(&["--tracks-only", out.to_str().unwrap()]);
        let text = stdout(&o);
        if symlink {
            assert_eq!(std::fs::read_link(&collision).unwrap(), target);
            assert!(!target.exists(), "{text}");
        } else {
            assert!(
                std::fs::read(&collision).unwrap() == b"user subtitle",
                "subtitle changed: {text}"
            );
        }
        assert!(
            std::fs::read(&ordinary).unwrap() == b"old edited export",
            "edited export changed: {text}"
        );
        assert_eq!(o.status.code(), Some(1), "{text}");
        assert!(
            text.contains(&format!("  failed: writing {}:", collision.display())),
            "{text}"
        );
        assert!(!text.contains("  mkvmerge "), "{text}");
    }
}

#[test]
fn a_preservation_tag_collision_cleans_up_its_new_subtitle_only() {
    if !have_mkvmerge() {
        return;
    }
    let s = Setup::with_changed(ZERO_ASS_FIXTURE, ZERO_ASS_LINES, 0, |file| {
        // Give the signs track a custom tag without remuxing its duration-less events.
        let mut bytes = std::fs::read(file).unwrap();
        patch(
            &mut bytes,
            b"\x45\xa3\x83BPS\x44\x87\x83816",
            1,
            b"\x45\xa3\x83SRC\x44\x87\x83816",
        );
        std::fs::write(file, bytes).unwrap();
    });
    let out = s.root.join("tracks");
    std::fs::create_dir(&out).unwrap();
    let ordinary = out.join("apply-zero-ass.track1.ass");
    let collision = out.join("apply-zero-ass.track2.tags.xml");
    std::fs::write(&ordinary, b"old edited export").unwrap();
    std::fs::write(&collision, b"user tags").unwrap();

    let o = s.apply(&["--tracks-only", out.to_str().unwrap()]);
    let text = stdout(&o);
    assert!(
        std::fs::read(&collision).unwrap() == b"user tags",
        "tags changed: {text}"
    );
    assert!(
        std::fs::read(&ordinary).unwrap() == b"old edited export",
        "edited export changed: {text}"
    );
    assert!(!out.join("apply-zero-ass.track2.ass").exists(), "{text}");
    assert_eq!(o.status.code(), Some(1), "{text}");
    assert!(
        text.contains(&format!("  failed: writing {}:", collision.display())),
        "{text}"
    );
    assert!(!text.contains("  mkvmerge "), "{text}");
}

#[test]
fn an_unwritable_required_ass_replacement_blocks_the_file() {
    if !have_mkvmerge() {
        return;
    }
    let s = Setup::with_changed(ZERO_ASS_FIXTURE, ZERO_ASS_LINES, 0, |file| {
        let mut bytes = std::fs::read(file).unwrap();
        let tracks = zero_ass_blocks(file);
        let first = &tracks[1].blocks[0];
        let second = &tracks[1].blocks[1];
        let at = usize::try_from(first.position).unwrap();
        // BlockGroup, Block, track number 3, then the relative timestamp: 500 -> 503.
        assert_eq!(&bytes[at..at + 7], b"\xa0\xab\xa1\xa6\x83\x01\xf4");
        bytes[at + 6] = 0xf7;
        // The mixed times require .mks, where two events cannot share a ReadOrder.
        assert_eq!(&bytes[at + 8..][..first.payload.len()], &first.payload);
        assert_eq!(first.payload[1], b',');
        assert_eq!(second.payload[1], b',');
        bytes[at + 8] = second.payload[0];
        std::fs::write(file, bytes).unwrap();
    });
    assert_eq!(
        zero_ass_blocks(&s.file)[1]
            .blocks
            .iter()
            .map(|b| b.timestamp)
            .collect::<Vec<_>>(),
        [503, 800, 1500]
    );
    let before = std::fs::read(&s.file).unwrap();
    let out = s.root.join("tracks");
    for args in [&["--tracks-only", out.to_str().unwrap()][..], &["--full"]] {
        let o = s.apply(args);
        let text = stdout(&o);
        assert_eq!(o.status.code(), Some(1), "{text}");
        assert!(
            text.contains(
                "  failed: track 2 cannot use exact .mks (ASS block 2: duplicate ReadOrder)\n"
            ),
            "{text}"
        );
        assert!(!out.exists());
        assert!(!apply::remux_path(&s.file).exists());
        assert!(!apply::backup_path(&s.file).exists());
        assert_eq!(std::fs::read(&s.file).unwrap(), before);
        assert!(s.run().applied.is_empty());
    }
}

#[test]
fn a_lavf_ass_noop_does_not_remux_for_preservation() {
    if !have_mkvmerge() {
        return;
    }
    let s = Setup::with(
        ZERO_ASS_FIXTURE,
        &[(
            "Default",
            "Something missing.",
            "Something mising.",
            &[(1, 800, 1200)],
        )],
        0,
    );
    let out = s.root.join("tracks");
    for args in [&["--tracks-only", out.to_str().unwrap()][..], &["--full"]] {
        let o = s.apply(args);
        assert_command_succeeded(&o);
        let text = stdout(&o);
        assert!(
            text.contains("not found 1; 0 remuxed, 0 failed\n"),
            "{text}"
        );
        assert!(
            !text.contains("preserving zero-length ASS events"),
            "{text}"
        );
        assert!(!out.exists());
        assert!(!apply::remux_path(&s.file).exists());
        assert!(!apply::backup_path(&s.file).exists());
        assert_eq!(
            std::fs::read(&s.file).unwrap(),
            std::fs::read(fixture(ZERO_ASS_FIXTURE)).unwrap()
        );
        assert!(s.run().applied.is_empty());
    }
}

#[test]
fn check_rejects_a_changed_zero_length_ass_event() {
    if !have_mkvmerge() {
        return;
    }
    let s = Setup::with(ZERO_ASS_FIXTURE, ZERO_ASS_LINES, 0);
    run_remux_command(&tracks_only_command(&s));
    let remuxed = apply::remux_path(&s.file);
    let (r, layout) = mkv::open(&remuxed).unwrap();
    let block = &zero_ass_blocks(&remuxed)[1].blocks[0];
    assert_eq!((block.timestamp, block.duration), (500, Some(0)));
    let group = r.header_at(block.position).unwrap();
    assert_eq!(group.id, mkv::BLOCK_GROUP);
    let end = usize::try_from(group.end().unwrap()).unwrap();
    let at = usize::try_from(group.offset).unwrap();
    let mut good = std::fs::read(&remuxed).unwrap();
    assert_eq!(&good[end - 3..end], b"\x9b\x81\x00");
    // Even with a Lavf WritingApp in the remux, verification must require an explicit zero.
    let writer = layout.writing_app.unwrap();
    let size = u8::try_from(writer.len()).unwrap();
    assert!(size < 127);
    let header = [0x57, 0x41, 0x80 | size];
    let app = [header.as_slice(), writer.as_bytes()].concat();
    let mut lavf = [header.as_slice(), b"Lavf61.7.100"].concat();
    lavf.resize(app.len(), 0);
    patch(&mut good, &app, 1, &lavf);
    std::fs::write(&remuxed, &good).unwrap();
    assert_eq!(
        mkv::open(&remuxed).unwrap().1.writing_app.as_deref(),
        Some("Lavf61.7.100")
    );
    assert_command_succeeded(&s.apply(&["--check"]));

    let event = "track 2: the event at 0:00:00.50 differs";
    for (offset, value, reason) in [
        (end - 1, 100, event),
        (at, 0xec, "track 2: 2 events, was 3"),
        (end - 3, 0xec, event),
    ] {
        // Keep all surrounding metadata intact; Void is the same size as the element it replaces.
        let mut changed = good.clone();
        changed[offset] = value;
        std::fs::write(&remuxed, changed).unwrap();
        let o = s.apply(&["--check"]);
        let text = stdout(&o);
        assert_eq!(o.status.code(), Some(1), "{text}");
        assert!(text.contains(reason), "{text}");
    }
}

#[test]
fn a_lavf_remux_keeps_uncompressed_pgs_and_unlaced_dts() {
    if !have_mkvmerge() {
        return;
    }
    let s = Setup::with(PGS_DTS_FIXTURE, PGS_DTS_LINES, 0);
    run_remux_command(&tracks_only_command(&s));
    check_full_remux(&s);

    let s = Setup::with(PGS_DTS_FIXTURE, PGS_DTS_LINES, 0);
    let o = s.apply(&["--full"]);
    assert_command_succeeded(&o);
    let text = stdout(&o);
    assert!(
        text.contains("  remuxed, verified (full), swapped;"),
        "{text}"
    );
    assert!(track(&s.file, 2).contains("Over there"));
    assert_eq!(
        std::fs::read(apply::backup_path(&s.file)).unwrap(),
        std::fs::read(fixture(PGS_DTS_FIXTURE)).unwrap()
    );
}

#[test]
fn a_remux_keeps_zlib_pgs_and_laced_dts() {
    if !have_mkvmerge() {
        return;
    }
    let s = Setup::with_changed(PGS_DTS_FIXTURE, PGS_DTS_LINES, 0, |file| {
        let laced = file.with_extension("laced.mkv");
        let o = Command::new("mkvmerge")
            .args(["--quiet", "--timestamp-scale", "1000000", "-o"])
            .arg(&laced)
            .args(["--compression", "1:zlib"])
            .arg(file)
            .output()
            .unwrap();
        assert_command_succeeded(&o);
        std::fs::rename(laced, file).unwrap();
    });
    let (_, layout) = mkv::open(&s.file).unwrap();
    assert!(layout.tracks[0].lacing_allowed);
    assert_eq!(
        layout.tracks[1].encodings,
        [mkv::ContentEncoding {
            order: 0,
            scope: mkv::SCOPE_FRAMES,
            encoding: mkv::Encoding::Zlib,
        }]
    );

    let command = tracks_only_command(&s);
    assert!(!command.contains("--disable-lacing"), "{command}");
    run_remux_command(&command);
    check_full_remux(&s);
}

fn tracks_only_command(s: &Setup) -> String {
    let other = s.root.join("other tracks");
    let o = s.apply(&["--tracks-only", other.to_str().unwrap()]);
    assert_command_succeeded(&o);
    stdout(&o)
        .lines()
        .find(|l| l.starts_with("  mkvmerge "))
        .unwrap()
        .trim()
        .to_string()
}

fn run_remux_command(command: &str) {
    let o = Command::new("sh").args(["-c", command]).output().unwrap();
    assert_command_succeeded(&o);
}

fn check_full_remux(s: &Setup) {
    let o = s.apply(&["--check", "--full"]);
    assert_command_succeeded(&o);
    let text = stdout(&o);
    assert!(text.contains(" checked (full): OK\n"), "{text}");
}

fn assert_command_succeeded(o: &Output) {
    assert!(
        o.status.success(),
        "{}{}",
        stdout(o),
        String::from_utf8_lossy(&o.stderr)
    );
}

#[test]
fn a_replaced_tracks_own_tags_are_carried_over() {
    if !have_mkvmerge() {
        return;
    }
    let s = Setup::new();
    // The Signs/Songs track (3), which the fixes rewrite, given tags of its own: a source note as
    // some releases carry on every track, the language-suffixed statistics ffmpeg leaves, and a
    // comment of two rows with a CRLF between them.
    let xml = s.root.join("tags.xml");
    std::fs::write(
        &xml,
        "<Tags><Tag><Simple><Name>Source</Name><String>JPN Blu-ray</String>\
         <TagLanguageIETF>und</TagLanguageIETF></Simple><Simple><Name>BPS-eng</Name>\
         <String>123</String></Simple><Simple><Name>COMMENT</Name>\
         <String>two&#13;\nrows</String></Simple></Tag></Tags>",
    )
    .unwrap();
    let tagged = s.root.join("tagged.mkv");
    let made = Command::new("mkvmerge")
        .args(["--quiet", "-o"])
        .arg(&tagged)
        .args(["--tags", &format!("3:{}", xml.display())])
        .arg(&s.file)
        .output()
        .unwrap();
    assert!(
        made.status.success(),
        "{}",
        String::from_utf8_lossy(&made.stdout)
    );
    std::fs::rename(&tagged, &s.file).unwrap();
    let note = "  note: track 3's own tags may not carry over exactly: \
                a tag value is not plain UTF-8 text\n";
    // Said by the dry run already, before anything is written.
    let dry = stdout(&s.apply(&["--dry-run"]));
    assert!(dry.contains(note), "{dry}");
    let o = s.apply(&[]);
    let text = stdout(&o);
    assert!(
        o.status.success(),
        "{text}{}",
        String::from_utf8_lossy(&o.stderr)
    );
    assert!(
        text.contains("  remuxed, verified (quick), swapped;"),
        "{text}"
    );
    // The CR is noted: XML would not give it back as it is, and nothing checks the tags.
    assert!(text.contains(note), "{text}");
    let bytes = std::fs::read(&s.file).unwrap();
    for kept in [b"JPN Blu-ray".as_slice(), b"BPS-eng"] {
        assert!(
            bytes.windows(kept.len()).any(|w| w == kept),
            "{}",
            String::from_utf8_lossy(kept)
        );
    }
}

#[test]
fn a_file_tracks_only_could_not_write_is_left_alone() {
    if rustix::process::geteuid().is_root() {
        eprintln!("skipped: root writes anywhere");
        return;
    }
    let s = Setup::new();
    let out = s.root.join("tracks");
    std::fs::create_dir(&out).unwrap();
    // Someone else's file where the first track would go, read-only: the write fails, and the
    // file must still be there afterwards.
    let theirs = out.join("apply.track2.ass");
    std::fs::write(&theirs, "theirs").unwrap();
    std::fs::set_permissions(&theirs, std::os::unix::fs::PermissionsExt::from_mode(0o444)).unwrap();
    let o = s.apply(&["--tracks-only", out.to_str().unwrap()]);
    assert_eq!(o.status.code(), Some(1), "{}", stdout(&o));
    assert_eq!(std::fs::read_to_string(&theirs).unwrap(), "theirs");
}

#[test]
fn a_probe_left_by_an_interrupted_run_is_no_obstacle() {
    if !have_mkvmerge() {
        return;
    }
    let s = Setup::new();
    let probe = subcheck_core::apply::probe_path(&s.file);
    std::fs::write(&probe, "left behind").unwrap();
    let o = s.apply(&[]);
    let text = stdout(&o);
    assert!(
        o.status.success(),
        "{text}{}",
        String::from_utf8_lossy(&o.stderr)
    );
    assert!(!Path::new(&probe).exists());
}

/// A typo on timing.mkv's late track 2, in its first line: the line the timing fix is found by.
const LATE_TYPO: &[Line] = &[(
    "Default",
    "Line 0 on the cut.",
    "Line zero on the cut.",
    &[(2, 500, 7250)],
)];

/// `subcheck timing` on `file`.
fn timing(file: &Path) -> String {
    let o = Command::new(env!("CARGO_BIN_EXE_subcheck"))
        .arg("timing")
        .arg(file)
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    stdout(&o)
}

#[test]
fn timing_fixes_shift_their_tracks_with_the_typos_in_one_remux() {
    if !have_mkvmerge() {
        return;
    }
    let s = Setup::scanned("timing.mkv");
    s.add(&s.file, LATE_TYPO);
    let o = s.apply(&["--dry-run"]);
    let text = stdout(&o);
    assert!(o.status.success(), "{text}");
    assert!(
        text.contains(
            "  0:00:00.50  0 → zero  ok\n\
             \x20 track 2  1 frame late → shift 1 frame earlier  ok (68 events moved)\n\
             \x20   track 2: 0:00:00.50 – 0:00:07.25 → 0:00:00.00 – 0:00:06.75  Line 0 on the cut.\n"
        ),
        "{text}"
    );
    assert!(
        text.contains("  track 4  1 frame late → shift 1 frame earlier  ok ("),
        "{text}"
    );
    assert!(
        text.ends_with(
            "to apply 3, already applied 0, by hand 0, not found 0; 0 remuxed, 0 failed\n"
        ),
        "{text}"
    );
    let o = s.apply(&[]);
    let text = stdout(&o);
    assert!(o.status.success(), "{text}");
    assert!(
        text.ends_with(
            "applied 3, already applied 0, by hand 0, not found 0; 1 remuxed, 0 failed\n"
        ),
        "{text}"
    );
    assert_eq!(s.run().applied.len(), 3);
    let now = track(&s.file, 2);
    assert!(
        now.contains("Dialogue: 0,0:00:00.00,0:00:06.75,Default,,0,0,0,,Line zero on the cut.\n"),
        "{now}"
    );
    let report = timing(&s.file);
    assert!(!report.contains("fix:"), "{report}");
    assert!(
        report.contains("track 2  Dialogue a frame late  in sync"),
        "{report}"
    );
    // Run again: every fix is in, the typo found at its line's new times.
    let o = s.apply(&[]);
    let text = stdout(&o);
    assert!(o.status.success(), "{text}");
    assert!(
        text.ends_with(
            "applied 0, already applied 3, by hand 0, not found 0; 0 remuxed, 0 failed\n"
        ),
        "{text}"
    );
}

#[test]
fn shifted_tracks_written_remuxed_elsewhere_then_checked() {
    if !have_mkvmerge() {
        return;
    }
    let s = Setup::scanned("timing.mkv");
    let out = s.root.join("tracks");
    let text = stdout(&s.apply(&["--tracks-only", out.to_str().unwrap()]));
    let command = text.lines().find(|l| l.starts_with("  mkvmerge ")).unwrap();
    let ran = Command::new("sh")
        .arg("-c")
        .arg(command.trim())
        .output()
        .unwrap();
    assert!(
        ran.status.success(),
        "{}",
        String::from_utf8_lossy(&ran.stdout)
    );
    let o = s.apply(&["--check"]);
    let text = stdout(&o);
    assert!(o.status.success(), "{text}");
    let remuxed = subcheck_core::apply::remux_path(&s.file);
    assert!(
        text.contains(&format!("  {} checked (quick): OK\n", remuxed.display())),
        "{text}"
    );
    assert!(!timing(&remuxed).contains("fix:"));
}

#[test]
fn a_timing_fix_reads_the_frames_the_keyframes_leave_at_either_of_two_times() {
    if !have_mkvmerge() {
        return;
    }
    // Every 24th frame half a millisecond past one, stored at the later early on and at the
    // earlier later, keyframes among both: where five lines go turns on frames 29, 989 and 1469,
    // which the file has at 1210, 41249 and 61269 ms.
    let s = Setup::scanned("ties.mkv");
    let o = s.apply(&[]);
    let text = stdout(&o);
    assert!(o.status.success(), "{text}");
    assert!(
        text.contains("  track 1  1 frame late → shift 1 frame earlier  ok (33 events moved)\n"),
        "{text}"
    );
    let now = track(&s.file, 1);
    for line in [
        "0:00:01.06,0:00:01.21,Default,,0,0,0,,Ends just after a frame.",
        "0:00:41.21,0:00:41.45,Default,,0,0,0,,Starts on a frame stored early.",
        "0:00:41.25,0:00:41.26,Default,,0,0,0,,Shown on no frame.",
        "0:01:01.19,0:01:01.23,Default,,0,0,0,,Shown on a frame stored early.",
        "0:01:01.21,0:01:01.26,Default,,0,0,0,,The last line.",
    ] {
        assert!(now.contains(&format!("Dialogue: 0,{line}\n")), "{now}");
    }
    let report = timing(&s.file);
    assert!(
        report.contains("track 1  Dialogue a frame late  in sync"),
        "{report}"
    );
    // The last line, which says whether the fix is in, is where frame 1469's time put it.
    let text = stdout(&s.apply(&[]));
    assert!(
        text.ends_with(
            "applied 0, already applied 1, by hand 0, not found 0; 0 remuxed, 0 failed\n"
        ),
        "{text}"
    );
    // Typos found before the shift on two lines whose moves turn on frame 989: each is looked
    // for where frame 989's time put its line, one moved and one left where it was.
    s.add(&s.file, TIES_TYPOS);
    // No backup: the first remux's original is still there.
    let o = s.apply(&["--no-backup"]);
    let text = stdout(&o);
    assert!(o.status.success(), "{text}");
    assert!(
        text.ends_with(
            "applied 2, already applied 1, by hand 0, not found 0; 1 remuxed, 0 failed\n"
        ),
        "{text}"
    );
    let now = track(&s.file, 1);
    for line in [
        "0:00:41.21,0:00:41.45,Default,,0,0,0,,Starts on a frame stored early!",
        "0:00:41.25,0:00:41.26,Default,,0,0,0,,Shown on no frame!",
    ] {
        assert!(now.contains(&format!("Dialogue: 0,{line}\n")), "{now}");
    }
}

const TIES_TYPOS: &[Line] = &[
    (
        "Default",
        "Starts on a frame stored early.",
        "Starts on a frame stored early!",
        &[(1, 41_250, 41_500)],
    ),
    (
        "Default",
        "Shown on no frame.",
        "Shown on no frame!",
        &[(1, 41_250, 41_260)],
    ),
];

#[test]
fn a_timing_fix_that_cannot_be_made_is_left_for_a_hand_fix() {
    // A file whose video has too few keyframes to give the frame grid.
    let s = Setup::with("apply.mkv", &[], 0);
    let mut late = Setup::scanned("timing.mkv").run().findings.remove(0);
    late.file = s.file.to_string_lossy().into_owned();
    // Its one stretch's ends: apply.mkv's first line on track 2, where the scan found it.
    let first = subcheck_core::store::LineRef {
        raw: "0,Default,,0,0,0,,We should leave befor it rains.".into(),
        start_ms: 1000,
        end_ms: 2500,
    };
    let fix = late.timing.as_mut().unwrap();
    fix.stretches.truncate(1);
    fix.stretches[0].first = Some(first.clone());
    fix.stretches[0].last = Some(first);
    let ids = s.save(&s.file, Check::Timing, vec![late]);
    s.store()
        .decide(&[decided(ids[0], State::Accepted)])
        .unwrap();
    // A typo on that line: with the fix's lines where the scan found them, no grid is needed to
    // know it is there too.
    s.add(&s.file, &APPLY_LINES[..1]);
    let text = stdout(&s.apply(&["--dry-run"]));
    assert!(
        text.contains(
            "  track 2  1 frame late → shift 1 frame earlier  by hand: only 2 video keyframes in the Cues\n"
        ),
        "{text}"
    );
    assert!(
        text.contains("  0:00:01.00  befor → before  ok\n"),
        "{text}"
    );
    // Two timing findings on one track: neither is made.
    let s = Setup::scanned("timing.mkv");
    s.twice_on_one_track();
    let text = stdout(&s.apply(&["--dry-run"]));
    let hand =
        "  track 2  1 frame late → shift 1 frame earlier  by hand: two timing fixes on one track\n";
    assert_eq!(text.matches(hand).count(), 2, "{text}");
    assert!(
        text.contains("  track 4  1 frame late → shift 1 frame earlier  ok ("),
        "{text}"
    );
}

#[test]
fn a_typo_is_looked_for_at_shifted_times_only_on_a_track_shifted_already() {
    // Recorded a frame after where the line is: on the track as it is, not yet shifted, it is not
    // there, though the line sits where the shift would move its times.
    let s = Setup::scanned("timing.mkv");
    let early: &[Line] = &[(
        "Default",
        "Line 0 on the cut.",
        "Line zero on the cut.",
        &[(2, 1000, 7750)],
    )];
    s.add(&s.file, early);
    let not_found = "  0:00:01.00  0 → zero  not found: the file changed since the scan\n";
    let text = stdout(&s.apply(&["--dry-run"]));
    assert!(text.contains(not_found), "{text}");
    // Nor with the track's timing fix left for a hand fix: two of them on it.
    s.twice_on_one_track();
    // Nor with the track's two timing fixes left for a hand fix: not knowing whether the track
    // is shifted, a line they move is left for one too.
    let text = stdout(&s.apply(&["--dry-run"]));
    assert!(
        text.contains("by hand: two timing fixes on one track"),
        "{text}"
    );
    let unsure = "by hand: its track's timing fix leaves its time unknown\n";
    assert!(
        text.contains(&format!("  0:00:01.00  0 → zero  {unsure}")),
        "{text}"
    );
}

#[test]
fn a_typo_on_a_line_a_timing_fix_reading_not_found_moves_is_left_for_a_hand_fix() {
    if !have_mkvmerge() {
        return;
    }
    let s = Setup::scanned("timing.mkv");
    assert!(s.apply(&[]).status.success());
    // Track 2's first line, as the run recorded it, reads otherwise now (its style changed by
    // hand, say): its timing fix reads neither in nor to do, and a typo on a line it moves could
    // be at either time.
    let db = rusqlite::Connection::open(s.db()).unwrap();
    let was = "\"raw\":\"0,Default,,0,0,0,,Line 0 on the cut.\"";
    let (id, fix): (i64, String) = db
        .query_row(
            "SELECT id, timing FROM findings WHERE instr(timing, ?1) > 0 ORDER BY id LIMIT 1",
            [was],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    let changed = fix.replacen(was, "\"raw\":\"0,Sign,,0,0,0,,Line 0 on the cut.\"", 1);
    db.execute(
        "UPDATE findings SET timing = ?1 WHERE id = ?2",
        (changed, id),
    )
    .unwrap();
    // The typo, and at the times where the line is now, too: one check of the file's typos.
    let where_now: Line = (
        "Default",
        "Line 0 on the cut.",
        "Line nought on the cut.",
        &[(2, 0, 6750)],
    );
    s.add(&s.file, &[LATE_TYPO[0], where_now]);
    let text = stdout(&s.apply(&["--dry-run"]));
    assert!(
        text.contains("  track 2  1 frame late → shift 1 frame earlier  not found: "),
        "{text}"
    );
    let unsure = "by hand: its track's timing fix leaves its time unknown\n";
    assert!(
        text.contains(&format!("  0:00:00.50  0 → zero  {unsure}")),
        "{text}"
    );
    assert!(
        text.contains(&format!("  0:00:00.00  0 → nought  {unsure}")),
        "{text}"
    );
}

#[test]
fn a_timing_fix_landing_a_track_timed_to_the_millisecond_on_centiseconds_is_made() {
    if !have_mkvmerge() {
        return;
    }
    // Track 2, a frame late, 7 ms later still: no line of it is on a centisecond. Shifted, every
    // line is, so the track can be written out.
    let s = Setup::scanned_with("timing.mkv", |file| {
        let synced = file.with_extension("synced.mkv");
        let o = Command::new("mkvmerge")
            .arg("-o")
            .arg(&synced)
            .args(["--sync", "2:7"])
            .arg(file)
            .output()
            .unwrap();
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stdout));
        std::fs::rename(&synced, file).unwrap();
    });
    let o = s.apply(&[]);
    let text = stdout(&o);
    assert!(o.status.success(), "{text}");
    assert!(
        text.contains("  track 2  2 frames late → shift 2 frames earlier  ok (68 events moved)\n"),
        "{text}"
    );
    assert!(text.contains("; 1 remuxed, 0 failed\n"), "{text}");
    assert!(
        track(&s.file, 2)
            .contains("Dialogue: 0,0:00:00.00,0:00:06.26,Default,,0,0,0,,Line 0 on the cut.\n"),
        "{}",
        track(&s.file, 2)
    );
}

/// Make one line of track `id` of `file` Latin-1: its first block's last byte. The track must be
/// stored uncompressed.
fn latin1_line(file: &Path, id: usize) {
    let (r, layout) = subcheck_core::mkv::open(file).unwrap();
    let read = subcheck_core::blocks::read_tracks(&r, &layout, &[layout.tracks[id].number], false)
        .unwrap()
        .pop()
        .unwrap();
    let first = &read.blocks[0];
    let mut bytes = std::fs::read(file).unwrap();
    // Inside its BlockGroup, which starts at its position.
    let from = usize::try_from(first.position).unwrap();
    let at = bytes[from..]
        .windows(first.payload.len())
        .position(|w| w == first.payload)
        .unwrap();
    bytes[from + at + first.payload.len() - 1] = 0xE9;
    std::fs::write(file, bytes).unwrap();
}

#[test]
fn a_timing_fix_on_a_track_that_is_not_all_utf8_is_left_for_a_hand_fix() {
    if !have_mkvmerge() {
        return;
    }
    // Written out, the Latin-1 line would come back changed; remuxed at all, too, so track 4's fix
    // is left as well.
    let s = Setup::scanned_with("timing.mkv", |file| latin1_line(file, 2));
    let o = s.apply(&["--dry-run"]);
    let text = stdout(&o);
    assert!(o.status.success(), "{text}");
    assert!(
        text.contains(
            "  track 2  1 frame late → shift 1 frame earlier  by hand: track 2 is not all UTF-8, which any remux rewrites\n"
        ),
        "{text}"
    );
    assert!(
        text.contains(
            "  track 4  1 frame late → shift 1 frame earlier  by hand: track 2 is not all UTF-8, which any remux rewrites\n"
        ),
        "{text}"
    );
    assert!(
        text.ends_with(
            "to apply 0, already applied 0, by hand 2, not found 0; 0 remuxed, 0 failed\n"
        ),
        "{text}"
    );
    // Nothing is written.
    let out = s.root.join("tracks");
    let text = stdout(&s.apply(&["--tracks-only", out.to_str().unwrap()]));
    assert!(!text.contains("  wrote "), "{text}");
}

#[test]
fn a_file_with_a_text_track_that_is_not_all_utf8_is_left_for_hand_fixes() {
    if !have_mkvmerge() {
        return;
    }
    // A Latin-1 line in track 4, which no fix touches: any remux rewrites it, so the fix on track
    // 2 is left for a hand fix too, and the file as it was.
    let s = Setup::with(
        "apply.mkv",
        &[(
            "Default",
            "We should leave befor it rains.",
            "We should leave before it rains.",
            &[(2, 1000, 2500)],
        )],
        0,
    );
    latin1_line(&s.file, 4);
    let changed = std::fs::read(&s.file).unwrap();
    let o = s.apply(&[]);
    let text = stdout(&o);
    assert!(o.status.success(), "{text}");
    assert!(
        text.contains(
            "  0:00:01.00  befor → before  by hand: track 4 is not all UTF-8, which any remux rewrites\n"
        ),
        "{text}"
    );
    assert!(
        text.ends_with(
            "applied 0, already applied 0, by hand 1, not found 0; 0 remuxed, 0 failed\n"
        ),
        "{text}"
    );
    assert_eq!(std::fs::read(&s.file).unwrap(), changed);
}

#[test]
fn a_webvtt_track_that_is_not_all_utf8_counts_too() {
    if !have_mkvmerge() {
        return;
    }
    // Any S_TEXT track: mkvmerge rewrites a WebVTT line that is not UTF-8 as it does an ASS one.
    let s = Setup::with(
        "apply.mkv",
        &[(
            "Default",
            "We should leave befor it rains.",
            "We should leave before it rains.",
            &[(2, 1000, 2500)],
        )],
        0,
    );
    let vtt = s.root.join("notes.vtt");
    std::fs::write(&vtt, "WEBVTT\n\n00:00:01.000 --> 00:00:02.000\nA note\n").unwrap();
    let with_vtt = s.root.join("with-vtt.mkv");
    let o = Command::new("mkvmerge")
        .arg("-o")
        .arg(&with_vtt)
        .arg(&s.file)
        .arg(&vtt)
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stdout));
    std::fs::rename(&with_vtt, &s.file).unwrap();
    latin1_line(&s.file, 5);
    let text = stdout(&s.apply(&["--dry-run"]));
    assert!(
        text.contains(
            "  0:00:01.00  befor → before  by hand: track 5 is not all UTF-8, which any remux rewrites\n"
        ),
        "{text}"
    );
}
