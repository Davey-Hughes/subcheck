//! What review's screen shows of a scan and of apply: each file's stage and log, and each job's
//! counts. Pure: `update` feeds it the jobs' events. Opened on a run with no scan (`review`), it
//! holds the run's files as recorded.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use super::jobs::JobEnd;
use super::update::ScanRequest;
use crate::apply::{self, ApplyKind, patch::Outcome};
use crate::list::shell_quote;
use crate::llm::{Spent, Wait};
use crate::scan::{self, Event};
use crate::store::{Check, FileRecord, Record, Run};

/// Where a file is in the scan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Stage {
    /// Waiting for the reader.
    Queued,
    /// Queued by `Recheck` while a scan runs: checked again when it ends.
    QueuedAgain,
    Reading,
    /// Read; `answered` of the `chunks` its lines need have come back from the LLM.
    Asking {
        answered: usize,
        chunks: usize,
    },
    Done {
        findings: usize,
    },
    Failed(String),
}

/// A file's finished state before an active scan, recheck, or queued-again transition, kept so
/// cancelling before finishing restores its progress and logs whole.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PriorFile {
    pub stage: Stage,
    pub lines: Option<usize>,
    pub timing_only: bool,
    pub checks_label: Option<&'static str>,
    pub log: Vec<String>,
    pub applying: Option<ApplyStage>,
    pub apply_log: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileProgress {
    pub path: String,
    pub stage: Stage,
    /// Snapshot before the active scan, recheck, or queued-again transition, restored if cancelled
    /// before finishing.
    pub prior: Option<PriorFile>,
    /// Distinct lines checked, from its record.
    pub lines: Option<usize>,
    /// Checked for timing alone, with no LLM or ASR check to count lines for.
    pub timing_only: bool,
    /// Short label for non-LLM checks (`"ASR + timing"`, `"ASR only"`, `"timing only"`).
    pub checks_label: Option<&'static str>,
    /// The scan checks it: a file of the run that the scan leaves alone is as recorded.
    pub queued: bool,
    /// What the scan wrote to its log for it; for a file the screen has not scanned since this view
    /// was shown, what its record says.
    pub log: Vec<String>,
    /// Where the last apply or dry run since this view was shown is with it; `None` until that
    /// apply queues the file, for a file it had no fixes in, and once a later scan checks the file
    /// again. It takes the place of the scan's stage in the label.
    pub applying: Option<ApplyStage>,
    /// What each apply and dry run of the screen wrote for it since this view was shown, oldest
    /// first; a scan that checks the file again empties it.
    pub apply_log: Vec<String>,
    /// mkvmerge's warnings for it, until its block comes: they go after it.
    pub warned: Vec<String>,
}

impl FileProgress {
    /// Where the file is, in a few words: `queued`, `queued again`, `⠙ LLM 2/3`,
    /// `✓ 412 lines · 3 findings`, `✓ timing only · 1 finding`, `✗ FAILED: …`. `spinner` turns
    /// beside a stage under way. With `applying` set, apply's stage instead: queued, ⠙ remux,
    /// ✓ swapped · 3 applied.
    pub fn label(&self, spinner: char) -> String {
        if let Some(stage) = &self.applying {
            return stage.label(spinner);
        }
        match &self.stage {
            Stage::Queued => "queued".into(),
            Stage::QueuedAgain => "queued again".into(),
            Stage::Reading => format!("{spinner} reading"),
            Stage::Asking { answered, chunks } => format!("{spinner} LLM {answered}/{chunks}"),
            Stage::Done { findings } => {
                if let Some(kind) = self.checks_label {
                    format!("✓ {kind} · {}", findings_text(*findings))
                } else if self.timing_only {
                    format!("✓ timing only · {}", findings_text(*findings))
                } else {
                    match self.lines {
                        Some(lines) => format!("✓ {lines} lines · {}", findings_text(*findings)),
                        None => format!("✓ {}", findings_text(*findings)),
                    }
                }
            }
            Stage::Failed(e) => format!("✗ FAILED: {e}"),
        }
    }

    /// [`FileProgress::label`] as the files list writes it. An apply failure names the file by
    /// `name`, the row's name, and, unless its folder is the root, any other file there by its file
    /// name, so the reason fits on the row; the detail pane keeps the paths whole.
    pub fn list_label(&self, spinner: char, name: &str) -> String {
        match &self.applying {
            Some(ApplyStage::Failed { error, .. }) => {
                failed_label(&short_paths(error, &self.path, name))
            }
            _ => self.label(spinner),
        }
    }

    fn snapshot(&self) -> PriorFile {
        PriorFile {
            stage: self.stage.clone(),
            lines: self.lines,
            timing_only: self.timing_only,
            checks_label: self.checks_label,
            log: self.log.clone(),
            applying: self.applying.clone(),
            apply_log: self.apply_log.clone(),
        }
    }

    fn next_prior(&self) -> Option<PriorFile> {
        self.prior.clone().or_else(|| {
            matches!(self.stage, Stage::Done { .. } | Stage::Failed(_)).then(|| self.snapshot())
        })
    }

    fn capture_prior(&mut self) {
        if self.prior.is_none() {
            self.prior = self.next_prior();
        }
    }

    fn restore_prior(&mut self) {
        if let Some(prior) = self.prior.take() {
            self.stage = prior.stage;
            self.lines = prior.lines;
            self.timing_only = prior.timing_only;
            self.checks_label = prior.checks_label;
            self.log = prior.log;
            self.applying = prior.applying;
            self.apply_log = prior.apply_log;
        } else {
            self.stage = Stage::Done { findings: 0 };
        }
    }
}

/// `text` with `path` written as `name`, then every other path in `path`'s folder, unless that
/// is the root, as its file name: `<path>.orig` reads `<name>.orig`, `<folder>/.<file>.subcheck`
/// reads `.<file>.subcheck`.
fn short_paths(text: &str, path: &str, name: &str) -> String {
    let text = text.replace(path, name);
    match Path::new(path).parent().map(Path::to_string_lossy) {
        Some(dir) if !dir.is_empty() => text.replace(&format!("{dir}/"), ""),
        _ => text,
    }
}

/// Where a scan is with a file it checks, while it runs ([`Progress::checking`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Checking {
    Queued,
    Reading,
    /// Read; `answered` of the `chunks` its lines need have come back from the LLM.
    Asking {
        answered: usize,
        chunks: usize,
    },
}

impl Checking {
    /// Where a file at `stage` is, while a scan runs; `None` for one not under it.
    fn of(stage: &Stage) -> Option<Checking> {
        match *stage {
            Stage::Queued => Some(Checking::Queued),
            Stage::Reading => Some(Checking::Reading),
            Stage::Asking { answered, chunks } => Some(Checking::Asking { answered, chunks }),
            _ => None,
        }
    }
}

/// A file a scan is reading, or asking the LLM about, by the name the list gives it, and where the
/// scan is with it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnderWay {
    pub file: String,
    pub stage: Checking,
}

/// Where a scan is while preparing, before planning finishes and files are queued.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PrepareStage {
    Starting,
    ScanningFolders,
    Waiting(Wait),
}

/// Where an apply run is while preparing (e.g. picking/validating options), before files are
/// queued.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreparingApply {
    pub kind: ApplyKind,
    pub cancelling: bool,
}

/// The job under way, or the last to end, as a UI shows it ([`Progress::job`]): what the status
/// line says of it, kept until the next job starts, or the view changes.
#[derive(Debug, Clone, PartialEq)]
pub enum Job {
    /// A scan preparing (loading config, checking server, or scanning folders) before files are
    /// queued.
    PreparingScan {
        stage: PrepareStage,
        cancelling: bool,
    },
    /// An apply run preparing before files are queued.
    PreparingApply { kind: ApplyKind, cancelling: bool },
    /// A scan running into run `run`; `adding` when it adds to that run, as a re-check does. Of the
    /// files it checks, those done, and of those the ones that failed; the findings it found; the
    /// files it is on; and what its LLM calls have used.
    Scanning {
        run: String,
        adding: bool,
        done: usize,
        queued: usize,
        failed: usize,
        findings: usize,
        under_way: Vec<UnderWay>,
        spent: Spent,
        cancelling: bool,
    },
    /// The last scan, ended: what it came to, cancelled, or why it failed.
    Scanned {
        run: String,
        adding: bool,
        ended: JobEnd<scan::Summary>,
    },
    /// Apply running, in `kind`: the files done of those with fixes, where it is, and what the
    /// files done came to.
    Applying {
        kind: ApplyKind,
        done: usize,
        queued: usize,
        at: ApplyAt,
        so_far: apply::Summary,
        cancelling: bool,
    },
    /// The last apply run, ended: what it came to, cancelled, or why it failed as a whole.
    Applied {
        kind: ApplyKind,
        ended: JobEnd<apply::Summary>,
        commands: Vec<String>,
        check_hint: Option<String>,
    },
}

/// Whether a scan runs, and how it ended.
#[derive(Debug, Clone, PartialEq)]
pub enum Scan {
    /// None was started: `review`.
    None,
    /// Resolving settings, checking LLM server, or scanning folders before files are queued.
    Preparing {
        stage: PrepareStage,
    },
    Running,
    Ended(JobEnd<scan::Summary>),
}

/// What apply said of fixes (a file's, or all it did), counted.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Counts {
    /// Made; for a dry run, to make.
    pub applied: usize,
    pub already: usize,
    pub by_hand: usize,
    pub not_found: usize,
}

impl Counts {
    /// Each fix's outcome, counted.
    pub fn of<'o>(outcomes: impl IntoIterator<Item = &'o Outcome>) -> Counts {
        let mut c = Counts::default();
        for o in outcomes {
            match o {
                Outcome::Patched
                | Outcome::Respaced { .. }
                | Outcome::Shifted { .. }
                | Outcome::Retimed { .. } => {
                    c.applied += 1;
                }
                Outcome::AlreadyApplied => c.already += 1,
                Outcome::ByHand(_) => c.by_hand += 1,
                Outcome::NotFound => c.not_found += 1,
            }
        }
        c
    }

    /// Add `other`'s counts to these.
    fn add(&mut self, other: Counts) {
        self.applied += other.applied;
        self.already += other.already;
        self.by_hand += other.by_hand;
        self.not_found += other.not_found;
    }

    /// The counts that are not 0, in words: `3 applied` (`would apply 3` for a dry run,
    /// `3 to apply` for tracks-only, `3 verified` for check), `2 already`, `1 by hand`,
    /// `1 not found`.
    pub fn parts(&self, kind: ApplyKind) -> Vec<String> {
        let mut parts = Vec::new();
        if self.applied > 0 {
            parts.push(match kind {
                ApplyKind::Apply => format!("{} applied", self.applied),
                ApplyKind::DryRun => format!("would apply {}", self.applied),
                ApplyKind::TracksOnly => format!("{} to apply", self.applied),
                ApplyKind::Check => format!("{} verified", self.applied),
            });
        }
        for (n, what) in [
            (self.already, "already"),
            (self.by_hand, "by hand"),
            (self.not_found, "not found"),
        ] {
            if n > 0 {
                parts.push(format!("{n} {what}"));
            }
        }
        parts
    }
}

/// Where a file is in the screen's apply run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApplyStage {
    /// It has fixes, and apply has not reached it.
    Queued(ApplyKind),
    At {
        kind: ApplyKind,
        stage: apply::Stage,
    },
    Done {
        kind: ApplyKind,
        remuxed: bool,
        counts: Counts,
    },
    Failed {
        kind: ApplyKind,
        error: String,
    },
}

impl ApplyStage {
    /// The stage in a few words, as `FileProgress::label` gives it.
    pub fn label(&self, spinner: char) -> String {
        match self {
            ApplyStage::Queued(_) => "queued".into(),
            ApplyStage::At { stage, .. } => format!("{spinner} {}", stage.word()),
            ApplyStage::Done {
                kind: ApplyKind::Apply,
                remuxed,
                counts,
            } => {
                let head = if *remuxed { "swapped" } else { "not remuxed" };
                let mut parts = vec![head.to_string()];
                parts.extend(counts.parts(ApplyKind::Apply));
                format!("✓ {}", parts.join(" · "))
            }
            ApplyStage::Done {
                kind: ApplyKind::DryRun,
                counts,
                ..
            } => {
                let mut parts = Vec::new();
                if counts.applied == 0 {
                    parts.push("nothing to apply".to_string());
                }
                parts.extend(counts.parts(ApplyKind::DryRun));
                format!("✓ {}", parts.join(" · "))
            }
            ApplyStage::Done {
                kind: ApplyKind::TracksOnly,
                counts,
                ..
            } => {
                let head = if counts.applied == 0 {
                    "nothing exported"
                } else {
                    "exported"
                };
                let mut parts = vec![head.to_string()];
                parts.extend(counts.parts(ApplyKind::TracksOnly));
                format!("✓ {}", parts.join(" · "))
            }
            ApplyStage::Done {
                kind: ApplyKind::Check,
                counts,
                ..
            } => {
                let head = if counts.applied == 0 {
                    "nothing to check"
                } else {
                    "checked OK"
                };
                let mut parts = vec![head.to_string()];
                parts.extend(counts.parts(ApplyKind::Check));
                format!("✓ {}", parts.join(" · "))
            }
            ApplyStage::Failed { error, .. } => failed_label(error),
        }
    }
}

/// An apply failure as a file's stage reads: `✗ failed: <why>`.
fn failed_label(why: &str) -> String {
    format!("✗ failed: {why}")
}

/// How the title and status line start while `kind` runs.
fn apply_verb(kind: ApplyKind) -> &'static str {
    match kind {
        ApplyKind::Apply => "applying",
        ApplyKind::DryRun => "dry run",
        ApplyKind::TracksOnly => "exporting",
        ApplyKind::Check => "checking",
    }
}

/// What the outro and cancellation lines call `kind`.
fn apply_noun(kind: ApplyKind) -> &'static str {
    match kind {
        ApplyKind::Apply => "apply",
        ApplyKind::DryRun => "dry run",
        ApplyKind::TracksOnly => "export",
        ApplyKind::Check => "check",
    }
}

/// The screen's apply run: how far it is, and how it ended.
#[derive(Debug, Clone, PartialEq)]
pub struct Applying {
    pub kind: ApplyKind,
    /// The files with fixes, in the order apply goes through them, once it has said them
    /// ([`apply::Event::Queued`]).
    pub order: Option<Vec<String>>,
    /// The files with fixes, those done, and of those the ones that failed and those remuxed.
    pub queued: usize,
    pub done: usize,
    pub failed: usize,
    pub remuxed: usize,
    /// The outcomes of the files done, counted.
    pub counts: Counts,
    /// `None` while it runs; then its summary, whether cancelled, or why it failed as a whole.
    pub ended: Option<JobEnd<apply::Summary>>,
    /// The command that makes the rest should it stop: `subcheck apply <view>`, with its flags.
    pub resume: String,
    /// `<path>: failed: <error>` for each file that failed, in order. Kept here, not read off the
    /// files view, because a scan that checks a file again replaces its progress, and the outro
    /// must still say it failed.
    pub failures: Vec<String>,
    /// Cooperative cancellation has been requested while this apply winds down.
    pub cancelling: bool,
    /// Exported `mkvmerge` commands emitted in `TracksOnly` mode.
    pub commands: Vec<String>,
    /// Command to check remuxes produced by `TracksOnly`.
    pub check_hint: Option<String>,
}

impl Applying {
    /// How the title and the status line start while it runs.
    fn verb(&self) -> &'static str {
        apply_verb(self.kind)
    }

    /// What the outro calls it.
    fn noun(&self) -> &'static str {
        apply_noun(self.kind)
    }

    /// What the files done so far came to, as `apply::run` sums them.
    fn so_far(&self) -> apply::Summary {
        apply::Summary {
            fixed: self.counts.applied,
            already: self.counts.already,
            by_hand: self.counts.by_hand,
            not_found: self.counts.not_found,
            remuxed: self.remuxed,
            failed: self.failed,
        }
    }

    /// The status line's text: how far it is while it runs, then its summary line, cancelled note,
    /// or why it failed.
    fn line(&self) -> String {
        let made = self.kind == ApplyKind::Apply;
        match &self.ended {
            None => {
                let head = if self.cancelling {
                    format!("canceling {} {}/{}", self.noun(), self.done, self.queued)
                } else {
                    format!("{} {}/{}", self.verb(), self.done, self.queued)
                };
                let mut parts = vec![head];
                parts.extend(self.counts.parts(self.kind));
                if self.failed > 0 {
                    parts.push(format!("{} failed", self.failed));
                }
                parts.join(" · ")
            }
            Some(JobEnd::Done(s)) => apply::summary_line(s, made),
            Some(JobEnd::Cancelled(s)) => {
                format!("{} canceled: {}", self.noun(), apply::summary_line(s, made))
            }
            Some(JobEnd::Failed(e)) => format!("apply failed: {e}"),
        }
    }
}

/// Where the screen's apply is, for the quit question and the outro: a file by the name the list
/// gives it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApplyAt {
    /// A file at a stage.
    On { file: String, stage: apply::Stage },
    /// No file at a stage: the next it goes to.
    Before { file: String },
    /// Past its last file.
    Finishing,
    /// It has not said its files yet.
    Starting,
}

/// The job a quit would stop, and how far it is, for the quit question ([`Progress::stopping`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Stopping {
    /// The scan: the files done of those it checks, and the files `Recheck` queued for after it,
    /// which quitting leaves unchecked.
    Scan {
        done: usize,
        queued: usize,
        again: usize,
    },
    /// Apply in `kind`: the files done of those with fixes, and where it is.
    Apply {
        kind: ApplyKind,
        done: usize,
        queued: usize,
        at: ApplyAt,
    },
}

#[derive(Debug, Clone, PartialEq)]
// Each says a different thing the outro, the status line or the exit status needs.
#[allow(clippy::struct_excessive_bools)]
pub struct Progress {
    /// The run's files, then any new ones the scan reads, in order.
    pub files: Vec<FileProgress>,
    pub scan: Scan,
    /// The scan adds to a run (`--run`): its summary is worded so.
    pub adding: bool,
    /// Of the files, those the scan checks, those done, and of those the ones that failed.
    pub queued: usize,
    pub done: usize,
    pub failed: usize,
    /// The findings the scan found.
    pub findings: usize,
    /// What the scan's LLM calls used.
    pub spent: Spent,
    /// The run the scan records under, and the command that finishes it should it stop: for the
    /// outro. Empty before the first scan.
    pub run: String,
    pub resume: String,
    /// What a window asked for, for a scan a window started (`Action::StartScan`): the command that
    /// starts it over ([`fresh_command`]) is made of it. Such a scan's run is deleted when the scan
    /// ends cancelled or failed with nothing recorded, and `resume`, which names the run, then
    /// finishes nothing. `None` for every other scan, whose run is kept however it ends.
    pub fresh: Option<ScanRequest>,
    /// The scan has recorded something under its run, a file or an LLM call, so the run is kept.
    pub recorded: bool,
    /// The scan's run was deleted as the scan ended ([`Progress::run_deleted`]).
    pub run_gone: bool,
    /// What the screen's earlier scans ended with, for the outro, oldest first: `Recheck` starts
    /// another once one has ended.
    pub earlier: Vec<String>,
    /// An earlier scan of this screen failed, a file in it or the scan itself: `start` resets the
    /// counts, but the exit status still tells.
    pub earlier_failed: bool,
    /// Files `Recheck` queued while a scan ran, each with the run it is checked into, in the order
    /// queued: they start when the scan ends, a scan for each run.
    pub again: Vec<(String, String)>,
    /// Cooperative cancellation has been requested while the active scan winds down.
    pub scan_cancelling: bool,
    /// An apply run preparing before files are queued.
    pub apply_preparing: Option<PreparingApply>,
    /// The screen's apply run, as it runs or as the last ended; `None` before the first since
    /// this view was shown.
    pub apply: Option<Applying>,
    /// What the screen's earlier applies and dry runs ended with, for the outro, oldest first.
    pub earlier_applies: Vec<String>,
    /// An earlier apply or dry run of this screen failed, a file in it or as a whole.
    pub earlier_apply_failed: bool,
    /// Apply started after the last scan did, so the status line speaks of it.
    apply_latest: bool,
    /// What the scan waits on before its LLM can answer, until the wait ends: the status line
    /// names it, so a scan whose counts stand still says why.
    waiting: Option<Wait>,
}

impl Progress {
    /// The run's files as recorded, and no scan.
    pub fn of_run(run: &Run) -> Progress {
        // Counted in one pass, not the findings gone through once for each file.
        let mut counts: HashMap<&str, usize> = HashMap::new();
        for f in &run.findings {
            *counts.entry(f.file.as_str()).or_default() += 1;
        }
        let files = run
            .files
            .iter()
            .map(|r| {
                let findings = counts.get(r.path.as_str()).copied().unwrap_or(0);
                FileProgress {
                    path: r.path.clone(),
                    stage: match &r.error {
                        Some(e) => Stage::Failed(e.clone()),
                        None => Stage::Done { findings },
                    },
                    prior: None,
                    lines: r.error.is_none().then_some(r.lines),
                    timing_only: r.error.is_none()
                        && !r.checks.contains(&Check::Llm)
                        && !r.checks.contains(&Check::Asr),
                    checks_label: r
                        .error
                        .is_none()
                        .then(|| non_llm_label(&r.checks))
                        .flatten(),
                    queued: false,
                    log: record_log(r, findings),
                    applying: None,
                    apply_log: Vec::new(),
                    warned: Vec::new(),
                }
            })
            .collect();
        Progress {
            files,
            scan: Scan::None,
            adding: false,
            queued: 0,
            done: 0,
            failed: 0,
            findings: 0,
            spent: Spent::default(),
            run: String::new(),
            resume: String::new(),
            fresh: None,
            recorded: false,
            run_gone: false,
            earlier: Vec::new(),
            earlier_failed: false,
            again: Vec::new(),
            scan_cancelling: false,
            apply_preparing: None,
            apply: None,
            earlier_applies: Vec::new(),
            earlier_apply_failed: false,
            apply_latest: false,
            waiting: None,
        }
    }

    /// Take a step of the scan.
    pub fn scan_event(&mut self, event: &Event) {
        match event {
            Event::Queued(paths) => {
                self.scan = Scan::Running;
                self.queued = paths.len();
                for p in paths {
                    let path = p.to_string_lossy().into_owned();
                    let old = self.files.iter().position(|f| f.path == path);
                    let prior = old.and_then(|i| self.files[i].next_prior());
                    let fresh = FileProgress {
                        path,
                        stage: Stage::Queued,
                        prior,
                        lines: None,
                        timing_only: false,
                        checks_label: None,
                        queued: true,
                        log: Vec::new(),
                        applying: None,
                        apply_log: Vec::new(),
                        warned: Vec::new(),
                    };
                    match old {
                        Some(i) => self.files[i] = fresh,
                        None => self.files.push(fresh),
                    }
                }
            }
            Event::Reading(path) => self.set(path, Stage::Reading),
            Event::Asking {
                path,
                answered,
                chunks,
            } => self.set(
                path,
                Stage::Asking {
                    answered: *answered,
                    chunks: *chunks,
                },
            ),
            Event::Appended(records) => {
                self.recorded |= !records.is_empty();
                for r in records {
                    match r {
                        Record::Usage(call) => self.spent.add(call.usage.as_ref()),
                        Record::File(f) => {
                            if let Some(file) = self.file_mut(&f.path) {
                                file.lines = Some(f.lines);
                                file.timing_only = !f.checks.contains(&Check::Llm)
                                    && !f.checks.contains(&Check::Asr);
                                file.checks_label = non_llm_label(&f.checks);
                            }
                        }
                        _ => {}
                    }
                }
            }
            Event::Finished {
                path,
                error,
                findings,
                lines,
            } => {
                self.done += 1;
                self.findings += findings;
                let stage = match error {
                    Some(e) => {
                        self.failed += 1;
                        Stage::Failed(e.clone())
                    }
                    None => Stage::Done {
                        findings: *findings,
                    },
                };
                if let Some(f) = self.file_mut(&path.to_string_lossy()) {
                    f.stage = stage;
                    f.prior = None;
                    f.log.clone_from(lines);
                }
            }
            Event::Waiting(wait) => self.waiting.clone_from(wait),
        }
    }

    /// Mark a scan as preparing before planning finishes and files are queued.
    pub fn start_preparing(&mut self) {
        debug_assert!(
            !self.busy(),
            "a scan prepares only once no job runs, or the last one's outro would be lost"
        );
        if matches!(self.scan, Scan::Ended(_)) {
            self.earlier = self.ended();
        }
        self.earlier_failed |=
            self.failed > 0 || matches!(self.scan, Scan::Ended(JobEnd::Failed(_)));
        self.scan = Scan::Preparing {
            stage: PrepareStage::Starting,
        };
        self.scan_cancelling = false;
        self.apply_latest = false;
        self.waiting = None;
        self.run.clear();
        self.resume.clear();
        self.fresh = None;
        self.recorded = false;
        self.run_gone = false;
        self.adding = false;
        self.queued = 0;
        self.done = 0;
        self.failed = 0;
        self.findings = 0;
        self.spent = Spent::default();
        for f in &mut self.files {
            f.queued = false;
        }
    }

    /// Update the preparing stage while a scan is preparing.
    pub fn prepare_stage(&mut self, stage: PrepareStage) {
        if matches!(self.scan, Scan::Preparing { .. }) {
            self.scan = Scan::Preparing { stage };
        }
    }

    /// Clear preparing state when preparation ends without a running scan, or before switching
    /// to the prepared scan's view.
    pub fn finish_preparing_without_scan(&mut self) {
        self.scan = Scan::None;
        self.scan_cancelling = false;
        self.waiting = None;
    }

    /// A scan into run `run` from now: running, with nothing counted, and none of the files known
    /// to be its own until it says (`Event::Queued`). `resume` is the command that finishes it
    /// should it stop; `adding`, whether it adds to a run (`--run`). What the last scan ended with
    /// is kept for the outro.
    pub fn start(&mut self, run: &str, resume: String, adding: bool) {
        debug_assert!(
            !self.applying() && !matches!(self.scan, Scan::Running),
            "a scan is started only once no job runs, or the last one's outro would be lost"
        );
        if matches!(self.scan, Scan::Ended(_)) {
            self.earlier = self.ended();
        }
        self.earlier_failed |=
            self.failed > 0 || matches!(self.scan, Scan::Ended(JobEnd::Failed(_)));
        self.scan = Scan::Running;
        self.scan_cancelling = false;
        self.apply_latest = false;
        // The last scan's wait is not this one's: it may have ended while waiting.
        self.waiting = None;
        self.run = run.to_string();
        self.resume = resume;
        self.fresh = None;
        self.recorded = false;
        self.run_gone = false;
        self.adding = adding;
        self.queued = 0;
        self.done = 0;
        self.failed = 0;
        self.findings = 0;
        self.spent = Spent::default();
        for f in &mut self.files {
            f.queued = false;
        }
    }

    /// The scan just started is one a window started, which asked for `fresh`: see
    /// [`Progress::fresh`].
    pub fn started_fresh(&mut self, fresh: ScanRequest) {
        self.fresh = Some(fresh);
    }

    /// The scan about to end recorded nothing, and its run was deleted: the outro names no run,
    /// and gives the command that starts the scan over.
    pub fn run_deleted(&mut self) {
        self.run_gone = true;
    }

    /// The files of another view (`SwitchView`'s, `OpenView`'s or `OpenFolder`'s), and no job: what
    /// the screen's scans and applies ended with is kept, for the outro and the exit status.
    pub fn show(&mut self, run: &Run) {
        debug_assert!(
            !self.busy(),
            "`SwitchView`, `OpenView` and `OpenFolder` are refused while a job runs"
        );
        let earlier = self.ended();
        let earlier_failed = self.earlier_failed
            || self.failed > 0
            || matches!(self.scan, Scan::Ended(JobEnd::Failed(_)));
        let mut earlier_applies = std::mem::take(&mut self.earlier_applies);
        earlier_applies.extend(self.applied_lines());
        let earlier_apply_failed = self.apply_failed();
        *self = Progress {
            earlier,
            earlier_failed,
            earlier_applies,
            earlier_apply_failed,
            ..Progress::of_run(run)
        };
    }

    /// Mark an apply run as preparing before planning/picking options finishes and files are
    /// queued. Leaves any prior finished apply intact.
    pub fn start_preparing_apply(&mut self, kind: ApplyKind) {
        debug_assert!(!self.busy(), "apply prepares only once no job runs");
        self.apply_preparing = Some(PreparingApply {
            kind,
            cancelling: false,
        });
    }

    /// Clear preparing-apply state when preparation ends or before starting apply; returns
    /// whether an apply was preparing.
    pub fn finish_preparing_apply(&mut self) -> bool {
        self.apply_preparing.take().is_some()
    }

    /// Apply in `kind` from now: running, nothing counted, no file reached. `resume` is the
    /// command that makes the rest should it stop. What the last ended with is kept for the outro
    /// and the exit status.
    pub fn start_apply(&mut self, kind: ApplyKind, resume: String, check_hint: Option<String>) {
        debug_assert!(
            !self.running() && self.apply.as_ref().is_none_or(|a| a.ended.is_some()),
            "apply starts only once no job runs"
        );
        self.apply_preparing = None;
        self.earlier_applies.extend(self.applied_lines());
        self.earlier_apply_failed = self.apply_failed();
        for f in &mut self.files {
            f.applying = None;
        }
        self.apply = Some(Applying {
            kind,
            order: None,
            queued: 0,
            done: 0,
            failed: 0,
            remuxed: 0,
            counts: Counts::default(),
            ended: None,
            resume,
            failures: Vec::new(),
            cancelling: false,
            commands: Vec::new(),
            check_hint,
        });
        self.apply_latest = true;
    }

    /// Take a step of apply.
    pub fn apply_event(&mut self, event: &apply::Event) {
        match event {
            apply::Event::Queued(paths) => {
                let kind = self.apply.as_mut().map(|a| {
                    a.queued = paths.len();
                    a.order = Some(paths.clone());
                    a.kind
                });
                if let Some(kind) = kind {
                    for p in paths {
                        self.set_applying(p, ApplyStage::Queued(kind));
                    }
                }
            }
            apply::Event::File(_) => {}
            apply::Event::Stage(path, stage) => {
                if let Some(kind) = self.apply.as_ref().map(|a| a.kind) {
                    self.set_applying(
                        path,
                        ApplyStage::At {
                            kind,
                            stage: *stage,
                        },
                    );
                }
            }
            apply::Event::Warned { path, text } => {
                if let Some(f) = self.file_mut(path) {
                    f.warned.push(text.clone());
                }
            }
            apply::Event::Done {
                path,
                outcomes,
                remuxed,
                text,
                command,
                ..
            } => {
                let counts = Counts::of(outcomes.iter().map(|(_, o)| o));
                let Some(a) = &mut self.apply else {
                    return;
                };
                a.done += 1;
                a.remuxed += usize::from(*remuxed);
                a.counts.add(counts);
                if let Some(cmd) = command {
                    a.commands.push(cmd.clone());
                }
                let stage = ApplyStage::Done {
                    kind: a.kind,
                    remuxed: *remuxed,
                    counts,
                };
                self.finish_applying(path, stage, text);
            }
            apply::Event::Failed {
                path, error, text, ..
            } => {
                let Some(a) = &mut self.apply else {
                    return;
                };
                a.done += 1;
                a.failed += 1;
                a.failures.push(format!("{path}: failed: {error}"));
                let kind = a.kind;
                self.finish_applying(
                    path,
                    ApplyStage::Failed {
                        kind,
                        error: error.clone(),
                    },
                    text,
                );
            }
        }
    }

    /// Request cooperative cancellation of the active job, clearing any queued rechecks when
    /// cancelling a scan. Returns `true` if a running non-cancelling job transitioned to
    /// cancelling, or `false` if no job runs or cancellation was already requested.
    pub fn request_cancel(&mut self) -> bool {
        if let Some(prep) = &mut self.apply_preparing {
            if prep.cancelling {
                return false;
            }
            prep.cancelling = true;
            return true;
        }
        if let Some(a) = self.apply.as_mut().filter(|a| a.ended.is_none()) {
            if a.cancelling {
                return false;
            }
            a.cancelling = true;
            return true;
        }
        if self.running() {
            if self.scan_cancelling {
                return false;
            }
            self.scan_cancelling = true;
            self.again.clear();
            for f in &mut self.files {
                if f.stage == Stage::QueuedAgain {
                    f.restore_prior();
                }
            }
            return true;
        }
        false
    }

    /// The scan ended: finished, cancelled, or failed.
    pub fn scan_ended(&mut self, end: JobEnd<scan::Summary>) {
        self.scan_cancelling = false;
        if matches!(end, JobEnd::Cancelled(_)) {
            for f in &mut self.files {
                if matches!(
                    f.stage,
                    Stage::Queued | Stage::Reading | Stage::Asking { .. } | Stage::QueuedAgain
                ) {
                    f.restore_prior();
                    f.queued = false;
                }
            }
        } else {
            // A file `Recheck` queued that is off the queue was this scan's to check, and the scan
            // never took it up: it failed before it said its files (`Event::Queued`), as when its
            // LLM could not be readied, or left the file out. Nothing will check it now, and left
            // `queued again` it would refuse every later `Recheck` as queued already. A file still
            // on the queue waits for the scan this one's end starts.
            let waiting: HashSet<&str> = self.again.iter().map(|(p, _)| p.as_str()).collect();
            for f in &mut self.files {
                if f.stage == Stage::QueuedAgain && !waiting.contains(f.path.as_str()) {
                    f.restore_prior();
                }
            }
        }
        self.scan = Scan::Ended(end);
    }

    /// Apply ended: its summary, whether cancelled, or why it failed as a whole.
    pub fn apply_ended(&mut self, result: JobEnd<apply::Summary>) {
        if let Some(a) = &mut self.apply {
            let kind = a.kind;
            a.cancelling = false;
            match &result {
                JobEnd::Failed(e) => {
                    for f in &mut self.files {
                        if matches!(f.applying, Some(ApplyStage::At { .. })) {
                            f.applying = Some(ApplyStage::Failed {
                                kind,
                                error: e.clone(),
                            });
                        }
                    }
                }
                JobEnd::Cancelled(_) => {
                    for f in &mut self.files {
                        if matches!(f.applying, Some(ApplyStage::Queued(_))) {
                            f.applying = None;
                        }
                    }
                }
                JobEnd::Done(_) => {}
            }
            a.ended = Some(result);
        }
    }

    /// Whether an apply run is preparing or running.
    pub fn applying(&self) -> bool {
        self.apply_preparing.is_some() || self.apply.as_ref().is_some_and(|a| a.ended.is_none())
    }

    /// Whether a mutating apply (`ApplyKind::Apply`) is preparing or running.
    pub fn mutating_apply(&self) -> bool {
        self.apply_preparing
            .as_ref()
            .is_some_and(|p| p.kind == ApplyKind::Apply)
            || self
                .apply
                .as_ref()
                .is_some_and(|a| a.ended.is_none() && a.kind == ApplyKind::Apply)
    }

    /// Whether a job runs, a scan or apply: the loop ticks, `Quit` asks, and quitting stops it.
    pub fn busy(&self) -> bool {
        self.running() || self.applying()
    }

    /// Whether an apply or dry run of this screen failed, a file in it or as a whole: the exit
    /// status says so.
    pub fn apply_failed(&self) -> bool {
        self.earlier_apply_failed
            || self
                .apply
                .as_ref()
                .is_some_and(|a| a.failed > 0 || matches!(a.ended, Some(JobEnd::Failed(_))))
    }

    /// What a quit would stop now: apply while it runs, with the file it is on (by `label`'s name
    /// for it) and the stage, else the file it goes to next; else the scan.
    pub fn stopping(&self, label: &dyn Fn(&str) -> String) -> Stopping {
        if let Some(prep) = &self.apply_preparing {
            return Stopping::Apply {
                kind: prep.kind,
                done: 0,
                queued: 0,
                at: ApplyAt::Starting,
            };
        }
        match self.apply.as_ref().filter(|a| a.ended.is_none()) {
            Some(a) => Stopping::Apply {
                kind: a.kind,
                done: a.done,
                queued: a.queued,
                at: self.whereabouts(label),
            },
            None => Stopping::Scan {
                done: self.done,
                queued: self.queued,
                again: self.again.len(),
            },
        }
    }

    /// What the terminal gets of the screen's applies on leaving, after [`Progress::outro`]'s:
    /// what the earlier ones ended with, then the last (see `applied_lines`). One stopped
    /// says where it was (as the quit question does), what the files done came to, and the command
    /// that makes the rest.
    pub fn apply_outro(&self, label: &dyn Fn(&str) -> String) -> Vec<String> {
        let mut lines = self.earlier_applies.clone();
        let Some(a) = &self.apply else {
            return lines;
        };
        if a.ended.is_some() {
            lines.extend(self.applied_lines());
            return lines;
        }
        lines.extend(self.apply_failures());
        let (noun, count) = (a.noun(), format!("{}/{} files done:", a.done, a.queued));
        lines.push(match self.whereabouts(label) {
            ApplyAt::On { file, stage } => {
                format!("{noun} stopped on {file} ({}), {count}", stage.word())
            }
            ApplyAt::Before { file } => format!("{noun} stopped before {file}, {count}"),
            ApplyAt::Finishing => format!("{noun} stopped after the last file, {count}"),
            ApplyAt::Starting => format!("{noun} stopped before its first file:"),
        });
        lines.push(apply::summary_line(&a.so_far(), a.kind == ApplyKind::Apply));
        lines.push(format!("Finish it with: {}", a.resume));
        lines
    }

    /// What the last apply ended with, for the outro: each file that failed, then its summary line
    /// as `subcheck apply` prints it, or why it failed. Nothing while it runs, or with none.
    fn applied_lines(&self) -> Vec<String> {
        let Some(Applying {
            ended: Some(ended),
            kind,
            resume,
            ..
        }) = &self.apply
        else {
            return Vec::new();
        };
        let made = *kind == ApplyKind::Apply;
        let mut lines = self.apply_failures();
        lines.push(match ended {
            JobEnd::Done(s) => apply::summary_line(s, made),
            JobEnd::Cancelled(s) => {
                format!(
                    "{} canceled: {}",
                    apply_noun(*kind),
                    apply::summary_line(s, made)
                )
            }
            JobEnd::Failed(e) => format!("apply failed: {e}"),
        });
        if matches!(ended, JobEnd::Cancelled(_)) && !resume.is_empty() {
            lines.push(format!("Finish it with: {resume}"));
        }
        lines
    }

    /// `<path>: failed: <error>` for each file the last apply failed.
    fn apply_failures(&self) -> Vec<String> {
        self.apply
            .as_ref()
            .map(|a| a.failures.clone())
            .unwrap_or_default()
    }

    /// The file apply is on, and its stage.
    fn apply_at(&self) -> Option<(&str, apply::Stage)> {
        self.files.iter().find_map(|f| match f.applying {
            Some(ApplyStage::At { stage, .. }) => Some((f.path.as_str(), stage)),
            _ => None,
        })
    }

    /// Where apply is, each file by `label`'s name for it: the file at a stage; else the next
    /// file, the one after those done, as apply goes through them in order; else past the last;
    /// or, before apply has said its files, starting.
    fn whereabouts(&self, label: &dyn Fn(&str) -> String) -> ApplyAt {
        if let Some((path, stage)) = self.apply_at() {
            return ApplyAt::On {
                file: label(path),
                stage,
            };
        }
        let Some(Applying {
            order: Some(order),
            done,
            ..
        }) = &self.apply
        else {
            return ApplyAt::Starting;
        };
        match order.get(*done) {
            Some(path) => ApplyAt::Before { file: label(path) },
            None => ApplyAt::Finishing,
        }
    }

    /// Put file `path` at `stage` of apply.
    fn set_applying(&mut self, path: &str, stage: ApplyStage) {
        if let Some(f) = self.file_mut(path) {
            f.applying = Some(stage);
        }
    }

    /// File `path` is done, or failed: its stage, then its block in its log, then what mkvmerge
    /// warned of while it was remuxed.
    fn finish_applying(&mut self, path: &str, stage: ApplyStage, text: &str) {
        if let Some(f) = self.file_mut(path) {
            f.applying = Some(stage);
            f.apply_log.extend(text.lines().map(str::to_string));
            f.apply_log
                .extend(f.warned.drain(..).map(|w| format!("mkvmerge warned: {w}")));
        }
    }

    pub fn running(&self) -> bool {
        matches!(self.scan, Scan::Preparing { .. } | Scan::Running)
    }

    /// Whether a scan or apply is currently preparing before files are queued.
    pub fn preparing(&self) -> bool {
        matches!(self.scan, Scan::Preparing { .. }) || self.apply_preparing.is_some()
    }

    /// While the scan runs, where it is with `path`. `None` once the scan has ended, even if it
    /// left the file queued or being read, and for a file it is not checking or is done with.
    pub fn checking(&self, path: &str) -> Option<Checking> {
        self.under_scan(self.files.iter().find(|f| f.path == path)?)
    }

    /// The paths of the files the scan is checking while it runs, as [`Progress::checking`] says
    /// of each: for a caller that asks of many files, which would each be looked for in turn.
    pub fn checked(&self) -> HashSet<&str> {
        self.files
            .iter()
            .filter(|f| self.under_scan(f).is_some())
            .map(|f| f.path.as_str())
            .collect()
    }

    /// Where the scan is with `file`, while it runs: the one rule of [`Progress::checking`] and
    /// [`Progress::checked`]. A scan that ended, as one that failed, can leave files queued that
    /// it will never check; a scan still preparing has not queued any files yet.
    fn under_scan(&self, file: &FileProgress) -> Option<Checking> {
        if self.scan != Scan::Running {
            return None;
        }
        Checking::of(&file.stage)
    }

    /// The job the status line speaks of ([`Progress::line`]), as data: the latest to start, as it
    /// runs or as it ended; `None` before the first since this view was shown. Files by `label`'s
    /// name for them.
    pub fn job(&self, label: &dyn Fn(&str) -> String) -> Option<Job> {
        if let Some(prep) = &self.apply_preparing {
            return Some(Job::PreparingApply {
                kind: prep.kind,
                cancelling: prep.cancelling,
            });
        }
        if let Some(a) = self.latest_apply() {
            return Some(match &a.ended {
                None => Job::Applying {
                    kind: a.kind,
                    done: a.done,
                    queued: a.queued,
                    at: self.whereabouts(label),
                    so_far: a.so_far(),
                    cancelling: a.cancelling,
                },
                Some(ended) => Job::Applied {
                    kind: a.kind,
                    ended: ended.clone(),
                    commands: a.commands.clone(),
                    check_hint: if a.commands.is_empty() {
                        None
                    } else {
                        a.check_hint.clone()
                    },
                },
            });
        }
        match &self.scan {
            Scan::None => None,
            Scan::Preparing { stage } => Some(Job::PreparingScan {
                stage: stage.clone(),
                cancelling: self.scan_cancelling,
            }),
            Scan::Running => Some(Job::Scanning {
                run: self.run.clone(),
                adding: self.adding,
                done: self.done,
                queued: self.queued,
                failed: self.failed,
                findings: self.findings,
                // A queued file is not under way yet.
                under_way: self
                    .files
                    .iter()
                    .filter_map(|f| match Checking::of(&f.stage)? {
                        Checking::Queued => None,
                        stage => Some(UnderWay {
                            file: label(&f.path),
                            stage,
                        }),
                    })
                    .collect(),
                spent: self.spent.clone(),
                cancelling: self.scan_cancelling,
            }),
            Scan::Ended(ended) => Some(Job::Scanned {
                run: self.run.clone(),
                adding: self.adding,
                ended: ended.clone(),
            }),
        }
    }

    /// The screen's apply when the status line speaks of it: started after the last scan, and no
    /// scan running.
    fn latest_apply(&self) -> Option<&Applying> {
        if self.apply_latest && !self.running() {
            self.apply.as_ref()
        } else {
            None
        }
    }

    /// `Recheck` queued `path` to be checked again into run `run` when the scan ends.
    pub fn queue_again(&mut self, path: &str, run: &str) {
        if let Some(f) = self.file_mut(path) {
            f.capture_prior();
            f.stage = Stage::QueuedAgain;
        }
        self.again.push((path.to_string(), run.to_string()));
    }

    /// The files `Recheck` queued into the first run among them, taken off the queue as one batch,
    /// with that run; the rest stay queued. `None` with nothing queued.
    pub fn next_batch(&mut self) -> Option<(String, Vec<String>)> {
        let run = self.again.first()?.1.clone();
        let (now, later): (Vec<_>, Vec<_>) = std::mem::take(&mut self.again)
            .into_iter()
            .partition(|(_, r)| *r == run);
        self.again = later;
        Some((run, now.into_iter().map(|(p, _)| p).collect()))
    }

    /// `path` will not be checked, and why. It is not the earlier scan's any more, so that scan's
    /// outro does not list it among its failures.
    pub fn fail(&mut self, path: &str, why: &str) {
        if let Some(f) = self.file_mut(path) {
            f.stage = Stage::Failed(why.into());
            f.prior = None;
            f.queued = false;
        }
    }

    /// For the list's title while a job runs: `scanning 7/24 ⠙`, `applying 3/9 ⠙`,
    /// `dry run 3/9 ⠙`; `scanning ⠙` until the scan's files are queued. The char at the end is
    /// `spinner`.
    pub fn title(&self, spinner: char) -> Option<String> {
        match &self.scan {
            Scan::Preparing { .. } | Scan::Running => {
                let verb = if self.scan_cancelling {
                    "canceling scan"
                } else {
                    "scanning"
                };
                return Some(if self.counted() {
                    format!("{verb} {}/{} {spinner}", self.done, self.queued)
                } else {
                    format!("{verb} {spinner}")
                });
            }
            Scan::None | Scan::Ended(_) => {}
        }
        if let Some(prep) = &self.apply_preparing {
            let verb = if prep.cancelling {
                format!("canceling {}", apply_noun(prep.kind))
            } else {
                apply_verb(prep.kind).to_string()
            };
            return Some(format!("{verb} {spinner}"));
        }
        let a = self.apply.as_ref().filter(|a| a.ended.is_none())?;
        if a.cancelling {
            Some(format!(
                "canceling {} {}/{} {spinner}",
                a.noun(),
                a.done,
                a.queued
            ))
        } else {
            Some(format!("{} {}/{} {spinner}", a.verb(), a.done, a.queued))
        }
    }

    /// Whether the running scan has files to count. A recheck readies its LLM before it queues its
    /// file, and `0/0` then would read as nothing to check.
    fn counted(&self) -> bool {
        matches!(self.scan, Scan::Running) && self.queued > 0
    }

    /// What the running scan waits on, which [`Progress::line`] names.
    pub fn waiting(&self) -> Option<&Wait> {
        let running = matches!(self.scan, Scan::Running) && !self.scan_cancelling;
        self.waiting.as_ref().filter(|_| running)
    }

    /// The status line's own text: while the scan runs, how far it is (`scan 7/24 · 31 findings ·
    /// 1 failed · $0.84 at API prices`), a wait under way named after `scan 7/24`, or in its place
    /// while no file is queued, when a scan that waits on nothing is `starting scan…`; once it
    /// ends, the first line of `scan`'s summary, cancelled counts, or why it failed, whatever wait
    /// it was left with. `None` with no scan. Once apply has started (and no scan since), apply's
    /// instead (see `Applying::line`).
    pub fn line(&self) -> Option<String> {
        if let Some(prep) = &self.apply_preparing {
            return Some(if prep.cancelling {
                format!("canceling {}…", apply_noun(prep.kind))
            } else {
                format!("starting {}…", apply_noun(prep.kind))
            });
        }
        if let Some(a) = self.latest_apply() {
            return Some(a.line());
        }
        match &self.scan {
            Scan::None => None,
            Scan::Preparing { stage } => Some(if self.scan_cancelling {
                "canceling scan…".into()
            } else {
                match stage {
                    PrepareStage::Starting => "starting scan…".into(),
                    PrepareStage::ScanningFolders => "scanning folders…".into(),
                    PrepareStage::Waiting(wait) => wait.line().to_string(),
                }
            }),
            Scan::Running if !self.counted() && self.waiting().is_none() => {
                Some(if self.scan_cancelling {
                    "canceling scan…".into()
                } else {
                    "starting scan…".into()
                })
            }
            Scan::Running => {
                let verb = if self.scan_cancelling {
                    "canceling scan"
                } else {
                    "scan"
                };
                let mut parts = Vec::new();
                if self.counted() {
                    parts.push(format!("{verb} {}/{}", self.done, self.queued));
                }
                parts.extend(self.waiting().map(|wait| wait.line().to_string()));
                parts.push(findings_text(self.findings));
                if self.failed > 0 {
                    parts.push(format!("{} failed", self.failed));
                }
                parts.extend(self.spent.price_part());
                Some(parts.join(" · "))
            }
            Scan::Ended(JobEnd::Done(s)) => scan::summary_lines(s, self.adding).into_iter().next(),
            Scan::Ended(JobEnd::Cancelled(s)) => Some(format!(
                "scan canceled: {}/{} checked, {} failed; {}",
                s.checked,
                s.files,
                s.failed,
                findings_text(s.findings)
            )),
            Scan::Ended(JobEnd::Failed(e)) => Some(format!("the scan failed: {e}")),
        }
    }

    /// What the terminal gets on leaving the screen: what the scans ended with (see `ended`),
    /// then the command that checks the files `Recheck` queued, for each run.
    pub fn outro(&self) -> Vec<String> {
        let mut lines = self.ended();
        lines.extend(self.not_checked_again());
        lines
    }

    /// What the screen's scans ended with, for the outro and for the next scan to keep: of this
    /// one, each file it checked that failed (a run's earlier failures elsewhere are not this
    /// scan's, nor in its count), then what `scan` would have ended with. A scan stopped says
    /// instead how far it got, and one that failed, that and why, each with the command that
    /// finishes it, or, when its run is not there to finish (`start_over`), the one that starts it
    /// again.
    /// What earlier scans ended with comes first; with no scan, nothing else.
    fn ended(&self) -> Vec<String> {
        let mut lines = self.earlier.clone();
        if matches!(self.scan, Scan::None | Scan::Preparing { .. }) {
            return lines;
        }
        lines.extend(
            self.files
                .iter()
                .filter(|f| f.queued)
                .filter_map(|f| match &f.stage {
                    Stage::Failed(e) => Some(format!("{}: FAILED: {e}", f.path)),
                    _ => None,
                }),
        );
        // A run that is not there to finish is not named either.
        let (scan, go_on) = match self.start_over() {
            Some(fresh) => (
                "the scan:".to_string(),
                format!("Start it again with: {}", fresh_command(fresh)),
            ),
            None => (
                format!("run {}:", self.run),
                format!("Finish it with: {}", self.resume),
            ),
        };
        match &self.scan {
            Scan::Ended(JobEnd::Done(s)) => lines.extend(scan::summary_lines(s, self.adding)),
            Scan::Ended(JobEnd::Cancelled(s)) => {
                lines.push(format!(
                    "{scan} canceled at {}/{} files, {} failed; {}",
                    s.checked + s.failed,
                    s.files,
                    s.failed,
                    findings_text(s.findings)
                ));
                lines.extend(s.spent.line(", "));
                lines.extend(scan::unrecorded_warning(s));
                lines.push(go_on);
            }
            Scan::Ended(JobEnd::Failed(e)) => {
                // One that got as far as a file has findings and a cost to tell of.
                if self.done > 0 {
                    lines.extend(self.so_far(&scan));
                }
                lines.push(format!("the scan failed: {e}"));
                lines.push(go_on);
            }
            Scan::Running | Scan::None | Scan::Preparing { .. } => {
                lines.extend(self.so_far(&scan));
                lines.push(go_on);
            }
        }
        lines
    }

    /// How far the scan got, by its events: its files, findings and what its calls used. `scan` is
    /// what it goes by (`run <name>:`).
    fn so_far(&self, scan: &str) -> Vec<String> {
        let mut lines = vec![format!(
            "{scan} stopped at {}/{} files, {} failed; {}",
            self.done,
            self.queued,
            self.failed,
            findings_text(self.findings)
        )];
        lines.extend(self.spent.line(", "));
        lines
    }

    /// What to start the scan over with, when that is what the outro of a scan that did not finish
    /// gives: its run was deleted as it ended, or, of a window's scan stopped while it
    /// runs, nothing is recorded under the run yet. The job is told to stop as the session ends,
    /// and deletes such a run if it ends before anything is recorded, after the outro is written:
    /// `--run` may then name no run, where the scan started over checks the same files either way.
    fn start_over(&self) -> Option<&ScanRequest> {
        let gone = match self.scan {
            Scan::Running => !self.recorded,
            _ => self.run_gone,
        };
        self.fresh.as_ref().filter(|_| gone)
    }

    /// For each run with files `Recheck` queued, in the order first queued, the command that checks
    /// them. `Finish it with` does not cover them: without `--force`, `--run` checks only files
    /// the run has no good record of, and a file `Recheck` queued has one, unless its last check
    /// failed. For the files queued into a run that is not there to add to (`start_over`), a scan of
    /// their own as the window asked for that one: starting it over would skip them as unchanged.
    fn not_checked_again(&self) -> Vec<String> {
        let mut runs: Vec<&str> = Vec::new();
        for (_, run) in &self.again {
            if !runs.contains(&run.as_str()) {
                runs.push(run.as_str());
            }
        }
        runs.into_iter()
            .map(|run| {
                let paths: Vec<PathBuf> = self
                    .again
                    .iter()
                    .filter(|(_, r)| r == run)
                    .map(|(p, _)| PathBuf::from(p))
                    .collect();
                let command = match self.start_over() {
                    Some(fresh) if run == self.run => fresh_command(&ScanRequest {
                        paths,
                        force: true,
                        ..fresh.clone()
                    }),
                    _ => again_command(run, &paths),
                };
                format!("Not checked again: {command}")
            })
            .collect()
    }

    fn file_mut(&mut self, path: &str) -> Option<&mut FileProgress> {
        self.files.iter_mut().find(|f| f.path == path)
    }

    fn set(&mut self, path: &Path, stage: Stage) {
        if let Some(f) = self.file_mut(&path.to_string_lossy()) {
            f.capture_prior();
            f.stage = stage;
        }
    }
}

/// The command that finishes a scan stopped partway: `--run` checks every file the run has no good
/// record of. `paths` as the scan was given them.
pub fn resume_command(run: &str, paths: &[PathBuf]) -> String {
    format!("subcheck scan --run {run} {}", quoted(paths))
}

/// The command that starts over a scan a window asked for, with nothing of its run kept: what the
/// window chose, as `subcheck scan`'s options, since the settings' defaults may be another LLM.
/// Its two ASR switches between them say what `--asr`, `--no-asr` and `--asr-only` do.
pub fn fresh_command(asked: &ScanRequest) -> String {
    let mut words = vec!["subcheck scan".to_string()];
    // `--asr-only` takes no LLM.
    let llm = asked.llm.as_deref().map(str::trim);
    if let Some(llm) = llm.filter(|l| !l.is_empty() && !asked.asr_only) {
        words.push(format!("--llm {}", shell_quote(llm)));
    }
    for lang in asked
        .langs
        .iter()
        .map(|l| l.trim())
        .filter(|l| !l.is_empty())
    {
        words.push(format!("--lang {}", shell_quote(lang)));
    }
    if asked.force {
        words.push("--force".to_string());
    }
    words.push(
        if asked.asr_only {
            "--asr-only"
        } else if asked.asr_enabled {
            "--asr"
        } else {
            "--no-asr"
        }
        .to_string(),
    );
    words.push(quoted(&asked.paths));
    words.join(" ")
}

/// The command that checks `paths` again into run `run`: for a `Recheck` stopped partway, or for
/// files `Recheck` queued that never started.
pub fn again_command(run: &str, paths: &[PathBuf]) -> String {
    format!("subcheck scan --run {run} --force {}", quoted(paths))
}

/// `paths`, each quoted for the shell, with a space between.
fn quoted(paths: &[PathBuf]) -> String {
    let paths: Vec<String> = paths
        .iter()
        .map(|p| shell_quote(&p.to_string_lossy()))
        .collect();
    paths.join(" ")
}

/// "1 finding", "3 findings": as a running scan's line and a stopped scan's outro, a file's stage
/// in the files view and its record's log count them, and so do the terminal's words for review's
/// messages (cli's `tui::status::words`). The window words those messages with a copy of its own
/// (`counted`, in `gui/qt/src/status_words.cpp`), which a change here must reach.
pub fn findings_text(n: usize) -> String {
    if n == 1 {
        "1 finding".into()
    } else {
        format!("{n} findings")
    }
}

fn non_llm_label(checks: &[Check]) -> Option<&'static str> {
    if checks.contains(&Check::Llm) {
        return None;
    }
    match (
        checks.contains(&Check::Asr),
        checks.contains(&Check::Timing),
    ) {
        (true, true) => Some("ASR + timing"),
        (true, false) => Some("ASR only"),
        (false, _) => Some("timing only"),
    }
}

/// What a file's record says, for the detail pane of a file the screen has not scanned since this
/// view was shown.
fn record_log(r: &FileRecord, findings: usize) -> Vec<String> {
    let mut log = vec![match &r.error {
        Some(e) => format!("FAILED: {e}"),
        None => match non_llm_label(&r.checks) {
            Some(kind) => format!("{kind}, {}", findings_text(findings)),
            None => format!("{} lines, {}", r.lines, findings_text(findings)),
        },
    }];
    log.extend(
        r.tracks
            .iter()
            .map(|t| format!("    track {} {}: {}", t.id, t.shown_name(), t.read)),
    );
    if let Some(t) = r.truncated {
        log.push(format!("    scanned a partial copy: {}", t.shortfall()));
    }
    log
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::apply::{self, Summary, patch::Outcome};
    use crate::store::{Check, FileRecord, Finding, LlmCall};

    fn record(path: &str, lines: usize, error: Option<&str>) -> FileRecord {
        FileRecord {
            path: path.into(),
            size: 1,
            mtime: jiff::Timestamp::UNIX_EPOCH,
            error: error.map(Into::into),
            tracks: vec![],
            lines,
            truncated: None,
            checks: vec![Check::Llm],
        }
    }

    fn queued() -> Progress {
        let mut p = Progress::of_run(&Run::default());
        p.scan_event(&Event::Queued(vec![
            "/m/E01.mkv".into(),
            "/m/E02.mkv".into(),
        ]));
        p
    }

    #[test]
    fn a_files_stage_follows_the_scan() {
        let mut p = queued();
        assert!(p.running());
        assert_eq!(p.files[0].label('⠙'), "queued");
        p.scan_event(&Event::Reading("/m/E01.mkv".into()));
        assert_eq!(p.files[0].label('⠙'), "⠙ reading");
        p.scan_event(&Event::Asking {
            path: "/m/E01.mkv".into(),
            answered: 1,
            chunks: 3,
        });
        assert_eq!(p.files[0].label('⠙'), "⠙ LLM 1/3");
        p.scan_event(&Event::Appended(vec![Record::File(record(
            "/m/E01.mkv",
            412,
            None,
        ))]));
        p.scan_event(&Event::Finished {
            path: "/m/E01.mkv".into(),
            error: None,
            findings: 3,
            lines: vec!["[1/2] E01.mkv: 412 lines, 3 findings".into()],
        });
        assert_eq!(p.files[0].label('⠙'), "✓ 412 lines · 3 findings");
        assert_eq!(p.files[0].log, ["[1/2] E01.mkv: 412 lines, 3 findings"]);
        p.scan_event(&Event::Finished {
            path: "/m/E02.mkv".into(),
            error: Some("LLM: boom".into()),
            findings: 0,
            lines: vec![],
        });
        assert_eq!(p.files[1].label('⠙'), "✗ FAILED: LLM: boom");
        assert_eq!((p.done, p.failed, p.findings), (2, 1, 3));
        assert_eq!(
            p.line().as_deref(),
            Some("scan 2/2 · 3 findings · 1 failed")
        );
        assert_eq!(p.title('⠋').as_deref(), Some("scanning 2/2 ⠋"));
        assert_eq!(p.title('⠙').as_deref(), Some("scanning 2/2 ⠙"));
    }

    #[test]
    fn the_line_gives_the_price_while_the_scan_runs_and_its_summary_once_it_ends() {
        let mut p = queued();
        let usage = crate::llm::Usage {
            input_tokens: 1000,
            output_tokens: 10,
            cost_usd: Some(3.21),
            ..crate::llm::Usage::default()
        };
        p.scan_event(&Event::Appended(vec![Record::Usage(LlmCall {
            file: "/m/E01.mkv".into(),
            lines: 4,
            usage: Some(usage),
        })]));
        assert_eq!(
            p.line().as_deref(),
            Some("scan 0/2 · 0 findings · $3.21 at API prices")
        );
        p.scan = Scan::Ended(JobEnd::Done(scan::Summary {
            run: "r".into(),
            files: 2,
            checked: 2,
            ..scan::Summary::default()
        }));
        assert_eq!(
            p.line().as_deref(),
            Some(
                "run r: 2 files, 2 checked, 0 failed, 0 unchanged since an earlier scan; 0 findings"
            )
        );
        assert_eq!(p.title('⠋'), None);
        p.scan = Scan::Ended(JobEnd::Failed("disk full".into()));
        assert_eq!(p.line().as_deref(), Some("the scan failed: disk full"));
    }

    fn key_command() -> Event {
        Event::Waiting(Some(Wait::KeyCommand(
            "srv: waiting for its key command".into(),
        )))
    }

    #[test]
    fn a_wait_is_named_after_the_count_on_the_status_line_until_it_ends_or_the_scan_is_canceled() {
        let mut p = queued();
        p.scan_event(&key_command());
        let waiting = Some("scan 0/2 · srv: waiting for its key command · 0 findings");
        assert_eq!(p.line().as_deref(), waiting);
        // The reader goes on while the workers wait on the key: its steps leave the wait named.
        p.scan_event(&Event::Reading("/m/E01.mkv".into()));
        assert_eq!(p.line().as_deref(), waiting);
        p.scan_event(&Event::Waiting(None));
        assert_eq!(p.line().as_deref(), Some("scan 0/2 · 0 findings"));
        p.scan_event(&key_command());
        assert!(p.request_cancel());
        assert_eq!(p.line().as_deref(), Some("canceling scan 0/2 · 0 findings"));
    }

    #[test]
    fn a_scan_shows_no_count_until_its_files_are_queued() {
        let mut p = Progress::of_run(&Run::default());
        p.start("r", String::new(), true);
        assert_eq!(p.line().as_deref(), Some("starting scan…"));
        assert_eq!(p.title('⠋').as_deref(), Some("scanning ⠋"));
        p.scan_event(&key_command());
        assert_eq!(
            p.line().as_deref(),
            Some("srv: waiting for its key command · 0 findings")
        );
        assert_eq!(p.title('⠋').as_deref(), Some("scanning ⠋"));
        p.scan_event(&Event::Waiting(None));
        assert_eq!(p.line().as_deref(), Some("starting scan…"));
        p.scan_event(&Event::Queued(vec!["/m/E01.mkv".into()]));
        assert_eq!(p.line().as_deref(), Some("scan 0/1 · 0 findings"));
        assert_eq!(p.title('⠋').as_deref(), Some("scanning 0/1 ⠋"));
    }

    #[test]
    fn a_scan_canceled_before_its_files_are_queued_shows_no_count() {
        let mut p = Progress::of_run(&Run::default());
        p.start("r", String::new(), true);
        p.scan_event(&key_command());
        assert!(p.request_cancel());
        assert_eq!(p.line().as_deref(), Some("canceling scan…"));
        assert_eq!(p.title('⠋').as_deref(), Some("canceling scan ⠋"));
    }

    #[test]
    fn a_scan_that_ends_while_waiting_shows_how_it_ended_and_the_next_starts_without_the_wait() {
        let mut p = queued();
        p.scan_event(&key_command());
        p.scan = Scan::Ended(JobEnd::Failed("x".into()));
        assert_eq!(p.line().as_deref(), Some("the scan failed: x"));
        p.start("r", String::new(), true);
        assert_eq!(p.line().as_deref(), Some("starting scan…"));
    }

    #[test]
    fn a_runs_files_show_as_recorded_and_a_scan_adding_to_it_queues_them_again() {
        let run = Run {
            files: vec![
                record("/m/E01.mkv", 400, None),
                record("/m/E02.mkv", 0, Some("cannot read")),
            ],
            findings: vec![Finding {
                id: 1,
                file: "/m/E01.mkv".into(),
                style: String::new(),
                original: "a".into(),
                suggestion: "b".into(),
                reason: String::new(),
                source: "llm".into(),
                occurrences: vec![],
                before: vec![],
                after: vec![],
                timing: None,
                retime: None,
            }],
            ..Run::default()
        };
        let mut p = Progress::of_run(&run);
        assert!(!p.running());
        assert_eq!((p.line(), p.title('⠋')), (None, None));
        assert_eq!(p.files[0].label('⠙'), "✓ 400 lines · 1 finding");
        assert_eq!(p.files[1].label('⠙'), "✗ FAILED: cannot read");
        assert_eq!(p.files[0].log, ["400 lines, 1 finding"]);
        // `--run`: E02 checked again, E03 new; E01 left as it was.
        p.scan_event(&Event::Queued(vec![
            "/m/E02.mkv".into(),
            "/m/E03.mkv".into(),
        ]));
        let stages: Vec<&Stage> = p.files.iter().map(|f| &f.stage).collect();
        assert_eq!(
            stages,
            [&Stage::Done { findings: 1 }, &Stage::Queued, &Stage::Queued]
        );
        assert_eq!(p.queued, 2);
    }

    #[test]
    fn leaving_says_what_scan_would_have_or_how_to_finish_a_stopped_one() {
        let mut p = queued();
        p.scan_event(&Event::Finished {
            path: "/m/E01.mkv".into(),
            error: Some("LLM: boom".into()),
            findings: 0,
            lines: vec![],
        });
        let resume = resume_command("r", &["/m/K-On! S1".into()]);
        assert_eq!(resume, "subcheck scan --run r '/m/K-On! S1'");
        p.run = "r".into();
        p.resume = resume.clone();
        assert_eq!(
            p.outro(),
            [
                "/m/E01.mkv: FAILED: LLM: boom",
                "run r: stopped at 1/2 files, 1 failed; 0 findings",
                "Finish it with: subcheck scan --run r '/m/K-On! S1'",
            ]
        );
        p.scan = Scan::Ended(JobEnd::Done(scan::Summary {
            run: "r".into(),
            files: 2,
            checked: 1,
            failed: 1,
            ..scan::Summary::default()
        }));
        p.run = "r".into();
        p.resume = resume.clone();
        assert_eq!(
            p.outro(),
            [
                "/m/E01.mkv: FAILED: LLM: boom",
                "run r: 2 files, 1 checked, 1 failed, 0 unchanged since an earlier scan; 0 findings",
                "Review them with: subcheck review r (or print them: subcheck list r)",
            ]
        );
        assert_eq!(
            Progress::of_run(&Run::default()).outro(),
            Vec::<String>::new()
        );
    }

    /// What a window asked for, with neither `--force` nor ASR.
    fn asked(paths: &[&str], llm: Option<&str>, langs: &[&str]) -> ScanRequest {
        ScanRequest {
            paths: paths.iter().map(PathBuf::from).collect(),
            llm: llm.map(Into::into),
            langs: langs.iter().map(ToString::to_string).collect(),
            force: false,
            asr_enabled: false,
            asr_only: false,
        }
    }

    #[test]
    fn a_file_queued_again_into_a_run_that_is_not_kept_gets_a_scan_of_its_own() {
        let mut p = queued();
        p.run = "r".into();
        p.resume = resume_command("r", &["/m".into()]);
        p.started_fresh(asked(&["/m"], Some("mine"), &["eng"]));
        p.queue_again("/m/E01.mkv", "r");
        p.queue_again("/m/E02.mkv", "s");
        assert_eq!(
            p.outro(),
            [
                "the scan: stopped at 0/2 files, 0 failed; 0 findings",
                "Start it again with: subcheck scan --llm 'mine' --lang 'eng' --no-asr '/m'",
                "Not checked again: subcheck scan --llm 'mine' --lang 'eng' --force --no-asr \
                 '/m/E01.mkv'",
                "Not checked again: subcheck scan --run s --force '/m/E02.mkv'",
            ]
        );
        // Once the run has a file recorded it is kept, and takes them.
        p.scan_event(&Event::Appended(vec![Record::File(record(
            "/m/E02.mkv",
            412,
            None,
        ))]));
        assert_eq!(
            p.outro()[2],
            "Not checked again: subcheck scan --run r --force '/m/E01.mkv'"
        );
    }

    // A window's scan that ends cancelled or failed with nothing recorded has its run deleted
    // (`jobs::run_start_scan`), so `--run` on it would name no run.
    #[test]
    fn a_windows_scan_whose_run_was_deleted_says_how_to_start_it_again_and_names_no_run() {
        let fresh = asked(&["/m/K-On! S1"], Some("mine"), &[]);
        let started = || {
            let mut p = queued();
            p.run = "r".into();
            p.resume = resume_command("r", &["/m/K-On! S1".into()]);
            p.started_fresh(fresh.clone());
            p
        };
        let summary = scan::Summary {
            run: "r".into(),
            files: 2,
            ..scan::Summary::default()
        };
        let again = "Start it again with: subcheck scan --llm 'mine' --no-asr '/m/K-On! S1'";
        let finish = "Finish it with: subcheck scan --run r '/m/K-On! S1'";

        // Cancelled, the run deleted, and the same with the run kept: it had recorded a call.
        let mut p = started();
        p.run_deleted();
        p.scan_ended(JobEnd::Cancelled(summary.clone()));
        assert_eq!(
            p.outro(),
            [
                "the scan: canceled at 0/2 files, 0 failed; 0 findings",
                again
            ]
        );
        let mut p = started();
        p.scan_ended(JobEnd::Cancelled(summary.clone()));
        assert_eq!(
            p.outro(),
            ["run r: canceled at 0/2 files, 0 failed; 0 findings", finish]
        );

        // Failed, the run deleted, and kept.
        let mut p = started();
        p.run_deleted();
        p.scan_ended(JobEnd::Failed("no LLM".into()));
        assert_eq!(p.outro(), ["the scan failed: no LLM", again]);
        let mut p = started();
        p.scan_ended(JobEnd::Failed("no LLM".into()));
        assert_eq!(p.outro(), ["the scan failed: no LLM", finish]);

        // Stopped while it runs, as a session's end stops it: with nothing recorded the run is
        // about to be deleted, and once a file or a call is recorded it is kept.
        let mut p = started();
        assert_eq!(
            p.outro(),
            [
                "the scan: stopped at 0/2 files, 0 failed; 0 findings",
                again
            ]
        );
        p.scan_event(&Event::Appended(vec![Record::File(record(
            "/m/E01.mkv",
            412,
            None,
        ))]));
        assert_eq!(
            p.outro(),
            ["run r: stopped at 0/2 files, 0 failed; 0 findings", finish]
        );

        // What it ended with is kept as the next scan starts, whose run is another matter.
        let mut p = started();
        p.run_deleted();
        p.scan_ended(JobEnd::Cancelled(summary));
        p.start(
            "r2",
            "subcheck scan --run r2 --force /m/E01.mkv".into(),
            true,
        );
        assert_eq!(
            p.outro(),
            [
                "the scan: canceled at 0/2 files, 0 failed; 0 findings",
                again,
                "run r2: stopped at 0/0 files, 0 failed; 0 findings",
                "Finish it with: subcheck scan --run r2 --force /m/E01.mkv",
            ]
        );
    }

    #[test]
    fn a_deleted_run_is_not_named_beside_how_far_its_scan_got_or_what_went_unrecorded() {
        let started = || {
            let mut p = queued();
            p.run = "r".into();
            p.resume = resume_command("r", &["/m".into()]);
            p.started_fresh(asked(&["/m"], Some("mine"), &[]));
            p
        };
        let again = "Start it again with: subcheck scan --llm 'mine' --no-asr '/m'";
        let mut p = started();
        p.scan_event(&Event::Finished {
            path: "/m/E01.mkv".into(),
            error: Some("the database is busy".into()),
            findings: 0,
            lines: vec![],
        });
        p.run_deleted();
        p.scan_ended(JobEnd::Failed("no LLM".into()));
        assert_eq!(
            p.outro(),
            [
                "/m/E01.mkv: FAILED: the database is busy",
                "the scan: stopped at 1/2 files, 1 failed; 0 findings",
                "the scan failed: no LLM",
                again
            ]
        );
        let mut p = started();
        p.run_deleted();
        p.scan_ended(JobEnd::Cancelled(scan::Summary {
            run: "r".into(),
            files: 2,
            unrecorded: 1,
            ..scan::Summary::default()
        }));
        assert_eq!(
            p.outro(),
            [
                "the scan: canceled at 0/2 files, 0 failed; 0 findings",
                "warning: the database stayed busy: what 1 LLM call used is not recorded",
                again
            ]
        );
    }

    // A scan the terminal started, or a recheck, keeps its run however it ends: nothing says
    // otherwise, and the outro finishes it as before.
    #[test]
    fn a_scan_no_window_started_is_finished_under_its_run_though_it_recorded_nothing() {
        let mut p = queued();
        p.run = "r".into();
        p.resume = "subcheck scan --run r /m".into();
        assert_eq!(
            p.outro(),
            [
                "run r: stopped at 0/2 files, 0 failed; 0 findings",
                "Finish it with: subcheck scan --run r /m",
            ]
        );
    }

    #[test]
    fn the_command_that_starts_a_windows_scan_over_carries_what_the_window_chose() {
        let e01 = ["/m/E01.mkv"];
        // No LLM named and no language leave both to the defaults, as the window's request does.
        assert_eq!(
            fresh_command(&asked(&["/m/It's", "/m/E01.mkv"], None, &[])),
            r"subcheck scan --no-asr '/m/It'\''s' '/m/E01.mkv'"
        );
        assert_eq!(
            fresh_command(&ScanRequest {
                force: true,
                asr_enabled: true,
                ..asked(&e01, Some(" "), &[" eng ", "", "und"])
            }),
            "subcheck scan --lang 'eng' --lang 'und' --force --asr '/m/E01.mkv'"
        );
        // `--asr-only` takes no `--llm`.
        assert_eq!(
            fresh_command(&ScanRequest {
                asr_enabled: true,
                asr_only: true,
                ..asked(&e01, Some("ollama:m"), &[])
            }),
            "subcheck scan --asr-only '/m/E01.mkv'"
        );
        assert_eq!(
            fresh_command(&asked(&e01, Some("ollama:m"), &[])),
            "subcheck scan --llm 'ollama:m' --no-asr '/m/E01.mkv'"
        );
    }

    #[test]
    fn leaving_lists_the_failures_of_the_files_the_scan_checked_alone() {
        // `--run` on a run whose E01, in another folder, failed before: this scan checks E02 alone,
        // which fails too.
        let run = Run {
            files: vec![record("/m/S1/E01.mkv", 0, Some("cannot read"))],
            ..Run::default()
        };
        let mut p = Progress::of_run(&run);
        p.scan_event(&Event::Queued(vec!["/m/S2/E02.mkv".into()]));
        p.scan_event(&Event::Finished {
            path: "/m/S2/E02.mkv".into(),
            error: Some("LLM: boom".into()),
            findings: 0,
            lines: vec![],
        });
        p.run = "r".into();
        p.resume = "subcheck scan --run r /m/S2".into();
        assert_eq!(
            p.outro(),
            [
                "/m/S2/E02.mkv: FAILED: LLM: boom",
                "run r: stopped at 1/1 files, 1 failed; 0 findings",
                "Finish it with: subcheck scan --run r /m/S2",
            ]
        );
    }

    #[test]
    fn a_file_checked_for_timing_alone_says_so_instead_of_its_lines() {
        let checked = |path, lines, checks: &[Check]| FileRecord {
            checks: checks.to_vec(),
            ..record(path, lines, None)
        };
        // E01's LLM check stands, so the scan makes the timing check alone; E03 failed before, so
        // it is checked whole; E02 is new to the run, its LLM check made by another scan.
        let run = Run {
            files: vec![
                record("/m/E01.mkv", 412, None),
                record("/m/E03.mkv", 0, Some("cannot read")),
            ],
            ..Run::default()
        };
        let mut p = Progress::of_run(&run);
        p.scan_event(&Event::Queued(vec![
            "/m/E01.mkv".into(),
            "/m/E02.mkv".into(),
            "/m/E03.mkv".into(),
        ]));
        let both = [Check::Llm, Check::Timing];
        for (path, lines, checks, findings) in [
            ("/m/E01.mkv", 0, [Check::Timing].as_slice(), 1),
            ("/m/E02.mkv", 0, &[Check::Timing], 2),
            ("/m/E03.mkv", 380, &both, 3),
        ] {
            p.scan_event(&Event::Appended(vec![Record::File(checked(
                path, lines, checks,
            ))]));
            p.scan_event(&Event::Finished {
                path: path.into(),
                error: None,
                findings,
                lines: vec![],
            });
        }
        let labels: Vec<(&str, String)> = p
            .files
            .iter()
            .map(|f| (f.path.as_str(), f.label('⠙')))
            .collect();
        assert_eq!(
            labels,
            [
                ("/m/E01.mkv", "✓ timing only · 1 finding".to_string()),
                ("/m/E03.mkv", "✓ 380 lines · 3 findings".to_string()),
                ("/m/E02.mkv", "✓ timing only · 2 findings".to_string()),
            ]
        );
        // With no scan, a record of the timing check alone says so too.
        let p = Progress::of_run(&Run {
            files: vec![checked("/m/E02.mkv", 0, &[Check::Timing])],
            ..Run::default()
        });
        assert_eq!(p.files[0].label('⠙'), "✓ timing only · 0 findings");
    }

    #[test]
    fn asr_only_files_label_as_asr_instead_of_timing_only() {
        let checked = |path, checks: &[Check]| FileRecord {
            checks: checks.to_vec(),
            ..record(path, 0, None)
        };
        let run = Run {
            files: vec![
                checked("/m/E01.mkv", &[Check::Timing, Check::Asr]),
                checked("/m/E02.mkv", &[Check::Asr]),
                checked("/m/E03.mkv", &[Check::Timing]),
            ],
            ..Run::default()
        };
        let p = Progress::of_run(&run);
        assert_eq!(p.files[0].label('⠙'), "✓ ASR + timing · 0 findings");
        assert!(!p.files[0].timing_only);
        assert_eq!(p.files[0].log, ["ASR + timing, 0 findings"]);
        assert_eq!(p.files[1].label('⠙'), "✓ ASR only · 0 findings");
        assert!(!p.files[1].timing_only);
        assert_eq!(p.files[1].log, ["ASR only, 0 findings"]);
        assert_eq!(p.files[2].label('⠙'), "✓ timing only · 0 findings");
        assert!(p.files[2].timing_only);
        assert_eq!(p.files[2].log, ["timing only, 0 findings"]);

        let mut live = queued();
        live.scan_event(&Event::Appended(vec![Record::File(checked(
            "/m/E01.mkv",
            &[Check::Timing, Check::Asr],
        ))]));
        live.scan_event(&Event::Finished {
            path: "/m/E01.mkv".into(),
            error: None,
            findings: 1,
            lines: vec![],
        });
        assert_eq!(live.files[0].label('⠙'), "✓ ASR + timing · 1 finding");
        assert!(!live.files[0].timing_only);
    }

    #[test]
    fn a_file_is_being_checked_from_queued_until_it_is_done() {
        let mut p = Progress::of_run(&Run::default());
        p.scan_event(&Event::Queued(vec!["/m/E01.mkv".into()]));
        assert_eq!(p.checking("/m/E01.mkv"), Some(Checking::Queued));
        p.scan_event(&Event::Reading("/m/E01.mkv".into()));
        assert_eq!(p.checking("/m/E01.mkv"), Some(Checking::Reading));
        p.scan_event(&Event::Asking {
            path: "/m/E01.mkv".into(),
            answered: 1,
            chunks: 3,
        });
        assert_eq!(
            p.checking("/m/E01.mkv"),
            Some(Checking::Asking {
                answered: 1,
                chunks: 3
            })
        );
        p.scan_event(&Event::Finished {
            path: "/m/E01.mkv".into(),
            error: None,
            findings: 0,
            lines: vec![],
        });
        assert_eq!(p.checking("/m/E01.mkv"), None);
        assert_eq!(p.checking("/m/E02.mkv"), None);
    }

    #[test]
    fn a_file_left_queued_by_a_scan_that_failed_is_not_being_checked() {
        let mut p = Progress::of_run(&Run::default());
        p.scan_event(&Event::Queued(vec!["/m/E01.mkv".into()]));
        assert_eq!(p.checking("/m/E01.mkv"), Some(Checking::Queued));
        assert_eq!(p.checked(), HashSet::from(["/m/E01.mkv"]));
        p.scan = Scan::Ended(JobEnd::Failed("disk full".into()));
        assert_eq!(p.checking("/m/E01.mkv"), None);
        assert!(p.checked().is_empty(), "{:?}", p.checked());
    }

    #[test]
    fn a_scan_started_after_one_ended_counts_afresh_and_the_outro_keeps_both() {
        let mut p = Progress::of_run(&Run::default());
        p.start("first", "subcheck scan --run first /m".into(), false);
        p.scan_event(&Event::Queued(vec!["/m/E01.mkv".into()]));
        p.scan_event(&Event::Finished {
            path: "/m/E01.mkv".into(),
            error: Some("LLM: boom".into()),
            findings: 0,
            lines: vec![],
        });
        p.scan = Scan::Ended(JobEnd::Failed("disk full".into()));
        p.start(
            "second",
            "subcheck scan --run second --force /m/E01.mkv".into(),
            true,
        );
        assert!(p.running());
        assert_eq!((p.queued, p.done, p.failed, p.findings), (0, 0, 0, 0));
        assert!(p.adding);
        assert_eq!(
            p.outro(),
            [
                "/m/E01.mkv: FAILED: LLM: boom",
                "run first: stopped at 1/1 files, 1 failed; 0 findings",
                "the scan failed: disk full",
                "Finish it with: subcheck scan --run first /m",
                "run second: stopped at 0/0 files, 0 failed; 0 findings",
                "Finish it with: subcheck scan --run second --force /m/E01.mkv",
            ]
        );
    }

    #[test]
    fn the_quit_question_counts_the_files_c_queued() {
        let mut p = Progress::of_run(&Run::default());
        p.start("r", "subcheck scan --run r /m".into(), false);
        p.scan_event(&Event::Queued(vec![
            "/m/E01.mkv".into(),
            "/m/E02.mkv".into(),
        ]));
        let scan = |again| Stopping::Scan {
            done: 0,
            queued: 2,
            again,
        };
        assert_eq!(p.stopping(&short), scan(0));
        p.queue_again("/m/E03.mkv", "r");
        p.queue_again("/m/E04.mkv", "s");
        assert_eq!(p.stopping(&short), scan(2));
    }

    #[test]
    fn the_outro_gives_the_command_for_each_runs_queued_files_and_none_for_a_batch_taken() {
        let mut p = Progress::of_run(&Run::default());
        p.start("r", "subcheck scan --run r /m".into(), false);
        p.scan_event(&Event::Queued(vec!["/m/E01.mkv".into()]));
        p.queue_again("/m/K-On! E03.mkv", "r");
        p.queue_again("/m/E04.mkv", "s");
        p.queue_again("/m/E05.mkv", "r");
        assert_eq!(
            p.outro(),
            [
                "run r: stopped at 0/1 files, 0 failed; 0 findings",
                "Finish it with: subcheck scan --run r /m",
                "Not checked again: subcheck scan --run r --force '/m/K-On! E03.mkv' '/m/E05.mkv'",
                "Not checked again: subcheck scan --run s --force '/m/E04.mkv'",
            ]
        );
        // r's files go as one batch, in the order queued; s's stay queued.
        assert_eq!(
            p.next_batch(),
            Some((
                "r".to_string(),
                vec!["/m/K-On! E03.mkv".to_string(), "/m/E05.mkv".to_string()]
            ))
        );
        p.scan = Scan::Ended(JobEnd::Done(crate::scan::Summary::default()));
        p.start(
            "r",
            "subcheck scan --run r --force '/m/K-On! E03.mkv' '/m/E05.mkv'".into(),
            true,
        );
        // What the first scan ended with is kept without the queue's line, so s's is said once.
        let outro = p.outro();
        assert_eq!(
            outro.last().map(String::as_str),
            Some("Not checked again: subcheck scan --run s --force '/m/E04.mkv'")
        );
        assert_eq!(
            outro
                .iter()
                .filter(|l| l.starts_with("Not checked again"))
                .count(),
            1,
            "{outro:#?}"
        );
        assert_eq!(
            p.next_batch(),
            Some(("s".to_string(), vec!["/m/E04.mkv".to_string()]))
        );
        assert_eq!(p.next_batch(), None);
        assert!(!p.outro().iter().any(|l| l.starts_with("Not checked again")));
    }

    #[test]
    fn another_view_keeps_what_the_screens_scans_ended_with() {
        let mut p = Progress::of_run(&Run::default());
        p.start("r", "subcheck scan --run r /m".into(), false);
        p.scan_event(&Event::Queued(vec!["/m/E01.mkv".into()]));
        p.scan_event(&Event::Finished {
            path: "/m/E01.mkv".into(),
            error: Some("LLM: boom".into()),
            findings: 0,
            lines: vec![],
        });
        p.scan = Scan::Ended(JobEnd::Done(crate::scan::Summary::default()));
        let outro = p.outro();
        p.show(&Run::default());
        assert_eq!(p.scan, Scan::None);
        assert_eq!(p.files.len(), 0);
        assert_eq!(p.outro(), outro);
        assert!(p.earlier_failed);
    }

    /// Two files of a run with an apply (or a dry run) started on them, both queued.
    fn applying(dry_run: bool) -> Progress {
        let mut p = Progress::of_run(&Run {
            files: vec![
                record("/m/E01.mkv", 400, None),
                record("/m/E02.mkv", 400, None),
            ],
            ..Run::default()
        });
        let kind = if dry_run {
            ApplyKind::DryRun
        } else {
            ApplyKind::Apply
        };
        p.start_apply(kind, "subcheck apply r".into(), None);
        p.apply_event(&apply::Event::Queued(vec![
            "/m/E01.mkv".into(),
            "/m/E02.mkv".into(),
        ]));
        p
    }

    /// File `path` done, with `outcomes`.
    fn done(path: &str, outcomes: Vec<(u64, Outcome)>, remuxed: bool) -> apply::Event {
        apply::Event::Done {
            path: path.into(),
            outcomes,
            remuxed,
            marked: vec![],
            restamped: None,
            text: format!("{path}\n  remuxed\n\n"),
            command: None,
        }
    }

    /// The name a test gives a file: `E01` for `/m/E01.mkv`.
    fn short(path: &str) -> String {
        path.trim_start_matches("/m/")
            .trim_end_matches(".mkv")
            .into()
    }

    // The job the status line speaks of, as data: a scan with the files it is on, then how it
    // ended; apply started after it, where it is and what its files came to, then how it ended; and
    // a scan started after that, which the line speaks of again.
    #[test]
    #[allow(clippy::too_many_lines)] // a scan, its end, apply and its end, in turn
    fn the_job_is_the_one_the_status_line_speaks_of_as_data() {
        let mut p = Progress::of_run(&Run::default());
        assert_eq!(p.job(&short), None);
        p.start("r", "subcheck scan --run r /m".into(), true);
        p.scan_event(&Event::Queued(
            ["/m/E01.mkv", "/m/E02.mkv", "/m/E03.mkv", "/m/E04.mkv"]
                .map(PathBuf::from)
                .to_vec(),
        ));
        p.scan_event(&Event::Reading("/m/E01.mkv".into()));
        p.scan_event(&Event::Asking {
            path: "/m/E02.mkv".into(),
            answered: 1,
            chunks: 3,
        });
        p.scan_event(&Event::Finished {
            path: "/m/E03.mkv".into(),
            error: Some("no subtitle track".into()),
            findings: 0,
            lines: vec![],
        });
        let usage = crate::llm::Usage {
            input_tokens: 1000,
            output_tokens: 10,
            cost_usd: Some(3.21),
            ..crate::llm::Usage::default()
        };
        p.scan_event(&Event::Appended(vec![Record::Usage(LlmCall {
            file: "/m/E02.mkv".into(),
            lines: 4,
            usage: Some(usage),
        })]));
        let spent = p.spent.clone();
        assert_eq!(spent.calls, 1);
        // E04 is queued, not under way; E03 is done.
        assert_eq!(
            p.job(&short),
            Some(Job::Scanning {
                run: "r".into(),
                adding: true,
                done: 1,
                queued: 4,
                failed: 1,
                findings: 0,
                under_way: vec![
                    UnderWay {
                        file: "E01".into(),
                        stage: Checking::Reading,
                    },
                    UnderWay {
                        file: "E02".into(),
                        stage: Checking::Asking {
                            answered: 1,
                            chunks: 3,
                        },
                    },
                ],
                spent,
                cancelling: false,
            })
        );
        p.scan = Scan::Ended(JobEnd::Failed("the store is locked".into()));
        assert_eq!(
            p.job(&short),
            Some(Job::Scanned {
                run: "r".into(),
                adding: true,
                ended: JobEnd::Failed("the store is locked".into()),
            })
        );
        p.start_apply(ApplyKind::DryRun, "subcheck apply r --dry-run".into(), None);
        p.apply_event(&apply::Event::Queued(vec![
            "/m/E01.mkv".into(),
            "/m/E02.mkv".into(),
        ]));
        p.apply_event(&done("/m/E01.mkv", vec![(1, Outcome::Patched)], false));
        p.apply_event(&apply::Event::Stage(
            "/m/E02.mkv".into(),
            apply::Stage::Check,
        ));
        assert_eq!(
            p.job(&short),
            Some(Job::Applying {
                kind: ApplyKind::DryRun,
                done: 1,
                queued: 2,
                at: ApplyAt::On {
                    file: "E02".into(),
                    stage: apply::Stage::Check,
                },
                so_far: Summary {
                    fixed: 1,
                    ..Summary::default()
                },
                cancelling: false,
            })
        );
        let ended = Summary {
            fixed: 1,
            by_hand: 2,
            ..Summary::default()
        };
        p.apply_ended(JobEnd::Done(ended));
        assert_eq!(
            p.job(&short),
            Some(Job::Applied {
                kind: ApplyKind::DryRun,
                ended: JobEnd::Done(ended),
                commands: Vec::new(),
                check_hint: None,
            })
        );
        p.start("r", "subcheck scan --run r /m".into(), false);
        assert!(matches!(
            p.job(&short),
            Some(Job::Scanning { adding: false, .. })
        ));
    }

    #[test]
    fn a_files_label_follows_apply() {
        let mut p = applying(false);
        assert!(p.applying() && p.busy() && !p.running());
        assert_eq!(p.files[0].label('⠙'), "queued");
        p.apply_event(&apply::Event::Stage(
            "/m/E01.mkv".into(),
            apply::Stage::Remux,
        ));
        assert_eq!(p.files[0].label('⠙'), "⠙ remux");
        assert_eq!(p.title('⠋').as_deref(), Some("applying 0/2 ⠋"));
        p.apply_event(&apply::Event::Warned {
            path: "/m/E01.mkv".into(),
            text: "a warning".into(),
        });
        p.apply_event(&done(
            "/m/E01.mkv",
            vec![
                (1, Outcome::Patched),
                (2, Outcome::Patched),
                (3, Outcome::ByHand("a karaoke row".into())),
            ],
            true,
        ));
        assert_eq!(p.files[0].label('⠙'), "✓ swapped · 2 applied · 1 by hand");
        assert_eq!(
            p.files[0].apply_log,
            ["/m/E01.mkv", "  remuxed", "", "mkvmerge warned: a warning"]
        );
        assert_eq!(
            p.line().as_deref(),
            Some("applying 1/2 · 2 applied · 1 by hand")
        );
        p.apply_event(&done(
            "/m/E02.mkv",
            vec![(4, Outcome::AlreadyApplied)],
            false,
        ));
        assert_eq!(p.files[1].label('⠙'), "✓ not remuxed · 1 already");
        p.apply_ended(JobEnd::Done(Summary {
            fixed: 2,
            already: 1,
            by_hand: 1,
            not_found: 0,
            remuxed: 1,
            failed: 0,
        }));
        assert!(!p.busy());
        assert_eq!(p.title('⠋'), None);
        assert_eq!(
            p.line().as_deref(),
            Some("applied 2, already applied 1, by hand 1, not found 0; 1 remuxed, 0 failed")
        );
        assert!(!p.apply_failed());
        assert_eq!(
            p.apply_outro(&short),
            ["applied 2, already applied 1, by hand 1, not found 0; 1 remuxed, 0 failed"]
        );
    }

    #[test]
    fn a_dry_runs_labels_say_what_would_happen() {
        let mut p = applying(true);
        p.apply_event(&apply::Event::Stage(
            "/m/E01.mkv".into(),
            apply::Stage::Plan,
        ));
        assert_eq!(p.title('⠋').as_deref(), Some("dry run 0/2 ⠋"));
        p.apply_event(&done(
            "/m/E01.mkv",
            vec![(1, Outcome::Patched), (2, Outcome::NotFound)],
            false,
        ));
        assert_eq!(p.files[0].label('⠙'), "✓ would apply 1 · 1 not found");
        p.apply_event(&done(
            "/m/E02.mkv",
            vec![(4, Outcome::AlreadyApplied)],
            false,
        ));
        assert_eq!(p.files[1].label('⠙'), "✓ nothing to apply · 1 already");
        assert_eq!(
            p.line().as_deref(),
            Some("dry run 2/2 · would apply 1 · 1 already · 1 not found")
        );
        p.apply_ended(JobEnd::Done(Summary {
            fixed: 1,
            already: 1,
            not_found: 1,
            ..Summary::default()
        }));
        assert_eq!(
            p.line().as_deref(),
            Some("to apply 1, already applied 1, by hand 0, not found 1; 0 remuxed, 0 failed")
        );
    }

    #[test]
    fn a_stopped_apply_says_how_far_it_got_and_how_to_finish_it() {
        let mut p = applying(false);
        p.apply_event(&apply::Event::Failed {
            path: "/m/E01.mkv".into(),
            error: "disk full".into(),
            text: "/m/E01.mkv\n  failed: disk full\n\n".into(),
            findings: vec![],
        });
        p.apply_event(&apply::Event::Stage(
            "/m/E02.mkv".into(),
            apply::Stage::Remux,
        ));
        assert_eq!(p.files[0].label('⠙'), "✗ failed: disk full");
        assert_eq!(
            p.stopping(&short),
            Stopping::Apply {
                kind: ApplyKind::Apply,
                done: 1,
                queued: 2,
                at: ApplyAt::On {
                    file: "E02".into(),
                    stage: apply::Stage::Remux,
                },
            }
        );
        assert_eq!(
            p.apply_outro(&short),
            [
                "/m/E01.mkv: failed: disk full",
                "apply stopped on E02 (remux), 1/2 files done:",
                "applied 0, already applied 0, by hand 0, not found 0; 0 remuxed, 1 failed",
                "Finish it with: subcheck apply r",
            ]
        );
        assert!(p.apply_failed());
    }

    #[test]
    fn a_stopped_dry_run_says_how_far_it_got_and_how_to_finish_it() {
        let mut p = Progress::of_run(&Run {
            files: vec![
                record("/m/E01.mkv", 400, None),
                record("/m/E02.mkv", 400, None),
            ],
            ..Run::default()
        });
        p.start_apply(ApplyKind::DryRun, "subcheck apply r --dry-run".into(), None);
        p.apply_event(&apply::Event::Queued(vec![
            "/m/E01.mkv".into(),
            "/m/E02.mkv".into(),
        ]));
        p.apply_event(&done(
            "/m/E01.mkv",
            vec![
                (1, Outcome::Patched),
                (2, Outcome::ByHand("a karaoke row".into())),
            ],
            false,
        ));
        p.apply_event(&apply::Event::Stage(
            "/m/E02.mkv".into(),
            apply::Stage::Plan,
        ));
        assert_eq!(
            p.apply_outro(&short),
            [
                "dry run stopped on E02 (plan), 1/2 files done:",
                "to apply 1, already applied 0, by hand 1, not found 0; 0 remuxed, 0 failed",
                "Finish it with: subcheck apply r --dry-run",
            ]
        );
        assert!(!p.apply_failed());
    }

    #[test]
    fn with_no_file_at_a_stage_the_question_and_the_outro_say_where_apply_is() {
        for dry_run in [false, true] {
            let kind = if dry_run {
                ApplyKind::DryRun
            } else {
                ApplyKind::Apply
            };
            let noun = if dry_run { "dry run" } else { "apply" };
            let said = |p: &Progress| (p.stopping(&short), p.apply_outro(&short)[0].clone());
            let stopping = |done, queued, at| Stopping::Apply {
                kind,
                done,
                queued,
                at,
            };
            let file = |name: &str| name.to_string();
            // Before apply has said its files.
            let mut p = Progress::of_run(&Run {
                files: vec![
                    record("/m/E01.mkv", 400, None),
                    record("/m/E02.mkv", 400, None),
                ],
                ..Run::default()
            });
            p.start_apply(kind, "subcheck apply r".into(), None);
            assert_eq!(
                said(&p),
                (
                    stopping(0, 0, ApplyAt::Starting),
                    format!("{noun} stopped before its first file:"),
                )
            );
            // Before the first.
            let mut p = applying(dry_run);
            assert_eq!(
                said(&p),
                (
                    stopping(0, 2, ApplyAt::Before { file: file("E01") }),
                    format!("{noun} stopped before E01, 0/2 files done:"),
                )
            );
            // A file at a stage, as before.
            p.apply_event(&apply::Event::Stage(
                "/m/E01.mkv".into(),
                apply::Stage::Plan,
            ));
            let on = ApplyAt::On {
                file: file("E01"),
                stage: apply::Stage::Plan,
            };
            assert_eq!(
                said(&p),
                (
                    stopping(0, 2, on),
                    format!("{noun} stopped on E01 (plan), 0/2 files done:"),
                )
            );
            // Between two.
            p.apply_event(&done("/m/E01.mkv", vec![(1, Outcome::Patched)], false));
            assert_eq!(
                said(&p),
                (
                    stopping(1, 2, ApplyAt::Before { file: file("E02") }),
                    format!("{noun} stopped before E02, 1/2 files done:"),
                )
            );
            // After the last.
            p.apply_event(&done("/m/E02.mkv", vec![(2, Outcome::Patched)], false));
            assert_eq!(
                said(&p),
                (
                    stopping(2, 2, ApplyAt::Finishing),
                    format!("{noun} stopped after the last file, 2/2 files done:"),
                )
            );
        }
    }

    #[test]
    fn the_files_list_writes_a_failures_paths_short_and_the_detail_keeps_them() {
        let mut p = applying(false);
        let failed = |path: &str, error: &str| apply::Event::Failed {
            path: path.into(),
            error: error.into(),
            text: String::new(),
            findings: vec![],
        };
        p.apply_event(&failed(
            "/m/E01.mkv",
            "/m/E01.mkv.orig exists: an earlier backup is never overwritten",
        ));
        p.apply_event(&failed(
            "/m/E02.mkv",
            "/m/.E02.mkv.subcheck differs from the original: track 2",
        ));
        assert_eq!(
            p.files[0].list_label('⠙', "E01"),
            "✗ failed: E01.orig exists: an earlier backup is never overwritten"
        );
        assert_eq!(
            p.files[1].list_label('⠙', "E02"),
            "✗ failed: .E02.mkv.subcheck differs from the original: track 2"
        );
        // The detail pane's label keeps them whole.
        assert_eq!(
            p.files[0].label('⠙'),
            "✗ failed: /m/E01.mkv.orig exists: an earlier backup is never overwritten"
        );
    }

    #[test]
    fn only_paths_in_the_files_folder_are_written_short() {
        assert_eq!(
            short_paths(
                "writing /state/apply/E01.track2.ass: disk full",
                "/m/E01.mkv",
                "E01"
            ),
            "writing /state/apply/E01.track2.ass: disk full"
        );
        // A file at the root has no folder to drop.
        assert_eq!(
            short_paths("/E01.mkv.orig exists", "/E01.mkv", "E01"),
            "E01.orig exists"
        );
    }

    #[test]
    fn the_files_list_label_is_the_label_for_anything_but_an_apply_failure() {
        let mut p = applying(false);
        assert_eq!(p.files[0].list_label('⠙', "E01"), "queued");
        p.apply_event(&apply::Event::Stage(
            "/m/E01.mkv".into(),
            apply::Stage::Remux,
        ));
        assert_eq!(p.files[0].list_label('⠙', "E01"), "⠙ remux");
    }

    #[test]
    fn the_outro_keeps_a_failed_file_though_a_scan_checked_it_again() {
        let mut p = applying(false);
        p.apply_event(&apply::Event::Failed {
            path: "/m/E01.mkv".into(),
            error: "disk full".into(),
            text: "/m/E01.mkv\n  failed: disk full\n\n".into(),
            findings: vec![],
        });
        p.apply_event(&done("/m/E02.mkv", vec![(1, Outcome::Patched)], true));
        p.apply_ended(JobEnd::Done(Summary {
            fixed: 1,
            remuxed: 1,
            failed: 1,
            ..Summary::default()
        }));
        p.start("r", "subcheck scan --run r /m".into(), true);
        p.scan_event(&Event::Queued(vec!["/m/E01.mkv".into()]));
        assert_eq!(p.files[0].applying, None);
        assert_eq!(
            p.apply_outro(&short)[0],
            "/m/E01.mkv: failed: disk full",
            "the failure lines do not depend on the files view"
        );
    }

    #[test]
    fn an_apply_that_fails_as_a_whole_leaves_no_file_mid_stage() {
        let mut p = applying(false);
        p.apply_event(&apply::Event::Stage(
            "/m/E01.mkv".into(),
            apply::Stage::Remux,
        ));
        p.apply_ended(JobEnd::Failed("mkvmerge: killed".into()));
        assert_eq!(
            p.files[0].applying,
            Some(ApplyStage::Failed {
                kind: ApplyKind::Apply,
                error: "mkvmerge: killed".into(),
            })
        );
        assert_eq!(
            p.files[1].applying,
            Some(ApplyStage::Queued(ApplyKind::Apply))
        );
        assert_eq!(p.apply.as_ref().unwrap().failed, 0);
        assert_eq!(p.apply_outro(&short), ["apply failed: mkvmerge: killed"]);
    }

    #[test]
    fn earlier_applies_are_kept_for_the_outro_across_another_apply_and_another_view() {
        let mut p = applying(true);
        p.apply_ended(JobEnd::Failed("mkvmerge: not found".into()));
        assert_eq!(
            p.line().as_deref(),
            Some("apply failed: mkvmerge: not found")
        );
        p.start_apply(ApplyKind::Apply, "subcheck apply r".into(), None);
        assert_eq!(p.files[0].applying, None);
        p.apply_event(&apply::Event::Queued(vec!["/m/E01.mkv".into()]));
        p.apply_event(&done("/m/E01.mkv", vec![(1, Outcome::Patched)], true));
        p.apply_ended(JobEnd::Done(Summary {
            fixed: 1,
            remuxed: 1,
            ..Summary::default()
        }));
        p.show(&Run::default());
        assert_eq!(p.apply, None);
        assert_eq!(p.line(), None);
        assert_eq!(
            p.apply_outro(&short),
            [
                "apply failed: mkvmerge: not found",
                "applied 1, already applied 0, by hand 0, not found 0; 1 remuxed, 0 failed",
            ]
        );
        assert!(p.apply_failed(), "the dry run failed as a whole");
    }

    #[test]
    fn the_status_line_speaks_of_the_job_that_started_last() {
        let mut p = applying(false);
        p.apply_ended(JobEnd::Done(Summary::default()));
        assert!(p.line().unwrap().starts_with("applied 0"));
        p.start("r", "subcheck scan --run r /m".into(), true);
        p.scan_event(&Event::Queued(vec!["/m/E01.mkv".into()]));
        assert!(p.line().unwrap().starts_with("scan 0/1"));
        p.scan = Scan::Ended(JobEnd::Failed("disk full".into()));
        assert_eq!(p.line().as_deref(), Some("the scan failed: disk full"));
    }

    #[test]
    fn request_cancel_during_scan_sets_cancelling_and_restores_queued_again_stages() {
        let mut p = Progress::of_run(&Run {
            files: vec![
                record("/m/E01.mkv", 400, None),
                record("/m/E02.mkv", 410, None),
            ],
            findings: vec![
                Finding {
                    id: 1,
                    file: "/m/E01.mkv".into(),
                    style: String::new(),
                    original: "x".into(),
                    suggestion: "y".into(),
                    reason: String::new(),
                    source: "llm".into(),
                    occurrences: vec![],
                    before: vec![],
                    after: vec![],
                    timing: None,
                    retime: None,
                },
                Finding {
                    id: 2,
                    file: "/m/E02.mkv".into(),
                    style: String::new(),
                    original: "a".into(),
                    suggestion: "b".into(),
                    reason: String::new(),
                    source: "llm".into(),
                    occurrences: vec![],
                    before: vec![],
                    after: vec![],
                    timing: None,
                    retime: None,
                },
                Finding {
                    id: 3,
                    file: "/m/E02.mkv".into(),
                    style: String::new(),
                    original: "c".into(),
                    suggestion: "d".into(),
                    reason: String::new(),
                    source: "llm".into(),
                    occurrences: vec![],
                    before: vec![],
                    after: vec![],
                    timing: None,
                    retime: None,
                },
            ],
            ..Run::default()
        });
        assert!(!p.request_cancel());
        p.start("r", "subcheck scan --run r --force /m/E01.mkv".into(), true);
        p.scan_event(&Event::Queued(vec!["/m/E01.mkv".into()]));
        p.scan_event(&Event::Asking {
            path: "/m/E01.mkv".into(),
            answered: 1,
            chunks: 3,
        });
        p.queue_again("/m/E02.mkv", "r");
        assert_eq!(p.files[1].stage, Stage::QueuedAgain);

        assert!(p.request_cancel());
        assert!(matches!(
            p.job(&short),
            Some(Job::Scanning {
                cancelling: true,
                ..
            })
        ));
        assert_eq!(p.again, vec![]);
        assert_eq!(p.files[1].stage, Stage::Done { findings: 2 });
        assert!(!p.request_cancel());

        let summary = scan::Summary {
            run: "r".into(),
            files: 1,
            checked: 0,
            ..scan::Summary::default()
        };
        p.scan_ended(super::super::jobs::JobEnd::Cancelled(summary.clone()));
        assert_eq!(p.files[0].stage, Stage::Done { findings: 1 });
        assert_eq!(p.files[0].prior, None);
        assert_eq!(p.files[0].lines, Some(400));
        assert_eq!(p.files[0].log, ["400 lines, 1 finding"]);
        assert_eq!(p.files[1].prior, None);
        assert_eq!(p.files[1].lines, Some(410));
        assert_eq!(p.files[1].log, ["410 lines, 2 findings"]);
        assert!(!p.files[0].queued);
        assert!(!p.scan_cancelling);
        assert!(!p.busy());
        assert_eq!(
            p.job(&short),
            Some(Job::Scanned {
                run: "r".into(),
                adding: true,
                ended: super::super::jobs::JobEnd::Cancelled(summary),
            })
        );
    }

    #[test]
    fn request_cancel_during_apply_clears_queued_files_on_cancel_and_keeps_finished_files() {
        let mut p = applying(false);
        p.apply_event(&done("/m/E01.mkv", vec![(1, Outcome::Patched)], true));
        assert!(p.request_cancel());
        assert!(matches!(
            p.job(&short),
            Some(Job::Applying {
                cancelling: true,
                done: 1,
                queued: 2,
                ..
            })
        ));
        assert!(!p.request_cancel());

        let summary = Summary {
            fixed: 1,
            remuxed: 1,
            ..Summary::default()
        };
        p.apply_ended(super::super::jobs::JobEnd::Cancelled(summary));
        assert!(matches!(
            p.files[0].applying,
            Some(ApplyStage::Done {
                kind: ApplyKind::Apply,
                remuxed: true,
                ..
            })
        ));
        assert_eq!(p.files[1].applying, None);
        assert!(!p.apply_failed());
        assert!(!p.busy());
        assert_eq!(
            p.job(&short),
            Some(Job::Applied {
                kind: ApplyKind::Apply,
                ended: super::super::jobs::JobEnd::Cancelled(summary),
                commands: Vec::new(),
                check_hint: None,
            })
        );
    }

    #[test]
    fn cancelled_scan_and_apply_format_line_and_outro_without_failure() {
        let mut p = Progress::of_run(&Run {
            files: vec![record("/m/E01.mkv", 400, None)],
            ..Run::default()
        });
        p.start("r", "subcheck scan --run r --force /m/E01.mkv".into(), true);
        p.scan_event(&Event::Queued(vec!["/m/E01.mkv".into()]));
        assert!(p.request_cancel());
        let scan_summary = scan::Summary {
            run: "r".into(),
            files: 1,
            checked: 0,
            ..scan::Summary::default()
        };
        p.scan_ended(super::super::jobs::JobEnd::Cancelled(scan_summary));
        assert!(p.line().unwrap().contains("canceled"));
        assert!(p.outro().iter().any(|l| l.contains("canceled")));
        assert!(p.outro().iter().any(|l| l.contains("Finish it with:")));
        assert!(!p.earlier_failed);

        let mut p = applying(true);
        assert!(p.request_cancel());
        let apply_summary = Summary {
            fixed: 1,
            ..Summary::default()
        };
        p.apply_ended(super::super::jobs::JobEnd::Cancelled(apply_summary));
        assert!(!p.apply_failed());
        assert!(p.line().unwrap().contains("canceled"));
        assert!(p.apply_outro(&short).iter().any(|l| l.contains("canceled")));
    }

    fn applied_three_files() -> Progress {
        let mut timing_record = record("/m/E02.mkv", 0, None);
        timing_record.checks = vec![Check::Timing];
        let mut p = Progress::of_run(&Run {
            files: vec![
                record("/m/E01.mkv", 400, None),
                timing_record,
                record("/m/E03.mkv", 380, None),
            ],
            findings: vec![Finding {
                id: 1,
                file: "/m/E01.mkv".into(),
                style: String::new(),
                original: "a".into(),
                suggestion: "b".into(),
                reason: String::new(),
                source: "llm".into(),
                occurrences: vec![],
                before: vec![],
                after: vec![],
                timing: None,
                retime: None,
            }],
            ..Run::default()
        });
        p.start_apply(ApplyKind::Apply, "subcheck apply r".into(), None);
        p.apply_event(&apply::Event::Queued(vec![
            "/m/E01.mkv".into(),
            "/m/E02.mkv".into(),
            "/m/E03.mkv".into(),
        ]));
        p.apply_event(&done("/m/E01.mkv", vec![(1, Outcome::Patched)], true));
        p.apply_event(&done(
            "/m/E02.mkv",
            vec![(2, Outcome::AlreadyApplied)],
            false,
        ));
        p.apply_event(&done("/m/E03.mkv", vec![(3, Outcome::Patched)], true));
        p.apply_ended(JobEnd::Done(Summary {
            fixed: 2,
            already: 1,
            remuxed: 2,
            ..Summary::default()
        }));
        p
    }

    fn assert_active_cleared(file: &FileProgress) {
        assert_eq!(file.lines, None);
        assert!(!file.timing_only);
        assert_eq!(file.log, Vec::<String>::new());
        assert_eq!(file.applying, None);
        assert_eq!(file.apply_log, Vec::<String>::new());
        assert!(file.prior.is_some());
    }

    fn assert_restored(file: &FileProgress, expected: &PriorFile) {
        assert_eq!(file.snapshot(), *expected);
        assert_eq!(file.prior, None);
        assert!(!file.queued);
    }

    #[test]
    fn cancelling_recheck_restores_full_snapshot_for_active_and_queued_again_files() {
        let mut p = applied_three_files();
        let e01 = p.files[0].snapshot();
        let e02 = p.files[1].snapshot();
        let e03 = p.files[2].snapshot();

        // Active recheck on E01; E02 (timing_only) and E03 queued behind it.
        p.start("r", "subcheck scan --run r --force /m/E01.mkv".into(), true);
        p.scan_event(&Event::Queued(vec!["/m/E01.mkv".into()]));
        assert_active_cleared(&p.files[0]);

        p.scan_event(&Event::Asking {
            path: "/m/E01.mkv".into(),
            answered: 1,
            chunks: 2,
        });
        p.queue_again("/m/E02.mkv", "r");
        p.queue_again("/m/E03.mkv", "r");
        assert_eq!(p.files[1].stage, Stage::QueuedAgain);
        assert!(p.files[1].prior.is_some());

        // Cancelling immediately restores QueuedAgain files across every snapshot field.
        assert!(p.request_cancel());
        assert_restored(&p.files[1], &e02);
        assert_restored(&p.files[2], &e03);

        // Ending cancelled restores the actively checking file's full snapshot too.
        p.scan_ended(JobEnd::Cancelled(scan::Summary {
            run: "r".into(),
            files: 1,
            ..scan::Summary::default()
        }));
        assert_restored(&p.files[0], &e01);
    }

    #[test]
    fn cancelling_queued_again_batch_after_it_starts_restores_pre_job_snapshot() {
        let mut p = applied_three_files();
        let e02 = p.files[1].snapshot();

        p.start("r", "subcheck scan --run r --force /m/E01.mkv".into(), true);
        p.scan_event(&Event::Queued(vec!["/m/E01.mkv".into()]));
        p.queue_again("/m/E02.mkv", "r");
        p.scan_event(&Event::Appended(vec![Record::File(record(
            "/m/E01.mkv",
            405,
            None,
        ))]));
        p.scan_event(&Event::Finished {
            path: "/m/E01.mkv".into(),
            error: None,
            findings: 0,
            lines: vec!["[1/1] E01.mkv: 405 lines, 0 findings".into()],
        });
        assert_eq!(p.files[0].prior, None);
        p.scan_ended(JobEnd::Done(scan::Summary::default()));

        let (_run, batch) = p.next_batch().unwrap();
        assert_eq!(batch, ["/m/E02.mkv"]);
        p.start("r", "subcheck scan --run r --force /m/E02.mkv".into(), true);
        p.scan_event(&Event::Queued(vec!["/m/E02.mkv".into()]));
        assert_eq!(p.files[1].stage, Stage::Queued);
        assert_active_cleared(&p.files[1]);

        assert!(p.request_cancel());
        p.scan_ended(JobEnd::Cancelled(scan::Summary {
            run: "r".into(),
            files: 1,
            ..scan::Summary::default()
        }));
        assert_restored(&p.files[1], &e02);
    }

    #[test]
    fn a_queued_again_batch_whose_scan_fails_before_it_queues_files_is_restored() {
        for end in [
            JobEnd::Failed("no LLM is called gpt".into()),
            JobEnd::Done(scan::Summary::default()),
        ] {
            let mut p = applied_three_files();
            let e02 = p.files[1].snapshot();

            p.start("r", "subcheck scan --run r --force /m/E01.mkv".into(), true);
            p.scan_event(&Event::Queued(vec!["/m/E01.mkv".into()]));
            p.queue_again("/m/E02.mkv", "r");
            p.queue_again("/m/E03.mkv", "s");
            p.scan_event(&Event::Finished {
                path: "/m/E01.mkv".into(),
                error: None,
                findings: 0,
                lines: vec!["[1/1] E01.mkv: 405 lines, 0 findings".into()],
            });
            // The scan they wait behind ends: both still wait, for the scans its end starts.
            p.scan_ended(JobEnd::Done(scan::Summary::default()));
            assert_eq!(p.files[1].stage, Stage::QueuedAgain);
            assert_eq!(p.files[2].stage, Stage::QueuedAgain);

            // Run r's batch starts and ends before it says its files: E02 is as it was before
            // `Recheck` queued it, and E03 still waits for run s's scan.
            let (run, batch) = p.next_batch().unwrap();
            assert_eq!(
                (run.as_str(), batch.as_slice()),
                ("r", &["/m/E02.mkv".to_string()][..])
            );
            p.start("r", "subcheck scan --run r --force /m/E02.mkv".into(), true);
            p.scan_ended(end);
            assert_restored(&p.files[1], &e02);
            assert_eq!(p.files[2].stage, Stage::QueuedAgain);
            assert_eq!(p.again, [("/m/E03.mkv".to_string(), "s".to_string())]);
        }
    }

    #[test]
    fn preparing_scan_is_busy_reports_stage_and_handles_cancel() {
        let mut p = Progress::of_run(&Run::default());
        p.start_preparing();
        assert!(p.busy());
        assert!(p.running());
        assert!(p.preparing());
        assert_eq!(
            p.job(&short),
            Some(Job::PreparingScan {
                stage: PrepareStage::Starting,
                cancelling: false,
            })
        );
        assert_eq!(p.line().as_deref(), Some("starting scan…"));
        assert_eq!(p.title('⠋').as_deref(), Some("scanning ⠋"));
        assert_eq!(p.outro(), Vec::<String>::new());

        p.prepare_stage(PrepareStage::ScanningFolders);
        assert_eq!(
            p.job(&short),
            Some(Job::PreparingScan {
                stage: PrepareStage::ScanningFolders,
                cancelling: false,
            })
        );
        assert_eq!(p.line().as_deref(), Some("scanning folders…"));

        let asking = Wait::Asking("srv: asking http://h/v1 what it serves".into());
        p.prepare_stage(PrepareStage::Waiting(asking.clone()));
        assert_eq!(
            p.job(&short),
            Some(Job::PreparingScan {
                stage: PrepareStage::Waiting(asking.clone()),
                cancelling: false,
            })
        );
        assert_eq!(
            p.line().as_deref(),
            Some("srv: asking http://h/v1 what it serves")
        );

        assert!(p.request_cancel());
        assert_eq!(
            p.job(&short),
            Some(Job::PreparingScan {
                stage: PrepareStage::Waiting(asking),
                cancelling: true,
            })
        );
        assert_eq!(p.line().as_deref(), Some("canceling scan…"));
        assert_eq!(p.title('⠋').as_deref(), Some("canceling scan ⠋"));
        assert!(!p.request_cancel());

        p.finish_preparing_without_scan();
        assert!(!p.busy());
        assert!(!p.running());
        assert!(!p.preparing());
        assert_eq!(p.job(&short), None);
        assert_eq!(p.line(), None);
        assert_eq!(p.title('⠋'), None);
    }

    #[test]
    fn preparing_scan_preserves_earlier_outro_and_failed_state() {
        let mut p = Progress::of_run(&Run::default());
        p.start("first", "subcheck scan --run first /m".into(), false);
        p.scan_event(&Event::Queued(vec![
            "/m/E01.mkv".into(),
            "/m/E02.mkv".into(),
        ]));
        p.scan_event(&Event::Finished {
            path: "/m/E01.mkv".into(),
            error: Some("LLM: boom".into()),
            findings: 0,
            lines: vec![],
        });
        p.scan = Scan::Ended(JobEnd::Failed("disk full".into()));

        p.start_preparing();
        assert_eq!(p.checking("/m/E02.mkv"), None);
        assert!(p.checked().is_empty());
        let expected_earlier = vec![
            "/m/E01.mkv: FAILED: LLM: boom".to_string(),
            "run first: stopped at 1/2 files, 1 failed; 0 findings".to_string(),
            "the scan failed: disk full".to_string(),
            "Finish it with: subcheck scan --run first /m".to_string(),
        ];
        assert_eq!(p.outro(), expected_earlier);
        assert!(p.earlier_failed);

        p.finish_preparing_without_scan();
        assert_eq!(p.outro(), expected_earlier);
        assert!(p.earlier_failed);

        p.start_preparing();
        p.finish_preparing_without_scan();
        p.show(&Run::default());
        p.start("second", "subcheck scan --run second /m".into(), false);
        assert!(p.earlier_failed);
        assert_eq!(p.earlier, expected_earlier);
    }

    #[test]
    fn preparing_apply_marks_busy_cancels_and_preserves_prior_apply() {
        let mut p = Progress::of_run(&Run {
            files: vec![record("/m/E01.mkv", 400, None)],
            ..Run::default()
        });
        p.start_apply(ApplyKind::Apply, "subcheck apply r".into(), None);
        p.apply_ended(JobEnd::Done(Summary::default()));
        let prior = p.apply.clone();
        assert!(!p.busy());

        p.start_preparing_apply(ApplyKind::TracksOnly);
        assert!(p.busy());
        assert!(p.applying());
        assert!(p.preparing());
        assert_eq!(
            p.job(&short),
            Some(Job::PreparingApply {
                kind: ApplyKind::TracksOnly,
                cancelling: false,
            })
        );
        assert_eq!(
            p.stopping(&short),
            Stopping::Apply {
                kind: ApplyKind::TracksOnly,
                done: 0,
                queued: 0,
                at: ApplyAt::Starting,
            }
        );

        assert!(p.request_cancel());
        assert!(!p.request_cancel());
        assert_eq!(
            p.job(&short),
            Some(Job::PreparingApply {
                kind: ApplyKind::TracksOnly,
                cancelling: true,
            })
        );

        assert!(p.finish_preparing_apply());
        assert!(!p.busy());
        assert_eq!(p.apply, prior);
    }

    #[test]
    fn tracks_only_collects_commands_and_omits_check_hint_when_empty() {
        let mut p = Progress::of_run(&Run {
            files: vec![record("/m/E01.mkv", 400, None)],
            ..Run::default()
        });
        let resume = "subcheck apply r --tracks-only /tmp/out".to_string();
        p.start_apply(
            ApplyKind::TracksOnly,
            resume.clone(),
            Some("subcheck apply r --check".into()),
        );
        p.apply_event(&apply::Event::Queued(vec!["/m/E01.mkv".into()]));
        p.apply_event(&apply::Event::Done {
            path: "/m/E01.mkv".into(),
            outcomes: vec![(1, Outcome::Patched)],
            remuxed: false,
            marked: vec![],
            restamped: None,
            text: String::new(),
            command: Some("mkvmerge -o ...".into()),
        });
        let summary_a = Summary {
            fixed: 1,
            ..Summary::default()
        };
        p.apply_ended(JobEnd::Done(summary_a));
        assert_eq!(
            p.job(&short),
            Some(Job::Applied {
                kind: ApplyKind::TracksOnly,
                ended: JobEnd::Done(summary_a),
                commands: vec!["mkvmerge -o ...".into()],
                check_hint: Some("subcheck apply r --check".into()),
            })
        );

        p.start_apply(
            ApplyKind::TracksOnly,
            resume,
            Some("subcheck apply r --check".into()),
        );
        p.apply_event(&apply::Event::Queued(vec!["/m/E01.mkv".into()]));
        p.apply_event(&apply::Event::Done {
            path: "/m/E01.mkv".into(),
            outcomes: vec![(1, Outcome::AlreadyApplied)],
            remuxed: false,
            marked: vec![],
            restamped: None,
            text: String::new(),
            command: None,
        });
        let summary_b = Summary {
            already: 1,
            ..Summary::default()
        };
        p.apply_ended(JobEnd::Done(summary_b));
        assert_eq!(
            p.job(&short),
            Some(Job::Applied {
                kind: ApplyKind::TracksOnly,
                ended: JobEnd::Done(summary_b),
                commands: Vec::new(),
                check_hint: None,
            })
        );
    }

    #[test]
    fn apply_stage_and_counts_wording_for_tracks_only_and_check() {
        let exported = ApplyStage::Done {
            kind: ApplyKind::TracksOnly,
            remuxed: false,
            counts: Counts {
                applied: 2,
                already: 1,
                ..Counts::default()
            },
        }
        .label('·');
        assert!(exported.starts_with("✓ exported · "), "{exported}");
        assert!(exported.contains("1 already"), "{exported}");

        let nothing_exported = ApplyStage::Done {
            kind: ApplyKind::TracksOnly,
            remuxed: false,
            counts: Counts::default(),
        }
        .label('·');
        assert_eq!(nothing_exported, "✓ nothing exported");

        let checked = ApplyStage::Done {
            kind: ApplyKind::Check,
            remuxed: false,
            counts: Counts {
                applied: 2,
                already: 1,
                ..Counts::default()
            },
        }
        .label('·');
        assert!(checked.starts_with("✓ checked OK · "), "{checked}");
        assert!(checked.contains("1 already"), "{checked}");
    }
}
