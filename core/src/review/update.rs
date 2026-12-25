//! What each action, and each result of a job or an effect, does to review's state, and the
//! effects the event loop runs for it. Pure: the store and mpv are touched only by the effects, so
//! every rule here is tested without a terminal. It takes actions, not keys or clicks, so that
//! each UI maps its own to the same rules: the terminal's are in `subcheck_cli::tui`, its `keymap`
//! and `screen`.

use std::collections::HashSet;
use std::path::PathBuf;

use jiff::{SignedDuration, Timestamp};

use super::jobs::JobEnd;
use super::model::{
    Confirm, Edit, Entry, EntryKey, FindOutcome, LineBreakPhase, LineBreakRequest, Mark, OpenCheck,
    Pane, Review, UndoGuard, UndoRecord, UndoStep, note_for,
};
use super::progress::{PrepareStage, Stage};
use super::status::{Asked, Failure, Kept, Refusal, Status};
use crate::apply;
use crate::list::{self, Filter};
use crate::player::{self, How, Moment, Opened, PlayState, Playback, PlayerCommand, PlayerError};
use crate::scan;
use crate::store::{AssLayout, Decided, Decision, Finding, Record, Run, State};

pub(super) const FRESH_LINE_BREAK: &str = "make a fresh line-break preview";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LineBreakReadError {
    FindingChanged,
    DecisionChanged,
    Unavailable(String),
}

impl From<String> for LineBreakReadError {
    fn from(reason: String) -> Self {
        Self::Unavailable(reason)
    }
}

/// What `update` takes: an action, or what a job or an effect has to say.
#[derive(Debug, Clone, PartialEq)]
#[allow(clippy::large_enum_variant)] // a read-back is rare; boxing it would only add noise
pub enum Input {
    /// What the user asks for, by whatever key, button or click the UI maps to it.
    Action(Action),
    /// A [`Task::Write`] finished: what became of each decision, or why none was written.
    Written {
        purpose: WriteFor,
        decisions: Vec<Decision>,
        result: Result<Vec<Decided>, String>,
    },
    /// A [`Task::ReadBack`] finished: the file as the store shows it, or why it could not be read.
    ReadBack {
        path: String,
        view: Result<Run, String>,
        layout_replacements: HashSet<u64>,
    },
    LayoutConflictReadBack {
        path: String,
        view: Result<Run, String>,
    },
    LineBreakRead {
        id: u64,
        result: Result<AssLayout, LineBreakReadError>,
    },
    /// A [`Task::FindRun`] finished: the run's name and backend, or why there is none.
    RunFound {
        path: String,
        found: Result<(String, String), String>,
    },
    /// A [`Task::Recheck`] finished: the scan it started, or why none did; the files it left out,
    /// no longer on disk; and all the files it was asked for (when no scan started, those still
    /// on disk fail with the reason).
    Started {
        job: Result<Job, String>,
        missing: Vec<String>,
        paths: Vec<String>,
    },
    /// A [`Task::Note`] finished: the size and mtime of each file it asked for, none where they
    /// could not be read, for view number `view` ([`Review::view_number`]).
    Noted {
        view: u64,
        stamps: Vec<(String, Option<(u64, Timestamp)>)>,
    },
    /// A [`Task::Switch`] finished: the view switch number `asked` asked for, or why it could not
    /// be read.
    Switched {
        asked: u64,
        result: Result<Run, String>,
    },
    /// A [`Task::Stamp`] finished: the moment `Play` opens, and its file's size and mtime now, or
    /// none when they could not be read.
    Stamped {
        moment: Moment,
        stamp: Option<(u64, Timestamp)>,
    },
    /// The check a [`Task::Stamp`] asked for of `moment`'s file has not answered, a while after it
    /// was asked: its share is slow or down.
    StillChecking { moment: Moment },
    /// A [`PlayerCommand::Open`] finished: where mpv was left, or why it did not open.
    Opened(Result<Opened, PlayerError>),
    /// The terminal's follow found no file open in mpv or lost its connection.
    FollowFoundNoVideo,
    /// A [`PlayerCommand::Playback`] finished: where mpv is now.
    Played(Result<PlayState, PlayerError>),
    /// A [`PlayerCommand::Close`] finished.
    Closed(Result<(), PlayerError>),
    /// A file the player had said was open failed after all: the window's load that outlasted its
    /// wait, then ended on an error.
    PlayerFailed(PlayerError),
    /// A job warned of something before its first step, in the words the status line shows: a
    /// recheck, that its server did not say its context size.
    Warned(String),
    /// A preparing scan moved to another stage before planning finished.
    ScanPreparing(PrepareStage),
    /// A preparing scan finished planning and either started running or settled without a run.
    ScanPrepared(ScanPrepared),
    /// What the scan under way just did.
    Scan(scan::Event),
    /// The scan about to end, one `StartScan` started, recorded nothing, and its run was deleted:
    /// sent before its `ScanEnded`.
    ScanRunDeleted,
    /// The scan ended: finished, cancelled, or why it failed.
    ScanEnded(JobEnd<scan::Summary>),
    /// Something the screen cannot go on without failed (a job's thread panicked, the terminal
    /// could not be read): it ends, with this error.
    Fatal(String),
    /// What the screen's apply (or dry run) just did.
    Apply(apply::Event),
    /// A [`Task::StartApply`] finished: apply's thread started, or why it could not.
    ApplyStarted(Result<(), String>),
    /// A [`Task::StartApplyTarget`] finished loading its target and either started applying or settled without running.
    ApplyPrepared(ApplyPrepared),
    /// Apply ended: finished, cancelled, or why it failed as a whole.
    ApplyEnded(JobEnd<apply::Summary>),
}

/// What a write was for, so its result can be applied.
#[derive(Debug, Clone, PartialEq)]
pub enum WriteFor {
    /// `Accept`, `Reject` and `Reword`, and `Clear`, which puts findings back to pending.
    Decide {
        entry: Entry,
        before: UndoStep,
        /// The write is the edit's `Reword`, whose answer ends the edit once saved and leaves it
        /// open should the save fail.
        from_edit: bool,
        /// [`Review::edit_gen`] when this write was sent, so delayed completion preserves a newer edit.
        edit_gen: u64,
    },
    Undo {
        edit_gen: u64,
    },
    UndoLayout {
        paths: Vec<String>,
        edit_gen: u64,
    },
    /// New findings taking their rows' decisions (see [`inherit`]).
    Inherit {
        path: String,
    },
    /// `ToggleRetimeSkip`: toggle one cue's skip bit without changing selection.
    RetimeSkip {
        before: UndoStep,
        cue_index: usize,
        skipped: bool,
        edit_gen: u64,
    },
}

impl WriteFor {
    /// Whether the write, once written, has moved the user's selection: a decision moves it on to
    /// the next entry and an undo to the entry it took back, while a decision a scan's new finding
    /// inherits moves nothing of the user's. Each kind is named, so that a new one has to say.
    fn moves_selection(&self) -> bool {
        match self {
            WriteFor::Decide { .. } | WriteFor::Undo { .. } | WriteFor::UndoLayout { .. } => true,
            WriteFor::Inherit { .. } | WriteFor::RetimeSkip { .. } => false,
        }
    }

    fn is_layout_write(&self, decisions: &[Decision]) -> bool {
        match self {
            Self::Decide { before, .. } => has_layout(before, decisions),
            Self::UndoLayout { .. } => true,
            _ => false,
        }
    }

    fn is_before_current_edit(&self, m: &Review) -> bool {
        m.editing.is_some()
            && matches!(
                self,
                WriteFor::Decide { edit_gen, .. }
                    | WriteFor::RetimeSkip { edit_gen, .. }
                    | WriteFor::Undo { edit_gen }
                    | WriteFor::UndoLayout { edit_gen, .. }
                    if m.edit_gen > *edit_gen
            )
    }
}

/// How long the selection rests before the video follows it ([`Review::follow_due`]): arrowing
/// through rows opens only the row the selection rests on, not a file per row passed, each a load
/// that can be slow over a share.
pub const FOLLOW_SETTLE: SignedDuration = SignedDuration::from_millis(250);

/// What the user asks of review, and what a UI asks on its own (`SetFollowing`, `Wake`). Each
/// UI maps its own keys, buttons and clicks to these, so the rules below are the same whichever
/// drives them. While a question is open ([`Review::question`]), every action but
/// `Answer`, `Interrupt` and the UI's own lets it go and does nothing else; what a job or an
/// effect has to say leaves it open, but that a quit question goes once nothing is left to stop,
/// and the check-again question `Recheck` found a run for ([`Input::RunFound`]) takes the place
/// of any other.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// Quit; while a job runs, ask first.
    Quit,
    /// As `Quit`, asking first while a job runs; but a second, with the question open, quits.
    Interrupt,
    /// Select the entry this key names; the UI works out which. A member of a collapsed row
    /// selects its row. A key whose findings all went, or whose entry the list does not show,
    /// leaves the selection where it is and says so on the status line.
    Select(EntryKey),
    /// Select the entry `by` places on in the list as shown, or back when negative, stopping at
    /// its first and last: at an end, the entry already selected. Worked out from the selection as
    /// review holds it, so that each of several moves, however quickly they come, starts where the
    /// one before ended.
    Move(i32),
    /// Expand the selected row into its members, or collapse it (from the row or a member).
    Toggle,
    /// Select `key` as the list shows it and expand or collapse it in one step.
    ToggleEntry(EntryKey),
    /// Select the next (or with `back`, previous) shown entry matching `query`.
    Find {
        query: String,
        back: bool,
    },
    /// Show the findings under this filter, the selection kept on its finding's row.
    SetFilter(Filter),
    NextFile,
    PreviousFile,
    Accept,
    Reject,
    /// Put the selected entry's decided findings back to pending.
    Clear,
    Undo,
    /// Start rewording the selected entry: the UI opens its editor on [`Review::edit_wording`].
    Edit,
    /// Accept the edit's findings ([`Edit::findings`]) with this wording.
    Reword(String),
    CancelEdit,
    /// Read the selected finding's source to see whether a safe split can be offered.
    PreviewLineBreak,
    /// Re-read the source before saving the offer named by this ID.
    UseLineBreak {
        preview: u64,
    },
    /// Discard the offer, including any confirmation read still under way.
    CancelLineBreak {
        preview: u64,
    },
    ShowPane(Pane),
    /// Open the other view of the screen's findings.
    SwitchView,
    /// Open the view these words select (`[run | paths…]`, as `subcheck review` takes them) in
    /// place of the one shown, as `SwitchView` opens the other; not while a job runs.
    OpenView(Vec<String>),
    /// Open the view of every file recorded under this folder, one of the store's show folders
    /// ([`crate::store::Store::show_folders`]), as `OpenView` opens a view: a folder by its path,
    /// whether or not it is on disk; not while a job runs.
    OpenFolder(String),
    /// Apply the view's accepted fixes; with `dry_run`, say what would change and write nothing.
    Apply {
        dry_run: bool,
    },
    /// Apply accepted fixes in `mode` for the current view, a show folder, or explicit paths.
    RunApply(ApplyRequest),
    /// Start a new scan on a background worker thread and switch into its folder view once planned.
    StartScan(ScanRequest),
    /// Cooperatively cancel the active scan/recheck or apply/dry-run job between steps.
    CancelJob,
    /// Open the focused finding in mpv.
    Play,
    /// Open or seek mpv to a specific cue of the focused ASR retime finding.
    PlayRetimeCue {
        cue_index: usize,
    },
    /// Toggle skip on a specific cue of the focused ASR retime finding.
    ToggleRetimeSkip {
        cue_index: usize,
    },
    /// The UI's setting of whether its video follows the selection ([`Review::following`]), sent
    /// as review starts and at each change. Turned on while the video shows another moment than
    /// the selection's, the video comes to the selection at once; turned off, a follow due is
    /// dropped. Not the person's press: it lets no question or message go.
    SetFollowing(bool),
    /// The person's press to switch whether the video follows the selection.
    ToggleFollowing,
    /// What a UI sends at the time review asks to be woken ([`Review::wake`]): a follow come due
    /// ([`Review::follow_due`]) opens the selection's moment, the moment `Play` opens, opened as
    /// `Play` opens it, unless the video was last opened for it ([`Review::opened_for`]). Not the
    /// person's press: it lets no question or message go, and a message on the line as it comes
    /// stays through the open's own words, though words that the video did not come or is slow
    /// take its place ([`Review::follow_keeps`]); a finding with nothing to open opens nothing and
    /// says nothing. Before that time, or with none due, it does nothing. Under a question or an
    /// edit it does nothing either, and the follow stays due for after they end: the UI may wake
    /// review on a time it asked for before they opened.
    Wake,
    ClosePlayer,
    /// The person's press of Play/Pause. `shows_play`: the UI's button reads Play (`Some(true)`) or
    /// Pause (`Some(false)`); none where the UI has no word of its own, and review goes by what it
    /// last heard of mpv's pause ([`Review::heard_paused`]). `may_open`: false where a press must
    /// not open a finding (the window's greyed episode view); with a video open, such a press also
    /// selects the row the video was opened for, where the list shows it ([`video_row`]). With no
    /// video open, it opens the focused finding to play. With following off
    /// ([`Review::following`]), a press on a paused video opened for another moment than the
    /// selection's opens the selection's moment to play: moves left the video where it was, and
    /// Play is asked of the row selected. Any other press goes to the player.
    PlayPause {
        shows_play: Option<bool>,
        may_open: bool,
    },
    /// A playback key. `Playback::Pause` is the press of Play/Pause with no word of the UI's own,
    /// which may open: `PlayPause { shows_play: None, may_open: true }`, the terminal's Space,
    /// under one rule with the window's press.
    Playback(Playback),
    /// Answer the open question: yes, or let it go.
    Answer(bool),
    /// Select the file at this path in the files view (`progress.files`). A path the view does
    /// not have leaves the selection where it is and says so on the status line.
    SelectFile(String),
    /// The findings, on the first entry with one of the selected file's.
    ShowFileFindings,
    /// Check the selected file again, once asked.
    Recheck,
    /// Check the file at this path again, once asked, without moving `file_selected`.
    RecheckFile(String),
    /// Only lets the status message go: what a UI sends for a key, button or click with no action
    /// of its own.
    Dismiss,
}

/// A scan `Recheck` or `StartScan` started.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Job {
    pub run: String,
    /// The command that finishes it, should it stop.
    pub resume: String,
}

/// What [`Action::StartScan`] asks to check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScanRequest {
    pub paths: Vec<PathBuf>,
    /// `None` or empty uses `config.toml`'s default (else `"claude"`).
    pub llm: Option<String>,
    /// Empty defaults to `["eng"]`.
    pub langs: Vec<String>,
    pub force: bool,
    pub asr_enabled: bool,
    pub asr_only: bool,
}

/// Outcome of preparing a [`Task::StartScan`] on the worker thread before execution starts.
#[derive(Debug, Clone, PartialEq)]
#[allow(clippy::large_enum_variant)] // sent once per prepared scan; boxing adds indirection noise
pub enum ScanPrepared {
    /// A scan run was created and `execute_until` is now running on the worker thread.
    Scan {
        run: Run,
        job: Job,
        /// What was asked for, to start the scan over with should it end with its run deleted
        /// ([`Input::ScanRunDeleted`]): `job.resume` names the run.
        fresh: ScanRequest,
        warnings: Vec<String>,
    },
    /// Planning found nothing to check (`files == 0`, or all files already checked).
    /// When `files > 0` and files exist in the store, `view` carries the folder/paths `Run`
    /// to switch into.
    Nothing {
        files: usize,
        cached: usize,
        view: Option<Run>,
        warnings: Vec<String>,
    },
    /// Cancelled before `execute_until` started (no run created).
    Cancelled,
    /// Failed during config/ready/plan/size before `execute_until` started.
    Failed(String),
}

/// What [`Action::RunApply`] targets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApplyTarget {
    Current,
    Folder(String),
    Paths(Vec<PathBuf>),
}

/// What [`Action::RunApply`] asks to run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApplyRequest {
    pub target: ApplyTarget,
    pub mode: apply::Mode,
    pub karaoke: bool,
}

/// Outcome of loading and checking a [`Task::StartApplyTarget`] on the worker thread before apply runs.
#[derive(Debug, Clone, PartialEq)]
#[allow(clippy::large_enum_variant)] // sent once when prepared; boxing adds indirection noise
pub enum ApplyPrepared {
    Run {
        run: Run,
        mode: apply::Mode,
        karaoke: bool,
    },
    NoAcceptedFixes(Run),
    Cancelled,
    Failed(String),
}

/// The view `SwitchView`, `OpenView` or `OpenFolder` opens.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Switch {
    /// The folders of the run of this name.
    FoldersOf(String),
    /// The newest run that named the file at this path.
    RunNaming(String),
    /// The view these words select, as `subcheck review` takes them ([`Action::OpenView`]).
    Selector(Vec<String>),
    /// Every file recorded under the folder at this path ([`Action::OpenFolder`]).
    Folder(String),
}

/// What `update` asks to have done; each comes back as an [`Input`].
#[derive(Debug, Clone, PartialEq)]
#[allow(clippy::large_enum_variant)] // effects are few and short-lived, so a box is not worth it
pub enum Effect {
    /// For the store, or a job on a thread of its own.
    Task(Task),
    /// For the UI's player, which runs it and says how it went ([`Input::Opened`],
    /// [`Input::Played`], [`Input::Closed`]).
    Player(PlayerCommand),
}

/// What `update` asks of the store, or of a job on a thread of its own.
#[derive(Debug, Clone, PartialEq)]
#[allow(clippy::large_enum_variant)] // tasks are few and short-lived, so a box is not worth it
pub enum Task {
    /// Record these decisions in the store.
    Write {
        purpose: WriteFor,
        decisions: Vec<Decision>,
        expected: Option<Vec<Option<Decision>>>,
    },
    /// Read a file back from the store, as it is now ([`Input::ReadBack`]).
    ReadBack(String),
    /// A guarded write conflict refreshes the file without synthesizing any new decisions.
    ReadBackAfterLayoutConflict(String),
    ReadLineBreak {
        id: u64,
        finding: Finding,
        decision: Option<Decision>,
        approval: Option<AssLayout>,
    },
    /// Find the run `Recheck` checks a file again into: `run`, the one the screen shows, or with
    /// none (a paths view) the newest that named the file ([`Input::RunFound`]).
    FindRun { path: String, run: Option<String> },
    /// Check `paths` again into `run`, as `subcheck scan --run <run> --force <paths>`
    /// does ([`Input::Started`]).
    Recheck { run: String, paths: Vec<String> },
    /// Read the size and mtime of each of `paths`, the files with findings of view number `view`,
    /// for their notes ([`Input::Noted`]). The view shows its rows without waiting for them: on a
    /// slow or dead share the check takes long, or never ends, so it runs on a lane of its own
    /// ([`super::checks::Checks`]).
    Note { view: u64, paths: Vec<String> },
    /// Open another view of the findings, the other one (`SwitchView`), one a selector names
    /// (`OpenView`) or a folder's (`OpenFolder`), read from the store ([`Input::Switched`] says
    /// how it went). `asked` numbers the request ([`Review::switching`]): the read touches the
    /// disk, a word of `OpenView`'s and a path view's folders, so it runs on a lane of its own, and
    /// on a slow share an older one can answer after a newer one was asked.
    Switch { asked: u64, to: Switch },
    /// Read the size and mtime of the file `Play` opens ([`Input::Stamped`]), for review to say
    /// seek or load and to bring the file's note up to date. Asked at every `Play`, of a file
    /// marked missing too: a share that was down comes back, and only a fresh look can tell. Only
    /// the newest press's answer opens ([`Review::stamping`]). A stat can hang on a stalled mount,
    /// so it runs on a lane of its own ([`super::checks::Checks`]), off the thread that runs
    /// `update`: review takes the actions after it while it waits, its answer comes later as an
    /// input, and closing never waits for it.
    Stamp(Moment),
    /// Apply `run`'s accepted fixes on a thread of their own as `mode` says; `karaoke` as
    /// `apply --karaoke` ([`Input::ApplyStarted`], then [`Input::Apply`] for each step and
    /// [`Input::ApplyEnded`]).
    StartApply {
        run: Run,
        mode: apply::Mode,
        karaoke: bool,
    },
    /// Load `target` on a worker thread, verify accepted fixes exist, switch into it, and run
    /// apply as `mode` says ([`Input::ApplyPrepared`], then [`Input::Apply`] and [`Input::ApplyEnded`]).
    StartApplyTarget {
        target: ApplyTarget,
        mode: apply::Mode,
        karaoke: bool,
    },
    /// Resolve settings/LLM, walk folders, size, and execute a fresh scan on a worker thread.
    StartScan(ScanRequest),
    /// Ask the runner to flip the active job's cooperative cancellation flag.
    CancelJob,
}

/// What `input` does to `m`, and the effects to run for it; then when the follow of the
/// selection comes due (`settle`).
#[allow(clippy::too_many_lines)] // one arm per input, each its rule or the call that has it
pub fn update(m: &mut Review, input: Input, now: Timestamp) -> Vec<Effect> {
    m.kept_from = None;
    // Replies and dialog actions can already be queued when the preview is invalidated.
    match &input {
        Input::LineBreakRead { id, .. }
            if !m.line_break.as_ref().is_some_and(|r| {
                r.id == *id
                    && !matches!(r.phase, LineBreakPhase::Offered(_))
                    && m.line_break_is_current(r)
            }) =>
        {
            return Vec::new();
        }
        Input::Action(Action::UseLineBreak { preview })
            if !m.line_break.as_ref().is_some_and(|r| {
                r.id == *preview
                    && matches!(r.phase, LineBreakPhase::Offered(_))
                    && m.line_break_is_current(r)
            }) =>
        {
            return Vec::new();
        }
        Input::Action(Action::CancelLineBreak { preview })
            if !m.line_break.as_ref().is_some_and(|r| match r.phase {
                LineBreakPhase::Confirming {
                    preview: offered, ..
                } => offered == *preview,
                _ => r.id == *preview,
            }) =>
        {
            return Vec::new();
        }
        _ => {}
    }
    let before = Before::of(m);
    let effects = match input {
        // After `perform`, so that none of its early returns skips the check. `Reword` moves
        // nothing and decides its edit wherever it is, so it leaves no edit behind: the edit of a
        // row a re-check hid waits for its write's answer too, and keeps its words should it fail.
        Input::Action(action) => {
            let rewords = matches!(action, Action::Reword(_));
            let effects = perform(m, action, now);
            if !rewords {
                end_edit_left_behind(m);
            }
            effects
        }
        // A decision or an undo written moves the selection, to the next entry or to the one it
        // took back, and can leave an edit behind — unless a newer edit opened after the write was
        // dispatched, in which case `written` preserves that edit (or ends it if the write hid it).
        // One that failed moved nothing, so the edit it was sent from stays open with its words,
        // wherever it is. A decision a scan's new finding inherits moves nothing of the user's.
        Input::Written {
            purpose,
            decisions,
            result,
        } => {
            let newer_edit = purpose.is_before_current_edit(m);
            let moved = purpose.moves_selection()
                && !newer_edit
                && result.as_ref().is_ok_and(|outcomes| {
                    !outcomes.contains(&Decided::Changed)
                        && (!purpose.is_layout_write(&decisions)
                            || outcomes.iter().all(|o| *o == Decided::Written))
                });
            let effects = written(m, purpose, &decisions, result);
            if moved {
                end_edit_left_behind(m);
            }
            effects
        }
        Input::ReadBack {
            path,
            view,
            layout_replacements,
        } => read_back(m, &path, view, Some((&layout_replacements, now))),
        Input::LayoutConflictReadBack { path, view } => read_back(m, &path, view, None),
        Input::LineBreakRead { result, .. } => line_break_read(m, result, now),
        Input::RunFound { path, found } => run_found(m, path, found),
        Input::Started {
            job,
            missing,
            paths: p,
        } => started(m, job, &missing, &p),
        Input::Noted { view, stamps } => {
            noted(m, view, stamps);
            Vec::new()
        }
        Input::Switched { asked, result } => switched(m, asked, result),
        Input::Stamped { moment, stamp } => stamped(m, moment, stamp, now),
        // Said of the press review waits for alone: an older one's check opens nothing whenever
        // it answers.
        Input::StillChecking { moment } => {
            if m.stamping.as_ref() == Some(&moment) {
                m.status = Some(Status::NotAnswering {
                    label: m.label(&moment.file),
                });
            }
            Vec::new()
        }
        Input::Opened(result) => {
            opened(m, result, false);
            Vec::new()
        }
        Input::FollowFoundNoVideo => {
            opened(m, Err(PlayerError::NotOpen), true);
            Vec::new()
        }
        Input::Played(result) => played(m, result),
        // Whatever it says, mpv may no longer have the file review loaded. Whether a video is open
        // stays the presses' to say: one after the close may have opened again.
        Input::Closed(result) => {
            m.closes_unanswered = m.closes_unanswered.saturating_sub(1);
            m.loaded = None;
            match result {
                // The line is then that press's: the close's closing, or finding nothing to close,
                // says nothing of its open. A close that failed is said all the same.
                Ok(()) | Err(PlayerError::NotOpen) if m.video_open => {}
                Ok(()) => m.status = Some(Status::Closed),
                // A close that ended a wait has said so: mpv's "nothing open" would read as if the
                // press had done nothing.
                Err(PlayerError::NotOpen) if m.close_ended_wait => {}
                Err(e) => m.status = Some(player_status(m, Asked::Close, e)),
            }
            Vec::new()
        }
        // mpv shows nothing once a load it had said opened fails. An open under way is still the
        // person's video, with its own answer to come ([`Review::open_pending`]), but nothing
        // shows until it does: should it fail, or its file be missing, the video ends.
        Input::PlayerFailed(e) => {
            if m.stamping.is_some() || m.open_pending {
                m.shown = false;
            } else {
                end_video(m);
            }
            m.loaded = None;
            m.status = Some(player_status(m, Asked::Open, e));
            Vec::new()
        }
        Input::Warned(first) => {
            m.status = Some(Status::Warned { first, more: 0 });
            Vec::new()
        }
        Input::ScanPreparing(stage) => {
            m.progress.prepare_stage(stage);
            Vec::new()
        }
        Input::ScanPrepared(prepared) => scan_prepared(m, prepared),
        Input::Scan(event) => scanned(m, event),
        Input::ScanRunDeleted => {
            m.progress.run_deleted();
            Vec::new()
        }
        Input::ScanEnded(end) => {
            let cancelled = matches!(end, JobEnd::Cancelled(_));
            // On the line in place of the summary, which has no room for it: nothing else on the
            // screen says that the costs shown fall short.
            if let JobEnd::Done(s) | JobEnd::Cancelled(s) = &end
                && let Some(first) = crate::scan::unrecorded_warning(s)
            {
                m.status = Some(Status::Warned { first, more: 0 });
            }
            m.progress.scan_ended(end);
            let effects = if cancelled { Vec::new() } else { next_again(m) };
            settle_quit(m, &effects);
            effects
        }
        Input::Apply(event) => applied(m, event),
        Input::ApplyStarted(Ok(())) => Vec::new(),
        Input::ApplyStarted(Err(e)) => {
            m.progress.apply_ended(JobEnd::Failed(e));
            settle_quit(m, &[]);
            Vec::new()
        }
        Input::ApplyPrepared(prepared) => apply_prepared(m, prepared),
        Input::ApplyEnded(end) => {
            m.progress.apply_ended(end);
            settle_quit(m, &[]);
            Vec::new()
        }
        Input::Fatal(error) => {
            m.fatal = Some(error);
            m.should_quit = true;
            Vec::new()
        }
    };
    if m.line_break
        .as_ref()
        .is_some_and(|r| !m.line_break_is_current(r))
    {
        m.invalidate_line_break();
    }
    settle(m, &before, now);
    effects
}

/// What review asks for as a view opens, and again after each view switch: the view's file notes
/// ([`Task::Note`]), which come when the check answers. Only files with findings ever show a note,
/// and on a network share each check is a round trip: each is asked for once, a file the run
/// recorded twice included.
pub fn first_effects(m: &mut Review) -> Vec<Effect> {
    // Whatever review set before this ask, the check's answer is newer.
    m.fresh.clear();
    if !m.has_review {
        return Vec::new();
    }
    let shown: HashSet<&str> = m.run.findings.iter().map(|f| f.file.as_str()).collect();
    let mut asked = HashSet::new();
    let paths: Vec<String> = m
        .run
        .files
        .iter()
        .map(|f| f.path.as_str())
        .filter(|path| shown.contains(path) && asked.insert(*path))
        .map(str::to_string)
        .collect();
    if paths.is_empty() {
        return Vec::new();
    }
    vec![Effect::Task(Task::Note {
        view: m.view_number,
        paths,
    })]
}

/// The check of view number `view`'s files answered: each file's note, by the rule `Play`'s check
/// follows ([`note_for`]), against the records review holds now. An answer for a view left is of
/// another view's files, and is dropped. A file review has looked at since it asked
/// ([`Review::fresh`]) keeps what that newer look said.
fn noted(m: &mut Review, view: u64, stamps: Vec<(String, Option<(u64, Timestamp)>)>) {
    if view != m.view_number {
        return;
    }
    for (path, stamp) in stamps {
        if m.fresh.contains(&path) {
            continue;
        }
        match note_for(&m.run, &path, stamp) {
            Some(note) => m.notes.insert(path, note),
            None => m.notes.remove(&path),
        };
    }
}

/// What `action` does to `m`, and the effects to run for it. The UI's own actions, then an open
/// question, come first. Then the line is taken aside, but for the actions that leave it, and
/// [`dispatch`] does the action: what it says replaces the message. An action whose answer comes
/// after this update ([`answers_later`]) gets the message back when it sent something and said
/// nothing itself, so that the line never goes blank before that answer replaces it. One that sent
/// nothing has no answer coming, and the line clears as for any other action.
fn perform(m: &mut Review, action: Action, now: Timestamp) -> Vec<Effect> {
    // The UI's own actions are not the person's: they let go neither a question nor a message.
    match action {
        Action::SetFollowing(on) => {
            set_following(m, on, now);
            return Vec::new();
        }
        Action::Wake => return wake(m, now),
        _ => {}
    }
    // Any action of the person's ends what a follow keeps on the line: the line says what that
    // action, and any open under way, say from then on.
    m.follow_keeps = None;
    // An open question takes the next action, from whichever UI: an answer, or `Interrupt`, which
    // asks to quit or quits. Any other lets it go and does nothing else, as a no does, so that a
    // click meant for the list cannot act behind a question its user has not read.
    if m.confirm.is_some() && !matches!(action, Action::Answer(_) | Action::Interrupt) {
        m.confirm = None;
        return Vec::new();
    }
    // A message stays until the user does something else. An answer, the end of an edit and
    // `Interrupt` leave it, so a message that came while a question or the editor held the line
    // shows once they are done. A playback command and a press of Play/Pause leave it too. A Space
    // sent on while the line says the video will play must find that `Opening` there to take the
    // promise back (`play_pause`). And the line is not left blank: a Space review holds words the
    // line itself, the player's report takes the place of a command sent on, and a Space the
    // window's player turns onto an Open still waiting for its pane has no report but that Open's
    // own.
    let aside = if matches!(
        action,
        Action::Answer(_)
            | Action::Interrupt
            | Action::Reword(_)
            | Action::CancelEdit
            | Action::PlayPause { .. }
            | Action::Playback(_)
            | Action::CancelJob
    ) {
        None
    } else {
        m.status.take()
    };
    let answer_comes = answers_later(&action);
    let effects = dispatch(m, action, now);
    if answer_comes && m.status.is_none() && !effects.is_empty() {
        m.status = aside;
    }
    effects
}

/// Whether the answer to `action` comes as an input after this update and always says something,
/// done or why not: a write's, the player's to a close, or the run found for `Recheck`, which asks
/// its question or says why there is none. The others are done, or say why not, in this update;
/// or they move, and a move's blank is meant; or they leave the line as it is. Each action is
/// named, so that a new one has to say.
fn answers_later(action: &Action) -> bool {
    match action {
        Action::Accept
        | Action::Reject
        | Action::Clear
        | Action::Undo
        | Action::ToggleRetimeSkip { .. }
        | Action::ClosePlayer
        | Action::Recheck
        | Action::RecheckFile(_) => true,
        Action::Quit
        | Action::Interrupt
        | Action::Select(_)
        | Action::Move(_)
        | Action::Toggle
        | Action::ToggleEntry(_)
        | Action::Find { .. }
        | Action::SetFilter(_)
        | Action::NextFile
        | Action::PreviousFile
        | Action::Edit
        | Action::Reword(_)
        | Action::CancelEdit
        | Action::PreviewLineBreak
        | Action::UseLineBreak { .. }
        | Action::CancelLineBreak { .. }
        | Action::ShowPane(_)
        | Action::SwitchView
        | Action::OpenView(_)
        | Action::OpenFolder(_)
        | Action::Apply { .. }
        | Action::RunApply(_)
        | Action::StartScan(_)
        | Action::CancelJob
        | Action::Play
        | Action::PlayRetimeCue { .. }
        | Action::SetFollowing(_)
        | Action::ToggleFollowing
        | Action::Wake
        | Action::PlayPause { .. }
        | Action::Playback(_)
        | Action::Answer(_)
        | Action::SelectFile(_)
        | Action::ShowFileFindings
        | Action::Dismiss => false,
    }
}

/// What `action` does to `m`, and the effects to run for it, once [`perform`] has let it past
/// the question and taken the line aside.
fn dispatch(m: &mut Review, action: Action, now: Timestamp) -> Vec<Effect> {
    match action {
        Action::Quit => quit_or_ask(m),
        // `Interrupt` asks first while a job runs, as `Quit` does; a second one, with the
        // question open, quits.
        Action::Interrupt => {
            if m.progress.busy() && m.confirm != Some(Confirm::Quit) {
                m.confirm = Some(Confirm::Quit);
            } else {
                m.should_quit = true;
            }
        }
        Action::Select(key) => select(m, &key),
        Action::Move(by) => move_by(m, by),
        Action::Toggle => toggle(m),
        Action::ToggleEntry(key) => toggle_entry(m, &key),
        Action::Find { query, back } => find_entry(m, &query, back),
        Action::SetFilter(filter) => set_filter(m, filter),
        Action::NextFile => next_file(m),
        Action::PreviousFile => previous_file(m),
        Action::Accept => {
            if let Some(entry) = m.selected_entry() {
                let findings = m.to_decide(entry);
                return decide(m, entry, findings, State::Accepted, None, false, now);
            }
        }
        Action::Reject => {
            if let Some(entry) = m.selected_entry() {
                let findings = m.to_decide(entry);
                return decide(m, entry, findings, State::Rejected, None, false, now);
            }
        }
        Action::Clear => {
            if let Some(entry) = m.selected_entry() {
                return clear(m, entry, now);
            }
        }
        Action::Undo => return undo(m, now),
        Action::Edit => open_editor(m),
        Action::Reword(text) => return reword(m, &text, now),
        Action::CancelEdit => m.editing = None,
        Action::PreviewLineBreak => return preview_line_break(m),
        Action::UseLineBreak { preview } => return confirm_line_break(m, preview),
        Action::CancelLineBreak { .. } => m.invalidate_line_break(),
        Action::ShowPane(pane) => m.pane = pane,
        Action::SwitchView => return switch_view(m),
        Action::OpenView(words) => return open_view(m, words),
        Action::OpenFolder(folder) => return open_folder(m, folder),
        Action::Apply { dry_run } => return apply_key(m, dry_run),
        Action::RunApply(req) => return run_apply(m, req),
        Action::StartScan(req) => return start_scan(m, req),
        Action::CancelJob => return cancel_job(m),
        Action::Play => return open(m, false),
        Action::PlayRetimeCue { cue_index } => return play_retime_cue(m, cue_index),
        Action::ToggleRetimeSkip { cue_index } => return toggle_retime_skip(m, cue_index, now),
        Action::ToggleFollowing => {
            let on = !m.following.unwrap_or(true);
            set_following(m, on, now);
            m.status = Some(Status::Following { on });
        }
        // Performed by `perform`, before a question or the line is touched.
        Action::SetFollowing(_) | Action::Wake => {
            unreachable!("the UI's own actions are performed before any other")
        }
        Action::ClosePlayer => return close_player(m),
        Action::PlayPause {
            shows_play,
            may_open,
        } => return play_pause(m, shows_play, may_open),
        Action::Playback(p) => return playback(m, p),
        Action::Answer(yes) => return answer(m, yes),
        Action::SelectFile(path) => select_file(m, &path),
        Action::ShowFileFindings => file_findings(m),
        Action::Recheck => return recheck(m),
        Action::RecheckFile(path) => return recheck_path(m, path),
        Action::Dismiss => {}
    }
    Vec::new()
}

/// An edit the selection has left ends. `Reword` decides the edit's entry wherever it is, so an
/// edit left open off the selection would accept a finding no longer on screen. It says nothing, as
/// `CancelEdit` says nothing.
fn end_edit_left_behind(m: &mut Review) {
    if let Some(edit) = &m.editing
        && m.resolve(&edit.entry) != m.selected_entry()
    {
        m.editing = None;
    }
}

/// The entry `key` names, where the list shows it ([`shown_at`]). One whose findings all went, or
/// that the list no longer shows, is not selected, and the status line says so: the UI that named
/// it saw the list before a scan remade it.
fn select(m: &mut Review, key: &EntryKey) {
    match shown_at(m, key) {
        Some((at, _)) => m.selected = at,
        None => m.status = Some(Status::Refused(Refusal::SelectionStays)),
    }
}

/// Where the list shows `key`'s entry: its index among the entries and the entry there; for a
/// member of a collapsed row, that row's. None when its findings all went, or the list does not
/// show it.
fn shown_at(m: &Review, key: &EntryKey) -> Option<(usize, Entry)> {
    let entries = m.entries();
    let shown = |e: Entry| entries.iter().position(|&n| n == e).map(|at| (at, e));
    // A member whose row no longer expands is found by its row, as the selection is on a refresh.
    m.resolve(key)
        .and_then(|e| shown(e).or_else(|| shown(Entry::Row(e.row()))))
}

/// The entry `by` places from the selected one, clamped to the list's first and last; an empty
/// list has none to move to.
fn move_by(m: &mut Review, by: i32) {
    let Some(last) = m.entries().len().checked_sub(1) else {
        return;
    };
    let step = usize::try_from(by.unsigned_abs()).unwrap_or(usize::MAX);
    let to = if by < 0 {
        m.selected.saturating_sub(step)
    } else {
        m.selected.saturating_add(step)
    };
    m.selected = to.min(last);
}

/// The file at `path` in the files view. One not in it (another view's) is not selected, and the
/// status line says so.
fn select_file(m: &mut Review, path: &str) {
    match m.progress.files.iter().position(|f| f.path == path) {
        Some(at) => {
            // A log can hide the finding without moving its row. An explicit confirmation
            // still belongs to that finding.
            if m.line_break.as_ref().is_some_and(|r| {
                r.finding.file != path
                    && matches!(
                        r.phase,
                        LineBreakPhase::Reading | LineBreakPhase::Offered(_)
                    )
            }) {
                m.invalidate_line_break();
            }
            m.file_selected = at;
        }
        None => {
            m.status = Some(Status::Refused(Refusal::NotInView {
                label: m.label(path),
            }));
        }
    }
}

/// The open question's answer: yes does what it asked; no lets it go.
fn answer(m: &mut Review, yes: bool) -> Vec<Effect> {
    let Some(confirm) = m.confirm.take() else {
        return Vec::new();
    };
    if !yes {
        return Vec::new();
    }
    match confirm {
        Confirm::Quit => {
            m.should_quit = true;
            Vec::new()
        }
        Confirm::Recheck { path, run, .. } => {
            if m.progress.scan_cancelling || m.progress.preparing() {
                m.status = Some(Status::Refused(Refusal::ScanRunning));
                return Vec::new();
            }
            again(m, path, run)
        }
        Confirm::Apply => start_apply_with(
            m,
            apply::Mode::Apply {
                backup: true,
                full: false,
            },
            m.karaoke,
        ),
    }
}

/// `Edit`: the edit, on the selected entry, when it can be reworded ([`Review::rewordable`]).
fn open_editor(m: &mut Review) {
    let Some(entry) = m.selected_entry() else {
        return;
    };
    if !m.rewordable(entry) {
        m.status = Some(Status::Refused(Refusal::TimingFix));
        return;
    }
    // The job being prepared brings its own view, which takes this one's place and would end the
    // edit, its words lost: the edit waits for that view, as the job's start waits for an edit.
    if m.progress.preparing() {
        m.status = Some(Status::Refused(if m.progress.apply_preparing.is_some() {
            Refusal::ApplyRunning
        } else {
            Refusal::ScanRunning
        }));
        return;
    }
    let targets = m.to_decide(entry);
    m.edit_gen += 1;
    m.editing = Some(Edit {
        entry: m.entry_key(entry),
        findings: targets.iter().map(|&i| m.finding(i).id).collect(),
    });
    // A switch's view ends the edit, and the text typed for it with it.
    drop_switch(m);
}

/// The edit's findings accepted with `text`, or plainly when that is the suggestion, wherever the
/// filter shows them now. Empty text is refused, and the edit goes on. Otherwise the edit stays
/// open while the write is out, as the UI keeps the words typed until the save says they are kept
/// ([`written`]); with no write to send, no answer is coming, and the edit ends here.
fn reword(m: &mut Review, text: &str, now: Timestamp) -> Vec<Effect> {
    if m.editing.is_none() {
        return Vec::new();
    }
    if text.trim().is_empty() {
        m.status = Some(Status::Refused(Refusal::EmptyWording));
        return Vec::new();
    }
    // `refresh` keeps an edit's findings in step with the rows and ends one left with none, so
    // only a UI that set `editing` itself finds nothing here.
    let Some((entry, findings)) = m.edit_target() else {
        m.editing = None;
        m.status = Some(Status::Refused(Refusal::EditOutOfDate));
        return Vec::new();
    };
    let edited = (text != m.finding(findings[0]).suggestion).then_some(text);
    let effects = decide(m, entry, findings, State::Accepted, edited, true, now);
    if effects.is_empty() {
        m.editing = None;
    }
    effects
}

fn line_break_status(m: &mut Review, message: impl Into<String>) {
    m.status = Some(Status::LineBreak {
        message: message.into(),
    });
}

fn preview_line_break(m: &mut Review) -> Vec<Effect> {
    m.invalidate_line_break();
    let finding = match m.line_break_target() {
        Ok((_, finding)) => finding.clone(),
        Err(reason) => {
            line_break_status(m, reason);
            return Vec::new();
        }
    };
    let decision = m.run.decisions.get(&finding.id).cloned();
    ask_line_break(m, finding, decision, LineBreakPhase::Reading)
}

fn confirm_line_break(m: &mut Review, preview: u64) -> Vec<Effect> {
    let Some(LineBreakRequest {
        finding,
        decision,
        phase: LineBreakPhase::Offered(layout),
        ..
    }) = m.line_break.take()
    else {
        return Vec::new();
    };
    ask_line_break(
        m,
        finding,
        decision,
        LineBreakPhase::Confirming { preview, layout },
    )
}

fn ask_line_break(
    m: &mut Review,
    finding: Finding,
    decision: Option<Decision>,
    phase: LineBreakPhase,
) -> Vec<Effect> {
    m.line_break_id += 1;
    let id = m.line_break_id;
    let (approval, message) = match &phase {
        LineBreakPhase::Confirming { layout, .. } => {
            (Some(layout.clone()), "Checking the line-break preview…")
        }
        _ => (None, "Reading the file for a line-break preview…"),
    };
    m.line_break = Some(LineBreakRequest {
        id,
        finding: finding.clone(),
        decision: decision.clone(),
        phase,
    });
    line_break_status(m, message);
    vec![Effect::Task(Task::ReadLineBreak {
        id,
        finding,
        decision,
        approval,
    })]
}

fn line_break_read(
    m: &mut Review,
    result: Result<AssLayout, LineBreakReadError>,
    now: Timestamp,
) -> Vec<Effect> {
    let Some(mut request) = m.line_break.take() else {
        return Vec::new();
    };
    let layout = match result {
        Ok(layout) => layout,
        Err(error) => {
            let what = match error {
                LineBreakReadError::FindingChanged => "The finding changed",
                LineBreakReadError::DecisionChanged => "The current decision changed",
                LineBreakReadError::Unavailable(reason) => {
                    line_break_status(m, reason);
                    return Vec::new();
                }
            };
            line_break_status(m, format!("{what}; {FRESH_LINE_BREAK}"));
            return vec![Effect::Task(Task::ReadBackAfterLayoutConflict(
                request.finding.file,
            ))];
        }
    };
    match request.phase {
        LineBreakPhase::Reading => {
            if matches!(m.status, Some(Status::LineBreak { .. })) {
                m.status = None;
            }
            request.phase = LineBreakPhase::Offered(layout);
            m.line_break = Some(request);
            Vec::new()
        }
        LineBreakPhase::Confirming {
            layout: offered, ..
        } => {
            if offered != layout {
                line_break_status(m, format!("The source changed; {FRESH_LINE_BREAK}"));
                return Vec::new();
            }
            let Ok((entry, finding)) = m.line_break_target() else {
                return Vec::new();
            };
            let id = finding.id;
            let decision = Decision {
                finding: id,
                state: State::Accepted,
                edited: request.decision.as_ref().and_then(|d| d.edited.clone()),
                layout: Some(layout),
                retime_skipped: Vec::new(),
                at: now,
            };
            decision_write(
                entry,
                vec![(id, request.decision)],
                vec![decision],
                false,
                m.edit_gen,
            )
        }
        LineBreakPhase::Offered(_) => Vec::new(),
    }
}

fn has_layout(before: &UndoStep, decisions: &[Decision]) -> bool {
    before
        .iter()
        .filter_map(|(_, d)| d.as_ref())
        .chain(decisions)
        .any(|d| d.layout.is_some())
}

fn decision_write(
    entry: Entry,
    before: UndoStep,
    decisions: Vec<Decision>,
    from_edit: bool,
    edit_gen: u64,
) -> Vec<Effect> {
    let expected = has_layout(&before, &decisions)
        .then(|| before.iter().map(|(_, prior)| prior.clone()).collect());
    vec![Effect::Task(Task::Write {
        purpose: WriteFor::Decide {
            entry,
            before,
            from_edit,
            edit_gen,
        },
        decisions,
        expected,
    })]
}

/// Decisions putting each of `findings` at `state` with that wording, but those that already are;
/// and what each had before, for `Undo`.
fn changes(
    m: &Review,
    findings: Vec<usize>,
    state: State,
    edited: Option<&str>,
    now: Timestamp,
) -> (UndoStep, Vec<Decision>) {
    let mut before = Vec::new();
    let mut decisions = Vec::new();
    for i in findings {
        let id = m.finding(i).id;
        let current = m.run.decisions.get(&id);
        if current.is_some_and(|d| {
            d.state == state && d.edited.as_deref() == edited && d.layout.is_none()
        }) {
            continue;
        }
        let retime_skipped = current
            .map(|d| d.retime_skipped.clone())
            .unwrap_or_default();
        before.push((id, current.cloned()));
        decisions.push(Decision {
            finding: id,
            state,
            edited: edited.map(str::to_string),
            layout: None,
            retime_skipped,
            at: now,
        });
    }
    (before, decisions)
}

/// `Accept`, `Reject` or `Reword` on `entry`: `findings` at `state`, with that wording. For
/// `Accept` and `Reject` they are what the entry decides ([`Review::to_decide`]), for `Reword`
/// the edit's, with `from_edit` set ([`WriteFor::Decide`]).
fn decide(
    m: &mut Review,
    entry: Entry,
    findings: Vec<usize>,
    state: State,
    edited: Option<&str>,
    from_edit: bool,
    now: Timestamp,
) -> Vec<Effect> {
    let (before, decisions) = changes(m, findings, state, edited, now);
    if decisions.is_empty() {
        m.status = Some(Status::Refused(Refusal::Already { state }));
        return Vec::new();
    }
    decision_write(entry, before, decisions, from_edit, m.edit_gen)
}

/// `Clear`: each finding `entry` stands for back to pending, but those that are.
fn clear(m: &mut Review, entry: Entry, now: Timestamp) -> Vec<Effect> {
    let decided: Vec<usize> = m
        .targets(entry)
        .into_iter()
        .filter(|&i| m.state(i) != State::Pending)
        .collect();
    let (before, decisions) = changes(m, decided, State::Pending, None, now);
    if decisions.is_empty() {
        m.status = Some(Status::Refused(Refusal::NothingToClear));
        return Vec::new();
    }
    decision_write(entry, before, decisions, false, m.edit_gen)
}

/// Decisions that put back what the last decision of this session changed.
fn undo(m: &mut Review, now: Timestamp) -> Vec<Effect> {
    let Some(step) = m.undo.last() else {
        m.status = Some(Status::Refused(Refusal::NothingToUndo));
        return Vec::new();
    };
    let mut changes_applied_retime_skip = false;
    let mut changes_retime_skip = false;
    for (id, before) in &step.before {
        if !m
            .run
            .findings
            .iter()
            .any(|f| f.id == *id && f.retime.is_some())
        {
            continue;
        }
        let current = m
            .run
            .decisions
            .get(id)
            .map_or(&[][..], |d| d.retime_skipped.as_slice());
        let restored = before
            .as_ref()
            .map_or(&[][..], |d| d.retime_skipped.as_slice());
        if current != restored {
            changes_retime_skip = true;
            if m.run.applied.contains(id) {
                changes_applied_retime_skip = true;
            }
        }
    }
    if changes_applied_retime_skip {
        m.status = Some(Status::Refused(Refusal::RetimeApplied));
        return Vec::new();
    }
    if changes_retime_skip && m.progress.mutating_apply() {
        m.status = Some(Status::Refused(Refusal::ApplyRunning));
        return Vec::new();
    }
    let decisions = step
        .before
        .iter()
        .map(|(id, before)| {
            let mut restored = before.clone().unwrap_or(Decision {
                finding: *id,
                state: State::Pending,
                edited: None,
                layout: None,
                retime_skipped: Vec::new(),
                at: now,
            });
            restored.at = now;
            restored.finding = *id;
            restored
        })
        .collect();
    let edit_gen = m.edit_gen;
    let (purpose, expected) =
        step.guard
            .as_ref()
            .map_or((WriteFor::Undo { edit_gen }, None), |guard| {
                (
                    WriteFor::UndoLayout {
                        paths: guard.paths.clone(),
                        edit_gen,
                    },
                    Some(guard.expected.iter().cloned().map(Some).collect()),
                )
            });
    vec![Effect::Task(Task::Write {
        purpose,
        decisions,
        expected,
    })]
}

/// A write's result: on success the decisions take effect, and after `Accept`, `Reject`, `Reword`
/// or `Clear` the selection moves on, `Reword`'s edit ended. A failure says so on the line and
/// leaves the rest as it was, `Reword`'s edit open with the words its UI holds. A decision the
/// store found on a replaced finding went to its new one, or nowhere: its file is read back.
#[allow(clippy::too_many_lines)] // the write's every consequence for the view, in order
fn written(
    m: &mut Review,
    purpose: WriteFor,
    decisions: &[Decision],
    result: Result<Vec<Decided>, String>,
) -> Vec<Effect> {
    let guarded_paths = match &purpose {
        WriteFor::Decide { before, .. } if has_layout(before, decisions) => {
            Some(decision_paths(m, decisions))
        }
        WriteFor::UndoLayout { paths, .. } => Some(paths.clone()),
        _ => None,
    };
    let result = match (&purpose, result) {
        (WriteFor::Inherit { path }, Ok(outcomes)) => {
            return inherited(m, path, decisions, &outcomes);
        }
        (_, result) => result,
    };
    let outcomes = match result {
        Ok(outcomes)
            if matches!(purpose, WriteFor::Undo { .. }) && outcomes.contains(&Decided::Changed) =>
        {
            // The approval is another review's, and stands until that review or a decision here
            // takes it away, which undoing would bring back: the step can never be written, and
            // left on top it would be tried again by every later Undo, in the way of the steps
            // under it.
            m.undo.pop();
            line_break_status(
                m,
                "A current line-break approval prevented Undo; that step was dropped",
            );
            return refresh_layout_conflicts(decision_paths(m, decisions));
        }
        Ok(outcomes)
            if guarded_paths.is_some()
                && outcomes
                    .iter()
                    .any(|o| matches!(o, Decided::Changed | Decided::Gone)) =>
        {
            if matches!(purpose, WriteFor::UndoLayout { .. }) {
                // The step's expected findings and decisions are no longer current.
                m.undo.pop();
            }
            line_break_status(
                m,
                format!("The finding or decision changed; {FRESH_LINE_BREAK}"),
            );
            return refresh_layout_conflicts(guarded_paths.into_iter().flatten());
        }
        Ok(outcomes) if outcomes.contains(&Decided::Changed) => {
            return replaced(m, decisions, &outcomes);
        }
        Ok(outcomes) => outcomes,
        Err(e) => {
            m.status = Some(Status::Failed {
                what: Failure::Save,
                error: e,
            });
            return Vec::new();
        }
    };
    let newer_edit = purpose.is_before_current_edit(m);
    let old = m.selected;
    let shown = m.entries();
    for d in decisions {
        m.take_decision(d);
        // A dry run's mark said what apply would do with the decision as it was.
        if m.marks.get(&d.finding).is_some_and(Mark::dry_run) {
            m.marks.remove(&d.finding);
        }
    }
    let n = decisions.len();
    match purpose {
        WriteFor::Decide {
            entry,
            before,
            from_edit,
            ..
        } => {
            if from_edit && !newer_edit {
                m.editing = None;
            }
            let state = decisions[0].state;
            m.status = Some(if state == State::Pending {
                Status::Cleared { findings: n }
            } else {
                // `Accept` means the suggestion as written, so it replaces a rewording; say so,
                // since `Undo` can bring it back.
                let replaced = before
                    .iter()
                    .zip(decisions)
                    .filter(|((_, was), now)| {
                        now.state == State::Accepted
                            && now.edited.is_none()
                            && was.as_ref().is_some_and(|d| d.edited.is_some())
                    })
                    .count();
                // The members a row's decision left alone, decided the other way on their own (or,
                // for an edit, joined the row after it opened).
                let kept: Vec<State> = m
                    .targets(entry)
                    .into_iter()
                    .map(|i| m.state(i))
                    .filter(|&s| s != state)
                    .collect();
                Status::Decided {
                    state,
                    findings: n,
                    replaced,
                    kept: kept.first().map(|&other| Kept {
                        findings: kept.len(),
                        state: other,
                    }),
                }
            });
            m.undo.push(UndoRecord {
                before,
                guard: guarded_paths.map(|paths| UndoGuard {
                    expected: decisions.to_vec(),
                    paths,
                }),
            });
            if !newer_edit {
                advance(m, entry, old, &shown);
            }
        }
        WriteFor::Inherit { .. } => unreachable!(),
        WriteFor::RetimeSkip {
            before,
            cue_index,
            skipped,
            ..
        } => {
            m.status = Some(Status::RetimeSkip { cue_index, skipped });
            m.undo.push(before.into());
        }
        WriteFor::Undo { .. } | WriteFor::UndoLayout { .. } => {
            if let Some(step) = m.undo.pop() {
                retime_undo_guards(&mut m.undo, &step.before, decisions, &outcomes);
            }
            // Name the episodes taken back, since the undone step may be a late join in a file
            // the user is not looking at.
            m.status = Some(Status::Undone {
                findings: n,
                labels: episodes(m, decisions),
            });
            if !newer_edit {
                // Select the row the undone decision was on, if the filter shows it.
                let first = m
                    .run
                    .findings
                    .iter()
                    .position(|f| f.id == decisions[0].finding);
                let at = m.entries().iter().position(|&e| match e {
                    Entry::Row(r) => first.is_some_and(|i| m.rows[r].members.contains(&i)),
                    Entry::Member(..) => false,
                });
                if let Some(at) = at {
                    m.selected = at;
                }
            }
        }
    }
    if newer_edit {
        let at = m
            .editing
            .as_ref()
            .and_then(|edit| m.resolve(&edit.entry))
            .and_then(|e| m.entries().iter().position(|&n| n == e));
        match at {
            Some(at) => m.selected = at,
            None => m.editing = None,
        }
    }
    m.clamp();
    replaced(m, decisions, &outcomes)
}

fn inherited(
    m: &mut Review,
    path: &str,
    decisions: &[Decision],
    outcomes: &[Decided],
) -> Vec<Effect> {
    let old = m.selected;
    let selected = m.selected_entry();
    let mut before = UndoStep::new();
    let mut state = None;
    for (d, outcome) in decisions.iter().zip(outcomes) {
        if *outcome == Decided::Written {
            m.take_decision(d);
            if m.marks.get(&d.finding).is_some_and(Mark::dry_run) {
                m.marks.remove(&d.finding);
            }
            state.get_or_insert(d.state);
            before.push((d.finding, None));
        }
    }
    if let Some(state) = state {
        m.status = Some(Status::Inherited {
            label: m.label(path),
            findings: before.len(),
            state,
        });
        m.undo.push(before.into());
        // Inheritance can hide an entry under the filter. Keep the selection where possible.
        if let Some(at) = m.entries().iter().position(|e| Some(*e) == selected) {
            m.kept_from = Some(old);
            m.selected = at;
        }
        m.clamp();
        m.end_hidden_edit(m.label(path));
    }
    if outcomes.iter().any(|o| *o != Decided::Written) {
        return refresh_layout_conflicts([path.to_string()]);
    }
    Vec::new()
}

fn decision_paths(m: &Review, decisions: &[Decision]) -> Vec<String> {
    let mut seen = HashSet::new();
    decisions
        .iter()
        .filter_map(|d| {
            m.run
                .findings
                .iter()
                .find(|f| f.id == d.finding)
                .map(|f| &f.file)
        })
        .filter(|path| seen.insert(*path))
        .cloned()
        .collect()
}

fn refresh_layout_conflicts(paths: impl IntoIterator<Item = String>) -> Vec<Effect> {
    paths
        .into_iter()
        .map(|path| Effect::Task(Task::ReadBackAfterLayoutConflict(path)))
        .collect()
}

fn retime_undo_guards(
    undo: &mut [UndoRecord],
    before: &UndoStep,
    restored: &[Decision],
    outcomes: &[Decided],
) {
    // Undo writes a new decision. Only a guard for the exact snapshot just restored may
    // follow that write; a guard already invalidated by an outside decision must stay so.
    for (((_, prior), decision), outcome) in before.iter().zip(restored).zip(outcomes) {
        if *outcome != Decided::Written {
            continue;
        }
        for guard in undo.iter_mut().filter_map(|step| step.guard.as_mut()) {
            for expected in &mut guard.expected {
                if prior.as_ref() == Some(expected) {
                    expected.at = decision.at;
                }
            }
        }
    }
}

/// Read back files whose findings or decisions changed while review had them open.
fn replaced(m: &mut Review, decisions: &[Decision], outcomes: &[Decided]) -> Vec<Effect> {
    let mut files: Vec<String> = Vec::new();
    let mut gone = false;
    for (d, outcome) in decisions.iter().zip(outcomes) {
        if *outcome == Decided::Written {
            continue;
        }
        gone |= *outcome == Decided::Gone;
        if let Some(f) = m.run.findings.iter().find(|f| f.id == d.finding)
            && !files.contains(&f.file)
        {
            files.push(f.file.clone());
        }
    }
    let Some(first) = files.first() else {
        return Vec::new();
    };
    m.status = Some(if outcomes.contains(&Decided::Changed) {
        Status::Failed {
            what: Failure::Save,
            error: "the current decision changed".into(),
        }
    } else {
        Status::Replaced {
            label: m.label(first),
            gone,
        }
    });
    files
        .into_iter()
        .map(|p| Effect::Task(Task::ReadBack(p)))
        .collect()
}

/// The episode labels of the files the decisions are on, each once, in order of first appearance.
fn episodes(m: &Review, decisions: &[Decision]) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for d in decisions {
        let file = m
            .run
            .findings
            .iter()
            .find(|f| f.id == d.finding)
            .map(|f| f.file.clone())
            .unwrap_or_default();
        let name = m.label(&file);
        if !names.contains(&name) {
            names.push(name);
        }
    }
    names
}

/// After a decision on `decided`, which was at `old` in `shown` (the list before it): select the
/// first entry after it that is still shown and has a pending finding, passing over a decided
/// row's members. Under a filter of accepted or rejected findings, where nothing shown is
/// pending, the first one still shown. The decided entry may be gone, and with it more than
/// itself: the last shown member of a group takes the group's row along.
fn advance(m: &mut Review, decided: Entry, old: usize, shown: &[Entry]) {
    let now = m.entries();
    let to_do = matches!(m.filter, Filter::All | Filter::Only(State::Pending));
    let next = shown
        .iter()
        .skip(old + 1)
        .filter(|e| {
            !(matches!(decided, Entry::Row(_))
                && matches!(e, Entry::Member(r, _) if *r == decided.row()))
        })
        .filter(|&&e| !to_do || m.has_pending(e))
        .find_map(|e| now.iter().position(|n| n == e));
    m.selected = match next {
        Some(i) => i,
        // Nothing after it: stay on it if it is still there, else on the last entry.
        None => now
            .iter()
            .position(|&e| e == decided)
            .unwrap_or(now.len().saturating_sub(1)),
    };
}

/// The list under `filter`.
fn set_filter(m: &mut Review, filter: Filter) {
    let focus = m.focus();
    m.filter = filter;
    // Stay on the same finding's row when it is still shown.
    let entries = m.entries();
    m.selected = focus
        .and_then(|i| {
            entries
                .iter()
                .position(|&e| matches!(e, Entry::Row(r) if m.rows[r].members.contains(&i)))
        })
        .unwrap_or(0);
}

/// `Toggle`: expand a group into its members, or collapse it (from the row or from a member).
fn toggle(m: &mut Review) {
    match m.selected_entry() {
        Some(Entry::Row(r)) if m.rows[r].members.len() > 1 => {
            if !m.expanded.remove(&r) {
                m.expanded.insert(r);
            }
        }
        Some(Entry::Member(r, _)) => {
            m.expanded.remove(&r);
            if let Some(at) = m.entries().iter().position(|&e| e == Entry::Row(r)) {
                m.selected = at;
            }
        }
        _ => {}
    }
}

/// `ToggleEntry`: select `key`'s entry and expand or collapse it in one step.
fn toggle_entry(m: &mut Review, key: &EntryKey) {
    match shown_at(m, key) {
        Some((at, _)) => {
            m.selected = at;
            toggle(m);
        }
        None => m.status = Some(Status::Refused(Refusal::SelectionStays)),
    }
}

fn normalize_find_text(s: &str) -> String {
    s.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

/// `Find`: select the next (or with `back`, previous) shown entry matching `query`, wrapping
/// around `m.selected` (checking `m.selected` last). Empty/whitespace queries are no-ops.
fn find_entry(m: &mut Review, query: &str, back: bool) {
    let needle = normalize_find_text(query);
    if needle.is_empty() {
        return;
    }
    m.find_seq += 1;
    let seq = m.find_seq;
    let entries = m.entries();
    let len = entries.len();
    if len > 0 {
        let cur = m.selected.min(len - 1);
        let matched = (1..=len)
            .map(|offset| {
                if back {
                    (cur + len - offset) % len
                } else {
                    (cur + offset) % len
                }
            })
            .find(|&row| {
                let Some(first) = m.targets(entries[row]).first().copied() else {
                    return false;
                };
                let f = m.finding(first);
                let label = m.label(&f.file);
                [
                    f.original.as_str(),
                    m.wording(first),
                    label.as_str(),
                    f.reason.as_str(),
                ]
                .into_iter()
                .any(|field| normalize_find_text(field).contains(&needle))
            });
        if let Some(row) = matched {
            m.selected = row;
            m.last_find = Some(FindOutcome { seq, matched: true });
            return;
        }
    }
    m.last_find = Some(FindOutcome {
        seq,
        matched: false,
    });
}

fn next_file(m: &mut Review) {
    let entries = m.entries();
    let Some(current) = entries.get(m.selected).and_then(|&e| m.file_of(e)) else {
        return;
    };
    match (m.selected + 1..entries.len()).find(|&i| m.file_of(entries[i]) != Some(current)) {
        Some(i) => m.selected = i,
        None => m.status = Some(Status::Refused(Refusal::LastFile)),
    }
}

fn previous_file(m: &mut Review) {
    let entries = m.entries();
    let file = |i: usize| m.file_of(entries[i]);
    let Some(current) = entries.get(m.selected).and_then(|&e| m.file_of(e)) else {
        return;
    };
    // The nearest entry of another file, then the first entry of that file's run of entries.
    let Some(mut i) = (0..m.selected).rev().find(|&i| file(i) != Some(current)) else {
        m.status = Some(Status::Refused(Refusal::FirstFile));
        return;
    };
    let previous = file(i);
    while i > 0 && file(i - 1) == previous {
        i -= 1;
    }
    m.selected = i;
}

/// `Play`'s open of the focused finding's moment, and a follow's ([`follow`]), which writes no
/// `Opening` over a message it keeps (`follow_keeps`). A follow comes only for a moment to open
/// ([`wake`]), so a finding with nothing to open is the person's press, which says why.
fn open(m: &mut Review, existing_only: bool) -> Vec<Effect> {
    let Some(i) = m.focus() else {
        return cancel_pending_open(m);
    };
    // Whether mpv plays once there is the player's to keep, from mpv's own state, a pause made in
    // mpv's window among it, so the moment carries none; only the user's own Space during this
    // open (`held`) has the Open say play.
    let Some((moment, at_ms)) = moment_of(m, i) else {
        m.status = Some(Status::Refused(Refusal::NothingToOpen));
        return cancel_pending_open(m);
    };
    open_moment(m, moment, at_ms, existing_only)
}

/// `PlayRetimeCue`: open or seek mpv to a specific cue of the focused ASR retime finding, using
/// `old_start_ms` when skipped or `new_start_ms` when active.
fn play_retime_cue(m: &mut Review, cue_index: usize) -> Vec<Effect> {
    let Some(i) = m.focus() else {
        return cancel_pending_open(m);
    };
    let f = m.finding(i);
    let Some(r) = f.retime.as_deref() else {
        m.status = Some(Status::Refused(Refusal::SelectionStays));
        return cancel_pending_open(m);
    };
    let Some(cue) = r.cues.get(cue_index) else {
        m.status = Some(Status::Refused(Refusal::SelectionStays));
        return cancel_pending_open(m);
    };
    let skipped = m
        .run
        .decisions
        .get(&f.id)
        .is_some_and(|d| d.retime_skipped.contains(&cue_index));
    let at_ms = if skipped {
        cue.old_start_ms
    } else {
        cue.new_start_ms
    };
    let sid = list::track_of(&m.run, f, r.track).map(|t| t.sid);
    let moment = Moment {
        file: f.file.clone(),
        start_us: player::line_start_us(at_ms).max(0),
        sid,
        aid: None,
    };
    open_moment(m, moment, at_ms, false)
}

/// Drop any pending file-check wait and held Space when a newer open press opens nothing.
fn cancel_pending_open(m: &mut Review) -> Vec<Effect> {
    // The newest press wins even when it opens nothing: the user has moved past the older one. A
    // Space held for the older one's video is for this one's, when it waits; with nothing to wait
    // for, it would act after its wait had ended ([`Review::held`]).
    let waited = m.stamping.take().is_some();
    m.open_check = None;
    m.held = false;
    opens_nothing(m, waited)
}

/// Shared open transition used by [`open`] (`Action::Play`) and [`play_retime_cue`]
/// (`Action::PlayRetimeCue`).
fn open_moment(m: &mut Review, moment: Moment, at_ms: i64, existing_only: bool) -> Vec<Effect> {
    let _ = m.stamping.take();
    let previous_check = m.open_check.take();
    if !existing_only {
        // Explicit playback supersedes any pending follow timer so it cannot snap back.
        m.follow_due = None;
    }
    // A video opened anew has shown nothing yet ([`Review::shown`]).
    if !m.video_open {
        m.shown = false;
    }
    m.video_open = true;
    // A UI shows the video loading from `stamping` on, so a message a follow keeps can stay.
    if m.follow_keeps.is_none() {
        m.status = Some(Status::Opening {
            label: m.label(&moment.file),
            at_ms,
            play: m.held,
        });
    }
    m.open_check = Some(OpenCheck {
        existing_only,
        // A superseded check never reached the player, even if it was explicit.
        previous: previous_check.map_or_else(
            || {
                (
                    m.opened_for.clone(),
                    m.opened_entry.clone(),
                    m.opened_for_finding,
                )
            },
            |check| check.previous,
        ),
    });
    m.opened_for = Some(moment.clone());
    m.opened_entry = m.selected_key();
    m.opened_for_finding = m.focus().map(|j| m.finding(j).id);
    m.stamping = Some(moment.clone());
    vec![Effect::Task(Task::Stamp(moment))]
}

/// `ToggleRetimeSkip`: toggle `cue_index` in the focused ASR retime finding's `retime_skipped`,
/// refusing locked (applied), mutating-apply, out-of-range, or order-conflicting toggles.
fn toggle_retime_skip(m: &mut Review, cue_index: usize, now: Timestamp) -> Vec<Effect> {
    let Some(i) = m.focus() else {
        return Vec::new();
    };
    let f = m.finding(i);
    let Some(retime) = f.retime.as_deref() else {
        m.status = Some(Status::Refused(Refusal::SelectionStays));
        return Vec::new();
    };
    if m.run.applied.contains(&f.id) {
        m.status = Some(Status::Refused(Refusal::RetimeApplied));
        return Vec::new();
    }
    if m.progress.mutating_apply() {
        m.status = Some(Status::Refused(Refusal::ApplyRunning));
        return Vec::new();
    }
    if cue_index >= retime.cues.len() {
        m.status = Some(Status::Refused(Refusal::SelectionStays));
        return Vec::new();
    }
    let id = f.id;
    let current = m.run.decisions.get(&id);
    let mut next_skipped = current
        .map(|d| d.retime_skipped.clone())
        .unwrap_or_default();
    let skipped = if next_skipped.contains(&cue_index) {
        next_skipped.retain(|&idx| idx != cue_index);
        false
    } else {
        next_skipped.push(cue_index);
        true
    };
    next_skipped.sort_unstable();
    next_skipped.dedup();
    let placed = retime.placed_cues();
    if let Err(conflict) =
        crate::asr::place::resolve_with_skips_on_grid(&placed, &next_skipped, retime.grid())
    {
        m.status = Some(Status::Refused(Refusal::RetimeSkipConflict {
            reason: conflict.reason,
        }));
        return Vec::new();
    }
    let decision = Decision {
        finding: id,
        state: current.map_or(State::Pending, |d| d.state),
        edited: current.and_then(|d| d.edited.clone()),
        layout: current.and_then(|d| d.layout.clone()),
        retime_skipped: next_skipped,
        at: now,
    };
    vec![Effect::Task(Task::Write {
        purpose: WriteFor::RetimeSkip {
            before: vec![(id, current.cloned())],
            cue_index,
            skipped,
            edit_gen: m.edit_gen,
        },
        decisions: vec![decision],
        expected: None,
    })]
}

/// The moment `Play` opens for finding `i`, as Show in Video opens it, and the time the line's
/// words give it; none for a timing finding with no line of its track to open. `open` and the
/// follow of the selection both go by it, so that the moment the video was opened for
/// ([`Review::opened_for`]) is the one a follow compares the selection's with.
fn moment_of(m: &Review, i: usize) -> Option<(Moment, i64)> {
    let f = m.finding(i);
    // A timing finding with a frame that shows its error opens on that frame, sought at the
    // frame's own time: worked out from the frame rate for the frame before a cut, it can be a
    // millisecond off the time the file stores, either way, which the 5 ms that mpv shows a frame
    // from before its target takes in, and a line's 4.5 ms past would not. One with no such frame
    // opens on its first moved line, which, like any line, opens on its first frame.
    let (at_ms, start_us, sid) = if let Some(at) = list::timing_moment(&m.run, f) {
        let start_us = if at.on_frame {
            at.at_ms.saturating_mul(1000)
        } else {
            player::line_start_us(at.at_ms)
        };
        (at.at_ms, start_us, at.sid)
    } else if f.timing.is_some() {
        return None;
    } else if let Some(at) = super::detail::retime_default_moment(&m.run, f) {
        (at.at_ms, player::line_start_us(at.at_ms), at.sid)
    } else if f.retime.is_some() {
        return None;
    } else {
        let (at, sid) = list::line_moment(&m.run, f);
        (at, player::line_start_us(at), sid)
    };
    let moment = Moment {
        file: f.file.clone(),
        start_us: start_us.max(0),
        sid,
        aid: None,
    };
    Some((moment, at_ms))
}

/// The selection's moment: its focused finding's ([`moment_of`]), none with nothing selected or
/// nothing to open.
fn selection_moment(m: &Review) -> Option<Moment> {
    m.focus()
        .and_then(|i| moment_of(m, i))
        .map(|(moment, _)| moment)
}

/// Whether `moment` belongs to finding `i`: its default [`moment_of`], or for an ASR retime
/// finding opened directly (`opened_for_finding == Some(f.id)`) any cue start (`old_start_ms` or
/// `new_start_ms`) on its file and track `sid`.
fn moment_belongs_to_finding(m: &Review, i: usize, moment: &Moment) -> bool {
    if moment_of(m, i).is_some_and(|(default, _)| default == *moment) {
        return true;
    }
    let f = m.finding(i);
    if m.opened_for_finding != Some(f.id) {
        return false;
    }
    let Some(r) = f.retime.as_deref() else {
        return false;
    };
    if moment.file != f.file {
        return false;
    }
    let sid = list::track_of(&m.run, f, r.track).map(|t| t.sid);
    if moment.sid != sid {
        return false;
    }
    r.cues.iter().any(|c| {
        player::line_start_us(c.new_start_ms).max(0) == moment.start_us
            || player::line_start_us(c.old_start_ms).max(0) == moment.start_us
    })
}

/// Whether the video is already opened for the currently focused finding.
fn opened_for_selection(m: &Review) -> bool {
    let Some(i) = m.focus() else {
        return false;
    };
    m.opened_for
        .as_ref()
        .is_some_and(|opened| moment_belongs_to_finding(m, i, opened))
}

/// Where the list shows the row the video was opened for ([`Review::opened_entry`]), while a
/// video is open: its index among the entries, or for a member of a collapsed row, its row's, as
/// `select` finds a key. Only an entry whose focused finding opens the moment the video was opened
/// for counts: a collapsed row opens its first shown member's moment, and selected while the video
/// plays another member's episode, it would have the video follow there. None with no video open,
/// or where the list does not show it.
pub fn video_row(m: &Review) -> Option<usize> {
    if !m.video_open {
        return None;
    }
    let (at, entry) = shown_at(m, m.opened_entry.as_ref()?)?;
    let focus = m.targets(entry).first().copied()?;
    m.opened_for
        .as_ref()
        .is_some_and(|opened| moment_belongs_to_finding(m, focus, opened))
        .then_some(at)
}

/// The player's word on an Open: where it left mpv, or why it did not open. A follow's open leaves
/// the message it keeps on the line, while the line still shows it ([`Review::follow_keeps`]). A
/// follow that finds no video ends it quietly, putting back a message displaced by the wait. A
/// failure while a newer press waits for its file's check is an older open's, which leaves the
/// video open and the line to the newer one. A word that comes while a close is unanswered is of
/// an Open sent before it ([`Review::closes_unanswered`]), whose file the close stops, and a
/// failure then leaves an Open sent since to its own word. Any other word is taken as that of the
/// Open still out, as the player's words do not name the Open they answer
/// ([`Review::open_pending`]).
fn opened(m: &mut Review, result: Result<Opened, PlayerError>, quiet: bool) {
    m.pause_sent = false;
    // Of an Open sent before the close, which put the flag down: one sent since may still be out.
    let before_close = m.closes_unanswered > 0;
    if !before_close {
        m.open_pending = false;
    }
    match result {
        Ok(_) if before_close => {}
        Ok(Opened { paused }) => {
            // mpv has a file review opened, whatever ended the video since that Open went out: an
            // older Open's failure, or the player failing on a load it had said opened.
            m.video_open = true;
            m.shown = true;
            m.heard_paused = paused;
            if m.follow_keeps.is_none() || m.status != m.follow_keeps {
                m.status = Some(Status::Opened { paused });
            }
        }
        Err(e) => {
            // Even with a newer press waiting: its Open then loads, rather than seek in a file
            // whose load failed.
            m.loaded = None;
            // Said of the player before the open still under way (its check waiting, or its Open
            // sent since an unanswered close), which is the person's video and has its own answer
            // to come.
            if m.stamping.is_some() || m.open_pending {
                return;
            }
            // mpv's "nothing open" is its own word that it shows none. Any other failure leaves a
            // video that has shown on screen ([`Review::video_open`]).
            if matches!(e, PlayerError::NotOpen | PlayerError::NoFile) || !m.shown {
                end_video(m);
            }
            if quiet {
                let kept = m.follow_keeps.take();
                if matches!(
                    m.status,
                    Some(Status::Opening { .. } | Status::NotAnswering { .. })
                ) {
                    m.status = kept;
                }
            } else {
                m.status = Some(player_status(m, Asked::Open, e));
            }
        }
    }
}

/// The player's word on a playback: where mpv is now, or why it could not get there. Its "nothing
/// open" to the person's Space ([`Review::pause_sent`]) is that press finding no video: it opens
/// the focused finding to play, as a Space does with none open, but under a question or an edit,
/// where it is said, as for a seek. While an open review sent is under way, as far as review can
/// tell ([`Review::open_pending`]), a "nothing open" changes nothing.
fn played(m: &mut Review, result: Result<PlayState, PlayerError>) -> Vec<Effect> {
    let pause = std::mem::take(&mut m.pause_sent);
    match result {
        Ok(p) => {
            m.heard_paused = p.paused;
            m.status = Some(Status::Played(p));
        }
        Err(e @ (PlayerError::NotOpen | PlayerError::NoFile)) => {
            // Said of the player before the open under way (its check waiting, or its Open out,
            // [`Review::open_pending`]), which has its own answer to come.
            if m.stamping.is_some() || m.open_pending {
                return Vec::new();
            }
            end_video(m);
            m.loaded = None;
            // A question or an edit opened since the press holds it, as it holds a follow: the
            // person is answering or typing, and an open would act behind them.
            if pause && !m.question_or_edit_open() {
                m.held = true;
                return open(m, false);
            }
            m.status = Some(player_status(m, Asked::Playback, e));
        }
        Err(e) => m.status = Some(player_status(m, Asked::Playback, e)),
    }
    Vec::new()
}

/// What review knows of the video once mpv shows nothing ([`Review::video_open`]).
fn end_video(m: &mut Review) {
    m.video_open = false;
    m.shown = false;
}

/// A press or deferred follow that opens nothing. If it ended a wait with nothing showing and no
/// Open still out as far as [`Review::open_pending`] can tell, the wait was all of the video: mpv
/// shows nothing, so no video is open ([`Review::video_open`]). The line is left as
/// it is, as no caller comes here with a wait's words, `Opening` or `NotAnswering`, still on it:
/// `perform` clears the line for `Play` before it opens, and a press during a wait never opens, as
/// a video waiting on its check is open ([`Review::stamping`] is set only with
/// [`Review::video_open`]), so the press is held or goes to the player; a follow and the off-mode
/// switch open only where there is a moment to open. So a press that ends a wait and opens nothing
/// leaves no word that one waits; a caller that kept the line would leave them there.
fn opens_nothing(m: &mut Review, waited: bool) -> Vec<Effect> {
    if waited && !m.shown && !m.open_pending {
        end_video(m);
    }
    Vec::new()
}

/// A follow of the selection, come due ([`wake`]): under a question, or while an edit is open,
/// nothing. Otherwise `Play`'s open, keeping the message on the line (`follow_keeps`), but for the
/// video's own words, which speak of the moment it is leaving.
fn follow(m: &mut Review) -> Vec<Effect> {
    if m.question_or_edit_open() {
        return Vec::new();
    }
    m.follow_keeps = m.status.clone().filter(|s| !of_the_video(s));
    open(m, true)
}

/// Whether the video follows the selection now: the UI's setting is on, and a video is open.
fn follows(m: &Review) -> bool {
    m.following == Some(true) && m.video_open
}

/// `SetFollowing`: the UI's setting. Turned on while the video shows another moment than the
/// selection's, a follow is due at once: the video comes to where it would be had it followed all
/// along. Turned off, none is due.
fn set_following(m: &mut Review, on: bool, now: Timestamp) {
    m.following = Some(on);
    if !on {
        m.follow_due = None;
    } else if m.video_open && selection_moment(m).is_some() && !opened_for_selection(m) {
        m.follow_due = Some(now);
    }
}

/// `Wake`: a follow come due ([`Review::wake`]) opens the selection's moment ([`follow`]), unless
/// the video was last opened for it ([`Review::opened_for`]). With nothing selected, or a finding
/// with nothing to open, there is no moment to show: the follow is dropped and leaves any open
/// under way to land, the person's Show in Video, whose check's answer still opens the row they
/// asked for, or an earlier follow's, of a row the selection rested on. Either row was asked for or
/// rested on, so the video ends as it would have had that open landed before the move, and a move
/// onto such a row leaves the video where it is. Under a question or an edit, before its time, or
/// with none due, nothing; a follow held by a question or an edit stays due.
fn wake(m: &mut Review, now: Timestamp) -> Vec<Effect> {
    if m.wake().is_none_or(|due| now < due) {
        return Vec::new();
    }
    m.follow_due = None;
    match selection_moment(m) {
        Some(_) if !opened_for_selection(m) => follow(m),
        _ => Vec::new(),
    }
}

/// What review was before an input, for [`settle`] to compare the input's outcome with.
struct Before {
    /// Whether the video followed the selection ([`follows`]).
    followed: bool,
    /// The selection's moment ([`selection_moment`]), read only while the video followed, as it
    /// walks the list.
    moment: Option<Moment>,
    /// Whether a question or an edit was open.
    held: bool,
}

impl Before {
    fn of(m: &Review) -> Before {
        let followed = follows(m);
        Before {
            followed,
            moment: if followed { selection_moment(m) } else { None },
            held: m.question_or_edit_open(),
        }
    }
}

/// When the follow of the selection comes due, once an input is done, while the video follows
/// ([`follows`]): a settle from now when the selection's moment differs from the one before the
/// input, should the video have followed then. And a settle from now when a question or an edit,
/// open before it, no longer is, with a follow due that it held: the end of an edit often moves
/// the selection on, through its write, which comes after, and the settle lets that move land
/// first, so that only the row it lands on opens. While the video does not follow, none is due.
fn settle(m: &mut Review, before: &Before, now: Timestamp) {
    if !follows(m) {
        m.follow_due = None;
        return;
    }
    let let_go = before.held && !m.question_or_edit_open() && m.follow_due.is_some();
    let moved = before.followed && before.moment != selection_moment(m);
    if let_go || moved {
        m.follow_due = Some(now + FOLLOW_SETTLE);
    }
}

/// Whether `status` is the video's own word: what an open, a playback or a close said, or that the
/// player could not do it. Each kind is named, so that a new one has to say.
fn of_the_video(status: &Status) -> bool {
    match status {
        Status::Opening { .. }
        | Status::NotAnswering { .. }
        | Status::StoppedWaiting { .. }
        | Status::Opened { .. }
        | Status::Played(_)
        | Status::Closed
        | Status::NotOpen { .. }
        | Status::NoFile
        | Status::StillOpening
        | Status::CouldNotOpen { .. }
        | Status::NoAnswer
        | Status::HungUp
        | Status::NoVideo => true,
        Status::Failed { what, .. } => match what {
            Failure::Mpv | Failure::Player => true,
            Failure::Save
            | Failure::Switch
            | Failure::ReadBack { .. }
            | Failure::Recheck
            | Failure::Scan
            | Failure::Apply => false,
        },
        Status::Refused(refusal) => match refusal {
            Refusal::FileMissing { .. } | Refusal::NothingToOpen => true,
            Refusal::SelectionStays
            | Refusal::NotInView { .. }
            | Refusal::TimingFix
            | Refusal::RetimeApplied
            | Refusal::RetimeSkipConflict { .. }
            | Refusal::EmptyWording
            | Refusal::EditOutOfDate
            | Refusal::Already { .. }
            | Refusal::NothingToClear
            | Refusal::NothingToUndo
            | Refusal::LastFile
            | Refusal::FirstFile
            | Refusal::ScanRunning
            | Refusal::ApplyRunning
            | Refusal::AlreadyApplying
            | Refusal::NoAcceptedFixes
            | Refusal::BeingChecked { .. }
            | Refusal::NoFindingsShown { .. } => false,
        },
        Status::LineBreak { .. }
        | Status::Decided { .. }
        | Status::Cleared { .. }
        | Status::RetimeSkip { .. }
        | Status::Undone { .. }
        | Status::Inherited { .. }
        | Status::Replaced { .. }
        | Status::EditEnded { .. }
        | Status::QueuedAgain { .. }
        | Status::CheckingAgain { .. }
        | Status::NoSuchFile { .. }
        | Status::OpeningView
        | Status::ScanNothing { .. }
        | Status::ScanCancelled
        | Status::ApplyCancelled
        | Status::Following { .. }
        | Status::Warned { .. } => false,
    }
}

/// A press of Play/Pause (a Space). With following off, a press that may open, on a video paused
/// (by the UI's word, else by what review last heard, [`Review::heard_paused`]) and last opened for
/// another moment than the selection's ([`Review::opened_for`]), opens the selection's moment as
/// `Play`'s open does, with the press held so that it lands playing: moves left the video where it
/// was, and Play is asked of the row selected. That comes before any wait: an open still waiting on
/// its check is then of a row the person has left, and holding the press for it would land that row
/// playing. On a playing video the press only pauses. During an edit there is no switch, and the
/// press goes by the rules below: the video stays where it is while the person types, as no follow
/// comes then either. Otherwise, while `Play` waits for its file's check, with no file of review's
/// in the player for it to toggle, or only one a close not yet answered stops, the press is held
/// for the arriving video ([`Review::held`]). While the wait holds a press, the next undoes it,
/// whatever the player has loaded, as after the off-mode switch: the button then says the video
/// will land playing, and a press sent to the player would toggle the video being left while the
/// switch still landed playing. The line says which, as the press's `Opening` with `play`. With no
/// video open ([`Review::video_open`]) it is `Play`'s open with the press held, so that it lands
/// playing: the player would only say that nothing is open. Where it may not open, it then does
/// nothing and says nothing. Any other press goes to the player. One sent while the line says the
/// video will play, after the Open has gone out with `play`, toggles the video as it lands, so the
/// line stops promising it.
///
/// A press that may not open, the window's press on its greyed episode view, is on the video that
/// plays: before any of that, with a video open, it selects the row the video was opened for, where
/// the list shows it ([`video_row`]). Not during an edit, which a move would end, dropping the
/// words typed. The move is the person's own: `settle` takes it as any move, so a follow it makes
/// due finds the video on the row selected.
fn play_pause(m: &mut Review, shows_play: Option<bool>, may_open: bool) -> Vec<Effect> {
    if !may_open
        && !m.question_or_edit_open()
        && let Some(row) = video_row(m)
    {
        m.selected = row;
    }
    if m.following == Some(false)
        && m.video_open
        && may_open
        && !m.question_or_edit_open()
        && shows_play.unwrap_or(m.heard_paused)
        && selection_moment(m).is_some()
        && !opened_for_selection(m)
    {
        m.held = true;
        return open(m, false);
    }
    if (m.loaded.is_none() || m.closes_unanswered > 0 || m.held)
        && let Some(moment) = &m.stamping
    {
        let (label, at_ms) = (m.label(&moment.file), player::start_ms(moment.start_us));
        m.held = !m.held;
        m.status = Some(Status::Opening {
            label,
            at_ms,
            play: m.held,
        });
        return Vec::new();
    }
    if !m.video_open {
        if !may_open {
            return Vec::new();
        }
        m.held = true;
        return open(m, false);
    }
    if let Some(Status::Opening { play, .. }) = &mut m.status {
        *play = false;
    }
    m.pause_sent = may_open;
    vec![Effect::Player(PlayerCommand::Playback(Playback::Pause))]
}

/// A `Playback` key. `Playback::Pause` is the press of Play/Pause with no word of the UI's own,
/// which may open ([`play_pause`]), so that the terminal's Space and the window's button go by one
/// rule. Seeks and frame steps go to the player, never held, nor opening anything: they mean a
/// place in a video already shown.
fn playback(m: &mut Review, p: Playback) -> Vec<Effect> {
    if p == Playback::Pause {
        return play_pause(m, None, true);
    }
    m.pause_sent = false;
    vec![Effect::Player(PlayerCommand::Playback(p))]
}

/// `Play`'s file check, and review's word to the player: a seek when review last had it load this
/// file, unchanged on disk since, else a load. The player checks the seek against what its mpv
/// has open, so a load forgotten too soon costs a reload, never a wrong frame. Only the answer for
/// the press review waits for acts ([`Review::stamping`]): an older press's, or one `ClosePlayer`
/// let go, would open a moment the user has left. The answer brings the file's note up to date,
/// whatever the view's check said when it opened: it is the newest look at the file. A file that
/// is not there (whose size and mtime cannot be read) is not opened: mpv could not read it either,
/// and the terminal's player, which does not wait for a load to land, would say it opened. The
/// next `Play` checks it again, so that a file on a share that came back opens.
fn stamped(
    m: &mut Review,
    moment: Moment,
    stamp: Option<(u64, Timestamp)>,
    now: Timestamp,
) -> Vec<Effect> {
    if m.stamping.as_ref() != Some(&moment) {
        return Vec::new();
    }
    m.stamping = None;
    let check = m.open_check.take();
    let existing_only = check.as_ref().is_some_and(|check| check.existing_only);
    // The wait the Space was held in ends here, whatever the answer.
    let play = std::mem::take(&mut m.held);
    match note_for(&m.run, &moment.file, stamp) {
        Some(note) => m.notes.insert(moment.file.clone(), note),
        None => m.notes.remove(&moment.file),
    };
    m.fresh.insert(moment.file.clone());
    if m.question_or_edit_open()
        && let Some(OpenCheck {
            existing_only: true,
            previous,
        }) = check
    {
        // The modal may have arrived during the check. Let its dismissal settle the selection
        // again, without treating the unsent open as a move of the video.
        (m.opened_for, m.opened_entry, m.opened_for_finding) = previous;
        m.follow_due.get_or_insert(now);
        let kept = m.follow_keeps.take();
        if matches!(
            m.status,
            Some(Status::Opening { .. } | Status::NotAnswering { .. })
        ) {
            m.status = kept;
        }
        return opens_nothing(m, true);
    }
    // The share has answered for this press, so its words that it has not would otherwise stay
    // through mpv's whole load; any other status was set since and is newer.
    if matches!(m.status, Some(Status::NotAnswering { .. })) {
        m.status = Some(Status::Opening {
            label: m.label(&moment.file),
            at_ms: player::start_ms(moment.start_us),
            play,
        });
    }
    let Some(stamp) = stamp else {
        // Whatever comes back at this path is loaded anew. Another file's load stays: nothing went
        // to the player, which still has that file, so a Space during the next check toggles the
        // video that shows rather than being held for the next one.
        if m.loaded.as_ref().map(|(file, _)| file) == Some(&moment.file) {
            m.loaded = None;
        }
        if !m.shown {
            end_video(m);
        }
        m.status = Some(Status::Refused(Refusal::FileMissing { path: moment.file }));
        return Vec::new();
    };
    let loaded = Some((moment.file.clone(), stamp));
    let how = if m.loaded == loaded {
        How::Seek
    } else {
        How::Load
    };
    m.loaded = loaded;
    m.open_pending = true;
    vec![Effect::Player(PlayerCommand::Open {
        moment,
        how,
        options: player::load_options(),
        play,
        force_pause: false,
        existing_only,
    })]
}

/// `ClosePlayer`: the player closes what it has open, and a `Play` still waiting for its file's
/// check stops waiting, so that the check's answer, however late, opens nothing, and a Space held
/// for it plays nothing. No video is open from then on: the next Space opens one. The close counts
/// until the player answers it ([`Review::closes_unanswered`]).
fn close_player(m: &mut Review) -> Vec<Effect> {
    m.closes_unanswered += 1;
    let waited = m.stamping.take();
    m.open_check = None;
    m.held = false;
    end_video(m);
    m.pause_sent = false;
    m.open_pending = false;
    m.close_ended_wait = waited.is_some();
    if let Some(moment) = waited {
        m.status = Some(Status::StoppedWaiting {
            label: m.label(&moment.file),
        });
    }
    vec![Effect::Player(PlayerCommand::Close)]
}

/// What went wrong with player command `asked`, as review's message: a file by the list's name for
/// it, an error with text in the words of whoever made it.
fn player_status(m: &Review, asked: Asked, e: PlayerError) -> Status {
    match e {
        PlayerError::NotOpen => Status::NotOpen { asked },
        PlayerError::NoFile => Status::NoFile,
        PlayerError::StillOpening => Status::StillOpening,
        PlayerError::CouldNotOpen { file } => Status::CouldNotOpen {
            label: m.label(&file),
        },
        PlayerError::NoAnswer => Status::NoAnswer,
        PlayerError::HungUp => Status::HungUp,
        PlayerError::NoVideo => Status::NoVideo,
        PlayerError::Mpv(error) => Status::Failed {
            what: Failure::Mpv,
            error,
        },
        PlayerError::Failed(error) => Status::Failed {
            what: Failure::Player,
            error,
        },
    }
}

/// `Quit`: quit; while a job runs, ask first.
fn quit_or_ask(m: &mut Review) {
    if m.progress.busy() {
        m.confirm = Some(Confirm::Quit);
    } else {
        m.should_quit = true;
    }
}

/// `Apply` (or with `dry_run`, a dry run): every accepted fix of the view on screen. Not while a
/// scan runs (apply would contend with its reader for the disks, and findings are still coming) or
/// apply does, nor with nothing accepted. `Apply` asks first; a dry run writes nothing, so it
/// starts at once.
fn apply_busy(m: &mut Review) -> bool {
    let running = if m.progress.running() {
        Refusal::ScanRunning
    } else if m.progress.applying() {
        Refusal::AlreadyApplying
    } else {
        return false;
    };
    m.status = Some(Status::Refused(running));
    true
}

fn apply_key(m: &mut Review, dry_run: bool) -> Vec<Effect> {
    if apply_busy(m) {
        return Vec::new();
    }
    if m.apply_counts().0 == 0 {
        m.status = Some(Status::Refused(Refusal::NoAcceptedFixes));
        return Vec::new();
    }
    if dry_run {
        return start_apply_with(m, apply::Mode::DryRun, m.karaoke);
    }
    // Its counts are the view's shown, and a yes applies that view.
    drop_switch(m);
    m.confirm = Some(Confirm::Apply);
    Vec::new()
}

/// Start apply in `req.mode` for the current view or a background-loaded target.
fn run_apply(m: &mut Review, req: ApplyRequest) -> Vec<Effect> {
    if apply_busy(m) {
        return Vec::new();
    }
    if m.editing.is_some() {
        return Vec::new();
    }
    if matches!(
        &req.mode,
        apply::Mode::TracksOnly(dir) if dir.to_string_lossy().trim().is_empty()
    ) {
        m.status = Some(Status::Failed {
            what: Failure::Apply,
            error: "no output folder selected".into(),
        });
        return Vec::new();
    }
    match req.target {
        ApplyTarget::Current => {
            if !m.has_review {
                m.status = Some(Status::Failed {
                    what: Failure::Apply,
                    error: "no review or folder selected".into(),
                });
                return Vec::new();
            }
            if m.apply_counts().0 == 0 {
                m.status = Some(Status::Refused(Refusal::NoAcceptedFixes));
                return Vec::new();
            }
            start_apply_with(m, req.mode, req.karaoke)
        }
        ApplyTarget::Folder(folder) => {
            if folder.trim().is_empty() {
                m.status = Some(Status::Failed {
                    what: Failure::Apply,
                    error: "no folder selected".into(),
                });
                return Vec::new();
            }
            prepare_apply_target(m, ApplyTarget::Folder(folder), req.mode, req.karaoke)
        }
        ApplyTarget::Paths(paths) => {
            if paths.is_empty() {
                m.status = Some(Status::Failed {
                    what: Failure::Apply,
                    error: "no files or folders selected".into(),
                });
                return Vec::new();
            }
            prepare_apply_target(m, ApplyTarget::Paths(paths), req.mode, req.karaoke)
        }
    }
}

fn prepare_apply_target(
    m: &mut Review,
    target: ApplyTarget,
    mode: apply::Mode,
    karaoke: bool,
) -> Vec<Effect> {
    m.invalidate_line_break();
    drop_switch(m);
    m.await_job_view();
    m.progress.start_preparing_apply(mode.kind());
    vec![Effect::Task(Task::StartApplyTarget {
        target,
        mode,
        karaoke,
    })]
}

/// Apply the worker thread's target-loading outcome in FIFO order with any user cancel request.
fn apply_prepared(m: &mut Review, prepared: ApplyPrepared) -> Vec<Effect> {
    match prepared {
        ApplyPrepared::Run { run, mode, karaoke } => {
            let was_cancelling = m
                .progress
                .apply_preparing
                .as_ref()
                .is_some_and(|p| p.cancelling);
            m.progress.finish_preparing_apply();
            m.switch(run);
            begin_apply_progress(m, &mode, karaoke);
            if was_cancelling && let Some(a) = &mut m.progress.apply {
                a.cancelling = true;
            }
            first_effects(m)
        }
        ApplyPrepared::NoAcceptedFixes(run) => {
            m.progress.finish_preparing_apply();
            m.switch(run);
            m.status = Some(Status::Refused(Refusal::NoAcceptedFixes));
            settle_quit(m, &[]);
            first_effects(m)
        }
        ApplyPrepared::Cancelled => {
            m.progress.finish_preparing_apply();
            m.status = Some(Status::ApplyCancelled);
            settle_quit(m, &[]);
            Vec::new()
        }
        ApplyPrepared::Failed(error) => {
            m.progress.finish_preparing_apply();
            m.status = Some(Status::Failed {
                what: Failure::Apply,
                error,
            });
            settle_quit(m, &[]);
            Vec::new()
        }
    }
}

/// Start a fresh scan in the background if no job or edit is active and paths were chosen. Its
/// view comes when it is prepared: no edit opens until then (`open_editor`).
fn start_scan(m: &mut Review, req: ScanRequest) -> Vec<Effect> {
    if refused_while_a_job_runs(m) {
        return Vec::new();
    }
    if m.editing.is_some() {
        return Vec::new();
    }
    if req.paths.is_empty() {
        m.status = Some(Status::Failed {
            what: Failure::Scan,
            error: "no files or folders selected".into(),
        });
        return Vec::new();
    }
    m.invalidate_line_break();
    drop_switch(m);
    m.await_job_view();
    m.progress.start_preparing();
    vec![Effect::Task(Task::StartScan(req))]
}

/// Apply the worker thread's preparation outcome in FIFO order with any user cancel request.
fn scan_prepared(m: &mut Review, prepared: ScanPrepared) -> Vec<Effect> {
    match prepared {
        ScanPrepared::Scan {
            run,
            job,
            fresh,
            warnings,
        } => {
            let was_cancelling = m.progress.scan_cancelling;
            m.progress.finish_preparing_without_scan();
            m.switch(run);
            m.progress.start(&job.run, job.resume, false);
            m.progress.started_fresh(fresh);
            if was_cancelling {
                m.progress.scan_cancelling = true;
            }
            if let Some(first) = warnings.first() {
                m.status = Some(Status::Warned {
                    first: first.clone(),
                    more: warnings.len() - 1,
                });
            }
            first_effects(m)
        }
        ScanPrepared::Nothing {
            files,
            cached,
            view,
            warnings,
        } => {
            m.progress.finish_preparing_without_scan();
            let effects = match view {
                Some(run) => {
                    m.switch(run);
                    first_effects(m)
                }
                None => Vec::new(),
            };
            m.status = Some(if files == 0 && !warnings.is_empty() {
                Status::Warned {
                    first: warnings[0].clone(),
                    more: warnings.len() - 1,
                }
            } else {
                Status::ScanNothing { files, cached }
            });
            settle_quit(m, &[]);
            effects
        }
        ScanPrepared::Cancelled => {
            m.progress.finish_preparing_without_scan();
            m.status = Some(Status::ScanCancelled);
            settle_quit(m, &[]);
            Vec::new()
        }
        ScanPrepared::Failed(error) => {
            m.progress.finish_preparing_without_scan();
            m.status = Some(Status::Failed {
                what: Failure::Scan,
                error,
            });
            settle_quit(m, &[]);
            Vec::new()
        }
    }
}

/// Request cooperative cancellation when a job is running and not yet cancelling.
fn cancel_job(m: &mut Review) -> Vec<Effect> {
    if m.progress.request_cancel() {
        m.status = None;
        vec![Effect::Task(Task::CancelJob)]
    } else {
        Vec::new()
    }
}

/// The CLI command that finishes or repeats an apply run stopped partway.
fn apply_resume_command(run_name: &str, mode: &apply::Mode, karaoke: bool) -> String {
    // A view's name is its run's, or its paths quoted: `subcheck apply` takes either back.
    let mut resume = format!("subcheck apply {run_name}");
    match mode {
        apply::Mode::Apply { backup, full } => {
            if !backup {
                resume.push_str(" --no-backup");
            } else if *full {
                resume.push_str(" --full");
            }
        }
        apply::Mode::DryRun => resume.push_str(" --dry-run"),
        apply::Mode::TracksOnly(dir) => {
            resume.push_str(" --tracks-only ");
            resume.push_str(&crate::list::shell_quote(&dir.to_string_lossy()));
        }
        apply::Mode::Check { full } => {
            resume.push_str(" --check");
            if *full {
                resume.push_str(" --full");
            }
        }
    }
    if karaoke {
        resume.push_str(" --karaoke");
    }
    resume
}

fn begin_apply_progress(m: &mut Review, mode: &apply::Mode, karaoke: bool) {
    let kind = mode.kind();
    let resume = apply_resume_command(&m.run.name, mode, karaoke);
    let check_hint =
        (kind == apply::ApplyKind::TracksOnly).then(|| apply::check_hint(&m.run.name, karaoke));
    m.progress.start_apply(kind, resume, check_hint);
}

/// Start apply on the view as it stands: decisions made meanwhile count from the next.
/// Running from here, so a `Quit` before its first step still asks.
fn start_apply_with(m: &mut Review, mode: apply::Mode, karaoke: bool) -> Vec<Effect> {
    begin_apply_progress(m, &mode, karaoke);
    drop_switch(m);
    vec![Effect::Task(Task::StartApply {
        run: m.run.clone(),
        mode,
        karaoke,
    })]
}

/// A step of the screen's apply: the files view follows it. A file done marks its findings (outside
/// a dry run, a fix made, or found made, by the store's mark instead), takes the store's new
/// `applied` marks, and its record takes the size and mtime its checks moved to, so the view
/// matches the store. A file that failed marks the findings it was to fix `failed` (`would fail`),
/// but for those the store has as applied: their fix is in the file.
fn applied(m: &mut Review, event: apply::Event) -> Vec<Effect> {
    m.progress.apply_event(&event);
    let kind = m
        .progress
        .apply
        .as_ref()
        .map_or(apply::ApplyKind::Apply, |a| a.kind);
    let dry_run = kind == apply::ApplyKind::DryRun;
    match event {
        apply::Event::Done {
            path,
            outcomes,
            marked,
            restamped,
            ..
        } => {
            if kind == apply::ApplyKind::Apply {
                m.invalidate_line_break_for(&path);
            }
            for (id, outcome) in &outcomes {
                match Mark::of(outcome, kind) {
                    Some(mark) => {
                        m.marks.insert(*id, mark);
                    }
                    None => {
                        m.marks.remove(id);
                    }
                }
            }
            m.run.applied.extend(marked);
            // Every model record for the path takes the new stamp, even if only one check kind
            // moved: only `note_for` reads it, and another view re-reads the store.
            if let Some((size, mtime)) = restamped {
                for r in m.run.files.iter_mut().filter(|r| r.path == path) {
                    r.size = size;
                    r.mtime = mtime;
                }
                // The file is as its records now say. A check of the view's files asked before the
                // remux would compare the size and mtime it had with them.
                m.notes.remove(&path);
                m.fresh.insert(path);
            }
        }
        apply::Event::Failed {
            path,
            error,
            findings,
            ..
        } => {
            if kind == apply::ApplyKind::Apply {
                m.invalidate_line_break_for(&path);
            }
            for id in findings {
                if m.run.applied.contains(&id) {
                    m.marks.remove(&id);
                } else if dry_run {
                    m.marks.insert(id, Mark::WouldFail(error.clone()));
                } else {
                    m.marks.insert(id, Mark::Failed(error.clone()));
                }
            }
        }
        _ => {}
    }
    Vec::new()
}

/// The view `SwitchView`, `OpenView` or `OpenFolder` asked for has been read, or could not be:
/// take it and ask for its files' notes, or say why the screen is as it was. Only the newest
/// switch's answer acts ([`Review::switching`]): an older one's would replace the view the user
/// asked for after it, or say that a view they no longer wait for failed.
fn switched(m: &mut Review, asked: u64, result: Result<Run, String>) -> Vec<Effect> {
    if m.switching != Some(asked) {
        return Vec::new();
    }
    m.switching = None;
    match result {
        Ok(run) => {
            m.switch(run);
            if m.status == Some(Status::OpeningView) {
                m.status = None;
            }
            first_effects(m)
        }
        Err(error) => {
            m.status = Some(Status::Failed {
                what: Failure::Switch,
                error,
            });
            Vec::new()
        }
    }
}

/// Ask for view `to` as the newest switch, and say the view is opening: the one shown stays, and
/// works, until it comes.
fn ask_for_view(m: &mut Review, to: Switch) -> Vec<Effect> {
    let asked = m.ask_switch();
    m.status = Some(Status::OpeningView);
    vec![Effect::Task(Task::Switch { asked, to })]
}

/// `SwitchView`: the other view of the screen's findings. From a run's view, the run's folders;
/// from a paths view, the newest run that named the selected file: the selected entry's (a row's
/// first member's), or in the files view, or with nothing selected in the list, the selected
/// file's. Not while a job runs: its progress belongs to the view it started in.
fn switch_view(m: &mut Review) -> Vec<Effect> {
    if !m.has_review {
        return Vec::new();
    }
    if refused_while_a_job_runs(m) {
        return Vec::new();
    }
    if !m.run.of_paths {
        let name = m.run.name.clone();
        return ask_for_view(m, Switch::FoldersOf(name));
    }
    let in_list = match m.pane {
        Pane::Findings => m.selected_entry().map(|e| {
            let i = match e {
                Entry::Row(r) => m.rows[r].members[0],
                Entry::Member(_, i) => i,
            };
            m.run.findings[i].file.clone()
        }),
        Pane::Files => None,
    };
    let file = in_list.or_else(|| {
        m.progress
            .files
            .get(m.file_selected)
            .map(|f| f.path.clone())
    });
    match file {
        Some(p) => ask_for_view(m, Switch::RunNaming(p)),
        None => Vec::new(),
    }
}

/// The view `words` select, in place of the one shown; not while a job runs, as for `SwitchView`.
fn open_view(m: &mut Review, words: Vec<String>) -> Vec<Effect> {
    if refused_while_a_job_runs(m) {
        return Vec::new();
    }
    ask_for_view(m, Switch::Selector(words))
}

/// The view of `folder`, in place of the one shown; not while a job runs, as for `SwitchView`.
fn open_folder(m: &mut Review, folder: String) -> Vec<Effect> {
    if refused_while_a_job_runs(m) {
        return Vec::new();
    }
    ask_for_view(m, Switch::Folder(folder))
}

/// A job's question has opened, the job has started, or an edit has opened: what a yes does, the
/// job's progress and the edit's text belong to the view shown. A switch under way is dropped, and
/// its late answer with it, as one asked while a job runs is refused; the status no longer says the
/// view is opening.
fn drop_switch(m: &mut Review) {
    m.switching = None;
    if m.status == Some(Status::OpeningView) {
        m.status = None;
    }
}

/// Whether a new view is refused, for a scan or apply that runs: its progress belongs to the view
/// it started in. The status line says which.
fn refused_while_a_job_runs(m: &mut Review) -> bool {
    let running = if m.progress.running() {
        Refusal::ScanRunning
    } else if m.progress.applying() {
        Refusal::ApplyRunning
    } else {
        return false;
    };
    m.status = Some(Status::Refused(running));
    true
}

/// `Recheck` on the selected file: find the run it is checked again into, then ask. A file the scan
/// is checking is being checked already, and one `Recheck` queued is queued already.
fn recheck(m: &mut Review) -> Vec<Effect> {
    if m.progress.scan_cancelling || m.progress.preparing() {
        m.status = Some(Status::Refused(Refusal::ScanRunning));
        return Vec::new();
    }
    // A check would read a file apply may be remuxing or swapping.
    if m.progress.applying() {
        m.status = Some(Status::Refused(Refusal::ApplyRunning));
        return Vec::new();
    }
    let Some(path) = m
        .progress
        .files
        .get(m.file_selected)
        .map(|f| f.path.clone())
    else {
        return Vec::new();
    };
    recheck_path(m, path)
}

/// `RecheckFile` (and `Recheck` after resolving `file_selected`): check `path` again into its
/// run, validating that `path` belongs to the view and is not busy or already queued.
fn recheck_path(m: &mut Review, path: String) -> Vec<Effect> {
    if m.progress.scan_cancelling || m.progress.preparing() {
        m.status = Some(Status::Refused(Refusal::ScanRunning));
        return Vec::new();
    }
    // A check would read a file apply may be remuxing or swapping.
    if m.progress.applying() {
        m.status = Some(Status::Refused(Refusal::ApplyRunning));
        return Vec::new();
    }
    let Some(file) = m.progress.files.iter().find(|f| f.path == path) else {
        m.status = Some(Status::Refused(Refusal::NotInView {
            label: m.label(&path),
        }));
        return Vec::new();
    };
    let queued_again = file.stage == Stage::QueuedAgain;
    let label = m.label(&path);
    if m.progress.checking(&path).is_some() {
        m.status = Some(Status::Refused(Refusal::BeingChecked { label }));
        return Vec::new();
    }
    if queued_again {
        m.status = Some(Status::QueuedAgain { label });
        return Vec::new();
    }
    let run = (!m.run.of_paths).then(|| m.run.name.clone());
    vec![Effect::Task(Task::FindRun { path, run })]
}

/// A yes to checking `path` again into `run`: at once with no scan running, else once it ends.
/// At once, the line says so until the scan starts ([`started`]): the scan's own line comes only
/// then, and a blank meanwhile would read as if the yes had done nothing.
fn again(m: &mut Review, path: String, run: String) -> Vec<Effect> {
    if !m.progress.running() {
        m.status = Some(Status::CheckingAgain {
            label: m.label(&path),
        });
        return vec![Effect::Task(Task::Recheck {
            run,
            paths: vec![path],
        })];
    }
    m.status = Some(Status::QueuedAgain {
        label: m.label(&path),
    });
    m.progress.queue_again(&path, &run);
    Vec::new()
}

/// The run `Recheck` checks a file again into, and its LLM, for the question; or why there is none.
/// The question is `Recheck`'s answer, and clears the line `Recheck` kept, so that a no leaves it
/// blank, not with the message from before `Recheck`.
fn run_found(m: &mut Review, path: String, found: Result<(String, String), String>) -> Vec<Effect> {
    if m.progress.scan_cancelling || m.progress.preparing() {
        m.status = Some(Status::Refused(Refusal::ScanRunning));
        return Vec::new();
    }
    match found {
        Ok((run, backend)) => {
            // A yes checks the file of the files view shown, into the run it names.
            drop_switch(m);
            m.confirm = Some(Confirm::Recheck { path, run, backend });
            m.status = None;
        }
        Err(error) => {
            m.status = Some(Status::Failed {
                what: Failure::Recheck,
                error,
            });
        }
    }
    Vec::new()
}

/// The files `Recheck` queued into the first run among them, as one scan; the rest wait for it
/// to end.
fn next_again(m: &mut Review) -> Vec<Effect> {
    m.progress
        .next_batch()
        .map(|(run, paths)| Effect::Task(Task::Recheck { run, paths }))
        .into_iter()
        .collect()
}

/// A scan `Recheck` started, or why none did: then the files asked for that are still on disk fail
/// with the reason (so `Recheck` works on them again), and the next run's queued files go. A file
/// left out is no longer on disk. The start lets the line's `CheckingAgain` go, so that the
/// scan's line shows, and leaves any other message; a failure, or a file left out, says so in its
/// place.
fn started(
    m: &mut Review,
    job: Result<Job, String>,
    missing: &[String],
    paths: &[String],
) -> Vec<Effect> {
    let effects = match job {
        Ok(job) => {
            m.progress.start(&job.run, job.resume, true);
            drop_switch(m);
            if matches!(m.status, Some(Status::CheckingAgain { .. })) {
                m.status = None;
            }
            Vec::new()
        }
        Err(e) => {
            for p in paths.iter().filter(|p| !missing.contains(p)) {
                m.progress.fail(p, &e);
            }
            m.status = Some(Status::Failed {
                what: Failure::Recheck,
                error: e,
            });
            next_again(m)
        }
    };
    for p in missing {
        m.progress.fail(p, "no such file");
    }
    if let Some(p) = missing.first() {
        m.status = Some(Status::NoSuchFile { label: m.label(p) });
    }
    settle_quit(m, &effects);
    effects
}

/// A question to stop a job stays while a queued batch takes over: `effects` start it, and
/// effects run before the next input is taken. With nothing left to run it goes, so the status line
/// shows how the job ended, or why the last batch did not start, and the next `Quit` quits at once.
fn settle_quit(m: &mut Review, effects: &[Effect]) {
    if m.confirm == Some(Confirm::Quit) && !m.progress.busy() && effects.is_empty() {
        m.confirm = None;
    }
}

/// `ShowFileFindings`: the findings, on the first entry with one of the selected file's, if the
/// filter shows one.
fn file_findings(m: &mut Review) {
    let Some(path) = m
        .progress
        .files
        .get(m.file_selected)
        .map(|f| f.path.clone())
    else {
        return;
    };
    let first = m
        .entries()
        .into_iter()
        .position(|e| m.targets(e).iter().any(|&i| m.finding(i).file == path));
    match first {
        Some(at) => {
            m.selected = at;
            m.pane = Pane::Findings;
        }
        None => {
            m.status = Some(Status::Refused(Refusal::NoFindingsShown {
                label: m.label(&path),
            }));
        }
    }
}

/// A step of the scan: its progress; and of the records it appended, its LLM calls' cost, and a
/// failed attempt's record, which leaves the file's findings standing. A file it saved is read back
/// from the store, which brings its findings with the decisions carried to them.
fn scanned(m: &mut Review, event: scan::Event) -> Vec<Effect> {
    m.progress.scan_event(&event);
    let scan::Event::Appended(records) = event else {
        return Vec::new();
    };
    let mut effects = Vec::new();
    for r in records {
        match r {
            Record::File(f) if f.error.is_none() => {
                m.invalidate_line_break_for(&f.path);
                effects.push(Effect::Task(Task::ReadBack(f.path)));
            }
            r @ (Record::File(_) | Record::Usage(_)) => m.run.add(r),
            // They come with the read-back, as the store has them by then.
            Record::Finding(_) | Record::Decision(_) => {}
        }
    }
    effects
}

/// A file read back from the store: its findings swapped in ([`Review::refresh`]), and the new ones
/// taking their rows' decisions ([`inherit`]).
fn read_back(
    m: &mut Review,
    path: &str,
    view: Result<Run, String>,
    scan: Option<(&HashSet<u64>, Timestamp)>,
) -> Vec<Effect> {
    match view {
        Ok(view) => {
            if let Some((layout_replacements, now)) = scan {
                let new = m.refresh(path, view);
                inherit(m, path, &new, layout_replacements, now)
            } else {
                m.refresh_from_store(path, view);
                Vec::new()
            }
        }
        Err(error) => {
            let label = m.label(path);
            m.status = Some(Status::Failed {
                what: Failure::ReadBack { label },
                error,
            });
            Vec::new()
        }
    }
}

/// The decision each of the `new` findings takes from its row: a typo finding whose row's other
/// members are all decided alike (the same state, the same wording or none) takes theirs. A
/// timing finding takes none: each episode's fix can differ. Nor does one that came with a
/// decision carried over from the file's earlier check of the same line and fix. One undo step for
/// them all.
fn inherit(
    m: &Review,
    path: &str,
    new: &[usize],
    layout_replacements: &HashSet<u64>,
    now: Timestamp,
) -> Vec<Effect> {
    let mut decisions = Vec::new();
    for &i in new {
        let f = m.finding(i);
        if f.timing.is_some()
            || f.retime.is_some()
            || m.run.decisions.contains_key(&f.id)
            || layout_replacements.contains(&f.id)
        {
            continue;
        }
        let Some(row) = m.rows.iter().find(|r| r.members.contains(&i)) else {
            continue;
        };
        if row.members.iter().any(|&j| {
            m.run
                .decisions
                .get(&m.finding(j).id)
                .is_some_and(|d| d.layout.is_some())
        }) {
            continue;
        }
        let mut others = row
            .members
            .iter()
            .filter(|j| !new.contains(j))
            .map(|&j| m.run.decisions.get(&m.finding(j).id));
        let Some(Some(first)) = others.next() else {
            continue;
        };
        if first.state == State::Pending
            || !others
                .all(|d| d.is_some_and(|d| d.state == first.state && d.edited == first.edited))
        {
            continue;
        }
        decisions.push(Decision {
            finding: f.id,
            state: first.state,
            edited: first.edited.clone(),
            layout: None,
            retime_skipped: Vec::new(),
            at: now,
        });
    }
    if decisions.is_empty() {
        return Vec::new();
    }
    vec![Effect::Task(Task::Write {
        purpose: WriteFor::Inherit { path: path.into() },
        decisions,
        expected: None,
    })]
}

/// What review's tests share, in this library and outside it: tests outside it reach this through
/// the `test-support` feature, as they do `crate::test_support`.
#[cfg(any(test, feature = "test-support"))]
pub mod tests_support {
    use std::collections::HashSet;
    use std::path::PathBuf;

    use jiff::Timestamp;

    use super::{Effect, Input, Task, WriteFor, update};
    use crate::review::model::Review;
    use crate::review::model::tests_support::{self, path, sample};
    use crate::scan::Event;
    use crate::store::{Decided, Decision, State};

    pub fn now() -> Timestamp {
        "2026-10-17T12:00:00Z".parse().unwrap()
    }

    /// The one [`Task::Write`] `effects` holds.
    fn the_write(effects: Vec<Effect>) -> (WriteFor, Vec<Decision>) {
        let [
            Effect::Task(Task::Write {
                purpose, decisions, ..
            }),
        ] = <[Effect; 1]>::try_from(effects).unwrap()
        else {
            panic!("expected one write");
        };
        (purpose, decisions)
    }

    /// What the store says to a [`Task::Write`] when it takes every decision.
    pub fn taken(effects: Vec<Effect>) -> Input {
        let (purpose, decisions) = the_write(effects);
        let n = decisions.len();
        Input::Written {
            purpose,
            decisions,
            result: Ok(vec![Decided::Written; n]),
        }
    }

    /// What the store says to a [`Task::Write`] it could not save: `error`.
    pub fn not_saved(effects: Vec<Effect>, error: &str) -> Input {
        let (purpose, decisions) = the_write(effects);
        Input::Written {
            purpose,
            decisions,
            result: Err(error.into()),
        }
    }

    pub fn decided(effects: &[Effect]) -> Vec<(u64, State, Option<&str>)> {
        match effects {
            [Effect::Task(Task::Write { decisions, .. })] => decisions
                .iter()
                .map(|d| (d.finding, d.state, d.edited.as_deref()))
                .collect(),
            _ => panic!("expected one write: {effects:?}"),
        }
    }

    /// Episode `ep` read back once `scan` saved `findings` (see `model::tests_support::read_back`).
    pub fn saved(m: &Review, ep: u32, findings: Vec<crate::store::Finding>) -> Input {
        Input::ReadBack {
            path: path(ep),
            view: Ok(tests_support::read_back(m, ep, findings)),
            layout_replacements: HashSet::new(),
        }
    }

    pub const TYPO: &str = "The beat gets trough to our mind";
    pub const FIXED: &str = "The beat gets through to our mind";

    pub fn decide_as(m: &mut Review, ids: &[u64], state: State, edited: Option<&str>) {
        for &id in ids {
            m.run.decisions.insert(
                id,
                Decision {
                    finding: id,
                    state,
                    edited: edited.map(Into::into),
                    layout: None,
                    at: now(),
                    retime_skipped: Vec::new(),
                },
            );
        }
    }

    /// The sample run with a scan of E04 and E05 under way.
    pub fn scanning() -> Review {
        let mut m = sample();
        let queued = vec![PathBuf::from(path(4)), PathBuf::from(path(5))];
        update(&mut m, Input::Scan(Event::Queued(queued)), now());
        m
    }

    pub fn states(m: &Review) -> Vec<State> {
        m.run
            .findings
            .iter()
            .map(|f| m.run.state_of(f.id))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::path::PathBuf;

    use crate::apply::patch::Outcome;
    use crate::review::model::{FileNote, FindOutcome, Mark, Question};
    use crate::review::progress::{ApplyAt, Scan, Stopping};

    use super::tests_support::{
        FIXED, TYPO, decide_as, decided, not_saved, now, saved, scanning, states, taken,
    };
    use crate::review::model::tests_support::{self, finding, path, sample};
    use crate::scan::Event;
    use crate::store::{Decided, Record};

    /// `action` done to `m`: the effects it asks for.
    fn act(m: &mut Review, action: Action) -> Vec<Effect> {
        update(m, Input::Action(action), now())
    }

    fn approve_layout(m: &mut Review, id: u64, edited: Option<&str>) -> Decision {
        let decision = Decision {
            finding: id,
            state: State::Accepted,
            edited: edited.map(str::to_string),
            layout: Some(crate::store::AssLayout {
                source_rows: vec!["Grape".into(), "fruit".into()],
                result_rows: vec!["Grape-".into(), "fruit".into()],
                events: vec![],
            }),
            at: now(),
            retime_skipped: Vec::new(),
        };
        m.take_decision(&decision);
        decision
    }

    #[test]
    fn ass_line_break_plain_accept_removes_layout_and_undo_restores_it() {
        let mut m = sample();
        m.selected = 1;
        let approved = approve_layout(&mut m, 3, None);
        let effects = act(&mut m, Action::Accept);
        assert_eq!(decided(&effects), [(3, State::Accepted, None)]);
        written(&mut m, effects);
        assert!(m.run.decisions[&3].layout.is_none());
        let effects = act(&mut m, Action::Undo);
        written(&mut m, effects);
        assert_eq!(m.run.decisions[&3].layout, approved.layout);
    }

    #[test]
    fn ass_line_break_edit_replaces_wording_and_undo_restores_layout() {
        let mut m = sample();
        m.selected = 1;
        let approved = approve_layout(&mut m, 3, Some("Earlier wording"));
        act(&mut m, Action::Edit);
        let effects = act(&mut m, Action::Reword("Different wording".into()));
        assert_eq!(
            decided(&effects),
            [(3, State::Accepted, Some("Different wording"))]
        );
        written(&mut m, effects);
        assert!(m.run.decisions[&3].layout.is_none());
        let effects = act(&mut m, Action::Undo);
        written(&mut m, effects);
        assert_eq!(m.run.decisions[&3], approved);
    }

    #[test]
    fn ass_line_break_guarded_undo_does_not_follow_a_replacement() {
        let mut m = sample();
        m.selected = 1;
        approve_layout(&mut m, 3, Some("Earlier wording"));
        let effects = act(&mut m, Action::Accept);
        written(&mut m, effects);
        let original = m.run.findings.iter().find(|f| f.id == 3).unwrap();
        let file = original.file.clone();
        let replacement = crate::store::Finding {
            id: 9,
            ..original.clone()
        };
        m.refresh(
            &file,
            Run {
                findings: vec![replacement],
                ..Run::default()
            },
        );
        let effects = act(&mut m, Action::Undo);
        assert_eq!(
            decided(&effects),
            [(3, State::Accepted, Some("Earlier wording"))]
        );
    }

    #[test]
    fn ass_line_break_mixed_layout_row_does_not_inherit_acceptance() {
        for id in [1, 4] {
            let mut m = sample();
            decide_as(&mut m, &[1, 2, 4], State::Accepted, None);
            approve_layout(&mut m, id, None);
            let joined = saved(&m, 5, vec![finding(5, 5, TYPO, FIXED, 0)]);
            assert_eq!(update(&mut m, joined, now()), []);
            assert_eq!(m.state(m.run.findings.len() - 1), State::Pending);
        }
    }

    #[test]
    fn ass_line_break_replaced_approval_does_not_inherit_but_fresh_peers_do() {
        for suggestion in [FIXED, "The beat gets through to us"] {
            let mut run = tests_support::run();
            run.findings
                .iter_mut()
                .find(|f| f.id == 2)
                .unwrap()
                .suggestion = suggestion.into();
            run.findings
                .push(finding(10, 4, "Many snaacks", "Many snacks", 2000));
            let mut m = Review::new(run, HashMap::new());
            decide_as(&mut m, &[2, 4, 10], State::Accepted, None);
            approve_layout(&mut m, 1, Some("Explicit wording"));
            let replacement = finding(8, 1, TYPO, suggestion, 0);
            let fresh = finding(9, 1, "Many snaacks", "Many snacks", 2000);
            let path = path(1);
            let view = Run {
                findings: vec![replacement, fresh],
                ..Run::default()
            };
            let effects = update(
                &mut m,
                Input::ReadBack {
                    path,
                    view: Ok(view),
                    layout_replacements: [8].into(),
                },
                now(),
            );
            assert_eq!(decided(&effects), [(9, State::Accepted, None)]);
            written(&mut m, effects);
            assert_eq!(m.run.state_of(8), State::Pending);
        }
    }

    #[test]
    fn ass_line_break_gone_guarded_undo_releases_earlier_history() {
        guarded_undo_releases_earlier_history(Decided::Gone);
    }

    #[test]
    fn ass_line_break_changed_guarded_undo_releases_earlier_history() {
        guarded_undo_releases_earlier_history(Decided::Changed);
    }

    fn guarded_undo_releases_earlier_history(conflict: Decided) {
        let mut m = sample();
        let ordinary = act(&mut m, Action::Accept);
        written(&mut m, ordinary);
        m.selected = 1;
        approve_layout(&mut m, 3, Some("Earlier wording"));
        let remove = act(&mut m, Action::Accept);
        written(&mut m, remove);
        let undo = act(&mut m, Action::Undo);
        let failed = not_saved(undo.clone(), "could not write");
        assert_eq!(update(&mut m, failed, now()), []);
        let retry = act(&mut m, Action::Undo);
        assert_eq!(retry, undo);
        let Input::Written {
            purpose, decisions, ..
        } = taken(retry)
        else {
            unreachable!()
        };
        let refused = Input::Written {
            purpose,
            decisions,
            result: Ok(vec![conflict]),
        };
        let before = m.run.decisions.clone();
        let reads = update(&mut m, refused, now());
        assert_eq!(m.run.decisions, before);
        assert!(matches!(
            reads.as_slice(),
            [Effect::Task(Task::ReadBackAfterLayoutConflict(_))]
        ));
        let undo = act(&mut m, Action::Undo);
        assert_eq!(
            decided(&undo),
            [
                (1, State::Pending, None),
                (2, State::Pending, None),
                (4, State::Pending, None)
            ]
        );
    }

    #[test]
    fn ass_line_break_approval_that_refuses_an_undo_releases_earlier_history() {
        let mut m = sample();
        let first = act(&mut m, Action::Accept);
        written(&mut m, first);
        m.selected = 1;
        let second = act(&mut m, Action::Reject);
        written(&mut m, second);
        let undo = act(&mut m, Action::Undo);
        assert_eq!(decided(&undo), [(3, State::Pending, None)]);
        // Another review approved a line break on the finding since: the store writes nothing.
        let Input::Written {
            purpose, decisions, ..
        } = taken(undo)
        else {
            unreachable!()
        };
        assert!(matches!(purpose, WriteFor::Undo { .. }));
        let refused = Input::Written {
            purpose,
            decisions,
            result: Ok(vec![Decided::Changed]),
        };
        let before = m.run.decisions.clone();
        let reads = update(&mut m, refused, now());
        assert_eq!(m.run.decisions, before);
        assert_eq!(
            reads,
            [Effect::Task(Task::ReadBackAfterLayoutConflict(path(2)))]
        );
        assert_eq!(
            m.status,
            Some(Status::LineBreak {
                message: "A current line-break approval prevented Undo; that step was dropped"
                    .into()
            })
        );
        // The step is not tried again: the next Undo takes back the decision before it.
        let undo = act(&mut m, Action::Undo);
        assert_eq!(
            decided(&undo),
            [
                (1, State::Pending, None),
                (2, State::Pending, None),
                (4, State::Pending, None)
            ]
        );
        written(&mut m, undo);
        assert_eq!(act(&mut m, Action::Undo), []);
        assert_eq!(m.status, Some(Status::Refused(Refusal::NothingToUndo)));
    }

    #[test]
    fn ass_line_break_ignored_reply_clears_only_the_scroll_adjustment() {
        let mut m = sample();
        m.selected = 1;
        let (id, approval) = offer_line_break(&mut m);
        for result in [Ok(approval), Err(LineBreakReadError::FindingChanged)] {
            let saved = saved(&m, 4, vec![]);
            assert_eq!(update(&mut m, saved, now()), []);
            assert!(m.kept_from.is_some());
            let before = (
                m.selected,
                m.status.clone(),
                m.line_break_preview(),
                m.run.clone(),
            );
            assert_eq!(
                update(&mut m, Input::LineBreakRead { id: id + 1, result }, now()),
                []
            );
            assert_eq!(
                (
                    m.selected,
                    m.status.clone(),
                    m.line_break_preview(),
                    m.run.clone()
                ),
                before
            );
            assert_eq!(m.kept_from, None);
        }
    }

    fn request_line_break(m: &mut Review, action: Action) -> (u64, u64) {
        let effects = act(m, action);
        let [Effect::Task(Task::ReadLineBreak { id, finding, .. })] = effects.as_slice() else {
            panic!("expected one layout read, got {effects:?}");
        };
        (*id, finding.id)
    }

    fn offer_line_break(m: &mut Review) -> (u64, AssLayout) {
        let (id, finding) = request_line_break(m, Action::PreviewLineBreak);
        assert_eq!(finding, 3);
        let approval = AssLayout {
            source_rows: vec!["Grape".into(), "fruit".into(), "water".into()],
            result_rows: vec!["Grape-".into(), "fruit".into()],
            events: vec![],
        };
        assert_eq!(
            update(
                m,
                Input::LineBreakRead {
                    id,
                    result: Ok(approval.clone())
                },
                now()
            ),
            []
        );
        assert_eq!(m.line_break_preview().unwrap().id, id);
        (id, approval)
    }

    #[test]
    fn ass_line_break_filtered_group_requires_selecting_a_member() {
        let mut m = sample();
        decide_as(&mut m, &[2, 4], State::Rejected, None);
        act(&mut m, Action::SetFilter(Filter::Only(State::Pending)));
        assert!(!m.can_preview_line_break());
        assert_eq!(act(&mut m, Action::PreviewLineBreak), []);
        act(&mut m, Action::Toggle);
        act(&mut m, Action::Move(1));
        assert!(m.can_preview_line_break());
        assert_eq!(request_line_break(&mut m, Action::PreviewLineBreak).1, 1);
    }

    #[test]
    fn ass_line_break_stale_reply_never_changes_review() {
        for phase in [false, true] {
            for change in 0..5 {
                let mut m = sample();
                m.selected = 1;
                let (id, approval) = offer_line_break(&mut m);
                let id = if phase {
                    request_line_break(&mut m, Action::UseLineBreak { preview: id }).0
                } else {
                    request_line_break(&mut m, Action::PreviewLineBreak).0
                };
                let finding = m.run.findings.iter().find(|f| f.id == 3).unwrap().clone();
                match change {
                    0 => {
                        act(&mut m, Action::Move(-1));
                        act(&mut m, Action::Move(1));
                    }
                    1 => {
                        decide_as(&mut m, &[3], State::Rejected, None);
                    }
                    2 => m.switch(m.run.clone()),
                    3 => {
                        let file = finding.file.clone();
                        m.refresh(
                            &file,
                            Run {
                                findings: vec![crate::store::Finding { id: 9, ..finding }],
                                ..Run::default()
                            },
                        );
                    }
                    _ => {
                        act(&mut m, Action::ShowPane(Pane::Files));
                        act(&mut m, Action::ShowPane(Pane::Findings));
                    }
                }
                let status = m.status.clone();
                let decisions = m.run.decisions.clone();
                let effects = update(
                    &mut m,
                    Input::LineBreakRead {
                        id,
                        result: Ok(approval),
                    },
                    now(),
                );
                assert!(effects.is_empty(), "{effects:?}");
                assert!(m.line_break_preview().is_none());
                assert_eq!(m.status, status);
                assert_eq!(m.run.decisions, decisions);
            }
        }
    }

    #[test]
    fn ass_line_break_confirm_compares_the_read_again_and_cancel_writes_nothing() {
        let mut m = sample();
        m.selected = 1;
        let (preview, layout) = offer_line_break(&mut m);
        assert_eq!(act(&mut m, Action::CancelLineBreak { preview }), []);
        assert!(m.line_break_preview().is_none());
        assert_eq!(act(&mut m, Action::UseLineBreak { preview }), []);
        let (newer, _) = offer_line_break(&mut m);
        assert_eq!(act(&mut m, Action::CancelLineBreak { preview }), []);
        assert_eq!(m.line_break_preview().unwrap().id, newer);
        let (id, _) = request_line_break(&mut m, Action::UseLineBreak { preview: newer });
        assert_eq!(act(&mut m, Action::CancelLineBreak { preview: newer }), []);
        assert_eq!(
            update(
                &mut m,
                Input::LineBreakRead {
                    id,
                    result: Ok(layout.clone())
                },
                now()
            ),
            []
        );
        for result in [
            Ok(AssLayout {
                result_rows: vec!["Different".into()],
                ..layout
            }),
            Err(LineBreakReadError::Unavailable(
                "the subtitle file cannot be read".into(),
            )),
        ] {
            let (preview, _) = offer_line_break(&mut m);
            let (id, finding) = request_line_break(&mut m, Action::UseLineBreak { preview });
            assert!(id > preview);
            assert_eq!(finding, 3);
            assert_eq!(
                update(&mut m, Input::LineBreakRead { id, result }, now()),
                []
            );
            assert!(m.line_break_preview().is_none());
            assert!(
                matches!(&m.status, Some(Status::LineBreak { message }) if message.contains("fresh") || message.contains("cannot be read"))
            );
            assert!(m.run.decisions.is_empty());
            assert_eq!(m.undo, []);
        }
    }

    #[test]
    fn ass_line_break_confirm_and_undo_keep_full_decisions() {
        let mut m = sample();
        m.selected = 1;
        let before = approve_layout(&mut m, 3, Some("Earlier wording"));
        let (preview, approval) = offer_line_break(&mut m);
        let (id, _) = request_line_break(&mut m, Action::UseLineBreak { preview });
        assert_eq!(m.run.decisions[&3], before);
        let effects = update(
            &mut m,
            Input::LineBreakRead {
                id,
                result: Ok(approval.clone()),
            },
            now(),
        );
        written(&mut m, effects);
        assert_eq!(m.run.decisions[&3].edited, before.edited);
        assert_eq!(m.run.decisions[&3].layout, Some(approval));
        let effects = act(&mut m, Action::Undo);
        written(&mut m, effects);
        assert_eq!(m.run.decisions[&3], before);
    }

    /// The message after `findings` findings were put at `state`.
    fn was_decided(state: State, findings: usize, replaced: usize, kept: Option<Kept>) -> Status {
        Status::Decided {
            state,
            findings,
            replaced,
            kept,
        }
    }

    /// The message as `Play` asks to open file `label` at `at_ms`.
    fn opening(label: &str, at_ms: i64) -> Status {
        Status::Opening {
            label: label.into(),
            at_ms,
            play: false,
        }
    }

    /// The message as `Play` asks to open file `label` at `at_ms`, with a Space pressed during
    /// the open: it lands playing.
    fn will_play(label: &str, at_ms: i64) -> Status {
        Status::Opening {
            label: label.into(),
            at_ms,
            play: true,
        }
    }

    /// The scan a quit would stop: `done` of `queued` files, and `again` queued after it.
    fn scan_on(done: usize, queued: usize, again: usize) -> Stopping {
        Stopping::Scan {
            done,
            queued,
            again,
        }
    }

    /// Apply a quit would stop (with `dry_run`, a dry run): on E01, its one file, at `stage`.
    fn applying_on(dry_run: bool, stage: apply::Stage) -> Stopping {
        Stopping::Apply {
            kind: if dry_run {
                apply::ApplyKind::DryRun
            } else {
                apply::ApplyKind::Apply
            },
            done: 0,
            queued: 1,
            at: ApplyAt::On {
                file: "E01".into(),
                stage,
            },
        }
    }

    /// Run a [`Task::Write`] as if the store took it, and feed the result back.
    fn written(m: &mut Review, effects: Vec<Effect>) {
        update(m, taken(effects), now());
    }

    /// What `scan` appends for episode `ep`: its file record, then its findings.
    fn appended(ep: u32, findings: Vec<crate::store::Finding>) -> Input {
        let mut records = vec![Record::File(tests_support::file(ep))];
        records.extend(findings.into_iter().map(Record::Finding));
        Input::Scan(Event::Appended(records))
    }

    #[test]
    fn a_typo_joining_a_row_decided_one_way_takes_that_decision_and_u_takes_it_back() {
        let mut m = sample();
        let mine = "The beat gets through to our minds";
        decide_as(&mut m, &[1, 2, 4], State::Accepted, Some(mine));
        let msg = saved(&m, 4, vec![finding(5, 4, TYPO, FIXED, 165_060)]);
        let effects = update(&mut m, msg, now());
        assert_eq!(decided(&effects), [(5, State::Accepted, Some(mine))]);
        written(&mut m, effects);
        assert_eq!(m.run.state_of(5), State::Accepted);
        assert_eq!(
            m.status,
            Some(Status::Inherited {
                label: "E04".into(),
                findings: 1,
                state: State::Accepted,
            })
        );
        let effects = act(&mut m, Action::Undo);
        assert_eq!(decided(&effects), [(5, State::Pending, None)]);
    }

    #[test]
    fn a_typo_that_comes_with_a_decision_carried_over_keeps_it_over_its_rows() {
        // E04 checked again: its lyric comes back rejected, carried over from its earlier check,
        // into a row the other episodes accepted.
        let mut m = sample();
        decide_as(&mut m, &[1, 2, 4], State::Accepted, None);
        let carried = Decision {
            finding: 5,
            state: State::Rejected,
            edited: None,
            layout: None,
            at: now(),
            retime_skipped: Vec::new(),
        };
        let mut view = tests_support::read_back(&m, 4, vec![finding(5, 4, TYPO, FIXED, 165_060)]);
        view.decisions.insert(5, carried);
        let effects = update(
            &mut m,
            Input::ReadBack {
                path: path(4),
                view: Ok(view),
                layout_replacements: HashSet::new(),
            },
            now(),
        );
        assert_eq!(effects, []);
        assert_eq!(m.run.state_of(5), State::Rejected);
    }

    #[test]
    fn a_late_join_that_takes_its_rows_decision_leaves_the_selection_on_its_row() {
        // A third row, E03's, below the snacks row: one for the selection to slip onto.
        let mut m = sample();
        let view = tests_support::read_back(
            &m,
            3,
            vec![finding(5, 3, "An erly line.", "An early line.", 2_000_000)],
        );
        m.refresh(&path(3), view);
        decide_as(&mut m, &[1, 2, 4], State::Accepted, None);
        // Pending only: the lyric's row is hidden until E04's lyric shows it for a moment.
        m.filter = Filter::Only(State::Pending);
        m.selected = 0;
        assert_eq!(m.selected_entry(), Some(Entry::Row(1)));
        let msg = saved(&m, 4, vec![finding(6, 4, TYPO, FIXED, 165_060)]);
        let effects = update(&mut m, msg, now());
        written(&mut m, effects);
        assert_eq!(m.entries(), [Entry::Row(1), Entry::Row(2)]);
        assert_eq!(m.selected_entry(), Some(Entry::Row(1)), "the snacks row");
        // Accepted only, the lyric's row expanded and the snacks row selected: the decision shows
        // the new member above it.
        let mut m = sample();
        decide_as(&mut m, &[1, 2, 3, 4], State::Accepted, None);
        m.filter = Filter::Only(State::Accepted);
        m.expanded.insert(0);
        m.selected = 4;
        assert_eq!(m.selected_entry(), Some(Entry::Row(1)));
        let msg = saved(&m, 4, vec![finding(5, 4, TYPO, FIXED, 165_060)]);
        let effects = update(&mut m, msg, now());
        written(&mut m, effects);
        assert_eq!(m.entries().len(), 6);
        assert_eq!(m.selected_entry(), Some(Entry::Row(1)), "the snacks row");
    }

    #[test]
    fn u_in_the_files_view_takes_a_late_join_back_and_names_its_episode() {
        let mut m = sample();
        decide_as(&mut m, &[1, 2, 4], State::Accepted, None);
        let msg = saved(&m, 4, vec![finding(5, 4, TYPO, FIXED, 165_060)]);
        let effects = update(&mut m, msg, now());
        written(&mut m, effects);
        m.pane = Pane::Files;
        let effects = act(&mut m, Action::Undo);
        assert_eq!(decided(&effects), [(5, State::Pending, None)]);
        written(&mut m, effects);
        assert_eq!(m.run.state_of(5), State::Pending);
        assert_eq!(
            m.status,
            Some(Status::Undone {
                findings: 1,
                labels: vec!["E04".into()],
            })
        );
        assert_eq!(m.pane, Pane::Files);
    }

    #[test]
    fn an_undo_across_two_episodes_names_both_in_order_of_first_appearance() {
        let mut m = sample();
        decide_as(&mut m, &[1, 2, 4], State::Accepted, None);
        let msg = saved(&m, 4, vec![finding(5, 4, TYPO, FIXED, 165_060)]);
        let effects = update(&mut m, msg, now());
        written(&mut m, effects);
        let msg = saved(&m, 5, vec![finding(6, 5, TYPO, FIXED, 165_060)]);
        let effects = update(&mut m, msg, now());
        written(&mut m, effects);
        // One step taking back findings of E05 and E04 at once.
        m.undo.push(vec![(6, None), (5, None)].into());
        let effects = act(&mut m, Action::Undo);
        written(&mut m, effects);
        assert_eq!(
            m.status,
            Some(Status::Undone {
                findings: 2,
                labels: vec!["E05".into(), "E04".into()],
            })
        );
    }

    #[test]
    fn a_new_finding_stays_pending_in_a_mixed_row_and_in_a_timing_row() {
        let mut m = sample();
        decide_as(&mut m, &[1], State::Accepted, None);
        decide_as(&mut m, &[2], State::Rejected, None);
        let msg = saved(&m, 4, vec![finding(5, 4, TYPO, FIXED, 165_060)]);
        let effects = update(&mut m, msg, now());
        assert_eq!(effects, []);
        assert_eq!(m.run.state_of(5), State::Pending);
        // A season's track accepted at −1 frame: E04's fix may differ, so it waits.
        let mut m = tests_support::with_timing();
        decide_as(&mut m, &[11, 12, 13], State::Accepted, None);
        let msg = saved(&m, 4, vec![tests_support::timing(14, 4, false)]);
        let effects = update(&mut m, msg, now());
        assert_eq!(effects, []);
        assert_eq!(m.run.state_of(14), State::Pending);
    }

    #[test]
    fn a_new_finding_stays_pending_in_a_row_accepted_in_two_wordings_or_with_one_pending() {
        let join = |m: &mut Review| {
            let msg = saved(m, 4, vec![finding(5, 4, TYPO, FIXED, 165_060)]);
            update(m, msg, now())
        };
        // Every member accepted, E03's in words of the user's own: no one wording to take.
        let mut m = sample();
        decide_as(&mut m, &[1, 2], State::Accepted, None);
        let mine = "The beat gets through to our minds";
        decide_as(&mut m, &[4], State::Accepted, Some(mine));
        assert_eq!(join(&mut m), []);
        assert_eq!(m.run.state_of(5), State::Pending);
        // E01 and E02 accepted, E03 not yet decided.
        let mut m = sample();
        decide_as(&mut m, &[1, 2], State::Accepted, None);
        assert_eq!(join(&mut m), []);
        assert_eq!(m.run.state_of(5), State::Pending);
    }

    #[test]
    fn quitting_while_the_scan_runs_asks_first() {
        let mut m = scanning();
        act(&mut m, Action::Quit);
        assert!(!m.should_quit);
        assert_eq!(m.question(), Some(Question::Quit(scan_on(0, 2, 0))));
        act(&mut m, Action::Answer(false));
        assert!(!m.should_quit && m.confirm.is_none());
        act(&mut m, Action::Quit);
        act(&mut m, Action::Answer(true));
        assert!(m.should_quit && m.progress.running());
        // `Interrupt` asks too, and a second one quits.
        let mut m = scanning();
        act(&mut m, Action::Interrupt);
        assert!(!m.should_quit);
        act(&mut m, Action::Interrupt);
        assert!(m.should_quit);
        // Once the scan has ended, `Quit` quits at once.
        let mut m = scanning();
        update(
            &mut m,
            Input::ScanEnded(JobEnd::Done(crate::scan::Summary::default())),
            now(),
        );
        act(&mut m, Action::Quit);
        assert!(m.should_quit);
    }

    /// Each question review asks, open on the sample with a scan under way, over an edit, as
    /// `Interrupt` mid-edit opens one, and with a message that came while it was open.
    fn asking() -> Vec<Review> {
        let recheck = Confirm::Recheck {
            path: path(2),
            run: "r".into(),
            backend: "claude".into(),
        };
        [Confirm::Quit, recheck, Confirm::Apply]
            .into_iter()
            .map(|confirm| {
                let mut m = scanning();
                act(&mut m, Action::Edit);
                assert!(m.editing.is_some());
                m.confirm = Some(confirm);
                m.status = Some(Status::Opened { paused: true });
                m
            })
            .collect()
    }

    // As a no: the question goes, and nothing else moves, the message included, which shows once
    // the question is gone.
    #[test]
    fn under_a_question_any_action_but_an_answer_interrupt_or_the_uis_own_only_lets_it_go() {
        let actions = [
            Action::Quit,
            Action::Select(EntryKey::Row(vec![3])),
            Action::Move(1),
            Action::Toggle,
            Action::SetFilter(Filter::Only(State::Accepted)),
            Action::NextFile,
            Action::PreviousFile,
            Action::Accept,
            Action::Reject,
            Action::Clear,
            Action::Undo,
            Action::Edit,
            Action::Reword("Fixed.".into()),
            Action::CancelEdit,
            Action::ShowPane(Pane::Files),
            Action::SwitchView,
            Action::Apply { dry_run: true },
            Action::CancelJob,
            Action::Play,
            Action::ToggleFollowing,
            Action::ClosePlayer,
            Action::Playback(Playback::Pause),
            Action::SelectFile(path(3)),
            Action::ShowFileFindings,
            Action::Recheck,
            Action::Dismiss,
        ];
        let seen = |m: &Review| {
            (
                m.selected,
                m.expanded.clone(),
                m.filter,
                m.pane,
                m.file_selected,
                m.editing.clone(),
                m.status.clone(),
                m.should_quit,
            )
        };
        for action in actions {
            for mut m in asking() {
                let before = seen(&m);
                let asked = m.confirm.clone();
                let effects = act(&mut m, action.clone());
                let what = format!("{action:?} under {asked:?}");
                assert_eq!(effects, [], "{what}");
                assert_eq!(m.confirm, None, "{what}");
                assert_eq!(seen(&m), before, "{what}");
            }
        }
        // The UI's own actions are not the person's: each opens nothing, and the question and the
        // line stay.
        for action in [
            Action::Wake,
            Action::SetFollowing(true),
            Action::SetFollowing(false),
        ] {
            for mut m in asking() {
                let before = seen(&m);
                let asked = m.confirm.clone();
                let what = format!("{action:?} under {asked:?}");
                assert_eq!(act(&mut m, action.clone()), [], "{what}");
                assert_eq!(m.confirm, asked, "{what}");
                assert_eq!(seen(&m), before, "{what}");
                assert_eq!(m.stamping, None, "{what}");
            }
        }
    }

    // They come unasked: a question the user has not answered stays.
    #[test]
    fn what_a_job_or_the_player_says_leaves_a_question_open() {
        let inputs = [
            Input::Scan(Event::Queued(vec![PathBuf::from(path(4))])),
            Input::Apply(apply::Event::Queued(vec![path(1)])),
            Input::ReadBack {
                path: path(2),
                view: Err("database is locked".into()),
                layout_replacements: HashSet::new(),
            },
            Input::Switched {
                asked: 1,
                result: Err("disk I/O error".into()),
            },
            Input::Opened(Ok(Opened { paused: true })),
            Input::Played(Ok(PlayState {
                paused: true,
                at_ms: 1000,
            })),
            Input::Closed(Err(PlayerError::NotOpen)),
            Input::PlayerFailed(PlayerError::CouldNotOpen { file: path(1) }),
            Input::Warned("warning: x".into()),
        ];
        for input in inputs {
            for mut m in asking() {
                // As if a view switch had been asked before the question, so that its answer acts.
                m.switching = Some(1);
                let asked = m.confirm.clone();
                let what = format!("{input:?} under {asked:?}");
                update(&mut m, input.clone(), now());
                assert_eq!(m.confirm, asked, "{what}");
            }
        }
    }

    #[test]
    fn a_jobs_warning_shows_on_the_status_line() {
        let mut m = sample();
        let effects = update(&mut m, Input::Warned("warning: x".into()), now());
        assert_eq!(effects, []);
        assert_eq!(
            m.status,
            Some(Status::Warned {
                first: "warning: x".into(),
                more: 0
            })
        );
    }

    #[test]
    fn a_quit_question_goes_when_the_scan_ends() {
        let mut m = scanning();
        act(&mut m, Action::Quit);
        assert!(m.confirm.is_some());
        let summary = crate::scan::Summary {
            run: "r".into(),
            files: 2,
            checked: 2,
            ..crate::scan::Summary::default()
        };
        update(&mut m, Input::ScanEnded(JobEnd::Done(summary)), now());
        // Nothing left to stop: the line gives the summary, and `Quit` quits at once.
        assert_eq!((&m.confirm, &m.status), (&None, &None));
        assert_eq!(
            m.progress.line().as_deref(),
            Some(
                "run r: 2 files, 2 checked, 0 failed, 0 unchanged since an earlier scan; 0 findings"
            )
        );
        act(&mut m, Action::Quit);
        assert!(m.should_quit);
    }

    #[test]
    fn a_scan_that_could_not_record_its_costs_warns_on_the_line_and_on_leaving() {
        let warning = "warning: the database stayed busy: what 1 LLM call used is not recorded";
        let summary = crate::scan::Summary {
            run: "r".into(),
            files: 2,
            checked: 1,
            unrecorded: 1,
            ..crate::scan::Summary::default()
        };
        for end in [JobEnd::Done(summary.clone()), JobEnd::Cancelled(summary)] {
            let mut m = scanning();
            update(&mut m, Input::ScanEnded(end), now());
            assert_eq!(
                m.status,
                Some(Status::Warned {
                    first: warning.into(),
                    more: 0
                })
            );
            let outro = m.outro();
            assert!(outro.contains(&warning.to_string()), "{outro:?}");
        }
    }

    #[test]
    fn a_quit_question_stays_while_a_queued_batch_takes_over_and_goes_after_the_last() {
        let mut m = scanning();
        for (ep, run) in [(1, "r"), (2, "s")] {
            m.confirm = Some(Confirm::Recheck {
                path: path(ep),
                run: run.into(),
                backend: "claude".into(),
            });
            assert_eq!(act(&mut m, Action::Answer(true)), []);
        }
        act(&mut m, Action::Quit);
        let ended = update(
            &mut m,
            Input::ScanEnded(JobEnd::Done(scan::Summary::default())),
            now(),
        );
        assert_eq!(
            ended,
            [Effect::Task(Task::Recheck {
                run: "r".into(),
                paths: vec![path(1)],
            })]
        );
        assert_eq!(m.confirm, Some(Confirm::Quit));
        let job = Job {
            run: "r".into(),
            resume: "subcheck scan --run r --force /m/E01.mkv".into(),
        };
        update(
            &mut m,
            Input::Started {
                job: Ok(job),
                missing: vec![],
                paths: vec![path(1)],
            },
            now(),
        );
        update(
            &mut m,
            Input::Scan(Event::Queued(vec![PathBuf::from(path(1))])),
            now(),
        );
        // The question now asks about the batch that took over.
        assert_eq!(m.question(), Some(Question::Quit(scan_on(0, 1, 1))));
        // r's batch ends and s's cannot start: nothing is left to stop, so the question goes.
        update(
            &mut m,
            Input::ScanEnded(JobEnd::Done(scan::Summary::default())),
            now(),
        );
        assert_eq!(m.confirm, Some(Confirm::Quit));
        update(
            &mut m,
            Input::Started {
                job: Err("run s: no LLM is called gpt".into()),
                missing: vec![],
                paths: vec![path(2)],
            },
            now(),
        );
        assert_eq!(m.confirm, None);
        // s's files failed with the reason: the outro does not list them as left unchecked.
        assert!(
            !m.progress
                .outro()
                .iter()
                .any(|l| l.starts_with("Not checked again"))
        );
        act(&mut m, Action::Quit);
        assert!(m.should_quit);
    }

    #[test]
    fn a_quit_question_stays_when_a_queued_batch_cannot_start_and_another_goes() {
        let mut m = scanning();
        for (ep, run) in [(1, "r"), (2, "s")] {
            m.confirm = Some(Confirm::Recheck {
                path: path(ep),
                run: run.into(),
                backend: "claude".into(),
            });
            assert_eq!(act(&mut m, Action::Answer(true)), []);
        }
        act(&mut m, Action::Quit);
        update(
            &mut m,
            Input::ScanEnded(JobEnd::Done(scan::Summary::default())),
            now(),
        );
        let effects = update(
            &mut m,
            Input::Started {
                job: Err("run r: no LLM is called gpt".into()),
                missing: vec![],
                paths: vec![path(1)],
            },
            now(),
        );
        assert_eq!(
            effects,
            [Effect::Task(Task::Recheck {
                run: "s".into(),
                paths: vec![path(2)],
            })]
        );
        assert_eq!(m.confirm, Some(Confirm::Quit));
        let job = Job {
            run: "s".into(),
            resume: "subcheck scan --run s --force /m/E02.mkv".into(),
        };
        update(
            &mut m,
            Input::Started {
                job: Ok(job),
                missing: vec![],
                paths: vec![path(2)],
            },
            now(),
        );
        // A yes over it quits, stopping the batch that took over.
        act(&mut m, Action::Answer(true));
        assert!(m.should_quit && m.progress.running());
    }

    #[test]
    fn a_fatal_message_ends_the_screen_with_it() {
        let mut m = scanning();
        update(
            &mut m,
            Input::Fatal("the scan panicked: boom".into()),
            now(),
        );
        assert!(m.should_quit);
        assert_eq!(m.fatal.as_deref(), Some("the scan panicked: boom"));
    }

    #[test]
    fn a_decision_on_a_group_covers_every_member_and_moves_on() {
        let mut m = sample();
        let effects = act(&mut m, Action::Accept);
        assert_eq!(
            decided(&effects),
            [
                (1, State::Accepted, None),
                (2, State::Accepted, None),
                (4, State::Accepted, None)
            ]
        );
        written(&mut m, effects);
        assert_eq!(
            states(&m),
            [
                State::Accepted,
                State::Accepted,
                State::Pending,
                State::Accepted
            ]
        );
        assert_eq!(m.status, Some(was_decided(State::Accepted, 3, 0, None)));
        // The decided row stays in the list; the selection moved on to the next.
        assert_eq!(m.entries(), [Entry::Row(0), Entry::Row(1)]);
        assert_eq!(m.selected_entry(), Some(Entry::Row(1)));
    }

    #[test]
    fn under_all_the_selection_moves_past_the_decided_row() {
        let mut m = sample();
        m.filter = Filter::All;
        let effects = act(&mut m, Action::Reject);
        written(&mut m, effects);
        assert_eq!(m.selected_entry(), Some(Entry::Row(1)));
        // Nothing left to change: no write.
        m.selected = 0;
        assert_eq!(act(&mut m, Action::Reject), []);
        assert_eq!(
            m.status,
            Some(Status::Refused(Refusal::Already {
                state: State::Rejected
            }))
        );
    }

    #[test]
    fn after_a_decision_the_selection_skips_rows_already_decided() {
        let mut m = crate::review::model::tests_support::many(4);
        m.selected = 1;
        let effects = act(&mut m, Action::Reject);
        written(&mut m, effects);
        assert_eq!(m.selected, 2, "E03, the next row");
        m.selected = 0;
        let effects = act(&mut m, Action::Accept);
        written(&mut m, effects);
        assert_eq!(m.selected, 2, "past E02, decided");
        // Nothing pending below the last row: the selection stays on it.
        m.selected = 3;
        let effects = act(&mut m, Action::Accept);
        written(&mut m, effects);
        assert_eq!(m.selected, 3);
    }

    #[test]
    fn under_a_decided_filter_a_decision_moves_to_the_row_that_takes_its_place() {
        let mut m = crate::review::model::tests_support::many(4);
        for id in 1..=4 {
            m.run.decisions.insert(
                id,
                Decision {
                    finding: id,
                    state: State::Rejected,
                    edited: None,
                    layout: None,
                    at: now(),
                    retime_skipped: Vec::new(),
                },
            );
        }
        m.filter = Filter::Only(State::Rejected);
        m.selected = 1;
        let effects = act(&mut m, Action::Accept);
        written(&mut m, effects);
        // Nothing here is pending: E02 left, and E03 took its place.
        assert_eq!(m.selected_entry(), Some(Entry::Row(2)));
    }

    #[test]
    fn deciding_a_group_member_by_member_lands_on_the_next_row() {
        // A third row, so a selection that runs one row too far shows.
        let mut run = crate::review::model::tests_support::run();
        run.findings
            .push(crate::review::model::tests_support::finding(
                5,
                3,
                "A later line.",
                "A later line!",
                1_000_000,
            ));
        let mut m = Review::new(run, std::collections::HashMap::new());
        assert_eq!(m.rows.len(), 3);
        act(&mut m, Action::Toggle);
        m.selected = 1;
        for _ in 0..3 {
            let effects = act(&mut m, Action::Accept);
            written(&mut m, effects);
        }
        // The last member took its row with it; the row after the group is next, not skipped.
        assert_eq!(m.selected_entry(), Some(Entry::Row(1)));
    }

    #[test]
    fn a_timing_fix_is_accepted_or_rejected_not_edited() {
        let mut m = crate::review::model::tests_support::with_timing();
        m.selected = 1;
        assert_eq!(act(&mut m, Action::Edit), []);
        assert_eq!(m.editing, None);
        assert_eq!(m.status, Some(Status::Refused(Refusal::TimingFix)));
        // Accepting the row accepts each member's own fix.
        assert_eq!(
            decided(&act(&mut m, Action::Accept)),
            [
                (11, State::Accepted, None),
                (12, State::Accepted, None),
                (13, State::Accepted, None)
            ]
        );
    }

    #[test]
    fn accepting_over_a_rewording_says_the_wording_went() {
        let mut m = sample();
        m.selected = 1;
        act(&mut m, Action::Edit);
        let effects = act(&mut m, Action::Reword("Snacks every day!".into()));
        written(&mut m, effects);
        assert_eq!(m.status, Some(was_decided(State::Accepted, 1, 0, None)));
        m.filter = Filter::All;
        m.selected = 1;
        let effects = act(&mut m, Action::Accept);
        assert_eq!(decided(&effects), [(3, State::Accepted, None)]);
        written(&mut m, effects);
        assert_eq!(m.status, Some(was_decided(State::Accepted, 1, 1, None)));
    }

    #[test]
    fn undo_puts_back_every_member_and_selects_the_row() {
        let mut m = sample();
        let effects = act(&mut m, Action::Accept);
        written(&mut m, effects);
        let effects = act(&mut m, Action::Undo);
        assert_eq!(
            decided(&effects),
            [
                (1, State::Pending, None),
                (2, State::Pending, None),
                (4, State::Pending, None)
            ]
        );
        written(&mut m, effects);
        assert_eq!(states(&m), [State::Pending; 4]);
        assert_eq!(m.selected_entry(), Some(Entry::Row(0)));
        assert_eq!(
            m.status,
            Some(Status::Undone {
                findings: 3,
                labels: vec!["E01".into(), "E02".into(), "E03".into()],
            })
        );
        assert_eq!(act(&mut m, Action::Undo), []);
        assert_eq!(m.status, Some(Status::Refused(Refusal::NothingToUndo)));
    }

    #[test]
    fn x_clears_an_entry_back_to_pending_and_u_puts_it_back() {
        let mut m = sample();
        let effects = act(&mut m, Action::Accept);
        written(&mut m, effects);
        m.selected = 0;
        let effects = act(&mut m, Action::Clear);
        assert_eq!(
            decided(&effects),
            [
                (1, State::Pending, None),
                (2, State::Pending, None),
                (4, State::Pending, None)
            ]
        );
        written(&mut m, effects);
        assert_eq!(states(&m), [State::Pending; 4]);
        assert_eq!(m.status, Some(Status::Cleared { findings: 3 }));
        assert_eq!(
            m.selected_entry(),
            Some(Entry::Row(1)),
            "on to the next pending row, as after a and r"
        );
        assert_eq!(act(&mut m, Action::Clear), []);
        assert_eq!(m.status, Some(Status::Refused(Refusal::NothingToClear)));
        let effects = act(&mut m, Action::Undo);
        assert_eq!(
            decided(&effects),
            [
                (1, State::Accepted, None),
                (2, State::Accepted, None),
                (4, State::Accepted, None)
            ]
        );
    }

    #[test]
    fn x_on_a_member_clears_it_alone_and_on_a_row_only_the_decided() {
        let mut m = sample();
        let effects = act(&mut m, Action::Accept);
        written(&mut m, effects);
        m.selected = 0;
        act(&mut m, Action::Toggle);
        m.selected = 2;
        assert_eq!(m.selected_entry(), Some(Entry::Member(0, 1)));
        let effects = act(&mut m, Action::Clear);
        assert_eq!(decided(&effects), [(2, State::Pending, None)]);
        written(&mut m, effects);
        m.selected = 0;
        assert_eq!(
            decided(&act(&mut m, Action::Clear)),
            [(1, State::Pending, None), (4, State::Pending, None)]
        );
    }

    #[test]
    fn undo_restores_an_earlier_wording() {
        let mut m = sample();
        m.selected = 1;
        act(&mut m, Action::Edit);
        let effects = act(&mut m, Action::Reword("Snacks every day!".into()));
        written(&mut m, effects);
        m.filter = Filter::All;
        m.selected = 1;
        let effects = act(&mut m, Action::Reject);
        written(&mut m, effects);
        let effects = act(&mut m, Action::Undo);
        assert_eq!(
            decided(&effects),
            [(3, State::Accepted, Some("Snacks every day!"))]
        );
    }

    #[test]
    fn a_member_is_decided_alone_and_the_row_decides_the_rest() {
        let mut m = sample();
        m.filter = Filter::Only(State::Pending);
        act(&mut m, Action::Toggle);
        assert_eq!(
            m.entries(),
            [
                Entry::Row(0),
                Entry::Member(0, 0),
                Entry::Member(0, 1),
                Entry::Member(0, 3),
                Entry::Row(1)
            ]
        );
        m.selected = 2;
        let effects = act(&mut m, Action::Reject);
        assert_eq!(decided(&effects), [(2, State::Rejected, None)]);
        written(&mut m, effects);
        // E02's member left the pending list; E03's took its place.
        assert_eq!(m.selected_entry(), Some(Entry::Member(0, 3)));
        assert_eq!(m.row_state(0), None, "mixed");
        m.selected = 0;
        let effects = act(&mut m, Action::Accept);
        assert_eq!(
            decided(&effects),
            [(1, State::Accepted, None), (4, State::Accepted, None)],
            "only the members the filter shows"
        );
    }

    #[test]
    fn a_row_decision_keeps_a_member_decided_alone() {
        let mut m = sample();
        m.filter = Filter::All;
        act(&mut m, Action::Toggle);
        m.selected = 2;
        let effects = act(&mut m, Action::Reject);
        written(&mut m, effects);
        // The row shows E02's rejection too, but `Accept` on it decides only the pending members.
        m.selected = 0;
        let effects = act(&mut m, Action::Accept);
        assert_eq!(
            decided(&effects),
            [(1, State::Accepted, None), (4, State::Accepted, None)]
        );
        written(&mut m, effects);
        let kept = Kept {
            findings: 1,
            state: State::Rejected,
        };
        assert_eq!(
            m.status,
            Some(was_decided(State::Accepted, 2, 0, Some(kept)))
        );
        // None pending: the row flips as a whole.
        m.selected = 0;
        let effects = act(&mut m, Action::Reject);
        assert_eq!(
            decided(&effects),
            [(1, State::Rejected, None), (4, State::Rejected, None)]
        );
        written(&mut m, effects);
        assert_eq!(m.status, Some(was_decided(State::Rejected, 2, 0, None)));
    }

    #[test]
    fn editing_a_row_rewords_its_pending_members() {
        let mut run = crate::review::model::tests_support::run();
        run.findings[1].original = "Let's have snacks together everyday.".into();
        run.findings[1].suggestion = "Let's have snacks together every day.".into();
        run.findings[1].occurrences[0].start_ms = 894_190;
        let mut m = Review::new(run, std::collections::HashMap::new());
        m.filter = Filter::All;
        // E02's two "everyday" findings are one row; reject the first alone.
        let row = m.rows.iter().position(|r| r.members == [1, 2]).unwrap();
        m.expanded.insert(row);
        m.selected = m
            .entries()
            .iter()
            .position(|&e| e == Entry::Member(row, 1))
            .unwrap();
        let effects = act(&mut m, Action::Reject);
        written(&mut m, effects);
        m.selected = m
            .entries()
            .iter()
            .position(|&e| e == Entry::Row(row))
            .unwrap();
        act(&mut m, Action::Edit);
        assert_eq!(
            decided(&act(&mut m, Action::Reword("Snacks every day!".into()))),
            [(3, State::Accepted, Some("Snacks every day!"))]
        );
    }

    #[test]
    fn an_edit_equal_to_the_suggestion_is_a_plain_accept() {
        let mut m = sample();
        m.selected = 1;
        act(&mut m, Action::Edit);
        let effects = act(
            &mut m,
            Action::Reword("Let's have snacks together every day.".into()),
        );
        assert_eq!(decided(&effects), [(3, State::Accepted, None)]);
    }

    #[test]
    fn an_empty_edit_is_refused_and_esc_cancels() {
        let mut m = sample();
        act(&mut m, Action::Edit);
        assert_eq!(act(&mut m, Action::Reword(String::new())), []);
        assert!(m.editing.is_some());
        assert_eq!(m.status, Some(Status::Refused(Refusal::EmptyWording)));
        act(&mut m, Action::CancelEdit);
        assert!(m.editing.is_none());
        assert_eq!(states(&m), [State::Pending; 4]);
    }

    /// `sample()` with E02's snacks row edited and `Reword("Snacks!")` sent: the write it asks for.
    fn snacks_reworded(m: &mut Review) -> Vec<Effect> {
        m.selected = 1;
        act(m, Action::Edit);
        act(m, Action::Reword("Snacks!".into()))
    }

    /// The message once a save failed with `error`.
    fn not_saved_as(error: &str) -> Status {
        Status::Failed {
            what: Failure::Save,
            error: error.into(),
        }
    }

    // The UI keeps the words typed while the edit is open, so the edit ends only once the save
    // says they are kept: a write that is still out may yet fail.
    #[test]
    fn an_edit_stays_open_until_its_save_answers() {
        let mut m = sample();
        let effects = snacks_reworded(&mut m);
        assert_eq!(decided(&effects), [(3, State::Accepted, Some("Snacks!"))]);
        assert!(m.editing.is_some());
        written(&mut m, effects);
        assert_eq!(m.editing, None);
        assert_eq!(m.status, Some(was_decided(State::Accepted, 1, 0, None)));
    }

    // Nothing was kept, so the words typed stay for another try, and the edit decides what it
    // decided when it opened.
    #[test]
    fn a_failed_save_leaves_the_edit_open_with_its_findings() {
        let mut m = sample();
        let effects = snacks_reworded(&mut m);
        let sent = effects.clone();
        update(&mut m, not_saved(effects, "disk full"), now());
        assert_eq!(
            m.editing,
            Some(Edit {
                entry: EntryKey::Row(vec![3]),
                findings: vec![3],
            })
        );
        assert_eq!(m.status, Some(not_saved_as("disk full")));
        assert_eq!(states(&m), [State::Pending; 4]);
        assert_eq!(act(&mut m, Action::Reword("Snacks!".into())), sent);
    }

    // Review takes the save's answer before any key sent while it was out: a second Return finds
    // the edit ended and the decision on the line; an Esc after a failure ends the edit and leaves
    // the failure on the line.
    #[test]
    fn a_reword_or_a_cancel_after_the_save_acts_on_the_edit_as_it_left_it() {
        let mut m = sample();
        let effects = snacks_reworded(&mut m);
        written(&mut m, effects);
        assert_eq!(act(&mut m, Action::Reword("Snacks again".into())), []);
        assert_eq!(m.status, Some(was_decided(State::Accepted, 1, 0, None)));
        let mut m = sample();
        let effects = snacks_reworded(&mut m);
        update(&mut m, not_saved(effects, "disk full"), now());
        assert!(m.editing.is_some());
        act(&mut m, Action::CancelEdit);
        assert_eq!(m.editing, None);
        assert_eq!(m.status, Some(not_saved_as("disk full")));
    }

    // A Reword that would change nothing sends no write, so no answer is coming to end the edit.
    #[test]
    fn a_reword_already_decided_so_ends_the_edit_at_once() {
        let mut m = sample();
        decide_as(&mut m, &[3], State::Accepted, Some("Snacks!"));
        assert_eq!(snacks_reworded(&mut m), []);
        assert_eq!(m.editing, None);
        assert_eq!(
            m.status,
            Some(Status::Refused(Refusal::Already {
                state: State::Accepted
            }))
        );
    }

    // An edit none of whose findings is left, which only a UI that set it itself can hold:
    // nothing is decided, and the edit ends.
    #[test]
    fn a_reword_with_no_finding_left_decides_nothing_and_says_so() {
        let mut m = sample();
        m.editing = Some(Edit {
            entry: EntryKey::Member(99),
            findings: vec![99],
        });
        assert_eq!(act(&mut m, Action::Reword("Fixed.".into())), []);
        assert_eq!(m.editing, None);
        assert_eq!(m.status, Some(Status::Refused(Refusal::EditOutOfDate)));
    }

    // An edit is of the selected entry, and `Reword` decides that entry wherever it is: one the
    // selection leaves ends, saying nothing, as `CancelEdit` says nothing.
    #[test]
    fn moving_off_an_edit_ends_it() {
        let mut m = sample();
        act(&mut m, Action::Edit);
        assert!(m.editing.is_some());
        act(&mut m, Action::Move(1));
        assert_eq!((m.editing.clone(), m.status.clone()), (None, None));
        let lyric = EntryKey::Row(vec![1, 2, 4]);
        let snacks = EntryKey::Row(vec![3]);
        // From an edit on the entry the first names, the actions after it. The lyric's row has a
        // member of E02, so the files list's way off it is from E02's snacks row to E01.
        let cases = [
            (&lyric, vec![Action::Select(snacks.clone())]),
            (&lyric, vec![Action::NextFile]),
            (&snacks, vec![Action::PreviousFile]),
            (
                &snacks,
                vec![Action::SelectFile(path(1)), Action::ShowFileFindings],
            ),
            (
                &lyric,
                vec![Action::SetFilter(Filter::Only(State::Accepted))],
            ),
        ];
        for (from, actions) in cases {
            let mut m = sample();
            act(&mut m, Action::Select(from.clone()));
            act(&mut m, Action::Edit);
            assert!(m.editing.is_some());
            let what = format!("{actions:?} from {from:?}");
            for action in actions {
                act(&mut m, action);
            }
            assert_eq!(m.editing, None, "{what}");
        }
        // A decision moves on once it is written.
        let mut m = sample();
        act(&mut m, Action::Edit);
        let effects = act(&mut m, Action::Accept);
        assert!(m.editing.is_some(), "still on the row");
        written(&mut m, effects);
        assert_eq!((m.selected, m.editing.clone()), (1, None));
    }

    #[test]
    fn an_edit_stays_while_its_entry_stays_selected() {
        let mut m = sample();
        act(&mut m, Action::Edit);
        for action in [
            Action::Toggle,
            Action::Select(EntryKey::Row(vec![1, 2, 4])),
            Action::Move(0),
        ] {
            let what = format!("{action:?}");
            act(&mut m, action);
            assert!(m.editing.is_some(), "{what}");
        }
        assert!(m.expanded.contains(&0));
        assert_eq!(
            decided(&act(&mut m, Action::Reword("Snacks.".into()))),
            [
                (1, State::Accepted, Some("Snacks.")),
                (2, State::Accepted, Some("Snacks.")),
                (4, State::Accepted, Some("Snacks.")),
            ]
        );
    }

    #[test]
    fn collapsing_from_the_member_being_edited_ends_the_edit() {
        let mut m = sample();
        act(&mut m, Action::Toggle);
        act(&mut m, Action::Move(1));
        assert_eq!(m.selected_entry(), Some(Entry::Member(0, 0)));
        act(&mut m, Action::Edit);
        assert_eq!(
            m.editing.as_ref().map(|e| &e.entry),
            Some(&EntryKey::Member(1))
        );
        act(&mut m, Action::Toggle);
        assert_eq!(m.selected_entry(), Some(Entry::Row(0)));
        assert_eq!(m.editing, None);
    }

    /// `sample()` with the lyric row edited under the pending filter, then E02 checked again: 2
    /// comes back as 9, which takes the row's decision, so the filter shows none of the row's
    /// members and the edit ends.
    fn an_edit_a_recheck_hid() -> Review {
        let mut m = sample();
        decide_as(&mut m, &[1, 4], State::Accepted, None);
        m.filter = Filter::Only(State::Pending);
        act(&mut m, Action::Edit);
        let back = Input::ReadBack {
            path: path(2),
            layout_replacements: HashSet::new(),
            view: Ok(Run {
                files: vec![tests_support::file(2)],
                findings: vec![
                    finding(9, 2, TYPO, FIXED, 165_060),
                    finding(
                        3,
                        2,
                        "Let's have snacks together everyday.",
                        "Let's have snacks together every day.",
                        894_190,
                    ),
                ],
                ..Run::default()
            }),
        };
        let effects = update(&mut m, back, now());
        written(&mut m, effects);
        assert_eq!(m.entries(), [Entry::Row(1)]);
        m
    }

    // An inherited decision that hides the edited row ends the edit and says why.
    #[test]
    fn an_inherited_decision_hiding_the_edited_row_ends_the_edit() {
        let m = an_edit_a_recheck_hid();
        assert_eq!(m.editing, None);
        assert_eq!(
            m.status,
            Some(Status::EditEnded {
                label: "E02".into()
            })
        );
    }

    // A failed save leaves an open edit on a shown row with its words, and the next Return retries
    // the same save again.
    #[test]
    fn a_failed_save_keeps_an_edit_on_a_shown_row() {
        let mut m = sample();
        m.filter = Filter::Only(State::Pending);
        act(&mut m, Action::Edit);
        let editing = m.editing.clone();
        assert!(editing.is_some());
        let effects = act(&mut m, Action::Reword("Mine.".into()));
        let sent = effects.clone();
        update(&mut m, not_saved(effects, "disk full"), now());
        assert_eq!(m.editing, editing);
        assert_eq!(m.status, Some(not_saved_as("disk full")));
        assert_eq!(act(&mut m, Action::Reword("Mine.".into())), sent);
    }

    #[test]
    fn recheck_hiding_edited_row_under_filter_ends_the_edit() {
        let mut m = sample();
        m.filter = Filter::Only(State::Pending);
        m.selected = 1;
        act(&mut m, Action::Edit);
        assert!(m.editing.is_some());
        let mut view = Run {
            files: vec![tests_support::file(2)],
            findings: vec![
                finding(2, 2, TYPO, FIXED, 165_060),
                finding(
                    3,
                    2,
                    "Let's have snacks together everyday.",
                    "Let's have snacks together every day.",
                    894_190,
                ),
            ],
            ..Run::default()
        };
        view.decisions.insert(
            3,
            Decision {
                finding: 3,
                state: State::Accepted,
                edited: None,
                layout: None,
                at: now(),
                retime_skipped: Vec::new(),
            },
        );
        update(
            &mut m,
            Input::ReadBack {
                path: path(2),
                layout_replacements: HashSet::new(),
                view: Ok(view),
            },
            now(),
        );
        assert_eq!(m.editing, None);
        assert_eq!(
            m.status,
            Some(Status::EditEnded {
                label: "E02".into()
            })
        );
    }

    #[test]
    fn recheck_collapsing_edited_member_group_rekeys_edit_to_row() {
        let mut m = Review::new(
            Run {
                name: "two-member".into(),
                files: vec![tests_support::file(1), tests_support::file(2)],
                findings: vec![
                    finding(1, 1, TYPO, FIXED, 165_060),
                    finding(2, 2, TYPO, FIXED, 165_060),
                ],
                ..Run::default()
            },
            HashMap::new(),
        );
        act(&mut m, Action::Toggle);
        act(&mut m, Action::Move(1));
        assert_eq!(m.selected_entry(), Some(Entry::Member(0, 0)));
        act(&mut m, Action::Edit);
        assert_eq!(
            m.editing.as_ref().map(|e| &e.entry),
            Some(&EntryKey::Member(1))
        );
        let back = Input::ReadBack {
            path: path(2),
            layout_replacements: HashSet::new(),
            view: Ok(Run {
                files: vec![tests_support::file(2)],
                findings: vec![],
                ..Run::default()
            }),
        };
        update(&mut m, back, now());
        assert_eq!(m.entries(), [Entry::Row(0)]);
        assert_eq!(m.selected_key(), Some(EntryKey::Row(vec![1])));
        assert_eq!(
            m.editing.as_ref().map(|e| &e.entry),
            Some(&EntryKey::Row(vec![1]))
        );
        assert!(m.editing.is_some());
        act(&mut m, Action::Dismiss);
        assert!(m.editing.is_some());
    }

    #[test]
    fn delayed_decision_write_preserves_newer_edit_on_another_row() {
        let mut m = sample();
        let row1 = m.entry_key(Entry::Row(1));
        let accept_effects = act(&mut m, Action::Accept);
        assert_eq!(accept_effects.len(), 1);
        act(&mut m, Action::Move(1));
        act(&mut m, Action::Edit);
        assert_eq!(m.selected_key(), Some(row1.clone()));
        assert_eq!(m.editing.as_ref().map(|e| &e.entry), Some(&row1));
        written(&mut m, accept_effects);
        assert_eq!(m.selected_key(), Some(row1.clone()));
        assert_eq!(m.editing.as_ref().map(|e| &e.entry), Some(&row1));
    }

    #[test]
    fn delayed_undo_write_preserves_newer_edit_on_another_row() {
        let mut m = sample();
        let row1 = m.entry_key(Entry::Row(1));
        let accept_effects = act(&mut m, Action::Accept);
        written(&mut m, accept_effects);
        let undo_effects = act(&mut m, Action::Undo);
        assert_eq!(undo_effects.len(), 1);
        act(&mut m, Action::Select(row1.clone()));
        act(&mut m, Action::Edit);
        assert_eq!(m.selected_key(), Some(row1.clone()));
        assert_eq!(m.editing.as_ref().map(|e| &e.entry), Some(&row1));
        written(&mut m, undo_effects);
        assert_eq!(m.selected_key(), Some(row1.clone()));
        assert_eq!(m.editing.as_ref().map(|e| &e.entry), Some(&row1));
    }

    #[test]
    fn delayed_write_that_hides_the_edited_row_still_ends_the_edit() {
        let mut m = sample();
        m.filter = Filter::Only(State::Pending);
        let row0 = m.entry_key(Entry::Row(0));
        let accept_effects = act(&mut m, Action::Accept);
        assert_eq!(accept_effects.len(), 1);
        act(&mut m, Action::Edit);
        assert_eq!(m.editing.as_ref().map(|e| &e.entry), Some(&row0));
        written(&mut m, accept_effects);
        assert_eq!(m.entries(), [Entry::Row(1)]);
        assert_eq!(m.editing, None);
    }

    #[test]
    fn delayed_write_hiding_earlier_row_keeps_newer_edit_selected_under_filter() {
        let mut m = tests_support::many(3);
        m.filter = Filter::Only(State::Pending);
        let row1 = m.entry_key(Entry::Row(1));
        let accept_effects = act(&mut m, Action::Accept);
        act(&mut m, Action::Move(1));
        act(&mut m, Action::Edit);
        assert_eq!(m.selected_key(), Some(row1.clone()));
        written(&mut m, accept_effects);
        assert_eq!(m.entries(), [Entry::Row(1), Entry::Row(2)]);
        assert_eq!(m.selected_key(), Some(row1.clone()));
        assert_eq!(m.editing.as_ref().map(|e| &e.entry), Some(&row1));
    }

    #[test]
    fn delayed_write_hiding_edited_member_under_filter_ends_edit() {
        let mut m = Review::new(
            Run {
                name: "two-member".into(),
                files: vec![tests_support::file(1), tests_support::file(2)],
                findings: vec![
                    finding(1, 1, TYPO, FIXED, 165_060),
                    finding(2, 2, TYPO, FIXED, 165_060),
                ],
                ..Run::default()
            },
            HashMap::new(),
        );
        m.filter = Filter::Only(State::Pending);
        act(&mut m, Action::Toggle);
        act(&mut m, Action::Move(1));
        assert_eq!(m.selected_entry(), Some(Entry::Member(0, 0)));
        let accept_effects = act(&mut m, Action::Accept);
        act(&mut m, Action::Edit);
        assert_eq!(
            m.editing.as_ref().map(|e| &e.entry),
            Some(&EntryKey::Member(1))
        );
        written(&mut m, accept_effects);
        assert_eq!(m.entries(), [Entry::Row(0), Entry::Member(0, 1)]);
        assert_eq!(m.editing, None);
    }

    #[test]
    fn delayed_reword_write_preserves_newer_edit_on_another_row() {
        let mut m = sample();
        let row1 = m.entry_key(Entry::Row(1));
        act(&mut m, Action::Edit);
        let reword_effects = act(&mut m, Action::Reword("First.".into()));
        assert_eq!(reword_effects.len(), 1);
        act(&mut m, Action::CancelEdit);
        act(&mut m, Action::Move(1));
        act(&mut m, Action::Edit);
        assert_eq!(m.selected_key(), Some(row1.clone()));
        assert_eq!(m.editing.as_ref().map(|e| &e.entry), Some(&row1));
        written(&mut m, reword_effects);
        assert_eq!(m.selected_key(), Some(row1.clone()));
        assert_eq!(m.editing.as_ref().map(|e| &e.entry), Some(&row1));
    }

    #[test]
    fn a_files_findings_the_filter_hides_are_not_shown_and_the_status_line_says_so() {
        let mut m = sample();
        m.filter = Filter::Only(State::Rejected);
        m.pane = Pane::Files;
        assert_eq!(act(&mut m, Action::ShowFileFindings), []);
        assert_eq!(m.pane, Pane::Files);
        assert_eq!(
            m.status,
            Some(Status::Refused(Refusal::NoFindingsShown {
                label: "E01".into()
            }))
        );
    }

    #[test]
    fn a_failed_write_changes_nothing() {
        let mut m = sample();
        let Some(Effect::Task(Task::Write {
            purpose, decisions, ..
        })) = act(&mut m, Action::Accept).pop()
        else {
            panic!("expected a write");
        };
        update(
            &mut m,
            Input::Written {
                purpose,
                decisions,
                result: Err("disk full".into()),
            },
            now(),
        );
        assert_eq!(states(&m), [State::Pending; 4]);
        assert_eq!(m.undo.len(), 0);
        assert_eq!(
            m.status,
            Some(Status::Failed {
                what: Failure::Save,
                error: "disk full".into(),
            })
        );
    }

    #[test]
    fn the_filter_cycles_and_keeps_the_selected_row() {
        let mut m = sample();
        assert_eq!(m.filter, Filter::All);
        m.selected = 1;
        act(&mut m, Action::SetFilter(Filter::Only(State::Pending)));
        assert_eq!(m.filter, Filter::Only(State::Pending));
        assert_eq!(m.selected_entry(), Some(Entry::Row(1)));
        act(&mut m, Action::SetFilter(Filter::Only(State::Accepted)));
        assert_eq!(m.filter, Filter::Only(State::Accepted));
        assert_eq!(m.entries(), []);
        act(&mut m, Action::SetFilter(Filter::Only(State::Rejected)));
        act(&mut m, Action::SetFilter(Filter::All));
        assert_eq!(m.filter, Filter::All);
    }

    #[test]
    fn review_opens_on_every_finding_at_the_first_pending_row() {
        let accepted = |id| Decision {
            finding: id,
            state: State::Accepted,
            edited: None,
            layout: None,
            at: now(),
            retime_skipped: Vec::new(),
        };
        let opened = |ids: &[u64]| {
            let mut run = crate::review::model::tests_support::run();
            for &id in ids {
                run.decisions.insert(id, accepted(id));
            }
            Review::new(run, std::collections::HashMap::new())
        };
        let m = opened(&[1, 2, 4]);
        assert_eq!(m.entries(), [Entry::Row(0), Entry::Row(1)]);
        assert_eq!(m.selected_entry(), Some(Entry::Row(1)));
        // Nothing pending: the top.
        assert_eq!(opened(&[1, 2, 3, 4]).selected, 0);
    }

    #[test]
    fn n_and_p_jump_between_files() {
        let mut m = sample();
        act(&mut m, Action::NextFile);
        assert_eq!(m.selected_entry(), Some(Entry::Row(1)));
        act(&mut m, Action::NextFile);
        assert_eq!(m.status, Some(Status::Refused(Refusal::LastFile)));
        act(&mut m, Action::PreviousFile);
        assert_eq!(m.selected_entry(), Some(Entry::Row(0)));
        act(&mut m, Action::PreviousFile);
        assert_eq!(m.status, Some(Status::Refused(Refusal::FirstFile)));
        // Expanded, the group's members are in their own files.
        act(&mut m, Action::Toggle);
        act(&mut m, Action::NextFile);
        assert_eq!(m.selected_entry(), Some(Entry::Member(0, 1)));
        act(&mut m, Action::Select(EntryKey::Row(vec![3])));
        act(&mut m, Action::PreviousFile);
        assert_eq!(
            m.selected_entry(),
            Some(Entry::Member(0, 3)),
            "E02's row is after E03's member"
        );
    }

    #[test]
    fn enter_on_a_member_collapses_its_group() {
        let mut m = sample();
        act(&mut m, Action::Toggle);
        act(&mut m, Action::Select(EntryKey::Member(1)));
        act(&mut m, Action::Toggle);
        assert_eq!(m.entries(), [Entry::Row(0), Entry::Row(1)]);
        assert_eq!(m.selected_entry(), Some(Entry::Row(0)));
    }

    #[test]
    fn o_opens_a_line_on_its_first_frame_on_the_default_track() {
        let mut m = sample();
        let moment = Moment {
            file: path(1),
            start_us: 165_064_500,
            sid: Some(1),
            aid: None,
        };
        let effects = act(&mut m, Action::Play);
        assert_eq!(effects, [Effect::Task(Task::Stamp(moment.clone()))]);
        assert_eq!(m.status, Some(opening("E01", 165_060)));
        assert_eq!(
            stat(&mut m, effects, Some(stamp(1))),
            open(moment.clone(), How::Load)
        );
        // Again on the same line: the same moment, so that mpv goes back to its first frame.
        let effects = act(&mut m, Action::Play);
        assert_eq!(
            stat(&mut m, effects, Some(stamp(1))),
            open(moment, How::Seek)
        );
    }

    /// The player command review sends once `Play`'s stat (the one task in `effects`)
    /// reads `stamp`.
    fn stat(m: &mut Review, effects: Vec<Effect>, stamp: Option<(u64, Timestamp)>) -> Vec<Effect> {
        let [Effect::Task(Task::Stamp(moment))] = <[Effect; 1]>::try_from(effects).unwrap() else {
            panic!("expected the stat of the file to open");
        };
        update(m, Input::Stamped { moment, stamp }, now())
    }

    /// The moment whose file check `effects`, `Play`'s, asks for.
    fn asked(effects: Vec<Effect>) -> Moment {
        let [Effect::Task(Task::Stamp(moment))] = <[Effect; 1]>::try_from(effects).unwrap() else {
            panic!("expected the stat of the file to open");
        };
        moment
    }

    /// What review does once the check of `moment`'s file reads `stamp`.
    fn checked(m: &mut Review, moment: &Moment, stamp: Option<(u64, Timestamp)>) -> Vec<Effect> {
        let moment = moment.clone();
        update(m, Input::Stamped { moment, stamp }, now())
    }

    /// The stamp of a file `size` bytes long.
    fn stamp(size: u64) -> (u64, Timestamp) {
        (size, now())
    }

    fn open(moment: Moment, how: How) -> Vec<Effect> {
        vec![Effect::Player(PlayerCommand::Open {
            moment,
            how,
            options: player::load_options(),
            play: false,
            force_pause: false,
            existing_only: false,
        })]
    }

    /// The Open of `moment` with a Space held for it: it lands playing.
    fn open_to_play(moment: Moment, how: How) -> Vec<Effect> {
        vec![Effect::Player(PlayerCommand::Open {
            moment,
            how,
            options: player::load_options(),
            play: true,
            force_pause: false,
            existing_only: false,
        })]
    }

    /// A Space: pause, or resume.
    fn space(m: &mut Review) -> Vec<Effect> {
        act(m, Action::Playback(Playback::Pause))
    }

    #[test]
    fn o_opens_a_timing_finding_on_the_frame_that_shows_it() {
        let mut m = crate::review::model::tests_support::with_timing();
        m.selected = 1;
        assert_eq!(
            act(&mut m, Action::Play),
            [Effect::Task(Task::Stamp(Moment {
                file: path(1),
                start_us: 763_763_000,
                sid: Some(1),
                aid: None,
            }))]
        );
        assert_eq!(m.status, Some(opening("E01", 763_763)));
    }

    // With no frame that shows its error, it opens on its first moved line as a line opens: on
    // that line's first frame.
    #[test]
    fn a_timing_finding_with_no_frame_opens_on_its_first_moved_lines_first_frame() {
        let mut m = crate::review::model::tests_support::with_timing();
        for f in &mut m.run.findings {
            if let Some(t) = &mut f.timing {
                for s in &mut t.stretches {
                    s.frame_ms = None;
                }
            }
        }
        m.selected = 1;
        assert_eq!(
            act(&mut m, Action::Play),
            [Effect::Task(Task::Stamp(Moment {
                file: path(1),
                start_us: 1_004_500,
                sid: Some(1),
                aid: None,
            }))]
        );
        assert_eq!(m.status, Some(opening("E01", 1_000)));
    }

    // mpv counts a time before 0:00 back from the end.
    #[test]
    fn a_line_before_the_start_opens_at_the_start() {
        let mut m = sample();
        m.run.findings[0].occurrences[0].start_ms = -35;
        let effects = act(&mut m, Action::Play);
        let [Effect::Task(Task::Stamp(moment))] = &effects[..] else {
            panic!("expected the stat: {effects:?}");
        };
        assert_eq!(moment.start_us, 0);
    }

    // The file review last had the player load, unchanged on disk since, is sought; a load
    // otherwise: another file, the same one changed, or one never loaded.
    #[test]
    fn the_same_file_unchanged_since_its_load_is_sought() {
        let mut m = sample();
        let how = |m: &mut Review, read: (u64, Timestamp)| {
            let effects = act(m, Action::Play);
            match &stat(m, effects, Some(read))[..] {
                [Effect::Player(PlayerCommand::Open { how, .. })] => *how,
                other => panic!("expected an open: {other:?}"),
            }
        };
        assert_eq!(how(&mut m, stamp(1)), How::Load);
        assert_eq!(how(&mut m, stamp(1)), How::Seek);
        // A remux in place: the same path, another size; or, one letter fixed, the same size and a
        // later mtime.
        assert_eq!(how(&mut m, stamp(2)), How::Load);
        assert_eq!(how(&mut m, stamp(2)), How::Seek);
        let later = (2, now() + jiff::SignedDuration::from_secs(1));
        assert_eq!(how(&mut m, later), How::Load);
        assert_eq!(how(&mut m, later), How::Seek);
        act(&mut m, Action::NextFile);
        assert_eq!(how(&mut m, later), How::Load);
        act(&mut m, Action::PreviousFile);
        assert_eq!(how(&mut m, later), How::Load);
    }

    // What review forgets lets the next `Play` load: any close, and any open that failed, at once
    // or later.
    #[test]
    fn review_forgets_its_load_once_the_player_closes_or_an_open_fails() {
        let gone = PlayerError::CouldNotOpen { file: path(1) };
        for (after, said) in [
            (Input::Closed(Ok(())), Status::Closed),
            (
                Input::Closed(Err(PlayerError::NotOpen)),
                Status::NotOpen {
                    asked: Asked::Close,
                },
            ),
            (Input::Opened(Err(PlayerError::NoAnswer)), Status::NoAnswer),
            (
                Input::PlayerFailed(gone),
                Status::CouldNotOpen {
                    label: "E01".into(),
                },
            ),
        ] {
            let mut m = sample();
            let effects = act(&mut m, Action::Play);
            stat(&mut m, effects, Some(stamp(1)));
            update(&mut m, Input::Opened(Ok(Opened { paused: true })), now());
            let effects = act(&mut m, Action::Play);
            assert!(matches!(
                stat(&mut m, effects, Some(stamp(1)))[..],
                [Effect::Player(PlayerCommand::Open { how: How::Seek, .. })]
            ));
            // A close's answer is to review's Close.
            if matches!(after, Input::Closed(_)) {
                act(&mut m, Action::ClosePlayer);
            }
            update(&mut m, after, now());
            assert_eq!(m.status.as_ref(), Some(&said));
            let effects = act(&mut m, Action::Play);
            assert!(
                matches!(
                    stat(&mut m, effects, Some(stamp(1)))[..],
                    [Effect::Player(PlayerCommand::Open { how: How::Load, .. })]
                ),
                "after {said:?}"
            );
        }
    }

    // Each report's message, with what was asked and the file by the list's name; an error with
    // text keeps its words.
    #[test]
    fn each_thing_a_player_reports_is_its_message() {
        let error = |e| Input::Opened(Err(e));
        let failed = |what, error: &str| Status::Failed {
            what,
            error: error.into(),
        };
        for (input, said) in [
            (
                Input::Opened(Ok(Opened { paused: true })),
                Status::Opened { paused: true },
            ),
            (
                Input::Opened(Ok(Opened { paused: false })),
                Status::Opened { paused: false },
            ),
            (
                error(PlayerError::NotOpen),
                Status::NotOpen { asked: Asked::Open },
            ),
            (error(PlayerError::NoFile), Status::NoFile),
            (error(PlayerError::StillOpening), Status::StillOpening),
            (
                error(PlayerError::CouldNotOpen { file: path(2) }),
                Status::CouldNotOpen {
                    label: "E02".into(),
                },
            ),
            (error(PlayerError::NoAnswer), Status::NoAnswer),
            (error(PlayerError::HungUp), Status::HungUp),
            (error(PlayerError::NoVideo), Status::NoVideo),
            (
                error(PlayerError::Mpv("invalid parameter".into())),
                failed(Failure::Mpv, "invalid parameter"),
            ),
            (
                error(PlayerError::Failed(
                    "mpv not found: install mpv to open findings".into(),
                )),
                failed(
                    Failure::Player,
                    "mpv not found: install mpv to open findings",
                ),
            ),
            (
                Input::Played(Err(PlayerError::NotOpen)),
                Status::NotOpen {
                    asked: Asked::Playback,
                },
            ),
            (
                Input::Closed(Err(PlayerError::NotOpen)),
                Status::NotOpen {
                    asked: Asked::Close,
                },
            ),
            (
                Input::PlayerFailed(PlayerError::CouldNotOpen { file: path(1) }),
                Status::CouldNotOpen {
                    label: "E01".into(),
                },
            ),
        ] {
            let mut m = sample();
            update(&mut m, input, now());
            assert_eq!(m.status, Some(said));
        }
    }

    #[test]
    fn a_timing_finding_with_no_line_of_its_track_to_open_says_so() {
        let mut m = crate::review::model::tests_support::with_timing();
        for f in &mut m.run.findings {
            if let Some(t) = &mut f.timing {
                for s in &mut t.stretches {
                    (s.first, s.last, s.frame_ms) = (None, None, None);
                }
            }
        }
        m.selected = 1;
        assert_eq!(act(&mut m, Action::Play), []);
        assert_eq!(m.status, Some(Status::Refused(Refusal::NothingToOpen)));
    }

    #[test]
    fn a_play_waits_for_its_check_and_opens_when_it_comes() {
        let mut m = sample();
        let moment = Moment {
            file: path(1),
            start_us: 165_064_500,
            sid: Some(1),
            aid: None,
        };
        assert_eq!(
            act(&mut m, Action::Play),
            [Effect::Task(Task::Stamp(moment.clone()))]
        );
        assert_eq!(m.stamping, Some(moment.clone()));
        assert_eq!(
            checked(&mut m, &moment, Some(stamp(1))),
            open(moment, How::Load)
        );
        assert_eq!(m.stamping, None);
    }

    // A check that answers after a newer press opens nothing and changes nothing: the user has
    // moved on to another moment.
    #[test]
    fn only_the_newest_plays_check_opens() {
        let mut m = sample();
        let recorded = (m.run.files[0].size, m.run.files[0].mtime);
        let effects = act(&mut m, Action::Play);
        stat(&mut m, effects, Some(recorded));
        let loaded = m.loaded.clone();
        assert!(loaded.is_some());
        let e01 = asked(act(&mut m, Action::Play));
        act(&mut m, Action::Move(1));
        let e02 = asked(act(&mut m, Action::Play));
        assert_eq!(e02.file, path(2));
        let said = m.status.clone();
        assert_eq!(checked(&mut m, &e01, None), []);
        assert_eq!(m.stamping, Some(e02.clone()));
        assert_eq!(m.loaded, loaded);
        assert_eq!(m.status, said);
        assert_eq!(m.notes, HashMap::new());
        assert_eq!(checked(&mut m, &e02, Some(stamp(1))), open(e02, How::Load));
    }

    #[test]
    fn the_same_press_twice_opens_once() {
        let mut m = sample();
        let first = asked(act(&mut m, Action::Play));
        let second = asked(act(&mut m, Action::Play));
        assert_eq!(first, second);
        assert_eq!(
            checked(&mut m, &first, Some(stamp(1))),
            open(first.clone(), How::Load)
        );
        assert_eq!(checked(&mut m, &second, Some(stamp(1))), []);
    }

    #[test]
    fn close_video_ends_the_wait_and_says_so() {
        let mut m = sample();
        let moment = asked(act(&mut m, Action::Play));
        assert_eq!(
            act(&mut m, Action::ClosePlayer),
            [Effect::Player(PlayerCommand::Close)]
        );
        assert_eq!(m.stamping, None);
        let stopped = Some(Status::StoppedWaiting {
            label: "E01".into(),
        });
        assert_eq!(m.status, stopped);
        // With no video open, the player's "nothing open" would read as if the press did nothing.
        update(&mut m, Input::Closed(Err(PlayerError::NotOpen)), now());
        assert_eq!(m.status, stopped);
        assert_eq!(checked(&mut m, &moment, Some(stamp(1))), []);
        assert_eq!(m.status, stopped);
        assert_eq!(m.loaded, None);
    }

    #[test]
    fn close_video_with_no_wait_says_what_the_player_says() {
        let mut m = sample();
        assert_eq!(
            act(&mut m, Action::ClosePlayer),
            [Effect::Player(PlayerCommand::Close)]
        );
        assert_eq!(m.status, None);
        update(&mut m, Input::Closed(Err(PlayerError::NotOpen)), now());
        assert_eq!(
            m.status,
            Some(Status::NotOpen {
                asked: Asked::Close
            })
        );
        // A wait that has ended is no wait: the line keeps the open's words until the close's
        // answer.
        let effects = act(&mut m, Action::Play);
        stat(&mut m, effects, Some(stamp(1)));
        act(&mut m, Action::ClosePlayer);
        assert_eq!(m.status, Some(opening("E01", 165_060)));
        update(&mut m, Input::Closed(Ok(())), now());
        assert_eq!(m.status, Some(Status::Closed));
    }

    #[test]
    fn only_a_close_video_that_ended_a_wait_keeps_nothing_open_off_the_line() {
        let mut m = sample();
        // An open under way, `o` again with its check stuck, then Close Video: the player answers
        // the open before the close, as it takes its commands in order.
        let effects = act(&mut m, Action::Play);
        stat(&mut m, effects, Some(stamp(1)));
        asked(act(&mut m, Action::Play));
        act(&mut m, Action::ClosePlayer);
        let gone = Some(Status::CouldNotOpen {
            label: "E01".into(),
        });
        update(
            &mut m,
            Input::Opened(Err(PlayerError::CouldNotOpen { file: path(1) })),
            now(),
        );
        update(&mut m, Input::Closed(Err(PlayerError::NotOpen)), now());
        assert_eq!(m.status, gone);
        // Close Video again, with no wait left to end.
        act(&mut m, Action::ClosePlayer);
        update(&mut m, Input::Closed(Err(PlayerError::NotOpen)), now());
        assert_eq!(
            m.status,
            Some(Status::NotOpen {
                asked: Asked::Close
            })
        );
        // A press that ends a wait while an older press's answer is still to come: neither answer
        // takes its word away.
        act(&mut m, Action::ClosePlayer);
        asked(act(&mut m, Action::Play));
        act(&mut m, Action::ClosePlayer);
        update(&mut m, Input::Closed(Err(PlayerError::NotOpen)), now());
        update(&mut m, Input::Closed(Err(PlayerError::NotOpen)), now());
        assert_eq!(
            m.status,
            Some(Status::StoppedWaiting {
                label: "E01".into()
            })
        );
    }

    #[test]
    fn moving_the_selection_keeps_the_waiting_play() {
        let mut m = sample();
        let moment = asked(act(&mut m, Action::Play));
        assert_eq!(moment.file, path(1));
        act(&mut m, Action::Move(1));
        assert_eq!(
            checked(&mut m, &moment, Some(stamp(1))),
            open(moment, How::Load)
        );
    }

    #[test]
    fn a_play_that_opens_nothing_ends_an_older_wait() {
        let mut m = crate::review::model::tests_support::with_timing();
        for f in &mut m.run.findings {
            if let Some(t) = &mut f.timing {
                for s in &mut t.stretches {
                    (s.first, s.last, s.frame_ms) = (None, None, None);
                }
            }
        }
        m.selected = 0;
        let moment = asked(act(&mut m, Action::Play));
        m.selected = 1;
        assert_eq!(act(&mut m, Action::Play), []);
        assert_eq!(m.status, Some(Status::Refused(Refusal::NothingToOpen)));
        assert_eq!(m.stamping, None);
        assert_eq!(checked(&mut m, &moment, Some(stamp(1))), []);
    }

    // A share that was down comes back, and only a fresh look can tell.
    #[test]
    fn a_file_marked_missing_is_checked_again() {
        let mut m = sample();
        m.notes.insert(path(1), FileNote::Missing);
        assert!(matches!(
            act(&mut m, Action::Play)[..],
            [Effect::Task(Task::Stamp(_))]
        ));
        assert_eq!(m.status, Some(opening("E01", 165_060)));
    }

    #[test]
    fn a_file_back_opens_and_loses_its_missing_mark() {
        let mut m = sample();
        m.notes.insert(path(1), FileNote::Missing);
        let recorded = (m.run.files[0].size, m.run.files[0].mtime);
        let moment = asked(act(&mut m, Action::Play));
        assert_eq!(
            checked(&mut m, &moment, Some(recorded)),
            open(moment, How::Load)
        );
        assert_eq!(m.notes.get(&path(1)), None);
    }

    #[test]
    fn a_file_found_changed_is_marked_changed() {
        let mut m = sample();
        let other = (m.run.files[0].size + 1, m.run.files[0].mtime);
        let moment = asked(act(&mut m, Action::Play));
        assert_eq!(
            checked(&mut m, &moment, Some(other)),
            open(moment, How::Load)
        );
        assert_eq!(m.notes.get(&path(1)), Some(&FileNote::Changed));
    }

    // Not opened: mpv could not read it either, and the terminal's player, which does not wait for
    // a load to land, would say it opened.
    #[test]
    fn a_missing_file_ends_the_wait() {
        let mut m = sample();
        let recorded = (m.run.files[0].size, m.run.files[0].mtime);
        let effects = act(&mut m, Action::Play);
        stat(&mut m, effects, Some(recorded));
        let moment = asked(act(&mut m, Action::Play));
        let elsewhere = Moment {
            file: path(2),
            ..moment.clone()
        };
        assert_eq!(checked(&mut m, &elsewhere, None), []);
        assert_eq!(m.stamping, Some(moment.clone()));
        assert!(m.loaded.is_some());
        assert_eq!(m.status, Some(opening("E01", 165_060)));
        assert_eq!(m.notes, HashMap::new());
        assert_eq!(checked(&mut m, &moment, None), []);
        assert_eq!(m.stamping, None);
        assert_eq!(m.loaded, None);
        assert_eq!(
            m.status,
            Some(Status::Refused(Refusal::FileMissing { path: path(1) }))
        );
        assert_eq!(m.notes.get(&path(1)), Some(&FileNote::Missing));
    }

    #[test]
    fn still_checking_says_the_share_is_not_answering() {
        let mut m = sample();
        let moment = asked(act(&mut m, Action::Play));
        let elsewhere = Moment {
            file: path(2),
            ..moment.clone()
        };
        update(&mut m, Input::StillChecking { moment: elsewhere }, now());
        assert_eq!(m.status, Some(opening("E01", 165_060)));
        let waiting = Input::StillChecking {
            moment: moment.clone(),
        };
        update(&mut m, waiting.clone(), now());
        let not_answering = Some(Status::NotAnswering {
            label: "E01".into(),
        });
        assert_eq!(m.status, not_answering);
        // Once the check has answered, the word comes too late to say anything.
        checked(&mut m, &moment, Some(stamp(1)));
        m.status = None;
        update(&mut m, waiting, now());
        assert_eq!(m.status, None);
    }

    fn word(m: &mut Review, moment: &Moment) {
        update(
            m,
            Input::StillChecking {
                moment: moment.clone(),
            },
            now(),
        );
    }

    #[test]
    fn the_answer_after_the_word_puts_the_presss_status_back() {
        let mut m = sample();
        let moment = asked(act(&mut m, Action::Play));
        word(&mut m, &moment);
        let sent = checked(&mut m, &moment, Some(stamp(1)));
        assert_eq!(m.status, Some(opening("E01", 165_060)));
        assert_eq!(sent, open(moment, How::Load));
    }

    #[test]
    fn the_answer_after_a_cleared_status_and_the_word_puts_the_presss_status_back() {
        let mut m = sample();
        let moment = asked(act(&mut m, Action::Play));
        act(&mut m, Action::Move(1));
        assert_eq!(m.status, None);
        word(&mut m, &moment);
        let sent = checked(&mut m, &moment, Some(stamp(1)));
        assert_eq!(m.status, Some(opening("E01", 165_060)));
        assert_eq!(sent, open(moment, How::Load));
    }

    #[test]
    fn a_status_set_after_the_word_is_not_replaced_by_the_answer() {
        let mut m = sample();
        let moment = asked(act(&mut m, Action::Play));
        word(&mut m, &moment);
        let other = Some(Status::Opened { paused: true });
        m.status = other.clone();
        checked(&mut m, &moment, Some(stamp(1)));
        assert_eq!(m.status, other);
    }

    #[test]
    fn a_missing_file_after_the_word_shows_the_refusal_not_opening() {
        let mut m = sample();
        let moment = asked(act(&mut m, Action::Play));
        word(&mut m, &moment);
        assert_eq!(checked(&mut m, &moment, None), []);
        assert_eq!(
            m.status,
            Some(Status::Refused(Refusal::FileMissing { path: path(1) }))
        );
    }

    #[test]
    fn a_space_while_the_check_waits_is_held_and_said() {
        let mut m = sample();
        let moment = asked(act(&mut m, Action::Play));
        assert_eq!(space(&mut m), []);
        assert!(m.held);
        assert_eq!(m.status, Some(will_play("E01", 165_060)));
        assert_eq!(space(&mut m), []);
        assert!(!m.held);
        assert_eq!(m.status, Some(opening("E01", 165_060)));
        assert_eq!(m.stamping, Some(moment));
    }

    /// `Play`, its file's check answering, and the player's word that the file opened, paused: a
    /// video shows.
    fn shown(m: &mut Review) {
        let moment = asked(act(m, Action::Play));
        checked(m, &moment, Some(stamp(1)));
        update(m, Input::Opened(Ok(Opened { paused: true })), now());
    }

    #[test]
    fn play_pause_with_no_video_opens_the_finding_to_play() {
        let mut m = sample();
        let moment = asked(space(&mut m));
        assert_eq!(m.status, Some(will_play("E01", 165_060)));
        assert!(m.held && m.video_open);
        assert_eq!(
            checked(&mut m, &moment, Some(stamp(1))),
            open_to_play(moment, How::Load)
        );
    }

    #[test]
    fn a_second_press_before_the_check_answers_lands_it_paused() {
        let mut m = sample();
        let moment = asked(space(&mut m));
        assert_eq!(space(&mut m), []);
        assert!(!m.held && m.video_open);
        assert_eq!(m.status, Some(opening("E01", 165_060)));
        assert_eq!(
            checked(&mut m, &moment, Some(stamp(1))),
            open(moment, How::Load)
        );
    }

    // A timing finding with no frame: the person pressed, so it says so; nothing opens.
    #[test]
    fn play_pause_with_nothing_to_open_refuses_and_leaves_the_video_closed() {
        let mut m = nothing_to_open();
        m.selected = 1;
        assert_eq!(space(&mut m), []);
        assert_eq!(m.status, Some(Status::Refused(Refusal::NothingToOpen)));
        assert!(!m.video_open && !m.held);
    }

    #[test]
    fn with_a_video_open_play_pause_goes_to_the_player() {
        let mut m = sample();
        shown(&mut m);
        assert_eq!(
            space(&mut m),
            [Effect::Player(PlayerCommand::Playback(Playback::Pause))]
        );
        assert!(m.video_open && m.pause_sent);
    }

    /// The person's press of Play/Pause: `shows_play` the UI's button reading Play (`Some(true)`)
    /// or Pause, none where it has no word of its own; `may_open` false where a press must not
    /// open a finding.
    fn press(m: &mut Review, shows_play: Option<bool>, may_open: bool) -> Vec<Effect> {
        act(
            m,
            Action::PlayPause {
                shows_play,
                may_open,
            },
        )
    }

    /// A press sent on to the player, which toggles the video that shows.
    fn to_the_player() -> Vec<Effect> {
        vec![Effect::Player(PlayerCommand::Playback(Playback::Pause))]
    }

    #[test]
    fn with_following_off_play_on_a_paused_video_of_another_row_opens_that_row_playing() {
        let mut m = sample();
        act(&mut m, Action::SetFollowing(false));
        shown(&mut m);
        act(&mut m, Action::Move(1));
        assert_eq!(m.wake(), None);
        let moment = asked(press(&mut m, Some(true), true));
        assert_eq!(m.status, Some(will_play("E02", 894_190)));
        assert_eq!(
            checked(&mut m, &moment, Some(stamp(1))),
            open_to_play(moment, How::Load)
        );
    }

    // A second press before the switch's check answers takes its play back, as for Play with no
    // video open: the button reads Pause then, and the video that shows stays as it is.
    #[test]
    fn with_following_off_a_second_press_before_the_switch_lands_makes_it_land_paused() {
        let mut m = sample();
        act(&mut m, Action::SetFollowing(false));
        shown(&mut m);
        act(&mut m, Action::Move(1));
        let moment = asked(press(&mut m, Some(true), true));
        assert_eq!(press(&mut m, Some(false), true), []);
        assert!(!m.held);
        assert_eq!(m.status, Some(opening("E02", 894_190)));
        assert!(matches!(
            &checked(&mut m, &moment, Some(stamp(1)))[..],
            [Effect::Player(PlayerCommand::Open { play: false, .. })]
        ));
    }

    // With the video left where it is, Play during the first open's check, with another row
    // selected, asks for that row: it opens to play, and the older check's answer opens nothing.
    #[test]
    fn with_following_off_play_during_the_first_check_on_another_row_opens_that_row() {
        let mut m = sample();
        act(&mut m, Action::SetFollowing(false));
        let row_a = asked(act(&mut m, Action::Play));
        assert_eq!(m.loaded, None);
        act(&mut m, Action::Move(1));
        let row_b = asked(press(&mut m, Some(true), true));
        assert_eq!(row_b.file, path(2));
        assert_eq!(m.stamping, Some(row_b.clone()));
        assert!(m.held);
        assert_eq!(checked(&mut m, &row_a, Some(stamp(1))), []);
        assert_eq!(
            checked(&mut m, &row_b, Some(stamp(1))),
            open_to_play(row_b, How::Load)
        );
    }

    // The video stays where it is while the person types: with following off, Play during an edit
    // on another row than the video's opens nothing, and the press goes to the player.
    #[test]
    fn with_following_off_play_during_an_edit_opens_nothing() {
        let mut m = sample();
        act(&mut m, Action::SetFollowing(false));
        shown(&mut m);
        let row_a = m.opened_for.clone();
        act(&mut m, Action::Move(1));
        act(&mut m, Action::Edit);
        assert!(m.editing.is_some());
        assert_eq!(press(&mut m, Some(true), true), to_the_player());
        assert_eq!(m.stamping, None);
        assert_eq!(m.opened_for, row_a);
        assert!(m.editing.is_some());
    }

    // The anti-goal: the video jumping to another row when the person clicked Pause.
    #[test]
    fn with_following_off_pause_on_a_playing_video_only_pauses() {
        let mut m = sample();
        act(&mut m, Action::SetFollowing(false));
        shown(&mut m);
        let row_0 = m.opened_for.clone();
        assert_eq!(row_0.as_ref().map(|o| &o.file), Some(&path(1)));
        act(&mut m, Action::Move(1));
        assert_eq!(press(&mut m, Some(false), true), to_the_player());
        assert_eq!(m.stamping, None);
        assert_eq!(m.opened_for, row_0);
    }

    // On the greyed episode view, nothing a press does opens a finding.
    #[test]
    fn a_press_that_may_not_open_never_opens() {
        let mut m = sample();
        shown(&mut m);
        act(&mut m, Action::ClosePlayer);
        update(&mut m, Input::Closed(Ok(())), now());
        assert_eq!(m.status, Some(Status::Closed));
        assert_eq!(press(&mut m, Some(true), false), []);
        assert!(!m.video_open);
        assert_eq!(m.status, Some(Status::Closed));

        let mut m = sample();
        act(&mut m, Action::SetFollowing(false));
        shown(&mut m);
        act(&mut m, Action::Move(1));
        assert_eq!(press(&mut m, Some(true), false), to_the_player());
        assert!(!m.pause_sent);
        assert_eq!(
            update(&mut m, Input::Played(Err(PlayerError::NoFile)), now()),
            []
        );
        assert!(!m.video_open);
        assert_eq!(m.status, Some(Status::NoFile));
    }

    // On the window's greyed episode view a press is on the video that plays: the list goes back
    // to the row it was opened for.
    #[test]
    fn a_press_that_may_not_open_selects_the_row_the_video_was_opened_for() {
        let mut m = sample();
        shown(&mut m);
        act(&mut m, Action::Move(1));
        assert_eq!(press(&mut m, Some(true), false), to_the_player());
        assert_eq!(m.selected, 0);
    }

    // A row the filter hides is not in the list to go back to: the press only plays or pauses.
    #[test]
    fn a_press_whose_video_row_the_filter_hides_selects_nothing() {
        let mut m = sample();
        shown(&mut m);
        act(&mut m, Action::Move(1));
        decide_as(&mut m, &[1, 2, 4], State::Accepted, None);
        act(&mut m, Action::SetFilter(Filter::Only(State::Pending)));
        assert_eq!(video_row(&m), None);
        assert_eq!(press(&mut m, Some(true), false), to_the_player());
        assert_eq!(m.selected_key(), Some(EntryKey::Row(vec![3])));
    }

    // A collapsed row opens its first shown member's moment: selected while the video plays
    // another member's episode, it would have the video follow there.
    #[test]
    fn a_collapsed_row_is_the_videos_row_only_when_it_opens_the_videos_moment() {
        let mut m = sample();
        act(&mut m, Action::Toggle);
        act(&mut m, Action::Move(2));
        assert_eq!(m.selected_key(), Some(EntryKey::Member(2)));
        shown(&mut m);
        act(&mut m, Action::Toggle);
        assert_eq!(m.selected_key(), Some(EntryKey::Row(vec![1, 2, 4])));
        assert_eq!(video_row(&m), None);
        act(&mut m, Action::Move(1));
        assert_eq!(press(&mut m, Some(true), false), to_the_player());
        assert_eq!(m.selected, 1);

        let mut m = sample();
        act(&mut m, Action::Toggle);
        act(&mut m, Action::Move(1));
        assert_eq!(m.selected_key(), Some(EntryKey::Member(1)));
        shown(&mut m);
        act(&mut m, Action::Toggle);
        assert_eq!(video_row(&m), Some(0));
    }

    // A move would end the edit and drop the words typed. A press under a question only lets the
    // question go, as any action does.
    #[test]
    fn under_an_edit_or_a_question_a_press_that_may_not_open_selects_nothing() {
        let mut m = sample();
        shown(&mut m);
        act(&mut m, Action::Move(1));
        act(&mut m, Action::Edit);
        assert_eq!(press(&mut m, Some(true), false), to_the_player());
        assert_eq!(m.selected, 1);
        assert!(m.editing.is_some());

        let mut m = sample();
        shown(&mut m);
        act(&mut m, Action::Move(1));
        m.confirm = Some(Confirm::Quit);
        assert_eq!(press(&mut m, Some(true), false), []);
        assert_eq!(m.selected, 1);
    }

    #[test]
    fn a_press_that_may_open_never_selects_the_videos_row() {
        let mut m = sample();
        shown(&mut m);
        act(&mut m, Action::Move(1));
        assert_eq!(space(&mut m), to_the_player());
        assert_eq!(m.selected, 1);
    }

    // The press's move is the person's own: the follow it makes due finds the video on the row
    // selected, where the move before it would have opened the row it left.
    #[test]
    fn the_press_back_to_the_videos_row_opens_nothing_once_the_selection_rests() {
        let mut m = sample();
        following(&mut m);
        act_at(&mut m, Action::Move(1), 0);
        let press = Action::PlayPause {
            shows_play: Some(false),
            may_open: false,
        };
        act_at(&mut m, press, 100);
        assert_eq!(m.selected, 0);
        assert_eq!(wake_at(&mut m, 350), []);
        assert_eq!(m.stamping, None);
    }

    #[test]
    fn the_videos_row_goes_with_the_video() {
        let mut m = sample();
        shown(&mut m);
        assert_eq!(video_row(&m), Some(0));
        act(&mut m, Action::ClosePlayer);
        assert_eq!(video_row(&m), None);
    }

    #[test]
    fn the_videos_row_is_found_by_its_findings_in_another_view() {
        let mut m = sample();
        shown(&mut m);
        let view = other_view(&m);
        act(&mut m, Action::SwitchView);
        let switched = Input::Switched {
            asked: 1,
            result: Ok(view),
        };
        update(&mut m, switched, now());
        assert!(m.run.of_paths);
        assert_eq!(video_row(&m), Some(0));
    }

    #[test]
    fn with_following_off_play_on_the_row_the_video_shows_toggles() {
        let mut m = sample();
        act(&mut m, Action::SetFollowing(false));
        shown(&mut m);
        assert_eq!(press(&mut m, Some(true), true), to_the_player());
    }

    #[test]
    fn with_following_on_or_unset_play_pause_never_switches_rows() {
        for setting in [Some(true), None] {
            let mut m = sample();
            if let Some(on) = setting {
                act(&mut m, Action::SetFollowing(on));
            }
            shown(&mut m);
            act(&mut m, Action::Move(1));
            assert_eq!(
                press(&mut m, Some(true), true),
                to_the_player(),
                "{setting:?}"
            );
        }
    }

    #[test]
    fn the_terminals_press_goes_by_what_review_last_heard_of_mpvs_pause() {
        let mut m = sample();
        act(&mut m, Action::SetFollowing(false));
        shown(&mut m);
        act(&mut m, Action::Move(1));
        let moment = asked(space(&mut m));
        assert_eq!(
            (moment.file, moment.start_us),
            (path(2), player::line_start_us(894_190))
        );
        // The player has since said the video plays: in its word on a Space, or on an Open.
        for plays in [
            Input::Played(Ok(PlayState {
                paused: false,
                at_ms: 165_060,
            })),
            Input::Opened(Ok(Opened { paused: false })),
        ] {
            let mut m = sample();
            act(&mut m, Action::SetFollowing(false));
            shown(&mut m);
            update(&mut m, plays.clone(), now());
            act(&mut m, Action::Move(1));
            assert_eq!(space(&mut m), to_the_player(), "{plays:?}");
        }
        // An Open's word from before a close is of a file the close stops, not of what mpv does.
        let mut m = sample();
        shown(&mut m);
        act(&mut m, Action::ClosePlayer);
        update(&mut m, Input::Opened(Ok(Opened { paused: false })), now());
        assert!(m.heard_paused);
    }

    // The anti-goal: the GUI and the terminal behaving differently.
    #[test]
    fn the_terminals_space_is_a_press_that_says_nothing() {
        type To = fn(&mut Review);
        let states: [(&str, To); 4] = [
            ("no video", |_| {}),
            ("a video showing", |m| shown(m)),
            ("a check waiting", |m| {
                asked(act(m, Action::Play));
            }),
            ("following off on another row", |m| {
                act(m, Action::SetFollowing(false));
                shown(m);
                act(m, Action::Move(1));
            }),
        ];
        let after = |m: &Review| (m.video_open, m.held, m.stamping.clone(), m.status.clone());
        for (state, to) in states {
            let (mut spaced, mut pressed) = (sample(), sample());
            to(&mut spaced);
            to(&mut pressed);
            let effects = space(&mut spaced);
            assert_eq!(press(&mut pressed, None, true), effects, "{state}");
            assert_eq!(after(&pressed), after(&spaced), "{state}");
        }
    }

    // A timing finding with nothing to open: the press whose word says Play plays the video that
    // shows, rather than refuse and leave it paused.
    #[test]
    fn a_press_on_a_row_with_nothing_to_open_toggles() {
        let mut m = nothing_to_open();
        act(&mut m, Action::SetFollowing(false));
        m.selected = 0;
        shown(&mut m);
        m.selected = 1;
        assert_eq!(press(&mut m, Some(true), true), to_the_player());
    }

    // A file found missing sent the player nothing: it still has the video review loaded, which a
    // Space during the next check toggles.
    #[test]
    fn a_space_after_a_missing_files_open_goes_to_the_video_that_shows() {
        let mut m = sample();
        shown(&mut m);
        let e01 = m.loaded.clone();
        act(&mut m, Action::Move(1));
        let moment = asked(act(&mut m, Action::Play));
        assert_eq!(moment.file, path(2));
        checked(&mut m, &moment, None);
        assert_eq!(m.loaded, e01);
        asked(act(&mut m, Action::Play));
        assert_eq!(space(&mut m), to_the_player());
        assert!(!m.held);
    }

    #[test]
    fn a_missing_file_forgets_the_load_only_of_that_file() {
        let mut m = sample();
        shown(&mut m);
        let e01 = m.loaded.clone();
        assert_eq!(e01.as_ref().map(|(file, _)| file), Some(&path(1)));
        act(&mut m, Action::Move(1));
        let moment = asked(act(&mut m, Action::Play));
        checked(&mut m, &moment, None);
        assert_eq!(m.loaded, e01);
        act(&mut m, Action::Move(-1));
        let moment = asked(act(&mut m, Action::Play));
        assert_eq!(moment.file, path(1));
        checked(&mut m, &moment, None);
        assert_eq!(m.loaded, None);
    }

    #[test]
    fn a_missing_file_ends_a_first_open_but_not_a_shown_video() {
        let mut m = sample();
        let moment = asked(act(&mut m, Action::Play));
        checked(&mut m, &moment, None);
        assert!(!m.video_open);
        shown(&mut m);
        let moment = asked(act(&mut m, Action::Play));
        checked(&mut m, &moment, None);
        assert!(m.video_open);
        assert_eq!(
            space(&mut m),
            [Effect::Player(PlayerCommand::Playback(Playback::Pause))]
        );
    }

    #[test]
    fn a_failed_first_open_leaves_the_video_closed_and_a_later_one_open() {
        let failed = || Input::Opened(Err(PlayerError::CouldNotOpen { file: path(1) }));
        let mut m = sample();
        let moment = asked(act(&mut m, Action::Play));
        checked(&mut m, &moment, Some(stamp(1)));
        update(&mut m, failed(), now());
        assert!(!m.video_open);
        shown(&mut m);
        let moment = asked(act(&mut m, Action::Play));
        checked(&mut m, &moment, Some(stamp(1)));
        update(&mut m, failed(), now());
        assert!(m.video_open);
    }

    #[test]
    fn nothing_open_said_to_a_pause_opens_the_finding_to_play() {
        for said in [PlayerError::NotOpen, PlayerError::NoFile] {
            let mut m = sample();
            shown(&mut m);
            space(&mut m);
            let moment = asked(update(&mut m, Input::Played(Err(said)), now()));
            assert_eq!(m.status, Some(will_play("E01", 165_060)));
            assert!(m.video_open && m.held && !m.pause_sent && m.loaded.is_none());
            assert_eq!(
                checked(&mut m, &moment, Some(stamp(1))),
                open_to_play(moment, How::Load)
            );
        }
    }

    #[test]
    fn nothing_open_said_to_a_seek_closes_the_video_and_says_so() {
        let mut m = sample();
        shown(&mut m);
        act(&mut m, Action::Playback(Playback::Seek(5)));
        assert_eq!(
            update(&mut m, Input::Played(Err(PlayerError::NotOpen)), now()),
            []
        );
        assert_eq!(
            m.status,
            Some(Status::NotOpen {
                asked: Asked::Playback
            })
        );
        assert!(!m.video_open);
        asked(space(&mut m));
    }

    #[test]
    fn a_press_after_close_video_survives_the_closes_answer() {
        let mut m = sample();
        shown(&mut m);
        act(&mut m, Action::ClosePlayer);
        assert!(!m.video_open && !m.shown);
        asked(space(&mut m));
        update(&mut m, Input::Closed(Ok(())), now());
        assert!(m.video_open && m.held);
    }

    // Two Spaces sent before the player's first "nothing open": the first answer reopens, and the
    // second, said of the player before that open, leaves it under way.
    #[test]
    fn a_nothing_open_during_the_reopen_leaves_it_under_way() {
        let mut m = sample();
        shown(&mut m);
        space(&mut m);
        space(&mut m);
        let moment = asked(update(
            &mut m,
            Input::Played(Err(PlayerError::NotOpen)),
            now(),
        ));
        assert_eq!(m.status, Some(will_play("E01", 165_060)));
        assert_eq!(
            update(&mut m, Input::Played(Err(PlayerError::NotOpen)), now()),
            []
        );
        assert!(m.video_open);
        assert_eq!(m.status, Some(will_play("E01", 165_060)));
        assert_eq!(m.stamping, Some(moment));
    }

    #[test]
    fn a_nothing_open_after_the_reopens_open_went_out_leaves_it_under_way() {
        let mut m = sample();
        shown(&mut m);
        space(&mut m);
        space(&mut m);
        let moment = asked(update(
            &mut m,
            Input::Played(Err(PlayerError::NotOpen)),
            now(),
        ));
        checked(&mut m, &moment, Some(stamp(1)));
        assert!(m.loaded.is_some() && !m.shown);
        assert_eq!(
            update(&mut m, Input::Played(Err(PlayerError::NotOpen)), now()),
            []
        );
        assert!(m.video_open && m.loaded.is_some());
        assert_eq!(m.status, Some(will_play("E01", 165_060)));
    }

    // Close Video ends the open under way, though review forgets its load only at the close's
    // answer: the player's "nothing open" said after the close is said.
    #[test]
    fn a_nothing_open_after_close_video_ended_an_open_is_said() {
        let mut m = sample();
        let moment = asked(act(&mut m, Action::Play));
        checked(&mut m, &moment, Some(stamp(1)));
        act(&mut m, Action::ClosePlayer);
        assert!(m.loaded.is_some());
        update(&mut m, Input::Played(Err(PlayerError::NoFile)), now());
        assert_eq!(m.status, Some(Status::NoFile));
    }

    // The failed Open is an older press's: the newer one, waiting for its check, is the video, and
    // loads, as review forgets the load that failed.
    #[test]
    fn a_failed_open_while_a_newer_press_waits_leaves_the_video_open() {
        for said in [
            PlayerError::NotOpen,
            PlayerError::CouldNotOpen { file: path(1) },
        ] {
            let mut m = sample();
            let moment = asked(act(&mut m, Action::Play));
            checked(&mut m, &moment, Some(stamp(1)));
            let moment = asked(act(&mut m, Action::Play));
            update(&mut m, Input::Opened(Err(said.clone())), now());
            assert!(m.video_open, "{said:?}");
            assert_eq!(m.status, Some(opening("E01", 165_060)), "{said:?}");
            assert_eq!(
                checked(&mut m, &moment, Some(stamp(1))),
                open(moment, How::Load),
                "{said:?}"
            );
        }
    }

    #[test]
    fn the_player_failing_ends_the_video() {
        let mut m = sample();
        shown(&mut m);
        update(&mut m, Input::PlayerFailed(PlayerError::HungUp), now());
        assert!(!m.video_open && !m.shown);
    }

    // The first open fails once a newer press's Open has gone out, and mpv then shows the newer
    // one: its word that it opened is the video's, so a Space pauses it.
    #[test]
    fn an_open_that_lands_after_an_older_ones_failure_opens_the_video() {
        let mut m = sample();
        let moment = asked(act(&mut m, Action::Play));
        checked(&mut m, &moment, Some(stamp(1)));
        let moment = asked(act(&mut m, Action::Play));
        checked(&mut m, &moment, Some(stamp(2)));
        let failed = PlayerError::CouldNotOpen { file: path(1) };
        update(&mut m, Input::Opened(Err(failed)), now());
        update(&mut m, Input::Opened(Ok(Opened { paused: true })), now());
        assert!(m.video_open && m.shown);
        assert_eq!(
            space(&mut m),
            [Effect::Player(PlayerCommand::Playback(Playback::Pause))]
        );
    }

    // The window's player says a load opened once its settle time ends, and that it failed later:
    // while a newer press's check waits, or after its Open has gone out. mpv then shows the newer
    // one, whose word that it opened is the video's, so a Space pauses it.
    #[test]
    fn an_open_that_lands_after_the_player_failed_opens_the_video() {
        for check_waits in [true, false] {
            let mut m = sample();
            let moment = asked(act(&mut m, Action::Play));
            checked(&mut m, &moment, Some(stamp(1)));
            update(&mut m, Input::Opened(Ok(Opened { paused: true })), now());
            let moment = asked(act(&mut m, Action::Play));
            let failed = Input::PlayerFailed(PlayerError::CouldNotOpen { file: path(1) });
            if check_waits {
                update(&mut m, failed.clone(), now());
            }
            checked(&mut m, &moment, Some(stamp(2)));
            if !check_waits {
                update(&mut m, failed, now());
            }
            update(&mut m, Input::Opened(Ok(Opened { paused: true })), now());
            assert!(m.video_open && m.shown, "check waits: {check_waits}");
            assert_eq!(
                space(&mut m),
                [Effect::Player(PlayerCommand::Playback(Playback::Pause))],
                "check waits: {check_waits}"
            );
        }
    }

    // An Open's word that comes before the player answers Close Video is of an Open sent before
    // the close, which ends what it opened: it says nothing of the press made since, whose video
    // has shown nothing yet, so that its file found missing ends it.
    #[test]
    fn an_opens_word_from_before_close_video_counts_for_nothing() {
        let mut m = sample();
        let moment = asked(act(&mut m, Action::Play));
        checked(&mut m, &moment, Some(stamp(1)));
        act(&mut m, Action::ClosePlayer);
        let moment = asked(act(&mut m, Action::Play));
        update(&mut m, Input::Opened(Ok(Opened { paused: true })), now());
        assert!(m.video_open && !m.shown);
        assert_eq!(m.status, Some(opening("E01", 165_060)));
        update(&mut m, Input::Closed(Ok(())), now());
        assert!(m.video_open && !m.shown);
        checked(&mut m, &moment, None);
        assert!(!m.video_open);
    }

    // Until the player answers Close Video, mpv may still have the file review loaded, but a Space
    // sent now would run after the close: so it is held for the open of a press made since, which
    // lands as the line says. The close's answer, which comes before that open's, leaves the open
    // and its line.
    #[test]
    fn a_space_before_close_videos_answer_is_held_for_the_open_after_it() {
        let mut m = sample();
        shown(&mut m);
        act(&mut m, Action::ClosePlayer);
        let moment = asked(act(&mut m, Action::Play));
        assert_eq!(space(&mut m), []);
        assert!(m.held);
        assert_eq!(m.status, Some(will_play("E01", 165_060)));
        assert!(matches!(
            checked(&mut m, &moment, Some(stamp(1)))[..],
            [Effect::Player(PlayerCommand::Open { play: true, .. })]
        ));
        update(&mut m, Input::Closed(Ok(())), now());
        assert!(m.video_open);
        assert_eq!(m.status, Some(will_play("E01", 165_060)));
        update(&mut m, Input::Opened(Ok(Opened { paused: false })), now());
        assert!(m.video_open && m.shown);
        assert_eq!(m.status, Some(Status::Opened { paused: false }));
        // A Space with no video open opens it to play, and a second one, before the close's
        // answer, takes the play back, as the line says.
        let mut m = sample();
        shown(&mut m);
        act(&mut m, Action::ClosePlayer);
        let moment = asked(space(&mut m));
        assert_eq!(space(&mut m), []);
        assert_eq!(m.status, Some(opening("E01", 165_060)));
        assert!(matches!(
            checked(&mut m, &moment, Some(stamp(1)))[..],
            [Effect::Player(PlayerCommand::Open { play: false, .. })]
        ));
    }

    // The window's player says a load it had said opened failed, while a newer press's check
    // waits, or once that press's Open has gone out. The failure is said, but the newer open is the
    // video: a Space before it lands goes to the player, which turns how it lands, rather than open
    // the finding again.
    #[test]
    fn the_player_failing_during_a_newer_open_leaves_a_space_to_turn_it() {
        for check_waits in [true, false] {
            let mut m = sample();
            let moment = asked(act(&mut m, Action::Play));
            checked(&mut m, &moment, Some(stamp(1)));
            update(&mut m, Input::Opened(Ok(Opened { paused: true })), now());
            let moment = asked(act(&mut m, Action::Play));
            let failed = Input::PlayerFailed(PlayerError::CouldNotOpen { file: path(1) });
            if check_waits {
                update(&mut m, failed.clone(), now());
            }
            checked(&mut m, &moment, Some(stamp(2)));
            if !check_waits {
                update(&mut m, failed, now());
            }
            assert!(m.video_open, "check waits: {check_waits}");
            let said = Status::CouldNotOpen {
                label: "E01".into(),
            };
            assert_eq!(m.status, Some(said), "check waits: {check_waits}");
            assert_eq!(
                space(&mut m),
                [Effect::Player(PlayerCommand::Playback(Playback::Pause))],
                "check waits: {check_waits}"
            );
        }
    }

    // The player failing on a load it had said opened leaves mpv showing nothing, so a newer
    // press's file found missing then ends the video.
    #[test]
    fn after_the_player_failed_a_newer_press_finding_its_file_missing_ends_the_video() {
        let mut m = sample();
        let moment = asked(act(&mut m, Action::Play));
        checked(&mut m, &moment, Some(stamp(1)));
        update(&mut m, Input::Opened(Ok(Opened { paused: true })), now());
        let moment = asked(act(&mut m, Action::Play));
        let failed = PlayerError::CouldNotOpen { file: path(1) };
        update(&mut m, Input::PlayerFailed(failed), now());
        assert!(m.video_open);
        checked(&mut m, &moment, None);
        assert!(!m.video_open);
    }

    // The player fails on a load it had said opened while a newer press's check waits, and a press
    // that opens nothing then ends that wait: mpv shows nothing and no open is to come, so no
    // video is open, and a Space opens the finding.
    #[test]
    fn a_press_that_opens_nothing_after_the_player_failed_ends_the_video() {
        let mut m = nothing_to_open();
        m.selected = 0;
        shown(&mut m);
        asked(act(&mut m, Action::Play));
        let failed = PlayerError::CouldNotOpen { file: path(1) };
        update(&mut m, Input::PlayerFailed(failed), now());
        m.selected = 1;
        assert_eq!(act(&mut m, Action::Play), []);
        assert!(!m.video_open);
        m.selected = 0;
        asked(space(&mut m));
    }

    // A press that opens nothing ends a newer press's wait, but a video has shown: mpv still shows
    // it, so it stays open, and a Space goes to the player.
    #[test]
    fn a_press_that_opens_nothing_leaves_a_shown_video_open() {
        let mut m = nothing_to_open();
        m.selected = 0;
        shown(&mut m);
        asked(act(&mut m, Action::Play));
        m.selected = 1;
        assert_eq!(act(&mut m, Action::Play), []);
        assert!(m.video_open);
        m.selected = 0;
        assert_eq!(
            space(&mut m),
            [Effect::Player(PlayerCommand::Playback(Playback::Pause))]
        );
    }

    // A press that opens nothing ends a newer press's wait while the first open's Open is out:
    // that Open has its own word to come, so the video stays open, and a Space goes to the player.
    #[test]
    fn a_press_that_opens_nothing_leaves_an_open_whose_open_is_out() {
        let mut m = nothing_to_open();
        m.selected = 0;
        let moment = asked(act(&mut m, Action::Play));
        assert!(matches!(
            checked(&mut m, &moment, Some(stamp(1)))[..],
            [Effect::Player(PlayerCommand::Open { .. })]
        ));
        assert!(m.open_pending && !m.shown);
        asked(act(&mut m, Action::Play));
        m.selected = 1;
        assert_eq!(act(&mut m, Action::Play), []);
        assert!(m.video_open);
        m.selected = 0;
        assert_eq!(
            space(&mut m),
            [Effect::Player(PlayerCommand::Playback(Playback::Pause))]
        );
    }

    // A video shows, a Space goes to the player, then `o` in the same file, whose Open goes out
    // before the player answers the Space: the player's "nothing open" to the Space is said of mpv
    // before that Open, which has its own answer to come, so the finding does not open twice.
    #[test]
    fn a_nothing_open_to_a_space_before_a_newer_open_leaves_that_open() {
        let mut m = sample();
        shown(&mut m);
        space(&mut m);
        let moment = asked(act(&mut m, Action::Play));
        assert!(matches!(
            checked(&mut m, &moment, Some(stamp(1)))[..],
            [Effect::Player(PlayerCommand::Open { how: How::Seek, .. })]
        ));
        assert_eq!(
            update(&mut m, Input::Played(Err(PlayerError::NoFile)), now()),
            []
        );
        assert!(m.video_open && m.loaded.is_some());
    }

    // An Open's word that comes while Close Video is unanswered is of an Open sent before the
    // close: the Open of a press since is still out, so the player's "nothing open" to a seek sent
    // before that Open is said of mpv before it.
    #[test]
    fn an_opens_word_from_before_close_video_leaves_the_newer_open_out() {
        let mut m = sample();
        shown(&mut m);
        let moment = asked(act(&mut m, Action::Play));
        checked(&mut m, &moment, Some(stamp(1)));
        act(&mut m, Action::ClosePlayer);
        let moment = asked(act(&mut m, Action::Play));
        act(&mut m, Action::Playback(Playback::Seek(5)));
        checked(&mut m, &moment, Some(stamp(1)));
        update(&mut m, Input::Opened(Ok(Opened { paused: true })), now());
        update(&mut m, Input::Closed(Ok(())), now());
        assert_eq!(
            update(&mut m, Input::Played(Err(PlayerError::NotOpen)), now()),
            []
        );
        assert!(m.video_open);
    }

    // A failed Open's word that comes while Close Video is unanswered is of an Open sent before
    // the close: a press since has its own Open out, which is the video.
    #[test]
    fn a_failed_opens_word_from_before_close_video_leaves_the_newer_open() {
        let mut m = sample();
        let moment = asked(act(&mut m, Action::Play));
        checked(&mut m, &moment, Some(stamp(1)));
        act(&mut m, Action::ClosePlayer);
        let moment = asked(act(&mut m, Action::Play));
        checked(&mut m, &moment, Some(stamp(1)));
        let failed = PlayerError::CouldNotOpen { file: path(1) };
        update(&mut m, Input::Opened(Err(failed)), now());
        assert!(m.video_open);
        assert_eq!(
            space(&mut m),
            [Effect::Player(PlayerCommand::Playback(Playback::Pause))]
        );
    }

    // The player's "nothing open" to a Space comes once a question or an edit has opened: the
    // press opens nothing under it, as no press does there, and the line says what the player said,
    // as for a seek.
    #[test]
    fn a_nothing_open_to_a_space_under_a_question_or_an_edit_opens_nothing() {
        for question in [true, false] {
            let mut m = sample();
            shown(&mut m);
            space(&mut m);
            if question {
                m.confirm = Some(Confirm::Quit);
            } else {
                act(&mut m, Action::Edit);
                assert!(m.editing.is_some());
            }
            assert_eq!(
                update(&mut m, Input::Played(Err(PlayerError::NotOpen)), now()),
                [],
                "question: {question}"
            );
            assert!(!m.video_open && !m.held, "question: {question}");
            let said = Status::NotOpen {
                asked: Asked::Playback,
            };
            assert_eq!(m.status, Some(said), "question: {question}");
        }
    }

    // A close the player could not make is said, though a press after it has opened again: only
    // its answer that it closed, or found nothing to close, leaves the line to the press.
    #[test]
    fn a_close_that_failed_is_said_though_a_press_since_opened_again() {
        let mut m = sample();
        shown(&mut m);
        act(&mut m, Action::ClosePlayer);
        asked(space(&mut m));
        update(&mut m, Input::Closed(Err(PlayerError::NoAnswer)), now());
        assert_eq!(m.status, Some(Status::NoAnswer));
        assert!(m.video_open);
    }

    #[test]
    fn the_open_at_the_answer_carries_the_held_space() {
        let mut m = sample();
        let moment = asked(act(&mut m, Action::Play));
        space(&mut m);
        assert_eq!(
            checked(&mut m, &moment, Some(stamp(1))),
            open_to_play(moment, How::Load)
        );
        assert!(!m.held);
        assert_eq!(m.status, Some(will_play("E01", 165_060)));
        // A second Space undid the first: the Open says nothing of play.
        let mut m = sample();
        let moment = asked(act(&mut m, Action::Play));
        space(&mut m);
        space(&mut m);
        assert_eq!(
            checked(&mut m, &moment, Some(stamp(1))),
            open(moment, How::Load)
        );
    }

    // The Open has gone out saying play, so a Space now goes to the player, which toggles the
    // video as it lands: the line no longer promises that it plays.
    #[test]
    fn a_space_sent_on_takes_will_play_back() {
        let mut m = sample();
        let moment = asked(act(&mut m, Action::Play));
        space(&mut m);
        checked(&mut m, &moment, Some(stamp(1)));
        let sent = [Effect::Player(PlayerCommand::Playback(Playback::Pause))];
        assert_eq!(space(&mut m), sent);
        assert_eq!(m.status, Some(opening("E01", 165_060)));
        assert_eq!(space(&mut m), sent);
        assert_eq!(m.status, Some(opening("E01", 165_060)));
        assert!(!m.held);
    }

    #[test]
    fn a_held_space_is_dropped_on_a_missing_file() {
        let mut m = sample();
        let moment = asked(act(&mut m, Action::Play));
        space(&mut m);
        assert_eq!(checked(&mut m, &moment, None), []);
        assert!(!m.held);
        assert_eq!(
            m.status,
            Some(Status::Refused(Refusal::FileMissing { path: path(1) }))
        );
        let moment = asked(act(&mut m, Action::Play));
        assert_eq!(
            checked(&mut m, &moment, Some(stamp(1))),
            open(moment, How::Load)
        );
    }

    #[test]
    fn close_video_drops_a_held_space() {
        let mut m = sample();
        let moment = asked(act(&mut m, Action::Play));
        space(&mut m);
        act(&mut m, Action::ClosePlayer);
        assert!(!m.held);
        assert_eq!(
            m.status,
            Some(Status::StoppedWaiting {
                label: "E01".into()
            })
        );
        assert_eq!(checked(&mut m, &moment, Some(stamp(1))), []);
        let moment = asked(act(&mut m, Action::Play));
        assert_eq!(
            checked(&mut m, &moment, Some(stamp(1))),
            open(moment, How::Load)
        );
    }

    #[test]
    fn a_press_that_opens_nothing_drops_a_held_space() {
        let mut m = crate::review::model::tests_support::with_timing();
        for f in &mut m.run.findings {
            if let Some(t) = &mut f.timing {
                for s in &mut t.stretches {
                    (s.first, s.last, s.frame_ms) = (None, None, None);
                }
            }
        }
        m.selected = 0;
        asked(act(&mut m, Action::Play));
        space(&mut m);
        assert!(m.held);
        m.selected = 1;
        assert_eq!(act(&mut m, Action::Play), []);
        assert_eq!(m.status, Some(Status::Refused(Refusal::NothingToOpen)));
        assert!(!m.held);
    }

    // The Space was for the video about to arrive, whichever it is.
    #[test]
    fn a_newer_press_keeps_a_held_space() {
        let mut m = sample();
        let e01 = asked(act(&mut m, Action::Play));
        space(&mut m);
        act(&mut m, Action::Move(1));
        let e02 = asked(act(&mut m, Action::Play));
        assert_eq!(e02.file, path(2));
        assert_eq!(
            m.status,
            Some(will_play("E02", player::start_ms(e02.start_us)))
        );
        assert!(m.held);
        assert_eq!(checked(&mut m, &e01, Some(stamp(1))), []);
        assert_eq!(
            checked(&mut m, &e02, Some(stamp(1))),
            open_to_play(e02, How::Load)
        );
    }

    // The common case: a video plays, `o` on another row, and Space while its check waits. The
    // playing video pauses at once, as it did before `o`.
    #[test]
    fn a_space_with_a_file_loaded_goes_to_the_player_at_once() {
        let mut m = sample();
        let effects = act(&mut m, Action::Play);
        stat(&mut m, effects, Some(stamp(1)));
        assert!(m.loaded.is_some());
        asked(act(&mut m, Action::Play));
        assert_eq!(
            space(&mut m),
            [Effect::Player(PlayerCommand::Playback(Playback::Pause))]
        );
        assert!(!m.held);
        assert_eq!(m.status, Some(opening("E01", 165_060)));
    }

    #[test]
    fn a_held_space_outlasts_the_slow_word() {
        let mut m = sample();
        let moment = asked(act(&mut m, Action::Play));
        space(&mut m);
        word(&mut m, &moment);
        assert_eq!(
            m.status,
            Some(Status::NotAnswering {
                label: "E01".into()
            })
        );
        let sent = checked(&mut m, &moment, Some(stamp(1)));
        assert_eq!(m.status, Some(will_play("E01", 165_060)));
        assert_eq!(sent, open_to_play(moment, How::Load));
        // A Space after the word undoes the held one, and the line says so.
        let mut m = sample();
        let moment = asked(act(&mut m, Action::Play));
        space(&mut m);
        word(&mut m, &moment);
        space(&mut m);
        assert_eq!(m.status, Some(opening("E01", 165_060)));
        assert!(!m.held);
    }

    #[test]
    fn only_a_space_is_held() {
        for playback in [
            Playback::Seek(5),
            Playback::NextFrame,
            Playback::PreviousFrame,
        ] {
            let mut m = sample();
            asked(act(&mut m, Action::Play));
            assert_eq!(
                act(&mut m, Action::Playback(playback)),
                [Effect::Player(PlayerCommand::Playback(playback))]
            );
            assert!(!m.held);
            assert_eq!(m.status, Some(opening("E01", 165_060)));
        }
    }

    #[test]
    fn a_playback_key_leaves_the_message_until_its_report_takes_its_place() {
        for playback in [
            Playback::Pause,
            Playback::Seek(5),
            Playback::NextFrame,
            Playback::PreviousFrame,
        ] {
            let mut m = sample();
            shown(&mut m);
            act(&mut m, Action::Playback(playback));
            assert_eq!(m.status, Some(Status::Opened { paused: true }));
            let at = PlayState {
                paused: false,
                at_ms: 1000,
            };
            update(&mut m, Input::Played(Ok(at)), now());
            assert_eq!(m.status, Some(Status::Played(at)));
        }
    }

    #[test]
    fn playback_keys_ask_mpv_and_show_where_it_is() {
        let mut m = sample();
        shown(&mut m);
        let playback = |p| vec![Effect::Player(PlayerCommand::Playback(p))];
        assert_eq!(
            act(&mut m, Action::Playback(Playback::Pause)),
            playback(Playback::Pause)
        );
        assert_eq!(
            act(&mut m, Action::Playback(Playback::Seek(-5))),
            playback(Playback::Seek(-5))
        );
        assert_eq!(
            act(&mut m, Action::Playback(Playback::Seek(5))),
            playback(Playback::Seek(5))
        );
        assert_eq!(
            act(&mut m, Action::Playback(Playback::Seek(-1))),
            playback(Playback::Seek(-1))
        );
        assert_eq!(
            act(&mut m, Action::Playback(Playback::Seek(1))),
            playback(Playback::Seek(1))
        );
        let at = |paused| PlayState {
            paused,
            at_ms: 171_060,
        };
        update(&mut m, Input::Played(Ok(at(true))), now());
        assert_eq!(m.status, Some(Status::Played(at(true))));
        update(&mut m, Input::Played(Ok(at(false))), now());
        assert_eq!(m.status, Some(Status::Played(at(false))));
        update(&mut m, Input::Played(Err(PlayerError::NotOpen)), now());
        assert_eq!(
            m.status,
            Some(Status::NotOpen {
                asked: Asked::Playback
            })
        );
    }

    /// A follow come due onto a row the video does not show: the UI's wake, while its video
    /// follows the selection.
    fn follow(m: &mut Review) -> Vec<Effect> {
        m.following = Some(true);
        m.video_open = true;
        // Whatever opened before, the wake finds the video on another row, and opens.
        m.opened_for = None;
        m.follow_due = Some(now());
        act(m, Action::Wake)
    }

    /// `ms` milliseconds after `now()`.
    fn at(ms: i64) -> Timestamp {
        now() + jiff::SignedDuration::from_millis(ms)
    }

    /// `action` done to `m` `ms` milliseconds after `now()`: the effects it asks for.
    fn act_at(m: &mut Review, action: Action, ms: i64) -> Vec<Effect> {
        update(m, Input::Action(action), at(ms))
    }

    /// The UI's wake, `ms` milliseconds after `now()`.
    fn wake_at(m: &mut Review, ms: i64) -> Vec<Effect> {
        act_at(m, Action::Wake, ms)
    }

    /// The video following the selection, with a video showing row 0 (E01 at 165 060), paused.
    fn following(m: &mut Review) {
        act(m, Action::SetFollowing(true));
        shown(m);
    }

    /// The timing sample, none of whose timing findings has a line of its track to open.
    fn nothing_to_open() -> Review {
        let mut m = crate::review::model::tests_support::with_timing();
        for f in &mut m.run.findings {
            if let Some(t) = &mut f.timing {
                for s in &mut t.stretches {
                    (s.first, s.last, s.frame_ms) = (None, None, None);
                }
            }
        }
        m
    }

    // With nothing on the line, a follow opens as `Play` does and says what it says.
    #[test]
    fn a_follow_opens_the_selected_moment_as_play_does() {
        let mut played = sample();
        let mut followed = sample();
        let effects = act(&mut played, Action::Play);
        assert_eq!(follow(&mut followed), effects);
        assert_eq!(followed.status, played.status);
        assert_eq!(followed.status, Some(opening("E01", 165_060)));
        assert_eq!(followed.stamping, played.stamping);
        let moment = asked(effects);
        let sent = checked(&mut followed, &moment, Some(stamp(1)));
        let mut explicit = checked(&mut played, &moment, Some(stamp(1)));
        assert_eq!(explicit, open(moment, How::Load));
        let [Effect::Player(PlayerCommand::Open { existing_only, .. })] = explicit.as_mut_slice()
        else {
            panic!("expected an explicit open, got {explicit:?}");
        };
        *existing_only = true;
        assert_eq!(sent, explicit);
        assert_eq!(followed.status, Some(opening("E01", 165_060)));
        update(
            &mut followed,
            Input::Opened(Ok(Opened { paused: true })),
            now(),
        );
        assert_eq!(followed.status, Some(Status::Opened { paused: true }));
    }

    // A decision moves review on, and so does an undo; the follow of the move leaves the message
    // on the line through its open's own words: no Opening, and the player's word that the file
    // opened leaves it too.
    #[test]
    fn a_follow_keeps_a_decisions_or_an_undos_message_through_its_open() {
        let mut m = sample();
        let effects = act(&mut m, Action::Accept);
        written(&mut m, effects);
        let effects = act(&mut m, Action::Undo);
        written(&mut m, effects);
        assert!(
            matches!(m.status, Some(Status::Undone { .. })),
            "{:?}",
            m.status
        );
        let effects = act(&mut m, Action::Accept);
        written(&mut m, effects);
        assert!(
            matches!(m.status, Some(Status::Decided { .. })),
            "{:?}",
            m.status
        );
        for undo in [false, true] {
            if undo {
                let effects = act(&mut m, Action::Undo);
                written(&mut m, effects);
            }
            let said = m.status.clone();
            let moment = asked(follow(&mut m));
            assert_eq!(m.status, said);
            assert_eq!(m.stamping, Some(moment.clone()));
            let sent = checked(&mut m, &moment, Some(stamp(1)));
            assert!(
                matches!(sent[..], [Effect::Player(PlayerCommand::Open { .. })]),
                "{sent:?}"
            );
            assert_eq!(m.status, said);
            update(&mut m, Input::Opened(Ok(Opened { paused: true })), now());
            assert_eq!(m.status, said, "undo: {undo}");
        }
    }

    // So does any other message that is not the video's own: a re-check's, a refusal, a failed
    // save.
    #[test]
    fn a_follow_keeps_any_message_but_the_videos_own() {
        for said in [
            Status::Inherited {
                label: "E04".into(),
                findings: 1,
                state: State::Accepted,
            },
            Status::Replaced {
                label: "E01".into(),
                gone: true,
            },
            Status::Refused(Refusal::NothingToUndo),
            Status::Failed {
                what: Failure::Save,
                error: "database is locked".into(),
            },
        ] {
            let mut m = sample();
            m.status = Some(said.clone());
            let moment = asked(follow(&mut m));
            assert_eq!(m.status.as_ref(), Some(&said));
            checked(&mut m, &moment, Some(stamp(1)));
            update(&mut m, Input::Opened(Ok(Opened { paused: false })), now());
            assert_eq!(m.status.as_ref(), Some(&said));
        }
    }

    // The video's own words speak of the moment it leaves: a follow says its own in their place,
    // as `Play` does.
    #[test]
    fn a_follow_with_the_videos_own_words_on_the_line_says_its_own() {
        for before in [
            opening("E02", 1_000),
            Status::NotAnswering {
                label: "E02".into(),
            },
            Status::Opened { paused: true },
            Status::Played(PlayState {
                paused: false,
                at_ms: 171_060,
            }),
            Status::CouldNotOpen {
                label: "E02".into(),
            },
            Status::NoVideo,
            Status::Refused(Refusal::FileMissing { path: path(2) }),
            Status::Failed {
                what: Failure::Mpv,
                error: "invalid parameter".into(),
            },
        ] {
            let mut m = sample();
            m.status = Some(before.clone());
            let moment = asked(follow(&mut m));
            assert_eq!(m.status, Some(opening("E01", 165_060)), "after {before:?}");
            checked(&mut m, &moment, Some(stamp(1)));
            update(&mut m, Input::Opened(Ok(Opened { paused: true })), now());
            let opened = Some(Status::Opened { paused: true });
            assert_eq!(m.status, opened, "after {before:?}");
        }
    }

    // Words that the video did not come, or is slow, take a kept message's place as they take
    // `Play`'s Opening's; once the share answers, the line says the open's own words.
    #[test]
    fn words_that_the_video_did_not_come_or_is_slow_replace_a_kept_message() {
        let decided = Some(was_decided(State::Accepted, 1, 0, None));
        let mut m = sample();
        m.status = decided.clone();
        let moment = asked(follow(&mut m));
        word(&mut m, &moment);
        let not_answering = Status::NotAnswering {
            label: "E01".into(),
        };
        assert_eq!(m.status, Some(not_answering));
        checked(&mut m, &moment, Some(stamp(1)));
        assert_eq!(m.status, Some(opening("E01", 165_060)));
        update(&mut m, Input::Opened(Ok(Opened { paused: true })), now());
        assert_eq!(m.status, Some(Status::Opened { paused: true }));

        let mut m = sample();
        m.status = decided.clone();
        let moment = asked(follow(&mut m));
        assert_eq!(checked(&mut m, &moment, None), []);
        let missing = Status::Refused(Refusal::FileMissing { path: path(1) });
        assert_eq!(m.status, Some(missing));

        let could_not = PlayerError::CouldNotOpen { file: path(1) };
        let exited = PlayerError::Failed("mpv exited".into());
        for (input, said) in [
            (Input::Opened(Err(PlayerError::NoVideo)), Status::NoVideo),
            (
                Input::Opened(Err(could_not)),
                Status::CouldNotOpen {
                    label: "E01".into(),
                },
            ),
            (Input::Opened(Err(PlayerError::NoAnswer)), Status::NoAnswer),
            (
                Input::PlayerFailed(exited),
                Status::Failed {
                    what: Failure::Player,
                    error: "mpv exited".into(),
                },
            ),
        ] {
            let mut m = sample();
            m.status = decided.clone();
            let moment = asked(follow(&mut m));
            checked(&mut m, &moment, Some(stamp(1)));
            if matches!(input, Input::PlayerFailed(_)) {
                update(&mut m, Input::Opened(Ok(Opened { paused: true })), now());
                assert_eq!(m.status, decided);
            }
            update(&mut m, input, now());
            assert_eq!(m.status, Some(said));
        }
    }

    // A Space is the person's: during a follow's wait the line says the video will play, as for
    // `Play`, and with a video open it goes to the player; either way, the player's word then
    // says how the follow's open landed.
    #[test]
    fn a_space_during_a_follows_open_lets_its_words_say_how_it_landed() {
        let decided = Some(was_decided(State::Accepted, 1, 0, None));
        let mut m = sample();
        m.status = decided.clone();
        let moment = asked(follow(&mut m));
        assert_eq!(space(&mut m), []);
        assert!(m.held);
        assert_eq!(m.status, Some(will_play("E01", 165_060)));
        let sent = checked(&mut m, &moment, Some(stamp(1)));
        assert!(
            matches!(
                sent.as_slice(),
                [Effect::Player(PlayerCommand::Open {
                    moment: opened,
                    how: How::Load,
                    play: true,
                    existing_only: true,
                    ..
                })] if opened == &moment
            ),
            "{sent:?}"
        );
        update(&mut m, Input::Opened(Ok(Opened { paused: false })), now());
        assert_eq!(m.status, Some(Status::Opened { paused: false }));

        let mut m = sample();
        let moment = asked(act(&mut m, Action::Play));
        checked(&mut m, &moment, Some(stamp(1)));
        update(&mut m, Input::Opened(Ok(Opened { paused: true })), now());
        m.status = decided.clone();
        let moment = asked(follow(&mut m));
        checked(&mut m, &moment, Some(stamp(1)));
        let sent = [Effect::Player(PlayerCommand::Playback(Playback::Pause))];
        assert_eq!(space(&mut m), sent);
        assert_eq!(m.status, decided);
        update(&mut m, Input::Opened(Ok(Opened { paused: false })), now());
        assert_eq!(m.status, Some(Status::Opened { paused: false }));
    }

    // The person's next action lets a kept message go, as it lets any message go, and the
    // follow's open then says its words as `Play`'s does.
    #[test]
    fn the_persons_next_action_ends_what_a_follow_keeps() {
        for action in [
            Action::Move(1),
            Action::Dismiss,
            Action::ShowPane(Pane::Files),
        ] {
            let mut m = sample();
            m.status = Some(was_decided(State::Accepted, 1, 0, None));
            let moment = asked(follow(&mut m));
            act(&mut m, action.clone());
            assert_eq!(m.status, None, "{action:?}");
            checked(&mut m, &moment, Some(stamp(1)));
            update(&mut m, Input::Opened(Ok(Opened { paused: true })), now());
            let opened = Some(Status::Opened { paused: true });
            assert_eq!(m.status, opened, "{action:?}");
        }
    }

    // A follow onto a finding with nothing to open says nothing and ends nothing: the line keeps
    // what it had, and the person's open under way goes on, its check's answer opening the row
    // they asked for.
    #[test]
    fn a_follow_onto_nothing_to_open_says_nothing() {
        for before in [None, Some(was_decided(State::Accepted, 1, 0, None))] {
            let mut m = nothing_to_open();
            m.selected = 0;
            let older = asked(act(&mut m, Action::Play));
            m.selected = 1;
            m.status = before.clone();
            assert_eq!(follow(&mut m), []);
            assert_eq!(m.status, before);
            assert_eq!(m.stamping, Some(older.clone()));
            assert_eq!(
                checked(&mut m, &older, Some(stamp(1))),
                open(older, How::Load)
            );
            assert_eq!(m.status, before);
        }
    }

    // A follow never ends the person's own open: a wake onto a finding with nothing to open, while
    // Show in Video's check waits, leaves the wait, the video and the line as they were, and the
    // check's answer opens the row the person asked for.
    #[test]
    fn a_wake_onto_nothing_to_open_leaves_the_persons_open_under_way() {
        let mut m = nothing_to_open();
        act(&mut m, Action::SetFollowing(true));
        m.selected = 0;
        let asked_for = asked(act(&mut m, Action::Play));
        act(&mut m, Action::Move(1));
        assert!(m.focus().is_some());
        assert_eq!(selection_moment(&m), None);
        assert_eq!(m.wake(), Some(at(250)));
        let said = m.status.clone();
        assert_eq!(wake_at(&mut m, 250), []);
        assert_eq!(m.wake(), None);
        assert_eq!(m.stamping, Some(asked_for.clone()));
        assert!(m.video_open);
        assert_eq!(m.status, said);
        assert_eq!(
            checked(&mut m, &asked_for, Some(stamp(1))),
            open(asked_for, How::Load)
        );
    }

    // A follow is the newest press, as a `Play` is: an older press's check opens nothing, and a
    // Space held for it is for the follow's video.
    #[test]
    fn a_follow_takes_the_place_of_an_older_wait() {
        let mut m = sample();
        let e01 = asked(act(&mut m, Action::Play));
        space(&mut m);
        act(&mut m, Action::Move(1));
        let e02 = asked(follow(&mut m));
        assert_eq!(e02.file, path(2));
        assert_eq!(
            m.status,
            Some(will_play("E02", player::start_ms(e02.start_us)))
        );
        assert_eq!(checked(&mut m, &e01, Some(stamp(1))), []);
        act(&mut m, Action::SetFollowing(false));
        let sent = checked(&mut m, &e02, Some(stamp(1)));
        assert!(
            matches!(
                sent.as_slice(),
                [Effect::Player(PlayerCommand::Open {
                    moment: opened,
                    how: How::Load,
                    play: true,
                    existing_only: true,
                    ..
                })] if opened == &e02
            ),
            "{sent:?}"
        );
    }

    // The window's follow does nothing while an edit is open, which the window leaves as it is, nor
    // under a question, which stays: nothing opens, and the line, the edit and the question are as
    // they were.
    #[test]
    fn a_follow_does_nothing_while_an_edit_is_open_or_review_asks() {
        let decided = Some(was_decided(State::Accepted, 1, 0, None));
        let mut editing = sample();
        act(&mut editing, Action::Edit);
        assert!(editing.editing.is_some());
        let mut asking = sample();
        asking.confirm = Some(Confirm::Quit);
        for mut m in [editing, asking] {
            m.status.clone_from(&decided);
            let before = (m.editing.clone(), m.confirm.clone());
            assert_eq!(follow(&mut m), [], "{before:?}");
            assert_eq!(m.status, decided, "{before:?}");
            assert_eq!(m.stamping, None, "{before:?}");
            assert_eq!(m.follow_keeps, None, "{before:?}");
            assert_eq!(m.follow_due, Some(now()), "{before:?}");
            assert_eq!((m.editing.clone(), m.confirm.clone()), before);
        }
    }

    #[test]
    fn an_explicit_open_replaces_a_follow_waiting_for_the_same_moment() {
        let mut m = sample();
        following(&mut m);
        act(&mut m, Action::Move(1));
        let moment = asked(wake_at(&mut m, 250));
        assert_eq!(moment.file, path(2));
        assert_eq!(asked(act_at(&mut m, Action::Play, 251)), moment);
        act_at(&mut m, Action::Edit, 252);
        assert!(m.editing.is_some());
        let sent = checked(&mut m, &moment, Some(stamp(1)));
        assert!(
            matches!(
                sent[..],
                [Effect::Player(PlayerCommand::Open {
                    existing_only: false,
                    ..
                })]
            ),
            "{sent:?}"
        );
        assert_eq!(checked(&mut m, &moment, Some(stamp(1))), []);
    }

    // A press that ends a wait and opens nothing leaves nothing waiting, so no word that a load
    // waits may stay on the line once nothing is selected. The press clears the line itself (`Play`
    // is no action that keeps it), so the waiting words are put back after the filter, which clears
    // the line too, and the press must take Opening and NotAnswering away, a held Space's promise
    // among them, and say nothing; on a finding with nothing to open it says why. A follow onto a
    // finding with nothing to open ends no wait: the line, the wait and a held Space stay as they
    // were, and so does any other message. A follow onto nothing after the wait has ended, with the
    // Open with the player, leaves the line to that Open's word.
    #[test]
    fn a_press_that_ends_a_wait_and_opens_nothing_leaves_no_words_that_one_waits() {
        let not_answering = |m: &mut Review| {
            let moment = asked(act(m, Action::Play));
            word(m, &moment);
            assert!(matches!(m.status, Some(Status::NotAnswering { .. })));
        };
        let opening = |m: &mut Review| {
            asked(act(m, Action::Play));
            assert!(matches!(
                m.status,
                Some(Status::Opening { play: false, .. })
            ));
        };
        let held = |m: &mut Review| {
            asked(act(m, Action::Play));
            space(m);
            assert!(matches!(m.status, Some(Status::Opening { play: true, .. })));
        };
        for wait in [not_answering, opening, held] {
            let mut m = nothing_to_open();
            m.selected = 0;
            wait(&mut m);
            let waiting = (m.status.clone(), m.stamping.clone(), m.held);
            m.selected = 1;
            assert_eq!(follow(&mut m), []);
            assert_eq!((m.status.clone(), m.stamping.clone(), m.held), waiting);
            act(&mut m, Action::SetFilter(Filter::Only(State::Rejected)));
            assert_eq!(m.focus(), None);
            m.status.clone_from(&waiting.0);
            assert_eq!(act(&mut m, Action::Play), []);
            assert_eq!(m.status, None);
            assert_eq!((m.stamping.clone(), m.held), (None, false));
        }

        let decided = Some(was_decided(State::Accepted, 1, 0, None));
        let mut m = nothing_to_open();
        m.selected = 0;
        asked(act(&mut m, Action::Play));
        m.status.clone_from(&decided);
        m.selected = 1;
        assert_eq!(follow(&mut m), []);
        assert_eq!(m.status, decided);

        let mut m = nothing_to_open();
        m.selected = 0;
        asked(act(&mut m, Action::Play));
        m.selected = 1;
        assert_eq!(act(&mut m, Action::Play), []);
        assert_eq!(m.status, Some(Status::Refused(Refusal::NothingToOpen)));
        let mut m = sample();
        asked(act(&mut m, Action::Play));
        act(&mut m, Action::SetFilter(Filter::Only(State::Rejected)));
        assert_eq!(m.focus(), None);
        assert_eq!(act(&mut m, Action::Play), []);
        assert_eq!(m.status, None);

        let mut m = nothing_to_open();
        m.selected = 0;
        let moment = asked(act(&mut m, Action::Play));
        checked(&mut m, &moment, Some(stamp(1)));
        let said = m.status.clone();
        assert!(matches!(said, Some(Status::Opening { .. })));
        m.selected = 1;
        assert_eq!(follow(&mut m), []);
        assert_eq!(m.status, said);
    }

    #[test]
    fn a_move_with_the_video_open_is_followed_once_the_selection_has_rested() {
        let mut m = sample();
        following(&mut m);
        act(&mut m, Action::Move(1));
        assert_eq!(m.wake(), Some(at(250)));
        let moment = asked(wake_at(&mut m, 250));
        assert_eq!(moment.file, path(2));
        assert_eq!(moment.start_us, player::line_start_us(894_190));
        assert_eq!((m.wake(), m.opened_for.clone()), (None, Some(moment)));
    }

    #[test]
    fn a_wake_before_the_selection_has_rested_opens_nothing() {
        let mut m = sample();
        following(&mut m);
        act_at(&mut m, Action::Move(1), 0);
        assert_eq!(wake_at(&mut m, 249), []);
        assert_eq!(m.wake(), Some(at(250)));
        assert_eq!(asked(wake_at(&mut m, 250)).file, path(2));
    }

    // The anti-goal: arrowing through rows loads no file per row passed.
    #[test]
    fn several_moves_inside_the_settle_open_only_the_last_row() {
        let mut m = tests_support::many(4);
        following(&mut m);
        for ms in [0, 100, 200] {
            act_at(&mut m, Action::Move(1), ms);
        }
        assert_eq!(m.wake(), Some(at(450)));
        assert_eq!(wake_at(&mut m, 300), []);
        assert_eq!(asked(wake_at(&mut m, 450)).file, path(4));
    }

    // The video never moves while the person types or is asked, and it still catches up: a follow
    // that came due meanwhile comes a settle after the edit or the question ends.
    #[test]
    fn a_follow_due_under_an_edit_or_a_question_waits_and_comes_a_settle_after_it() {
        let mut m = sample();
        following(&mut m);
        act_at(&mut m, Action::Move(1), 0);
        act_at(&mut m, Action::Edit, 100);
        assert!(m.editing.is_some());
        assert_eq!(m.wake(), None);
        assert_eq!(wake_at(&mut m, 250), []);
        assert_eq!((m.follow_due, m.stamping.clone()), (Some(at(250)), None));
        act_at(&mut m, Action::CancelEdit, 400);
        assert_eq!(m.wake(), Some(at(650)));
        let moment = asked(wake_at(&mut m, 650));
        assert_eq!(moment.file, path(2));
        assert_eq!(moment.start_us, player::line_start_us(894_190));

        let mut m = sample();
        following(&mut m);
        act_at(&mut m, Action::Move(1), 0);
        m.confirm = Some(Confirm::Quit);
        assert_eq!(m.wake(), None);
        assert_eq!(wake_at(&mut m, 250), []);
        assert_eq!(m.confirm, Some(Confirm::Quit));
        act_at(&mut m, Action::Answer(false), 400);
        assert_eq!(m.wake(), Some(at(650)));
    }

    fn a_checked_follow_waits_out_a_modal(enter: &Action, dismiss: &Action) {
        for (move_after, target) in [(-2, None), (0, Some(3)), (1, Some(4))] {
            let mut m = tests_support::many(4);
            m.run.decisions.insert(
                1,
                Decision {
                    finding: 1,
                    state: State::Accepted,
                    edited: None,
                    layout: None,
                    at: now(),
                    retime_skipped: Vec::new(),
                },
            );
            act(&mut m, Action::SetFollowing(true));
            let playing = asked(space(&mut m));
            checked(&mut m, &playing, Some(stamp(1)));
            update(&mut m, Input::Opened(Ok(Opened { paused: false })), now());
            let loaded = m.loaded.clone();
            act_at(&mut m, Action::Move(1), 0);
            let older = asked(wake_at(&mut m, 250));
            act_at(&mut m, Action::Move(1), 300);
            let moment = asked(wake_at(&mut m, 550));
            assert_eq!(moment.file, path(3));

            act_at(&mut m, enter.clone(), 600);
            assert!(m.question_or_edit_open(), "{enter:?}");
            assert_eq!(checked(&mut m, &older, Some(stamp(2))), []);
            let reply = Input::Stamped {
                moment: moment.clone(),
                stamp: Some(stamp(3)),
            };
            assert_eq!(update(&mut m, reply, at(700)), [], "{enter:?}");
            assert_eq!(m.notes.get(&moment.file), Some(&FileNote::Changed));
            assert!(m.fresh.contains(&moment.file));
            assert_eq!(m.loaded, loaded);
            assert!(m.video_open && m.shown && !m.heard_paused);
            assert_eq!(video_row(&m), Some(0));
            assert_eq!(m.wake(), None);

            act_at(&mut m, dismiss.clone(), 800);
            assert_eq!(m.wake(), Some(at(1050)));
            let due = if move_after == 0 {
                1050
            } else {
                act_at(&mut m, Action::Move(move_after), 900);
                1150
            };
            assert_eq!(wake_at(&mut m, due - 1), []);
            let effects = wake_at(&mut m, due);
            if let Some(ep) = target {
                let settled = asked(effects);
                assert_eq!(settled.file, path(ep));
                assert!(matches!(
                    checked(&mut m, &settled, Some(stamp(4)))[..],
                    [Effect::Player(PlayerCommand::Open {
                        existing_only: true,
                        play: false,
                        ..
                    })]
                ));
            } else {
                assert_eq!(effects, []);
            }
            assert_eq!(m.wake(), None);
        }
    }

    #[test]
    fn a_follow_checked_under_an_editor_waits_for_the_final_selection() {
        a_checked_follow_waits_out_a_modal(&Action::Edit, &Action::CancelEdit);
    }

    #[test]
    fn a_follow_checked_under_a_question_waits_for_the_final_selection() {
        a_checked_follow_waits_out_a_modal(
            &Action::Apply { dry_run: false },
            &Action::Answer(false),
        );
    }

    #[test]
    fn a_modal_follow_deferral_does_not_restore_an_unsent_explicit_target() {
        let mut m = tests_support::many(3);
        following(&mut m);
        act_at(&mut m, Action::Move(1), 0);
        let explicit = asked(act_at(&mut m, Action::Play, 100));
        assert_eq!(explicit.file, path(2));
        act_at(&mut m, Action::Move(1), 200);
        let automatic = asked(wake_at(&mut m, 450));
        assert_eq!(automatic.file, path(3));
        act_at(&mut m, Action::Edit, 500);
        assert!(m.editing.is_some());
        assert_eq!(checked(&mut m, &explicit, Some(stamp(2))), []);
        assert_eq!(checked(&mut m, &automatic, Some(stamp(3))), []);

        act_at(&mut m, Action::CancelEdit, 600);
        assert_eq!(m.wake(), Some(at(850)));
        act_at(&mut m, Action::Move(-1), 700);
        assert_eq!(m.wake(), Some(at(950)));
        assert_eq!(wake_at(&mut m, 949), []);
        assert_eq!(
            wake_at(&mut m, 950),
            [Effect::Task(Task::Stamp(explicit.clone()))]
        );
        assert!(matches!(
            checked(&mut m, &explicit, Some(stamp(2)))[..],
            [Effect::Player(PlayerCommand::Open {
                existing_only: true,
                ..
            })]
        ));
    }

    #[test]
    fn a_modal_follow_deferral_ends_a_failed_video_unless_an_open_is_still_out() {
        for open_pending in [false, true] {
            let mut m = sample();
            following(&mut m);
            if open_pending {
                let replay = asked(act(&mut m, Action::Play));
                assert_eq!(
                    checked(&mut m, &replay, Some(stamp(1))),
                    open(replay, How::Seek)
                );
            }
            act_at(&mut m, Action::Move(1), 0);
            let moment = asked(wake_at(&mut m, 250));
            let failed = Input::PlayerFailed(PlayerError::CouldNotOpen { file: path(1) });
            assert_eq!(update(&mut m, failed, at(300)), []);
            assert!(m.video_open && !m.shown && m.loaded.is_none());
            act_at(&mut m, Action::Edit, 350);
            assert!(m.editing.is_some());
            assert_eq!(checked(&mut m, &moment, Some(stamp(2))), []);
            assert_eq!(m.video_open, open_pending);

            act_at(&mut m, Action::CancelEdit, 400);
            if open_pending {
                assert_eq!(m.wake(), Some(at(650)));
                update(&mut m, Input::Opened(Ok(Opened { paused: true })), at(500));
                assert_eq!(asked(wake_at(&mut m, 650)), moment);
            } else {
                assert_eq!(m.wake(), None);
                assert_eq!(wake_at(&mut m, 650), []);
                assert_eq!(asked(space(&mut m)), moment);
                assert_eq!(
                    checked(&mut m, &moment, Some(stamp(2))),
                    open_to_play(moment, How::Load)
                );
            }
        }
    }

    // The edit's end and the move on that its write makes come together: one follow, onto the row
    // review moved on to, not the edited one.
    #[test]
    fn a_reword_that_moves_on_opens_only_the_row_it_lands_on() {
        let mut m = tests_support::many(3);
        following(&mut m);
        act_at(&mut m, Action::Move(1), 0);
        act_at(&mut m, Action::Edit, 100);
        let effects = act_at(&mut m, Action::Reword("Line 2 fixed.".into()), 300);
        update(&mut m, taken(effects), at(300));
        assert_eq!(m.selected, 2);
        assert_eq!(m.wake(), Some(at(550)));
        assert_eq!(asked(wake_at(&mut m, 550)).file, path(3));
        assert_eq!(m.wake(), None);
    }

    // The terminal's case: it sets no following, so no follow is ever due.
    #[test]
    fn with_following_unset_a_move_asks_for_no_wake() {
        let mut m = sample();
        shown(&mut m);
        act(&mut m, Action::Move(1));
        assert_eq!((m.wake(), m.follow_due), (None, None));
        assert_eq!(wake_at(&mut m, 250), []);
    }

    /// `action` at `ms`, and the write it asks for taken then.
    fn written_at(m: &mut Review, action: Action, ms: i64) {
        let effects = act_at(m, action, ms);
        update(m, taken(effects), at(ms));
    }

    // A move; a click, and a Find, which selects; Next; a decision, which moves review on, and an
    // undo, which goes back; a filter that hides the selected row.
    #[test]
    fn every_change_that_selects_another_row_asks_for_a_wake() {
        type Change = fn(&mut Review);
        let changes: [(&str, Change); 6] = [
            ("Move", |m| {
                act_at(m, Action::Move(1), 100);
            }),
            ("Select", |m| {
                act_at(m, Action::Select(EntryKey::Row(vec![3])), 100);
            }),
            ("NextFile", |m| {
                act_at(m, Action::NextFile, 100);
            }),
            ("Accept", |m| written_at(m, Action::Accept, 100)),
            ("Undo", |m| {
                written_at(m, Action::Accept, 0);
                written_at(m, Action::Undo, 100);
            }),
            ("SetFilter", |m| {
                decide_as(m, &[1, 2, 4], State::Accepted, None);
                act_at(m, Action::SetFilter(Filter::Only(State::Pending)), 100);
            }),
        ];
        for (change, make) in changes {
            let mut m = sample();
            following(&mut m);
            make(&mut m);
            assert_eq!(m.wake(), Some(at(350)), "{change}");
        }
    }

    #[test]
    fn a_move_back_to_the_row_the_video_shows_opens_nothing() {
        let mut m = sample();
        following(&mut m);
        act_at(&mut m, Action::Move(1), 0);
        act_at(&mut m, Action::Move(-1), 100);
        assert_eq!(m.wake(), Some(at(350)));
        assert_eq!(wake_at(&mut m, 350), []);
        assert_eq!(m.wake(), None);
    }

    // A row opens on its first shown member's moment, so that member is the row the video shows.
    #[test]
    fn a_row_of_several_counts_as_the_moment_it_opens() {
        let mut m = sample();
        following(&mut m);
        act(&mut m, Action::Toggle);
        act(&mut m, Action::Move(1));
        assert_eq!(m.selected_entry(), Some(Entry::Member(0, 0)));
        assert_eq!(m.wake(), None);
        act(&mut m, Action::Move(1));
        assert_eq!(m.selected_entry(), Some(Entry::Member(0, 1)));
        assert_eq!(m.wake(), Some(at(250)));
    }

    #[test]
    fn a_wake_with_nothing_selected_opens_nothing() {
        let mut m = sample();
        following(&mut m);
        act(&mut m, Action::SetFilter(Filter::Only(State::Rejected)));
        assert_eq!(m.focus(), None);
        assert_eq!(m.wake(), Some(at(250)));
        assert_eq!(wake_at(&mut m, 250), []);
        assert_eq!(m.stamping, None);
    }

    // As the window's setting goes on, the video comes to the selected row at once, keeping the
    // message on the line as any follow does.
    #[test]
    fn turning_following_on_with_the_video_on_another_row_asks_for_a_wake_at_once() {
        let decided = Some(was_decided(State::Accepted, 1, 0, None));
        let mut m = sample();
        act(&mut m, Action::SetFollowing(false));
        shown(&mut m);
        act(&mut m, Action::Move(1));
        assert_eq!(m.wake(), None);
        m.status.clone_from(&decided);
        act_at(&mut m, Action::SetFollowing(true), 100);
        assert_eq!(m.wake(), Some(at(100)));
        assert_eq!(m.status, decided);
        let moment = asked(wake_at(&mut m, 100));
        assert_eq!(moment.file, path(2));
        assert_eq!(moment.start_us, player::line_start_us(894_190));
        assert_eq!(m.status, decided);
        act_at(&mut m, Action::SetFollowing(true), 200);
        assert_eq!(m.wake(), None);
    }

    #[test]
    fn turning_following_off_drops_a_due_follow() {
        let mut m = sample();
        following(&mut m);
        act(&mut m, Action::Move(1));
        act(&mut m, Action::SetFollowing(false));
        assert_eq!(m.wake(), None);
        assert_eq!(wake_at(&mut m, 250), []);
    }

    #[test]
    fn close_video_drops_a_due_follow() {
        let mut m = sample();
        following(&mut m);
        act(&mut m, Action::Move(1));
        act(&mut m, Action::ClosePlayer);
        assert_eq!(m.wake(), None);
        assert_eq!(wake_at(&mut m, 250), []);
    }

    // A follow's open is an open like the person's: once a video has shown, a file found missing
    // leaves it on screen, and the video goes on following.
    #[test]
    fn a_follow_keeps_the_video_open_and_what_has_shown() {
        let mut m = sample();
        following(&mut m);
        act(&mut m, Action::Move(1));
        let moment = asked(wake_at(&mut m, 250));
        assert!(m.video_open && m.shown);
        checked(&mut m, &moment, None);
        assert!(m.video_open);
        act_at(&mut m, Action::Move(-1), 300);
        assert_eq!(m.wake(), Some(at(550)));
    }

    // So does a load that fails.
    #[test]
    fn a_follow_whose_load_fails_after_a_video_showed_keeps_following() {
        let mut m = sample();
        following(&mut m);
        act(&mut m, Action::Move(1));
        let moment = asked(wake_at(&mut m, 250));
        checked(&mut m, &moment, Some(stamp(1)));
        let failed = PlayerError::CouldNotOpen { file: path(2) };
        update(&mut m, Input::Opened(Err(failed)), at(300));
        assert!(m.video_open);
        act_at(&mut m, Action::Move(-1), 300);
        assert_eq!(m.wake(), Some(at(550)));
    }

    #[test]
    fn a_follow_that_loses_mpv_ends_quietly() {
        let decided = Some(was_decided(State::Accepted, 1, 0, None));
        for (said, slow) in [(None, false), (decided.clone(), false), (decided, true)] {
            let mut m = sample();
            following(&mut m);
            act(&mut m, Action::Move(1));
            m.status.clone_from(&said);
            let moment = asked(wake_at(&mut m, 250));
            if slow {
                word(&mut m, &moment);
                assert!(matches!(m.status, Some(Status::NotAnswering { .. })));
            }
            checked(&mut m, &moment, Some(stamp(1)));
            assert!(m.video_open && m.open_pending && m.loaded.is_some());
            update(&mut m, Input::FollowFoundNoVideo, at(300));
            assert!(!m.video_open);
            assert!(!m.open_pending);
            assert_eq!(m.loaded, None);
            assert_eq!(m.wake(), None);
            assert_eq!(m.status, said);

            act_at(&mut m, Action::Move(-1), 301);
            assert_eq!(m.wake(), None);
            let moment = asked(space(&mut m));
            let sent = checked(&mut m, &moment, Some(stamp(1)));
            assert!(
                matches!(
                    sent[..],
                    [Effect::Player(PlayerCommand::Open {
                        existing_only: false,
                        how: How::Load,
                        play: true,
                        ..
                    })]
                ),
                "{sent:?}"
            );
        }
    }

    #[test]
    fn capital_o_closes_mpv_and_says_so() {
        let mut m = sample();
        assert_eq!(
            act(&mut m, Action::ClosePlayer),
            [Effect::Player(PlayerCommand::Close)]
        );
        update(&mut m, Input::Closed(Ok(())), now());
        assert_eq!(m.status, Some(Status::Closed));
        update(&mut m, Input::Closed(Err(PlayerError::NotOpen)), now());
        assert_eq!(
            m.status,
            Some(Status::NotOpen {
                asked: Asked::Close
            })
        );
    }

    #[test]
    fn q_and_ctrl_c_quit() {
        let mut m = sample();
        act(&mut m, Action::Quit);
        assert!(m.should_quit);
        let mut m = sample();
        act(&mut m, Action::Interrupt);
        assert!(m.should_quit);
    }

    #[test]
    fn an_action_clears_the_status_message_but_an_answer_an_edits_end_and_ctrl_c_leave_it() {
        let said = || Some(Status::Opened { paused: false });
        for action in [
            Action::Select(EntryKey::Row(vec![3])),
            Action::Toggle,
            Action::ShowPane(Pane::Files),
            Action::Dismiss,
        ] {
            let mut m = sample();
            m.status = said();
            act(&mut m, action.clone());
            assert_eq!(m.status, None, "{action:?}");
        }
        let mut m = sample();
        m.selected = 1;
        act(&mut m, Action::Edit);
        m.status = said();
        act(&mut m, Action::CancelEdit);
        assert_eq!(m.status, said(), "CancelEdit");
        act(&mut m, Action::Edit);
        assert_eq!(m.status, None, "Edit");
        m.status = said();
        assert_eq!(
            decided(&act(&mut m, Action::Reword("Snacks!".into()))),
            [(3, State::Accepted, Some("Snacks!"))]
        );
        assert_eq!(m.status, said(), "Reword");
        m.confirm = Some(Confirm::Apply);
        act(&mut m, Action::Answer(false));
        assert_eq!(m.status, said(), "Answer");
        act(&mut m, Action::Interrupt);
        assert!(m.should_quit);
        assert_eq!(m.status, said(), "Interrupt");
    }

    #[test]
    fn an_action_whose_answer_comes_later_leaves_the_line_until_it_comes() {
        let said = || Some(Status::Opened { paused: true });
        // The message on the line, then the action: the line as it was, until the answer.
        let acted = |m: &mut Review, action: Action| {
            m.status = said();
            let effects = act(m, action.clone());
            assert_eq!(m.status, said(), "{action:?}");
            effects
        };
        for (action, state) in [
            (Action::Accept, State::Accepted),
            (Action::Reject, State::Rejected),
        ] {
            let mut m = sample();
            let effects = acted(&mut m, action);
            update(&mut m, taken(effects), now());
            assert_eq!(m.status, Some(was_decided(state, 3, 0, None)));
        }
        let mut m = sample();
        decide_as(&mut m, &[1, 2, 4], State::Accepted, None);
        let effects = acted(&mut m, Action::Clear);
        update(&mut m, taken(effects), now());
        assert_eq!(m.status, Some(Status::Cleared { findings: 3 }));
        let mut m = sample();
        let accepted = act(&mut m, Action::Accept);
        written(&mut m, accepted);
        let effects = acted(&mut m, Action::Undo);
        update(&mut m, taken(effects), now());
        assert_eq!(
            m.status,
            Some(Status::Undone {
                findings: 3,
                labels: vec!["E01".into(), "E02".into(), "E03".into()],
            })
        );
        // Not saved is an answer too.
        let mut m = sample();
        let Some(Effect::Task(Task::Write {
            purpose, decisions, ..
        })) = acted(&mut m, Action::Accept).pop()
        else {
            panic!("expected a write");
        };
        let failed = Input::Written {
            purpose,
            decisions,
            result: Err("disk full".into()),
        };
        update(&mut m, failed, now());
        assert_eq!(
            m.status,
            Some(Status::Failed {
                what: Failure::Save,
                error: "disk full".into(),
            })
        );
        let mut m = sample();
        shown(&mut m);
        assert_eq!(
            acted(&mut m, Action::ClosePlayer),
            [Effect::Player(PlayerCommand::Close)]
        );
        update(&mut m, Input::Closed(Ok(())), now());
        assert_eq!(m.status, Some(Status::Closed));
        let mut m = on_e02_in_files();
        assert!(matches!(
            acted(&mut m, Action::Recheck)[..],
            [Effect::Task(Task::FindRun { .. })]
        ));
        let none = Input::RunFound {
            path: path(2),
            found: Err("E02: no run named it".into()),
        };
        update(&mut m, none, now());
        assert!(matches!(
            m.status,
            Some(Status::Failed {
                what: Failure::Recheck,
                ..
            })
        ));
    }

    #[test]
    fn an_action_with_nothing_to_act_on_still_lets_the_message_go() {
        let said = || Some(Status::Opened { paused: true });
        // No answer comes to replace the line, so the action clears it, as any other does.
        let mut m = sample();
        act(&mut m, Action::SetFilter(Filter::Only(State::Rejected)));
        assert_eq!(m.selected_entry(), None);
        for action in [Action::Accept, Action::Reject, Action::Clear] {
            m.status = said();
            assert_eq!(act(&mut m, action.clone()), [], "{action:?}");
            assert_eq!(m.status, None, "{action:?}");
        }
        let mut m = on_e02_in_files();
        m.file_selected = 9;
        m.status = said();
        assert_eq!(act(&mut m, Action::Recheck), []);
        assert_eq!(m.status, None, "Recheck");
    }

    #[test]
    fn a_move_steps_through_the_list_as_shown_and_stops_at_its_ends() {
        let mut m = tests_support::many(30);
        m.selected = 15;
        for (by, to) in [
            (1, 16),
            (-10, 6),
            (-10, 0),
            (-1, 0),
            (10, 10),
            (i32::MAX, 29),
            (1, 29),
            (i32::MIN, 0),
        ] {
            assert_eq!(act(&mut m, Action::Move(by)), []);
            assert_eq!(m.selected, to, "by {by}");
        }
    }

    #[test]
    fn a_move_counts_an_expanded_rows_members_as_entries() {
        let mut m = sample();
        act(&mut m, Action::Toggle);
        act(&mut m, Action::Move(1));
        assert_eq!(m.selected_entry(), Some(Entry::Member(0, 0)));
        act(&mut m, Action::Move(3));
        assert_eq!(m.selected_entry(), Some(Entry::Row(1)));
    }

    #[test]
    fn a_move_at_an_end_or_in_an_empty_list_still_lets_a_message_go() {
        let mut m = sample();
        m.selected = 1;
        m.status = Some(Status::Closed);
        act(&mut m, Action::Move(1));
        assert_eq!((m.selected, &m.status), (1, &None));
        // Nothing in the sample is rejected: under that filter the list is empty.
        act(&mut m, Action::SetFilter(Filter::Only(State::Rejected)));
        assert_eq!(m.entries(), []);
        m.status = Some(Status::Closed);
        act(&mut m, Action::Move(-1));
        assert_eq!((m.selected, &m.status), (0, &None));
    }

    #[test]
    fn selecting_an_entry_that_went_selects_nothing_and_says_so() {
        let mut m = sample();
        // From the snacks row, E02's lyric while its row is collapsed: its row, with nothing said.
        act(&mut m, Action::Select(EntryKey::Row(vec![3])));
        act(&mut m, Action::Select(EntryKey::Member(2)));
        assert_eq!(m.selected_entry(), Some(Entry::Row(0)));
        assert_eq!(m.status, None);
        // The lyric's row expanded with its E03 member selected, and E02's file: neither at 0, so
        // a selection that moved would show.
        act(&mut m, Action::Toggle);
        act(&mut m, Action::Select(EntryKey::Member(4)));
        act(&mut m, Action::SelectFile(path(2)));
        assert_eq!(m.selected_entry(), Some(Entry::Member(0, 3)));
        assert_eq!(m.file_selected, 1);
        let snacks = m.entry_key(Entry::Row(1));
        // E02 checked again without its snacks line: that row went.
        let view = Run {
            files: vec![tests_support::file(2)],
            findings: vec![finding(2, 2, TYPO, FIXED, 165_060)],
            ..Run::default()
        };
        update(
            &mut m,
            Input::ReadBack {
                path: path(2),
                view: Ok(view),
                layout_replacements: HashSet::new(),
            },
            now(),
        );
        // E03's member stays selected, its finding now at index 1.
        let e03 = Some(Entry::Member(0, 1));
        assert_eq!(m.selected_entry(), e03);
        assert_eq!(act(&mut m, Action::Select(snacks)), []);
        assert_eq!(m.selected_entry(), e03);
        assert_eq!(m.status, Some(Status::Refused(Refusal::SelectionStays)));
        // A file of another view, likewise.
        let elsewhere = "/m/Other/Other - E07.mkv".to_string();
        assert_eq!(act(&mut m, Action::SelectFile(elsewhere)), []);
        assert_eq!(m.file_selected, 1);
        assert_eq!(
            m.status,
            Some(Status::Refused(Refusal::NotInView {
                label: "E07".into()
            }))
        );
    }

    #[test]
    fn a_file_the_scan_saved_is_read_back_and_one_it_failed_keeps_its_findings() {
        let mut m = sample();
        let effects = update(
            &mut m,
            appended(2, vec![finding(9, 2, TYPO, FIXED, 165_060)]),
            now(),
        );
        assert_eq!(effects, [Effect::Task(Task::ReadBack(path(2)))]);
        assert_eq!(
            m.run.findings.len(),
            4,
            "its findings come with the read-back"
        );
        let failed = crate::store::FileRecord {
            error: Some("LLM: boom".into()),
            ..tests_support::file(2)
        };
        let effects = update(
            &mut m,
            Input::Scan(Event::Appended(vec![Record::File(failed)])),
            now(),
        );
        assert_eq!(effects, []);
        assert_eq!(m.run.findings.len(), 4);
        assert_eq!(m.run.files[1].error.as_deref(), Some("LLM: boom"));
    }

    #[test]
    fn a_decision_the_store_found_replaced_reads_its_file_back_and_says_so() {
        let mut m = sample();
        m.selected = 1;
        let effects = act(&mut m, Action::Accept);
        let [
            Effect::Task(Task::Write {
                purpose, decisions, ..
            }),
        ] = <[Effect; 1]>::try_from(effects).unwrap()
        else {
            panic!("expected one write");
        };
        let followed = Input::Written {
            purpose: purpose.clone(),
            decisions: decisions.clone(),
            result: Ok(vec![Decided::Followed(vec![9])]),
        };
        assert_eq!(
            update(&mut m, followed, now()),
            [Effect::Task(Task::ReadBack(path(2)))]
        );
        assert_eq!(
            m.status,
            Some(Status::Replaced {
                label: "E02".into(),
                gone: false
            })
        );
        let gone = Input::Written {
            purpose,
            decisions,
            result: Ok(vec![Decided::Gone]),
        };
        assert_eq!(
            update(&mut m, gone, now()),
            [Effect::Task(Task::ReadBack(path(2)))]
        );
        assert_eq!(
            m.status,
            Some(Status::Replaced {
                label: "E02".into(),
                gone: true
            })
        );
    }

    #[test]
    fn a_file_that_cannot_be_read_back_says_so_and_stays_as_it_was() {
        let mut m = sample();
        let effects = update(
            &mut m,
            Input::ReadBack {
                path: path(2),
                view: Err("database is locked".into()),
                layout_replacements: HashSet::new(),
            },
            now(),
        );
        assert_eq!(effects, []);
        assert_eq!(
            m.status,
            Some(Status::Failed {
                what: Failure::ReadBack {
                    label: "E02".into()
                },
                error: "database is locked".into(),
            })
        );
        assert_eq!(m.run.findings.len(), 4);
    }

    /// The sample run's files view, on E02.
    fn on_e02_in_files() -> Review {
        let mut m = sample();
        act(&mut m, Action::ShowPane(Pane::Files));
        m.file_selected = 1;
        m
    }

    #[test]
    fn c_on_a_file_finds_its_run_then_asks() {
        let mut m = on_e02_in_files();
        assert_eq!(
            act(&mut m, Action::Recheck),
            [Effect::Task(Task::FindRun {
                path: path(2),
                run: Some("2026-10-17T04-39-18".into()),
            })]
        );
        let found = Input::RunFound {
            path: path(2),
            found: Ok(("2026-10-17T04-39-18".into(), "claude".into())),
        };
        update(&mut m, found, now());
        assert_eq!(
            m.question(),
            Some(Question::Recheck {
                label: "E02".into(),
                backend: "claude".into(),
            })
        );
        // A no lets it go.
        assert_eq!(act(&mut m, Action::Answer(false)), []);
        assert_eq!(m.confirm, None);
        // A paths view has no run of its own: the store finds the newest that named the file.
        let mut m = on_e02_in_files();
        m.run.of_paths = true;
        assert_eq!(
            act(&mut m, Action::Recheck),
            [Effect::Task(Task::FindRun {
                path: path(2),
                run: None,
            })]
        );
        // None found: no question, and why, in the runner's words.
        let none = Input::RunFound {
            path: path(2),
            found: Err("E02: no run named it".into()),
        };
        update(&mut m, none, now());
        assert_eq!(m.confirm, None);
        assert_eq!(
            m.status,
            Some(Status::Failed {
                what: Failure::Recheck,
                error: "E02: no run named it".into(),
            })
        );
    }

    #[test]
    fn a_no_to_cs_question_leaves_the_line_blank() {
        let mut m = on_e02_in_files();
        m.status = Some(Status::Opened { paused: true });
        act(&mut m, Action::Recheck);
        let found = Input::RunFound {
            path: path(2),
            found: Ok(("r".into(), "claude".into())),
        };
        update(&mut m, found, now());
        assert!(m.question().is_some());
        assert_eq!(m.status, None);
        act(&mut m, Action::Answer(false));
        assert_eq!(m.status, None);
    }

    #[test]
    fn y_with_no_scan_running_checks_the_file_again_at_once() {
        let mut m = on_e02_in_files();
        m.confirm = Some(Confirm::Recheck {
            path: path(2),
            run: "r".into(),
            backend: "claude".into(),
        });
        assert_eq!(
            act(&mut m, Action::Answer(true)),
            [Effect::Task(Task::Recheck {
                run: "r".into(),
                paths: vec![path(2)],
            })]
        );
        let job = Job {
            run: "r".into(),
            resume: "subcheck scan --run r --force /m/E02.mkv".into(),
        };
        update(
            &mut m,
            Input::Started {
                job: Ok(job),
                missing: vec![],
                paths: vec![path(2)],
            },
            now(),
        );
        assert!(m.progress.running());
        assert_eq!(m.progress.run, "r");
    }

    #[test]
    fn y_says_it_checks_again_until_the_scan_starts() {
        let asked = || {
            let mut m = on_e02_in_files();
            m.confirm = Some(Confirm::Recheck {
                path: path(2),
                run: "r".into(),
                backend: "claude".into(),
            });
            act(&mut m, Action::Answer(true));
            m
        };
        let job = || Job {
            run: "r".into(),
            resume: "subcheck scan --run r --force /m/E02.mkv".into(),
        };
        let started = |job, missing| Input::Started {
            job,
            missing,
            paths: vec![path(2)],
        };
        let mut m = asked();
        assert_eq!(
            m.status,
            Some(Status::CheckingAgain {
                label: "E02".into()
            })
        );
        update(&mut m, started(Ok(job()), vec![]), now());
        assert_eq!(m.status, None);
        assert!(m.progress.line().is_some());
        // A scan that did not start, or a file left out, says so in its place.
        let mut m = asked();
        update(&mut m, started(Err("no LLM".into()), vec![]), now());
        assert_eq!(
            m.status,
            Some(Status::Failed {
                what: Failure::Recheck,
                error: "no LLM".into(),
            })
        );
        let mut m = asked();
        update(&mut m, started(Ok(job()), vec![path(2)]), now());
        assert_eq!(
            m.status,
            Some(Status::NoSuchFile {
                label: "E02".into()
            })
        );
        // A message said since is newer than the start, and stays.
        let mut m = asked();
        m.status = Some(Status::Opened { paused: true });
        update(&mut m, started(Ok(job()), vec![]), now());
        assert_eq!(m.status, Some(Status::Opened { paused: true }));
    }

    #[test]
    fn y_while_a_scan_runs_queues_the_file_and_the_queue_starts_a_run_at_a_time_when_it_ends() {
        let mut m = scanning();
        for (ep, run) in [(1, "r"), (2, "s"), (3, "r")] {
            m.confirm = Some(Confirm::Recheck {
                path: path(ep),
                run: run.into(),
                backend: "claude".into(),
            });
            assert_eq!(act(&mut m, Action::Answer(true)), []);
        }
        assert_eq!(
            m.status,
            Some(Status::QueuedAgain {
                label: "E03".into()
            })
        );
        let labels: Vec<String> = m.progress.files[..3].iter().map(|f| f.label('⠙')).collect();
        assert_eq!(labels, ["queued again"; 3]);
        let ended = update(
            &mut m,
            Input::ScanEnded(JobEnd::Done(scan::Summary::default())),
            now(),
        );
        assert_eq!(
            ended,
            [Effect::Task(Task::Recheck {
                run: "r".into(),
                paths: vec![path(1), path(3)],
            })]
        );
        assert_eq!(m.progress.again, [(path(2), "s".to_string())]);
    }

    #[test]
    fn c_on_a_file_being_checked_or_queued_again_says_so() {
        let mut m = scanning();
        act(&mut m, Action::ShowPane(Pane::Files));
        m.file_selected = 3;
        assert_eq!(m.progress.files[3].path, path(4));
        assert_eq!(act(&mut m, Action::Recheck), []);
        assert_eq!(
            m.status,
            Some(Status::Refused(Refusal::BeingChecked {
                label: "E04".into()
            }))
        );
        m.file_selected = 1;
        m.progress.queue_again(&path(2), "r");
        assert_eq!(act(&mut m, Action::Recheck), []);
        assert_eq!(
            m.status,
            Some(Status::QueuedAgain {
                label: "E02".into()
            })
        );
    }

    #[test]
    fn a_file_no_longer_on_disk_is_not_checked_and_the_status_line_says_so() {
        let mut m = on_e02_in_files();
        let effects = update(
            &mut m,
            Input::Started {
                job: Err("nothing to check".into()),
                missing: vec![path(2)],
                paths: vec![path(2)],
            },
            now(),
        );
        assert_eq!(effects, []);
        assert_eq!(
            m.status,
            Some(Status::NoSuchFile {
                label: "E02".into()
            })
        );
        assert_eq!(m.progress.files[1].label('⠙'), "✗ FAILED: no such file");
        assert!(!m.progress.running());
    }

    #[test]
    fn a_queued_check_that_cannot_start_fails_its_files_and_the_next_run_goes() {
        let mut m = scanning();
        for (ep, run) in [(1, "r"), (2, "s")] {
            m.confirm = Some(Confirm::Recheck {
                path: path(ep),
                run: run.into(),
                backend: "claude".into(),
            });
            assert_eq!(act(&mut m, Action::Answer(true)), []);
        }
        let ended = update(
            &mut m,
            Input::ScanEnded(JobEnd::Done(scan::Summary::default())),
            now(),
        );
        assert_eq!(
            ended,
            [Effect::Task(Task::Recheck {
                run: "r".into(),
                paths: vec![path(1)],
            })]
        );
        let why = "run r: no LLM is called gpt";
        let effects = update(
            &mut m,
            Input::Started {
                job: Err(why.into()),
                missing: vec![],
                paths: vec![path(1)],
            },
            now(),
        );
        assert_eq!(
            effects,
            [Effect::Task(Task::Recheck {
                run: "s".into(),
                paths: vec![path(2)],
            })]
        );
        assert_eq!(m.progress.files[0].label('⠙'), format!("✗ FAILED: {why}"));
        assert!(
            !m.progress.outro().iter().any(|l| l.contains("FAILED")),
            "the earlier scan's outro does not list a file its recheck never started"
        );
        assert_eq!(
            m.status,
            Some(Status::Failed {
                what: Failure::Recheck,
                error: why.into(),
            })
        );
        act(&mut m, Action::ShowPane(Pane::Files));
        m.file_selected = 0;
        assert!(matches!(
            act(&mut m, Action::Recheck).as_slice(),
            [Effect::Task(Task::FindRun { .. })]
        ));
    }

    #[test]
    fn a_queued_check_that_fails_before_it_queues_files_can_be_asked_for_again() {
        let mut m = scanning();
        m.confirm = Some(Confirm::Recheck {
            path: path(1),
            run: "r".into(),
            backend: "claude".into(),
        });
        let before = m.progress.files[0].label('⠙');
        assert_eq!(act(&mut m, Action::Answer(true)), []);
        assert_eq!(m.progress.files[0].label('⠙'), "queued again");
        let ended = update(
            &mut m,
            Input::ScanEnded(JobEnd::Done(scan::Summary::default())),
            now(),
        );
        assert_eq!(
            ended,
            [Effect::Task(Task::Recheck {
                run: "r".into(),
                paths: vec![path(1)],
            })]
        );
        update(
            &mut m,
            Input::Started {
                job: Ok(Job {
                    run: "r".into(),
                    resume: "subcheck scan --run r --force /m/E01.mkv".into(),
                }),
                missing: vec![],
                paths: vec![path(1)],
            },
            now(),
        );
        assert_eq!(m.progress.files[0].label('⠙'), "queued again");
        // The recheck's LLM cannot be readied: it ends with no file queued.
        let why = "no LLM is called gpt";
        let ended = update(&mut m, Input::ScanEnded(JobEnd::Failed(why.into())), now());
        assert_eq!(ended, []);
        assert_eq!(
            m.progress.line().as_deref(),
            Some("the scan failed: no LLM is called gpt")
        );
        // The file is as it was before `c` queued it, and `c` works on it again.
        assert_eq!(m.progress.files[0].label('⠙'), before);
        act(&mut m, Action::ShowPane(Pane::Files));
        m.file_selected = 0;
        assert_eq!(m.progress.files[0].path, path(1));
        assert!(matches!(
            act(&mut m, Action::Recheck).as_slice(),
            [Effect::Task(Task::FindRun { .. })]
        ));
    }

    #[test]
    fn ctrl_c_over_cs_question_asks_to_quit_first() {
        let mut m = scanning();
        m.confirm = Some(Confirm::Recheck {
            path: path(1),
            run: "r".into(),
            backend: "claude".into(),
        });
        act(&mut m, Action::Interrupt);
        assert!(!m.should_quit);
        assert_eq!(m.confirm, Some(Confirm::Quit));
        act(&mut m, Action::Interrupt);
        assert!(m.should_quit);
    }

    #[test]
    fn v_asks_for_a_runs_folders_or_the_run_that_named_the_selected_file() {
        let mut m = sample();
        assert_eq!(
            act(&mut m, Action::SwitchView),
            [Effect::Task(Task::Switch {
                asked: 1,
                to: Switch::FoldersOf(m.run.name.clone()),
            })]
        );
        // In a paths view, the selected row's first member's file.
        m.run.of_paths = true;
        m.selected = 0;
        assert_eq!(
            act(&mut m, Action::SwitchView),
            [Effect::Task(Task::Switch {
                asked: 2,
                to: Switch::RunNaming(path(1)),
            })]
        );
        // In the files view, the selected file.
        act(&mut m, Action::ShowPane(Pane::Files));
        m.file_selected = 2;
        assert_eq!(
            act(&mut m, Action::SwitchView),
            [Effect::Task(Task::Switch {
                asked: 3,
                to: Switch::RunNaming(path(3)),
            })]
        );
    }

    #[test]
    fn v_with_nothing_selected_in_the_list_follows_the_files_selected_file() {
        let mut m = sample();
        m.run.of_paths = true;
        // Nothing in the sample is rejected: under that filter the list is empty.
        m.filter = Filter::Only(State::Rejected);
        m.file_selected = 1;
        assert_eq!(m.selected_entry(), None);
        assert_eq!(
            act(&mut m, Action::SwitchView),
            [Effect::Task(Task::Switch {
                asked: 1,
                to: Switch::RunNaming(path(2)),
            })]
        );
    }

    #[test]
    fn v_while_a_scan_runs_says_so_and_asks_for_nothing() {
        let mut m = scanning();
        assert_eq!(act(&mut m, Action::SwitchView), []);
        assert_eq!(m.status, Some(Status::Refused(Refusal::ScanRunning)));
    }

    #[test]
    fn open_view_asks_for_the_view_its_words_select_but_not_while_a_job_runs() {
        let words = vec!["r".to_string(), "/m".to_string()];
        let mut m = sample();
        assert_eq!(
            act(&mut m, Action::OpenView(words.clone())),
            [Effect::Task(Task::Switch {
                asked: 1,
                to: Switch::Selector(words.clone()),
            })]
        );
        let mut m = scanning();
        assert_eq!(act(&mut m, Action::OpenView(words.clone())), []);
        assert_eq!(m.status, Some(Status::Refused(Refusal::ScanRunning)));
        let mut m = accepted();
        act(&mut m, Action::Apply { dry_run: true });
        assert_eq!(act(&mut m, Action::OpenView(words.clone())), []);
        assert_eq!(m.status, Some(Status::Refused(Refusal::ApplyRunning)));
        // Under a question it only lets the question go, as every action but an answer does.
        let mut m = sample();
        m.confirm = Some(Confirm::Apply);
        assert_eq!(act(&mut m, Action::OpenView(words)), []);
        assert_eq!(m.confirm, None);
    }

    #[test]
    fn open_folder_asks_for_the_folders_view_but_not_while_a_job_runs() {
        let mut m = sample();
        assert_eq!(
            act(&mut m, Action::OpenFolder("/m/K-On!".into())),
            [Effect::Task(Task::Switch {
                asked: 1,
                to: Switch::Folder("/m/K-On!".into()),
            })]
        );
        let mut m = scanning();
        assert_eq!(act(&mut m, Action::OpenFolder("/m/K-On!".into())), []);
        assert_eq!(m.status, Some(Status::Refused(Refusal::ScanRunning)));
        let mut m = accepted();
        act(&mut m, Action::Apply { dry_run: true });
        assert_eq!(act(&mut m, Action::OpenFolder("/m/K-On!".into())), []);
        assert_eq!(m.status, Some(Status::Refused(Refusal::ApplyRunning)));
        let mut m = sample();
        m.confirm = Some(Confirm::Apply);
        assert_eq!(act(&mut m, Action::OpenFolder("/m/K-On!".into())), []);
        assert_eq!(m.confirm, None);
    }

    // Its path and stamp say what mpv has open whatever the view: the next `Play` on it seeks.
    #[test]
    fn another_view_keeps_the_file_the_player_last_loaded() {
        let mut m = sample();
        m.loaded = Some((path(1), (1, now())));
        let view = tests_support::run();
        act(&mut m, Action::SwitchView);
        let switched = Input::Switched {
            asked: 1,
            result: Ok(view),
        };
        update(&mut m, switched, now());
        assert_eq!(m.loaded, Some((path(1), (1, now()))));
    }

    #[test]
    fn a_view_that_cannot_be_read_leaves_the_screen_as_it_was() {
        let mut m = sample();
        let before = m.run.clone();
        act(&mut m, Action::SwitchView);
        let failed = Input::Switched {
            asked: 1,
            result: Err("disk I/O error".into()),
        };
        update(&mut m, failed, now());
        assert_eq!(m.run, before);
        assert_eq!(
            m.status,
            Some(Status::Failed {
                what: Failure::Switch,
                error: "disk I/O error".into(),
            })
        );
    }

    /// The notes `first_effects` asks for, those of view `view`: each of its files with findings,
    /// once.
    fn notes_of(view: u64) -> Vec<Effect> {
        vec![Effect::Task(Task::Note {
            view,
            paths: vec![path(1), path(2), path(3)],
        })]
    }

    /// What the check of the view's files read: each file's size and mtime, or none.
    fn noted(view: u64, stamps: &[(u32, Option<(u64, Timestamp)>)]) -> Input {
        Input::Noted {
            view,
            stamps: stamps.iter().map(|&(ep, s)| (path(ep), s)).collect(),
        }
    }

    /// The size and mtime the view recorded for episode `ep`.
    fn recorded(m: &Review, ep: u32) -> (u64, Timestamp) {
        let f = m.run.files.iter().find(|f| f.path == path(ep)).unwrap();
        (f.size, f.mtime)
    }

    /// The sample as another view shows it, a paths view, read from the store as it is now.
    fn other_view(m: &Review) -> Run {
        Run {
            of_paths: true,
            paths: vec!["/m/K-On!".into()],
            ..m.run.clone()
        }
    }

    #[test]
    fn the_first_effects_ask_for_the_views_notes() {
        let mut m = sample();
        // A file checked twice is asked for once, and one with no findings never.
        m.run.files.push(tests_support::file(2));
        m.run.files.push(tests_support::file(9));
        assert_eq!(first_effects(&mut m), notes_of(0));
        let mut none = Review::new(Run::default(), HashMap::new());
        assert_eq!(first_effects(&mut none), []);
    }

    #[test]
    fn notes_for_the_view_shown_are_taken() {
        let mut m = sample();
        m.notes.insert(path(1), FileNote::Missing);
        first_effects(&mut m);
        let changed = (recorded(&m, 2).0 + 1, recorded(&m, 2).1);
        let notes = noted(
            0,
            &[(1, Some(recorded(&m, 1))), (2, Some(changed)), (3, None)],
        );
        assert_eq!(update(&mut m, notes, now()), []);
        assert_eq!(
            m.notes,
            HashMap::from([(path(2), FileNote::Changed), (path(3), FileNote::Missing)])
        );
    }

    #[test]
    fn notes_for_a_view_left_are_dropped() {
        let mut m = sample();
        first_effects(&mut m);
        act(&mut m, Action::SwitchView);
        let view = other_view(&m);
        let switched = Input::Switched {
            asked: 1,
            result: Ok(view),
        };
        assert_eq!(update(&mut m, switched, now()), notes_of(1));
        update(&mut m, noted(1, &[(2, None)]), now());
        let notes = m.notes.clone();
        let late = noted(0, &[(2, Some(recorded(&m, 2))), (3, None)]);
        update(&mut m, late, now());
        assert_eq!(m.notes, notes);
    }

    // A file `o` found back keeps its word: the view's check, asked before the press, may have read
    // the file while it was still gone. A newer ask's answer is newer than the press, and counts.
    #[test]
    fn a_late_note_never_overwrites_a_newer_fact() {
        let mut m = sample();
        m.notes.insert(path(1), FileNote::Missing);
        first_effects(&mut m);
        let moment = asked(act(&mut m, Action::Play));
        let back = recorded(&m, 1);
        assert_eq!(
            checked(&mut m, &moment, Some(back)),
            open(moment, How::Load)
        );
        assert_eq!(m.notes.get(&path(1)), None);
        update(&mut m, noted(0, &[(1, None), (2, None)]), now());
        assert_eq!(m.notes, HashMap::from([(path(2), FileNote::Missing)]));
        first_effects(&mut m);
        update(&mut m, noted(0, &[(1, None)]), now());
        assert_eq!(m.notes.get(&path(1)), Some(&FileNote::Missing));
    }

    #[test]
    fn a_late_note_keeps_a_read_backs_word() {
        let mut m = sample();
        m.notes.insert(path(1), FileNote::Missing);
        first_effects(&mut m);
        let msg = saved(&m, 1, vec![]);
        update(&mut m, msg, now());
        assert_eq!(m.notes.get(&path(1)), None);
        update(&mut m, noted(0, &[(1, None)]), now());
        assert_eq!(m.notes.get(&path(1)), None);
    }

    // Read before the remux, the old size and mtime differ from the record the remux moved on.
    #[test]
    fn a_late_note_keeps_an_applys_restamp() {
        for read in [Some((100, Timestamp::UNIX_EPOCH)), None] {
            let mut m = accepted();
            first_effects(&mut m);
            act(&mut m, Action::Apply { dry_run: false });
            act(&mut m, Action::Answer(true));
            let stamp: (u64, Timestamp) = (123, "2026-10-30T09:00:00Z".parse().unwrap());
            update(
                &mut m,
                file_done(path(1), vec![(1, Outcome::Patched)], vec![1], Some(stamp)),
                now(),
            );
            update(&mut m, noted(0, &[(1, read)]), now());
            assert_eq!(m.notes.get(&path(1)), None, "{read:?}");
        }
    }

    #[test]
    fn a_switch_is_asked_with_a_number_and_says_the_view_is_opening() {
        let mut m = sample();
        assert_eq!(
            act(&mut m, Action::SwitchView),
            [Effect::Task(Task::Switch {
                asked: 1,
                to: Switch::FoldersOf(m.run.name.clone()),
            })]
        );
        assert_eq!(m.switching, Some(1));
        assert_eq!(m.status, Some(Status::OpeningView));
    }

    // An older switch can answer after a newer one was asked: the user has moved past it.
    #[test]
    fn only_the_newest_switch_is_taken() {
        let mut m = sample();
        act(&mut m, Action::SwitchView);
        assert!(matches!(
            act(&mut m, Action::SwitchView)[..],
            [Effect::Task(Task::Switch { asked: 2, .. })]
        ));
        let before = m.run.clone();
        let view = other_view(&m);
        let older = Input::Switched {
            asked: 1,
            result: Ok(view.clone()),
        };
        assert_eq!(update(&mut m, older, now()), []);
        assert_eq!(m.run, before);
        assert_eq!(m.view_number, 0);
        assert_eq!(m.status, Some(Status::OpeningView));
        let newest = Input::Switched {
            asked: 2,
            result: Ok(view.clone()),
        };
        assert_eq!(update(&mut m, newest.clone(), now()), notes_of(1));
        assert_eq!(m.run, view);
        assert_eq!(m.view_number, 1);
        assert_eq!(m.switching, None);
        assert_eq!(m.status, None);
        // Taken once: the same answer again is no switch.
        assert_eq!(update(&mut m, newest, now()), []);
        assert_eq!(m.view_number, 1);
    }

    #[test]
    fn an_older_switchs_error_is_dropped() {
        let mut m = sample();
        act(&mut m, Action::SwitchView);
        act(&mut m, Action::SwitchView);
        let failed = |asked: u64, error: &str| Input::Switched {
            asked,
            result: Err(error.into()),
        };
        assert_eq!(update(&mut m, failed(1, "disk I/O error"), now()), []);
        assert_eq!(m.status, Some(Status::OpeningView));
        assert_eq!(m.switching, Some(2));
        assert_eq!(update(&mut m, failed(2, "no run named r"), now()), []);
        assert_eq!(
            m.status,
            Some(Status::Failed {
                what: Failure::Switch,
                error: "no run named r".into(),
            })
        );
        assert_eq!(m.switching, None);
    }

    #[test]
    fn actions_work_on_the_view_shown_while_a_switch_is_under_way() {
        let mut m = sample();
        act(&mut m, Action::SwitchView);
        act(&mut m, Action::Move(1));
        assert_eq!(m.selected, 1);
        let effects = act(&mut m, Action::Accept);
        assert_eq!(decided(&effects), [(3, State::Accepted, None)]);
        assert_eq!(m.switching, Some(1));
    }

    // The switch's read can come before the write of a decision taken while it was under way, and
    // bring the finding as it was.
    #[test]
    fn a_decision_taken_during_a_switch_shows_in_the_new_view() {
        let mut m = sample();
        let view = other_view(&m);
        act(&mut m, Action::SwitchView);
        let effects = act(&mut m, Action::Accept);
        assert_eq!(decided(&effects)[0], (1, State::Accepted, None));
        written(&mut m, effects);
        update(
            &mut m,
            Input::Switched {
                asked: 1,
                result: Ok(view),
            },
            now(),
        );
        assert!(m.run.of_paths);
        for id in [1, 2, 4] {
            assert_eq!(m.run.decisions[&id].state, State::Accepted, "{id}");
        }
        assert_eq!(m.run.state_of(3), State::Pending);
    }

    // A job being prepared reads its view on its own thread, before or after a decision taken
    // meanwhile is written: either way the view it brings shows the decision.
    #[test]
    fn a_decision_taken_while_a_job_is_prepared_shows_in_the_view_the_job_brings() {
        let prepared_scan = |run| {
            Input::ScanPrepared(ScanPrepared::Scan {
                run,
                job: Job {
                    run: "r-new".into(),
                    resume: "subcheck scan --run r-new /m/K-On!".into(),
                },
                fresh: scan_request(vec![PathBuf::from("/m/K-On!")]),
                warnings: vec![],
            })
        };
        let nothing = |run| {
            Input::ScanPrepared(ScanPrepared::Nothing {
                files: 3,
                cached: 3,
                view: Some(run),
                warnings: vec![],
            })
        };
        let apply = |run| {
            Input::ApplyPrepared(ApplyPrepared::Run {
                run,
                mode: apply::Mode::DryRun,
                karaoke: false,
            })
        };
        let none_accepted = |run| Input::ApplyPrepared(ApplyPrepared::NoAcceptedFixes(run));
        let scan = Action::StartScan(scan_request(vec![PathBuf::from("/m/K-On!")]));
        let target = Action::RunApply(ApplyRequest {
            target: ApplyTarget::Folder("/m/K-On!".into()),
            mode: apply::Mode::DryRun,
            karaoke: false,
        });
        let cases: [(&Action, &dyn Fn(Run) -> Input); 4] = [
            (&scan, &prepared_scan),
            (&scan, &nothing),
            (&target, &apply),
            (&target, &none_accepted),
        ];
        for (i, (start, brings)) in cases.into_iter().enumerate() {
            let mut m = sample();
            // The view as the job's thread read it, with nothing decided.
            let view = other_view(&m);
            assert_ne!(act(&mut m, start.clone()), [], "{i}");
            assert!(m.progress.preparing(), "{i}");
            let effects = act(&mut m, Action::Accept);
            assert_eq!(decided(&effects)[0], (1, State::Accepted, None), "{i}");
            written(&mut m, effects);
            update(&mut m, brings(view), now());
            assert!(m.run.of_paths, "{i}");
            for id in [1, 2, 4] {
                assert_eq!(m.run.state_of(id), State::Accepted, "{i}: {id}");
            }
            assert_eq!(m.run.state_of(3), State::Pending, "{i}");
        }
    }

    // A decision kept for a switch that was dropped is not the next job's view's: that view is
    // read after the job is asked for, and the store may hold another decision by then.
    #[test]
    fn a_decision_kept_for_a_dropped_switch_is_not_given_to_a_jobs_view() {
        let mut m = sample();
        act(&mut m, Action::SwitchView);
        let effects = act(&mut m, Action::Accept);
        written(&mut m, effects);
        // The scan's start drops the switch; its view, read later, has the finding rejected by
        // another subcheck.
        let mut view = other_view(&m);
        for id in [1, 2, 4] {
            view.decisions.get_mut(&id).unwrap().state = State::Rejected;
        }
        act(
            &mut m,
            Action::StartScan(scan_request(vec![PathBuf::from("/m/K-On!")])),
        );
        update(
            &mut m,
            Input::ScanPrepared(ScanPrepared::Nothing {
                files: 3,
                cached: 3,
                view: Some(view),
                warnings: vec![],
            }),
            now(),
        );
        for id in [1, 2, 4] {
            assert_eq!(m.run.state_of(id), State::Rejected, "{id}");
        }
    }

    // The view a prepared job brings would end an edit opened while it was prepared, and lose the
    // words typed: none opens until the view has come.
    #[test]
    fn an_edit_waits_while_a_job_that_brings_its_view_is_prepared() {
        let mut m = sample();
        let view = other_view(&m);
        act(
            &mut m,
            Action::StartScan(scan_request(vec![PathBuf::from("/m/K-On!")])),
        );
        act(&mut m, Action::Edit);
        assert_eq!(m.editing, None);
        assert_eq!(m.status, Some(Status::Refused(Refusal::ScanRunning)));
        // The scan prepared, its view is the one shown, and the edit opens as during any scan.
        update(
            &mut m,
            Input::ScanPrepared(ScanPrepared::Scan {
                run: view.clone(),
                job: Job {
                    run: "r-new".into(),
                    resume: "subcheck scan --run r-new /m/K-On!".into(),
                },
                fresh: scan_request(vec![PathBuf::from("/m/K-On!")]),
                warnings: vec![],
            }),
            now(),
        );
        act(&mut m, Action::Edit);
        assert!(m.editing.is_some());

        let mut m = sample();
        act(
            &mut m,
            Action::RunApply(ApplyRequest {
                target: ApplyTarget::Folder("/m/K-On!".into()),
                mode: apply::Mode::DryRun,
                karaoke: false,
            }),
        );
        act(&mut m, Action::Edit);
        assert_eq!(m.editing, None);
        assert_eq!(m.status, Some(Status::Refused(Refusal::ApplyRunning)));
        update(
            &mut m,
            Input::ApplyPrepared(ApplyPrepared::NoAcceptedFixes(view)),
            now(),
        );
        act(&mut m, Action::Edit);
        assert!(m.editing.is_some());
    }

    #[test]
    fn an_undo_during_a_switch_shows_in_the_new_view() {
        let mut m = sample();
        let effects = act(&mut m, Action::Accept);
        written(&mut m, effects);
        let view = other_view(&m);
        assert_eq!(view.state_of(1), State::Accepted);
        act(&mut m, Action::SwitchView);
        let effects = act(&mut m, Action::Undo);
        written(&mut m, effects);
        update(
            &mut m,
            Input::Switched {
                asked: 1,
                result: Ok(view),
            },
            now(),
        );
        assert!(m.run.of_paths);
        for id in [1, 2, 4] {
            assert_eq!(m.run.state_of(id), State::Pending, "{id}");
        }
    }

    // A job's progress belongs to the view it started in, as a switch while it runs is refused.
    #[test]
    fn a_job_started_during_a_switch_keeps_the_view_it_started_in() {
        let mut m = accepted();
        act(&mut m, Action::SwitchView);
        // A dry run starts at once, with no question.
        act(&mut m, Action::Apply { dry_run: true });
        assert!(m.progress.applying());
        assert_eq!(m.switching, None);
        let before = m.run.clone();
        let switched = Input::Switched {
            asked: 1,
            result: Ok(other_view(&m)),
        };
        assert_eq!(update(&mut m, switched, now()), []);
        assert_eq!(m.run, before);
        // A check again's scan, as it starts.
        let mut m = sample();
        act(&mut m, Action::SwitchView);
        let job = Job {
            run: m.run.name.clone(),
            resume: "subcheck scan --run r --force /m".into(),
        };
        update(
            &mut m,
            Input::Started {
                job: Ok(job),
                missing: vec![],
                paths: vec![path(1)],
            },
            now(),
        );
        assert!(m.progress.running());
        assert_eq!(m.switching, None);
    }

    // A yes acts on the view it was asked from: the question's words are that view's.
    #[test]
    fn a_job_question_during_a_switch_drops_the_switch() {
        let mut m = accepted();
        act(&mut m, Action::SwitchView);
        act(&mut m, Action::Apply { dry_run: false });
        assert_eq!(m.confirm, Some(Confirm::Apply));
        assert_eq!(m.switching, None);
        let before = m.run.clone();
        let view = Run {
            name: "2026-10-18T09-00-00".into(),
            ..other_view(&m)
        };
        let switched = Input::Switched {
            asked: 1,
            result: Ok(view),
        };
        assert_eq!(update(&mut m, switched.clone(), now()), []);
        assert_eq!(m.run, before);
        let effects = act(&mut m, Action::Answer(true));
        let [Effect::Task(Task::StartApply { run, .. })] = &effects[..] else {
            panic!("expected apply to start: {effects:?}");
        };
        assert_eq!(run.name, before.name);
        assert_eq!(run, &before);
        // `Recheck` asks once its run is found.
        let mut m = sample();
        act(&mut m, Action::ShowPane(Pane::Files));
        m.file_selected = 0;
        act(&mut m, Action::SwitchView);
        assert!(matches!(
            act(&mut m, Action::Recheck)[..],
            [Effect::Task(Task::FindRun { .. })]
        ));
        // Not yet: the run may not be found, and then nothing asks.
        assert_eq!(m.switching, Some(1));
        let name = m.run.name.clone();
        let found = Input::RunFound {
            path: path(1),
            found: Ok((name.clone(), "claude".into())),
        };
        update(&mut m, found, now());
        assert!(matches!(m.confirm, Some(Confirm::Recheck { .. })));
        assert_eq!(m.switching, None);
        let before = m.run.clone();
        assert_eq!(update(&mut m, switched, now()), []);
        assert_eq!(m.run, before);
        assert_eq!(
            act(&mut m, Action::Answer(true)),
            [Effect::Task(Task::Recheck {
                run: name,
                paths: vec![path(1)],
            })]
        );
    }

    // The view a switch brings ends an edit, and the text typed for it would be lost.
    #[test]
    fn an_edit_started_during_a_switch_drops_the_switch() {
        let mut m = sample();
        act(&mut m, Action::SwitchView);
        act(&mut m, Action::Edit);
        assert!(m.editing.is_some());
        assert_eq!(m.switching, None);
        let before = m.run.clone();
        let switched = Input::Switched {
            asked: 1,
            result: Ok(other_view(&m)),
        };
        assert_eq!(update(&mut m, switched, now()), []);
        assert_eq!(m.run, before);
        assert!(m.editing.is_some());
        let mine = "The beat gets through to our minds";
        let effects = act(&mut m, Action::Reword(mine.into()));
        assert_eq!(
            decided(&effects),
            [
                (1, State::Accepted, Some(mine)),
                (2, State::Accepted, Some(mine)),
                (4, State::Accepted, Some(mine)),
            ]
        );
    }

    /// The sample with findings 1 (E01) and 3 (E02) accepted, 3's fix in its file already.
    fn accepted() -> Review {
        let mut m = sample();
        for id in [1, 3] {
            m.run.decisions.insert(
                id,
                Decision {
                    finding: id,
                    state: State::Accepted,
                    edited: None,
                    layout: None,
                    at: now(),
                    retime_skipped: Vec::new(),
                },
            );
        }
        m.run.applied.insert(3);
        m
    }

    /// Apply done with the file at `path`.
    fn file_done(
        path: String,
        outcomes: Vec<(u64, Outcome)>,
        marked: Vec<u64>,
        restamped: Option<(u64, Timestamp)>,
    ) -> Input {
        Input::Apply(apply::Event::Done {
            path,
            outcomes,
            remuxed: restamped.is_some(),
            marked,
            restamped,
            text: String::new(),
            command: None,
        })
    }

    #[test]
    fn a_asks_with_the_counts_then_applies_the_view_as_it_stands() {
        let mut m = accepted();
        assert_eq!(act(&mut m, Action::Apply { dry_run: false }), []);
        assert_eq!(
            m.question(),
            Some(Question::Apply {
                fixes: 2,
                files: 2,
                applied: 1,
            })
        );
        // A no lets it go.
        assert_eq!(act(&mut m, Action::Answer(false)), []);
        assert_eq!(m.confirm, None);
        assert!(!m.progress.busy());
        act(&mut m, Action::Apply { dry_run: false });
        let effects = act(&mut m, Action::Answer(true));
        assert_eq!(
            effects,
            [Effect::Task(Task::StartApply {
                run: m.run.clone(),
                mode: apply::Mode::Apply {
                    backup: true,
                    full: false,
                },
                karaoke: false,
            })]
        );
        assert!(m.progress.applying());
        assert_eq!(
            m.progress.apply.as_ref().unwrap().resume,
            "subcheck apply 2026-10-17T04-39-18"
        );
    }

    #[test]
    fn d_starts_a_dry_run_at_once_with_the_screens_karaoke() {
        let mut m = accepted();
        m.karaoke = true;
        let effects = act(&mut m, Action::Apply { dry_run: true });
        assert_eq!(
            effects,
            [Effect::Task(Task::StartApply {
                run: m.run.clone(),
                mode: apply::Mode::DryRun,
                karaoke: true,
            })]
        );
        assert_eq!(
            m.progress.apply.as_ref().unwrap().resume,
            "subcheck apply 2026-10-17T04-39-18 --dry-run --karaoke"
        );
    }

    #[test]
    fn a_and_d_wait_for_the_scan_and_for_apply_and_need_an_accepted_fix() {
        let mut m = sample();
        assert_eq!(act(&mut m, Action::Apply { dry_run: false }), []);
        assert_eq!(m.status, Some(Status::Refused(Refusal::NoAcceptedFixes)));
        let mut m = accepted();
        m.progress
            .start("r", "subcheck scan --run r /m".into(), false);
        for dry_run in [false, true] {
            assert_eq!(act(&mut m, Action::Apply { dry_run }), []);
            assert_eq!(m.status, Some(Status::Refused(Refusal::ScanRunning)));
        }
        let mut m = accepted();
        act(&mut m, Action::Apply { dry_run: true });
        for dry_run in [false, true] {
            assert_eq!(act(&mut m, Action::Apply { dry_run }), []);
            assert_eq!(m.status, Some(Status::Refused(Refusal::AlreadyApplying)));
        }
        // From the files view too.
        act(&mut m, Action::ShowPane(Pane::Files));
        assert_eq!(act(&mut m, Action::Apply { dry_run: false }), []);
        assert_eq!(m.status, Some(Status::Refused(Refusal::AlreadyApplying)));
    }

    #[test]
    fn v_and_c_wait_for_apply_and_q_asks_while_it_runs() {
        let mut m = accepted();
        act(&mut m, Action::Apply { dry_run: true });
        assert_eq!(act(&mut m, Action::SwitchView), []);
        assert_eq!(m.status, Some(Status::Refused(Refusal::ApplyRunning)));
        act(&mut m, Action::ShowPane(Pane::Files));
        assert_eq!(act(&mut m, Action::Recheck), []);
        assert_eq!(m.status, Some(Status::Refused(Refusal::ApplyRunning)));
        act(&mut m, Action::Quit);
        assert_eq!(m.confirm, Some(Confirm::Quit));
        update(
            &mut m,
            Input::Apply(apply::Event::Queued(vec![path(1)])),
            now(),
        );
        update(
            &mut m,
            Input::Apply(apply::Event::Stage(path(1), apply::Stage::Plan)),
            now(),
        );
        assert_eq!(
            m.question(),
            Some(Question::Quit(applying_on(true, apply::Stage::Plan)))
        );
        // Apply ending lets the question go: nothing is left to stop.
        update(
            &mut m,
            Input::ApplyEnded(JobEnd::Done(apply::Summary::default())),
            now(),
        );
        assert_eq!(m.confirm, None);
        assert!(!m.should_quit);
    }

    #[test]
    fn ctrl_c_or_ctrl_d_while_applying_asks_as_q_does_and_y_stops_it() {
        // Ctrl+C and Ctrl+D are both `Action::Interrupt` (`subcheck_cli::tui`'s `map_event`, then
        // its `screen::update`).
        let applying = || {
            let mut m = accepted();
            act(&mut m, Action::Apply { dry_run: false });
            act(&mut m, Action::Answer(true));
            update(
                &mut m,
                Input::Apply(apply::Event::Queued(vec![path(1)])),
                now(),
            );
            update(
                &mut m,
                Input::Apply(apply::Event::Stage(path(1), apply::Stage::Remux)),
                now(),
            );
            m
        };
        let mut m = applying();
        act(&mut m, Action::Interrupt);
        assert!(!m.should_quit);
        assert_eq!(
            m.question(),
            Some(Question::Quit(applying_on(false, apply::Stage::Remux)))
        );
        act(&mut m, Action::Answer(false));
        assert!(!m.should_quit && m.confirm.is_none());
        act(&mut m, Action::Interrupt);
        act(&mut m, Action::Answer(true));
        // Quitting while apply runs is what stops it: the loop that runs `update` ends its groups.
        assert!(m.should_quit && m.progress.applying());
        // A second one, with the question open, quits too.
        let mut m = applying();
        act(&mut m, Action::Interrupt);
        act(&mut m, Action::Interrupt);
        assert!(m.should_quit);
    }

    #[test]
    fn a_file_done_marks_its_findings_and_takes_the_stores_marks_and_stamp() {
        let mut m = accepted();
        act(&mut m, Action::Apply { dry_run: true });
        update(
            &mut m,
            Input::Apply(apply::Event::Queued(vec![path(1), path(2)])),
            now(),
        );
        update(
            &mut m,
            file_done(path(1), vec![(1, Outcome::Patched)], vec![], None),
            now(),
        );
        update(
            &mut m,
            file_done(path(2), vec![(3, Outcome::AlreadyApplied)], vec![], None),
            now(),
        );
        assert_eq!(m.marks.get(&1), Some(&Mark::WouldApply));
        // Findings 1 and 3 are at indexes 0 and 2.
        assert_eq!(m.mark(0), Some("would apply"));
        assert_eq!(m.mark(2), Some("already applied"));
        update(
            &mut m,
            Input::ApplyEnded(JobEnd::Done(apply::Summary::default())),
            now(),
        );
        // Then for real: E01's fix made, E02's left by hand.
        act(&mut m, Action::Apply { dry_run: false });
        act(&mut m, Action::Answer(true));
        update(
            &mut m,
            Input::Apply(apply::Event::Queued(vec![path(1), path(2)])),
            now(),
        );
        let stamp: (u64, Timestamp) = (123, "2026-10-30T09:00:00Z".parse().unwrap());
        update(
            &mut m,
            file_done(path(1), vec![(1, Outcome::Patched)], vec![1], Some(stamp)),
            now(),
        );
        update(
            &mut m,
            file_done(
                path(2),
                vec![(3, Outcome::ByHand("a karaoke row".into()))],
                vec![],
                None,
            ),
            now(),
        );
        assert_eq!(m.marks.get(&1), None);
        assert!(m.run.applied.contains(&1));
        assert_eq!(m.mark(0), Some("applied"));
        assert_eq!(m.mark(2), Some("by hand"));
        assert_eq!((m.run.files[0].size, m.run.files[0].mtime), stamp);
        assert_eq!(m.run.files[1].size, 100, "E02 was not swapped");
    }

    /// Apply failed on the file at `path`, whose job was to fix `findings`: a backup in the way.
    fn file_failed(path: String, findings: Vec<u64>) -> Input {
        Input::Apply(apply::Event::Failed {
            error: format!("{path}.orig exists: an earlier backup is never overwritten"),
            path,
            text: String::new(),
            findings,
        })
    }

    #[test]
    fn a_failed_file_marks_its_findings_but_those_applied_already() {
        // Findings 1 (E01) and 3 (E02) accepted; 3 is in its file already.
        let mut m = accepted();
        act(&mut m, Action::Apply { dry_run: false });
        act(&mut m, Action::Answer(true));
        update(
            &mut m,
            Input::Apply(apply::Event::Queued(vec![path(1), path(2)])),
            now(),
        );
        update(&mut m, file_failed(path(1), vec![1]), now());
        update(&mut m, file_failed(path(2), vec![3]), now());
        let why = format!(
            "{}.orig exists: an earlier backup is never overwritten",
            path(1)
        );
        assert_eq!(m.marks.get(&1), Some(&Mark::Failed(why)));
        // Findings 1 and 3 are at indexes 0 and 2.
        assert_eq!(m.mark(0), Some("failed"));
        assert_eq!(m.marks.get(&3), None);
        assert_eq!(m.mark(2), Some("applied"));
        // A row whose episodes differ counts them. Row 0 is the OP lyric: findings 1 (failed),
        // 2 (applied, once the store says so) and 4 (no mark).
        m.run.applied.insert(2);
        assert_eq!(m.row_mark(0).as_deref(), Some("failed 1 · applied 1"));
    }

    #[test]
    fn a_dry_run_marks_a_failed_files_findings_would_fail_and_a_decision_drops_it() {
        let mut m = accepted();
        act(&mut m, Action::Apply { dry_run: true });
        update(
            &mut m,
            Input::Apply(apply::Event::Queued(vec![path(1)])),
            now(),
        );
        update(&mut m, file_failed(path(1), vec![1]), now());
        assert_eq!(m.mark(0), Some("would fail"));
        update(
            &mut m,
            Input::ApplyEnded(JobEnd::Done(apply::Summary::default())),
            now(),
        );
        // Row 0 is the OP lyric (findings 1, 2 and 4): `Reject` rejects its pending 2 and 4, and a
        // dry run's mark on 2 goes with its old decision.
        m.marks.insert(2, Mark::WouldFail("disk full".into()));
        m.selected = 0;
        let effects = act(&mut m, Action::Reject);
        written(&mut m, effects);
        assert_eq!(m.marks.get(&2), None);
    }

    #[test]
    fn a_decision_change_drops_a_dry_run_mark_and_keeps_an_applys() {
        let mut m = accepted();
        m.marks.insert(2, Mark::WouldApply);
        m.marks.insert(3, Mark::ByHand("a karaoke row".into()));
        // Row 0 is the OP lyric (findings 1, 2 and 4: `Reject` rejects the pending 2 and 4); row 1
        // the snacks typo (3, accepted).
        m.selected = 0;
        let effects = act(&mut m, Action::Reject);
        written(&mut m, effects);
        assert_eq!(m.marks.get(&2), None);
        m.selected = 1;
        let effects = act(&mut m, Action::Reject);
        written(&mut m, effects);
        assert_eq!(m.marks.get(&3), Some(&Mark::ByHand("a karaoke row".into())));
    }

    #[test]
    fn a_dry_run_marks_a_fix_not_found_or_left_by_hand_as_would_be() {
        // Findings 1 (E01) and 3 (E02) accepted, at indexes 0 and 2.
        let mut m = accepted();
        act(&mut m, Action::Apply { dry_run: true });
        update(
            &mut m,
            Input::Apply(apply::Event::Queued(vec![path(1), path(2)])),
            now(),
        );
        update(
            &mut m,
            file_done(path(1), vec![(1, Outcome::NotFound)], vec![], None),
            now(),
        );
        update(
            &mut m,
            file_done(
                path(2),
                vec![(3, Outcome::ByHand("a karaoke row".into()))],
                vec![],
                None,
            ),
            now(),
        );
        assert_eq!(m.marks.get(&1), Some(&Mark::WouldNotBeFound));
        assert_eq!(m.mark(0), Some("would not be found"));
        assert_eq!(
            m.marks.get(&3),
            Some(&Mark::WouldBeByHand("a karaoke row".into()))
        );
        assert_eq!(m.mark(2), Some("would be by hand"));
    }

    #[test]
    fn an_apply_that_cannot_start_says_why() {
        let mut m = accepted();
        act(&mut m, Action::Apply { dry_run: true });
        update(&mut m, Input::ApplyStarted(Err("no threads".into())), now());
        assert!(!m.progress.busy());
        assert_eq!(m.status, None);
        assert_eq!(
            m.progress.line().as_deref(),
            Some("apply failed: no threads")
        );
    }

    #[test]
    fn recheck_file_targets_named_path_without_moving_file_selected() {
        let mut m = sample();
        assert_eq!(m.file_selected, 0);
        m.status = Some(Status::Opened { paused: true });
        assert_eq!(
            act(&mut m, Action::RecheckFile(path(2))),
            [Effect::Task(Task::FindRun {
                path: path(2),
                run: Some("2026-10-17T04-39-18".into()),
            })]
        );
        assert_eq!(m.file_selected, 0);
        // `answers_later` preserves the prior status until `RunFound` arrives.
        assert_eq!(m.status, Some(Status::Opened { paused: true }));

        // Unknown path gives `Refusal::NotInView` without moving `file_selected`.
        assert_eq!(
            act(&mut m, Action::RecheckFile("/m/unknown.mkv".into())),
            []
        );
        assert_eq!(m.file_selected, 0);
        assert_eq!(
            m.status,
            Some(Status::Refused(Refusal::NotInView {
                label: m.label("/m/unknown.mkv"),
            }))
        );

        // Busy apply gives `Refusal::ApplyRunning`.
        let mut busy = accepted();
        act(&mut busy, Action::Apply { dry_run: true });
        assert_eq!(act(&mut busy, Action::RecheckFile(path(2))), []);
        assert_eq!(busy.status, Some(Status::Refused(Refusal::ApplyRunning)));

        // Checking file gives `Refusal::BeingChecked` without moving `file_selected`.
        let mut scan = scanning();
        assert_eq!(scan.file_selected, 0);
        assert_eq!(act(&mut scan, Action::RecheckFile(path(4))), []);
        assert_eq!(scan.file_selected, 0);
        assert_eq!(
            scan.status,
            Some(Status::Refused(Refusal::BeingChecked {
                label: "E04".into(),
            }))
        );

        // Queued-again file gives `Status::QueuedAgain` without moving `file_selected`.
        scan.progress.queue_again(&path(2), "r");
        assert_eq!(act(&mut scan, Action::RecheckFile(path(2))), []);
        assert_eq!(scan.file_selected, 0);
        assert_eq!(
            scan.status,
            Some(Status::QueuedAgain {
                label: "E02".into(),
            })
        );

        // Open question consumes `RecheckFile` without dispatching `FindRun`.
        let mut asking = sample();
        asking.confirm = Some(Confirm::Apply);
        assert_eq!(act(&mut asking, Action::RecheckFile(path(2))), []);
        assert_eq!(asking.confirm, None);
        assert_eq!(asking.file_selected, 0);
    }

    #[test]
    fn toggle_entry_selects_and_toggles_atomically() {
        let run = Run {
            name: "r".into(),
            files: vec![tests_support::file(1), tests_support::file(2)],
            findings: vec![
                finding(1, 1, "Single line", "Single fixed", 100_000),
                finding(2, 1, TYPO, FIXED, 165_060),
                finding(3, 2, TYPO, FIXED, 165_060),
            ],
            ..Run::default()
        };
        let mut m = Review::new(run, HashMap::new());
        assert_eq!(m.rows.len(), 2);
        assert_eq!(m.rows[1].members.len(), 2);
        assert_eq!(m.selected, 0);
        assert!(m.expanded.is_empty());

        let row1_key = EntryKey::Row(vec![2, 3]);
        assert_eq!(act(&mut m, Action::ToggleEntry(row1_key.clone())), []);
        assert_eq!(m.selected, 1);
        assert!(m.expanded.contains(&1));
        assert_eq!(m.entries().len(), 4);

        // Stale key leaves selection and expansion alone and sets `SelectionStays`.
        assert_eq!(act(&mut m, Action::ToggleEntry(EntryKey::Member(999))), []);
        assert_eq!(m.selected, 1);
        assert!(m.expanded.contains(&1));
        assert_eq!(m.status, Some(Status::Refused(Refusal::SelectionStays)));

        // Open question consumes `ToggleEntry` without changing selection or expansion.
        m.confirm = Some(Confirm::Apply);
        let row0_key = EntryKey::Row(vec![1]);
        assert_eq!(act(&mut m, Action::ToggleEntry(row0_key)), []);
        assert_eq!(m.confirm, None);
        assert_eq!(m.selected, 1);
        assert!(m.expanded.contains(&1));
    }

    #[test]
    fn find_searches_shown_rows_wraps_and_reports_outcome() {
        let mut f1 = finding(1, 1, "Line  one\noriginal", "Line one\twording", 100_000);
        f1.reason = "reason   alpha".into();
        let mut f2 = finding(2, 2, "Line two original", "Line two suggested", 200_000);
        f2.reason = "reason beta".into();
        let mut f3 = finding(3, 3, "Line three original", "Line three fixed", 300_000);
        f3.reason = "reason gamma".into();
        let run = Run {
            name: "r".into(),
            files: (1..=3).map(tests_support::file).collect(),
            findings: vec![f1, f2, f3],
            ..Run::default()
        };
        let mut m = Review::new(run, HashMap::new());
        decide_as(
            &mut m,
            &[2],
            State::Accepted,
            Some("Edited\n  custom   text"),
        );
        let find = |m: &mut Review, query: &str, back: bool| {
            act(
                m,
                Action::Find {
                    query: query.into(),
                    back,
                },
            );
        };
        let outcome = |seq, matched| Some(FindOutcome { seq, matched });

        // Empty / whitespace query is a no-op (`last_find` unchanged).
        find(&mut m, "  \t\n ", false);
        assert_eq!((m.find_seq, m.last_find, m.selected), (0, None, 0));

        // Match `reason`, `label`, `original` (forward wrap), `original` (backward wrap), edited
        // `wording`, and wrap-to-self (`m.selected` checked last), normalizing whitespace & case.
        for (query, back, expected_row, seq) in [
            ("  REASON\t  BETA  ", false, 1, 1),
            ("e03", false, 2, 2),
            ("ONE   ORIGINAL", false, 0, 3),
            ("LINE   THREE", true, 2, 4),
            ("edited  custom", true, 1, 5),
            ("edited custom", false, 1, 6),
        ] {
            find(&mut m, query, back);
            assert_eq!(m.selected, expected_row, "query={query:?}");
            assert_eq!(m.last_find, outcome(seq, true), "query={query:?}");
            assert_eq!(m.status, None);
        }

        // Empty query after a match still leaves `last_find` and `find_seq` unchanged.
        find(&mut m, "   ", false);
        assert_eq!((m.find_seq, m.last_find), (6, outcome(6, true)));

        // Repeated misses increment `seq` with `matched: false` without setting `m.status`.
        for (back, seq) in [(false, 7), (true, 8)] {
            find(&mut m, "nonexistent", back);
            assert_eq!((m.selected, m.status.clone()), (1, None));
            assert_eq!(m.last_find, outcome(seq, false));
        }

        // Filtered-out rows are not matched.
        act(&mut m, Action::SetFilter(Filter::Only(State::Pending)));
        find(&mut m, "edited custom", false);
        assert_eq!(m.last_find, outcome(9, false));
        act(&mut m, Action::SetFilter(Filter::All));

        // A match sets `selected` and ends an open edit.
        m.selected = 0;
        act(&mut m, Action::Edit);
        assert!(m.editing.is_some());
        find(&mut m, "gamma", false);
        assert_eq!((m.selected, m.editing.clone()), (2, None));
        assert_eq!(m.last_find, outcome(10, true));

        // Open question consumes `Find` without incrementing `seq`.
        m.confirm = Some(Confirm::Apply);
        find(&mut m, "alpha", false);
        assert_eq!(
            (m.confirm.clone(), m.find_seq, m.last_find, m.selected),
            (None, 10, outcome(10, true), 2)
        );

        // `find_seq` stays monotonic across view switches.
        m.switch(m.run.clone());
        find(&mut m, "beta", false);
        assert_eq!((m.find_seq, m.last_find), (11, outcome(11, true)));
    }

    #[test]
    fn cancel_job_while_idle_is_noop() {
        let mut m = sample();
        m.status = Some(Status::Closed);
        let effects = act(&mut m, Action::CancelJob);
        assert_eq!(effects, []);
        assert_eq!(m.status, Some(Status::Closed));
        assert!(!m.progress.busy());
    }

    #[test]
    fn cancel_job_during_scan_emits_task_and_skips_next_again() {
        let mut m = scanning();
        m.progress.queue_again(&path(1), "r");
        let effects = act(&mut m, Action::CancelJob);
        assert_eq!(effects, [Effect::Task(Task::CancelJob)]);
        assert!(matches!(
            m.progress.job(&|p| m.label(p)),
            Some(crate::review::progress::Job::Scanning {
                cancelling: true,
                ..
            })
        ));
        assert_eq!(m.progress.again, vec![]);
        assert_eq!(m.progress.files[0].stage, Stage::Done { findings: 1 });
        assert_eq!(act(&mut m, Action::CancelJob), []);

        let summary = scan::Summary {
            run: "r".into(),
            files: 2,
            ..scan::Summary::default()
        };
        let ended = update(
            &mut m,
            Input::ScanEnded(super::super::jobs::JobEnd::Cancelled(summary.clone())),
            now(),
        );
        assert_eq!(ended, []);
        assert!(!m.progress.busy());
        assert_eq!(
            m.progress.scan,
            Scan::Ended(super::super::jobs::JobEnd::Cancelled(summary))
        );
    }

    #[test]
    fn recheck_and_recheck_file_and_confirm_recheck_are_refused_while_scan_cancelling() {
        let mut m = scanning();
        assert_eq!(
            act(&mut m, Action::CancelJob),
            [Effect::Task(Task::CancelJob)]
        );
        assert!(m.progress.scan_cancelling);

        act(&mut m, Action::ShowPane(Pane::Files));
        m.file_selected = 0;
        assert_eq!(act(&mut m, Action::Recheck), []);
        assert_eq!(m.status, Some(Status::Refused(Refusal::ScanRunning)));
        assert_eq!(m.progress.again, vec![]);

        m.status = None;
        assert_eq!(act(&mut m, Action::RecheckFile(path(1))), []);
        assert_eq!(m.status, Some(Status::Refused(Refusal::ScanRunning)));
        assert_eq!(m.progress.again, vec![]);

        m.status = None;
        let effects = update(
            &mut m,
            Input::RunFound {
                path: path(1),
                found: Ok(("r".into(), "claude".into())),
            },
            now(),
        );
        assert_eq!(effects, []);
        assert_eq!(m.confirm, None);
        assert_eq!(m.status, Some(Status::Refused(Refusal::ScanRunning)));
        assert_eq!(m.progress.again, vec![]);

        m.status = None;
        m.confirm = Some(Confirm::Recheck {
            path: path(1),
            run: "r".into(),
            backend: "claude".into(),
        });
        assert_eq!(act(&mut m, Action::Answer(true)), []);
        assert_eq!(m.confirm, None);
        assert_eq!(m.status, Some(Status::Refused(Refusal::ScanRunning)));
        assert_eq!(m.progress.again, vec![]);
    }

    #[test]
    fn cancel_job_followed_by_done_reports_done_and_clears_cancelling() {
        let mut m = sample();
        decide_as(&mut m, &[3], State::Accepted, None);
        act(&mut m, Action::Apply { dry_run: true });
        assert_eq!(
            act(&mut m, Action::CancelJob),
            [Effect::Task(Task::CancelJob)]
        );
        assert!(matches!(
            m.progress.job(&|p| m.label(p)),
            Some(crate::review::progress::Job::Applying {
                cancelling: true,
                ..
            })
        ));
        let summary = apply::Summary {
            fixed: 1,
            ..apply::Summary::default()
        };
        let effects = update(
            &mut m,
            Input::ApplyEnded(super::super::jobs::JobEnd::Done(summary)),
            now(),
        );
        assert_eq!(effects, []);
        assert!(!m.progress.busy());
        assert_eq!(
            m.progress.job(&|p| m.label(p)),
            Some(crate::review::progress::Job::Applied {
                kind: apply::ApplyKind::DryRun,
                ended: super::super::jobs::JobEnd::Done(summary),
                commands: Vec::new(),
                check_hint: None,
            })
        );
    }

    #[test]
    fn cancel_job_dismisses_open_question_without_cancelling() {
        let mut m = scanning();
        m.confirm = Some(Confirm::Recheck {
            path: path(1),
            run: "r".into(),
            backend: "claude".into(),
        });
        m.status = Some(Status::Opened { paused: true });
        let effects = act(&mut m, Action::CancelJob);
        assert_eq!(effects, []);
        assert_eq!(m.confirm, None);
        assert!(!m.progress.scan_cancelling);
        assert_eq!(m.status, Some(Status::Opened { paused: true }));
    }

    #[test]
    fn empty_review_has_no_first_effects_and_guards_actions_safely() {
        let mut m = Review::empty();
        assert!(!m.has_review);
        assert_eq!(first_effects(&mut m), []);
        assert_eq!(act(&mut m, Action::SwitchView), []);
        assert_eq!(act(&mut m, Action::Accept), []);
        assert_eq!(act(&mut m, Action::Apply { dry_run: false }), []);
        assert_eq!(m.outro(), Vec::<String>::new());
    }

    fn scan_request(paths: Vec<PathBuf>) -> ScanRequest {
        ScanRequest {
            paths,
            llm: Some("claude".into()),
            langs: vec!["eng".into()],
            force: false,
            asr_enabled: false,
            asr_only: false,
        }
    }

    #[test]
    fn start_scan_refused_while_busy_or_editing_and_with_empty_paths() {
        let req = scan_request(vec![PathBuf::from("/m/Show")]);

        // Empty paths fails with Failure::Scan.
        let mut empty = Review::empty();
        assert_eq!(act(&mut empty, Action::StartScan(scan_request(vec![]))), []);
        assert!(!empty.progress.busy());
        assert_eq!(
            empty.status,
            Some(Status::Failed {
                what: Failure::Scan,
                error: "no files or folders selected".into(),
            })
        );

        // Busy with running scan.
        let mut busy_scan = scanning();
        assert_eq!(act(&mut busy_scan, Action::StartScan(req.clone())), []);
        assert_eq!(
            busy_scan.status,
            Some(Status::Refused(Refusal::ScanRunning))
        );

        // Busy with preparing scan.
        let mut preparing = Review::empty();
        assert_eq!(
            act(&mut preparing, Action::StartScan(req.clone())),
            [Effect::Task(Task::StartScan(req.clone()))]
        );
        assert!(preparing.progress.preparing());
        assert_eq!(act(&mut preparing, Action::StartScan(req.clone())), []);
        assert_eq!(
            preparing.status,
            Some(Status::Refused(Refusal::ScanRunning))
        );

        // Busy with apply.
        let mut busy_apply = sample();
        decide_as(&mut busy_apply, &[3], State::Accepted, None);
        act(&mut busy_apply, Action::Apply { dry_run: true });
        assert_eq!(act(&mut busy_apply, Action::StartScan(req.clone())), []);
        assert_eq!(
            busy_apply.status,
            Some(Status::Refused(Refusal::ApplyRunning))
        );

        // Refused while editing.
        let mut editing = sample();
        act(&mut editing, Action::Edit);
        assert!(editing.editing.is_some());
        assert_eq!(act(&mut editing, Action::StartScan(req)), []);
        assert!(editing.editing.is_some());
        assert!(!editing.progress.busy());
    }

    #[test]
    fn scan_prepared_carries_cancelling_flag_into_running_scan() {
        let mut m = Review::empty();
        let req = scan_request(vec![PathBuf::from("/m/Show")]);
        assert_eq!(
            act(&mut m, Action::StartScan(req.clone())),
            [Effect::Task(Task::StartScan(req))]
        );
        assert_eq!(
            act(&mut m, Action::CancelJob),
            [Effect::Task(Task::CancelJob)]
        );
        assert!(m.progress.scan_cancelling);

        let mut run = tests_support::run();
        run.of_paths = true;
        run.paths = vec![PathBuf::from("/m/Show")];
        let effects = update(
            &mut m,
            Input::ScanPrepared(ScanPrepared::Scan {
                run,
                job: Job {
                    run: "r-new".into(),
                    resume: "subcheck scan --run r-new /m/Show".into(),
                },
                fresh: scan_request(vec![PathBuf::from("/m/Show")]),
                warnings: vec![],
            }),
            now(),
        );
        assert!(m.has_review);
        assert_ne!(effects, []);
        assert!(matches!(
            m.progress.job(&|p| m.label(p)),
            Some(crate::review::progress::Job::Scanning {
                cancelling: true,
                adding: false,
                ..
            })
        ));

        let ended = update(
            &mut m,
            Input::ScanEnded(super::super::jobs::JobEnd::Cancelled(
                scan::Summary::default(),
            )),
            now(),
        );
        assert_eq!(ended, []);
        assert!(!m.progress.busy());
    }

    // `StartScan`'s job deletes a run that ends cancelled or failed with nothing recorded, and says
    // so before it says the scan ended: the outro then finishes no run that is not there.
    #[test]
    fn a_started_scan_whose_run_was_deleted_is_started_again_not_finished() {
        let prepared = || {
            let mut m = Review::empty();
            let req = scan_request(vec![PathBuf::from("/m/Show")]);
            act(&mut m, Action::StartScan(req));
            let mut run = tests_support::run();
            run.of_paths = true;
            run.paths = vec![PathBuf::from("/m/Show")];
            update(
                &mut m,
                Input::ScanPrepared(ScanPrepared::Scan {
                    run,
                    job: Job {
                        run: "r-new".into(),
                        resume: "subcheck scan --run r-new /m/Show".into(),
                    },
                    fresh: scan_request(vec![PathBuf::from("/m/Show")]),
                    warnings: vec![],
                }),
                now(),
            );
            m
        };
        let cancelled = || Input::ScanEnded(JobEnd::Cancelled(scan::Summary::default()));

        let mut m = prepared();
        assert_eq!(update(&mut m, Input::ScanRunDeleted, now()), []);
        assert!(m.progress.busy());
        update(&mut m, cancelled(), now());
        assert_eq!(
            m.outro(),
            [
                "the scan: cancelled at 0/0 files, 0 failed; 0 findings",
                "Start it again with: subcheck scan --llm 'claude' --lang 'eng' --no-asr '/m/Show'",
            ]
        );

        // Its run kept, the scan is finished under it.
        let mut m = prepared();
        update(&mut m, cancelled(), now());
        assert_eq!(
            m.outro(),
            [
                "run r-new: cancelled at 0/0 files, 0 failed; 0 findings",
                "Finish it with: subcheck scan --run r-new /m/Show",
            ]
        );
    }

    #[test]
    fn recheck_and_recheck_file_are_refused_while_scan_is_preparing() {
        let mut m = sample();
        let req = scan_request(vec![PathBuf::from("/m/Other")]);
        assert_eq!(
            act(&mut m, Action::StartScan(req.clone())),
            [Effect::Task(Task::StartScan(req))]
        );
        assert!(m.progress.preparing());

        act(&mut m, Action::ShowPane(Pane::Files));
        assert_eq!(act(&mut m, Action::Recheck), []);
        assert_eq!(m.status, Some(Status::Refused(Refusal::ScanRunning)));
        assert_eq!(m.progress.again, vec![]);

        m.status = None;
        assert_eq!(act(&mut m, Action::RecheckFile(path(1))), []);
        assert_eq!(m.status, Some(Status::Refused(Refusal::ScanRunning)));
        assert_eq!(m.progress.again, vec![]);
    }

    #[test]
    fn scan_prepared_nothing_cancelled_and_failed_set_expected_status_and_view() {
        let mut m = Review::empty();
        let req = scan_request(vec![PathBuf::from("/m/Empty")]);
        act(&mut m, Action::StartScan(req.clone()));
        assert_eq!(
            update(
                &mut m,
                Input::ScanPrepared(ScanPrepared::Nothing {
                    files: 0,
                    cached: 0,
                    view: None,
                    warnings: vec![],
                }),
                now(),
            ),
            []
        );
        assert!(!m.has_review);
        assert!(!m.progress.busy());
        assert_eq!(
            m.status,
            Some(Status::ScanNothing {
                files: 0,
                cached: 0
            })
        );

        // Warning surfaced when files == 0 and warnings non-empty.
        act(&mut m, Action::StartScan(req.clone()));
        update(
            &mut m,
            Input::ScanPrepared(ScanPrepared::Nothing {
                files: 0,
                cached: 0,
                view: None,
                warnings: vec!["warning: /m/Empty: skipped".into()],
            }),
            now(),
        );
        assert_eq!(
            m.status,
            Some(Status::Warned {
                first: "warning: /m/Empty: skipped".into(),
                more: 0,
            })
        );

        // Already checked with view switches into folder view and keeps ScanNothing status.
        act(&mut m, Action::StartScan(req.clone()));
        let mut checked_view = tests_support::run();
        checked_view.of_paths = true;
        checked_view.paths = vec![PathBuf::from("/m/K-On!")];
        let effects = update(
            &mut m,
            Input::ScanPrepared(ScanPrepared::Nothing {
                files: 3,
                cached: 3,
                view: Some(checked_view),
                warnings: vec![],
            }),
            now(),
        );
        assert!(m.has_review);
        assert!(!m.progress.busy());
        assert_ne!(effects, []);
        assert_eq!(
            m.status,
            Some(Status::ScanNothing {
                files: 3,
                cached: 3
            })
        );

        // Cancelled settles open Quit question.
        act(&mut m, Action::StartScan(req.clone()));
        act(&mut m, Action::Quit);
        assert_eq!(m.confirm, Some(Confirm::Quit));
        update(&mut m, Input::ScanPrepared(ScanPrepared::Cancelled), now());
        assert!(!m.progress.busy());
        assert_eq!(m.confirm, None);
        assert_eq!(m.status, Some(Status::ScanCancelled));

        // Failed keeps existing view and sets Failure::Scan.
        act(&mut m, Action::StartScan(req));
        update(
            &mut m,
            Input::ScanPrepared(ScanPrepared::Failed("bad llm".into())),
            now(),
        );
        assert!(m.has_review);
        assert!(!m.progress.busy());
        assert_eq!(
            m.status,
            Some(Status::Failed {
                what: Failure::Scan,
                error: "bad llm".into(),
            })
        );
    }

    #[test]
    fn accept_reject_and_clear_preserve_retime_skipped() {
        use crate::asr::place::{PlaceSummary, PlacementClass};
        use crate::store::{RetimeCue, RetimeFix, RetimeTrackKind};

        let make_asr = |id: u64, file: &str| crate::store::Finding {
            id,
            file: file.into(),
            style: String::new(),
            original: "median 400 ms".into(),
            suggestion: "retime 1 cue".into(),
            reason: "95% word match".into(),
            source: "asr".into(),
            occurrences: vec![],
            before: vec![],
            after: vec![],
            timing: None,
            retime: Some(Box::new(RetimeFix {
                track: 6,
                kind: RetimeTrackKind::Srt,
                block_count: 1,
                phase_ms: 0,
                untouched_blocks: 0,
                audio_track: 1,
                audio_name: "English".into(),
                audio_language: "eng".into(),
                lead_ms: 150,
                summary: PlaceSummary {
                    total_cues: 2,
                    total_words: 4,
                    matched_words: 4,
                    word_match_pct: 100,
                    has_vad: true,
                    median_move_ms: 400,
                    p90_move_ms: 400,
                    max_move_ms: 400,
                    vad_confirmed: 2,
                    word_only: 0,
                    gap_filled: 0,
                    shifted: 0,
                    sound: 0,
                    flagged: 0,
                },
                cues: vec![RetimeCue {
                    block: 0,
                    style: String::new(),
                    raw: "Hello.".into(),
                    before_ns: (1_000_000_000, 2_000_000_000),
                    after_ns: (1_400_000_000, 2_400_000_000),
                    old_start_ms: 1_000,
                    old_end_ms: 2_000,
                    new_start_ms: 1_400,
                    new_end_ms: 2_400,
                    class: PlacementClass::VadConfirmed,
                    flags: vec![],
                    move_ms: 400,
                    text_preview: String::new(),
                }],
                flagged_order: vec![],
                paired: vec![],
            })),
        };

        let mut run = crate::store::Run {
            files: vec![tests_support::file(1)],
            findings: vec![make_asr(1, "/m/E01.mkv")],
            ..crate::store::Run::default()
        };
        run.decisions.insert(
            1,
            Decision {
                finding: 1,
                state: State::Pending,
                edited: None,
                layout: None,
                retime_skipped: vec![1, 3],
                at: now(),
            },
        );
        let mut m = Review::new(run, HashMap::new());
        assert!(!m.rewordable(Entry::Row(0)));

        let write_decisions = |effects: Vec<Effect>| -> Vec<Decision> {
            effects
                .into_iter()
                .find_map(|e| match e {
                    Effect::Task(Task::Write { decisions, .. }) => Some(decisions),
                    _ => None,
                })
                .expect("expected Task::Write")
        };

        for (action, expected_state) in [
            (Action::Accept, State::Accepted),
            (Action::Reject, State::Rejected),
            (Action::Clear, State::Pending),
        ] {
            let effects = act(&mut m, action);
            let decisions = write_decisions(effects);
            assert_eq!(decisions.len(), 1);
            assert_eq!(decisions[0].state, expected_state);
            assert_eq!(decisions[0].retime_skipped, vec![1, 3]);
            m.run.decisions.insert(1, decisions[0].clone());
        }
    }

    fn apply_request(target: ApplyTarget, mode: apply::Mode, karaoke: bool) -> Action {
        Action::RunApply(ApplyRequest {
            target,
            mode,
            karaoke,
        })
    }

    #[test]
    fn run_apply_current_validates_guards_and_starts_each_mode() {
        let dry_req = apply_request(ApplyTarget::Current, apply::Mode::DryRun, false);

        // ScanRunning guard.
        let mut scan_busy = scanning();
        assert_eq!(act(&mut scan_busy, dry_req.clone()), []);
        assert_eq!(
            scan_busy.status,
            Some(Status::Refused(Refusal::ScanRunning))
        );

        // AlreadyApplying guard.
        let mut apply_busy = accepted();
        act(&mut apply_busy, Action::Apply { dry_run: true });
        assert_eq!(act(&mut apply_busy, dry_req.clone()), []);
        assert_eq!(
            apply_busy.status,
            Some(Status::Refused(Refusal::AlreadyApplying))
        );

        // Open editor guard.
        let mut editing = accepted();
        act(&mut editing, Action::Edit);
        assert!(editing.editing.is_some());
        assert_eq!(act(&mut editing, dry_req.clone()), []);
        assert!(editing.editing.is_some());
        assert!(!editing.progress.busy());

        // Empty review (!has_review) guard.
        let mut empty = Review::empty();
        assert_eq!(act(&mut empty, dry_req.clone()), []);
        assert!(!empty.progress.busy());
        assert!(matches!(
            empty.status,
            Some(Status::Failed { what: Failure::Apply, ref error })
                if error == "no review or folder selected"
        ));

        // NoAcceptedFixes guard.
        let mut none_accepted = sample();
        assert_eq!(act(&mut none_accepted, dry_req), []);
        assert_eq!(
            none_accepted.status,
            Some(Status::Refused(Refusal::NoAcceptedFixes))
        );

        // Empty TracksOnly("") directory -> Failure::Apply.
        let mut empty_out = accepted();
        let empty_dir_req = apply_request(
            ApplyTarget::Current,
            apply::Mode::TracksOnly(PathBuf::from("")),
            false,
        );
        assert_eq!(act(&mut empty_out, empty_dir_req), []);
        assert!(!empty_out.progress.busy());
        assert!(matches!(
            empty_out.status,
            Some(Status::Failed {
                what: Failure::Apply,
                ..
            })
        ));

        // Valid Current requests for each mode.
        let cases = [
            (
                apply::Mode::Apply {
                    backup: false,
                    full: false,
                },
                false,
                apply::ApplyKind::Apply,
                "subcheck apply 2026-10-17T04-39-18 --no-backup",
                None,
            ),
            (
                apply::Mode::DryRun,
                true,
                apply::ApplyKind::DryRun,
                "subcheck apply 2026-10-17T04-39-18 --dry-run --karaoke",
                None,
            ),
            (
                apply::Mode::TracksOnly(PathBuf::from("/tmp/out")),
                false,
                apply::ApplyKind::TracksOnly,
                "subcheck apply 2026-10-17T04-39-18 --tracks-only '/tmp/out'",
                Some("subcheck apply 2026-10-17T04-39-18 --check"),
            ),
            (
                apply::Mode::Check { full: true },
                true,
                apply::ApplyKind::Check,
                "subcheck apply 2026-10-17T04-39-18 --check --full --karaoke",
                None,
            ),
        ];
        for (mode, karaoke, kind, expected_resume, expected_hint) in cases {
            let mut m = accepted();
            let req = apply_request(ApplyTarget::Current, mode.clone(), karaoke);
            assert_eq!(
                act(&mut m, req),
                [Effect::Task(Task::StartApply {
                    run: m.run.clone(),
                    mode,
                    karaoke,
                })]
            );
            let applying = m.progress.apply.as_ref().unwrap();
            assert_eq!(applying.kind, kind);
            assert_eq!(applying.resume, expected_resume);
            assert_eq!(applying.check_hint.as_deref(), expected_hint);
        }
    }

    #[test]
    fn apply_resume_command_omits_full_when_no_backup() {
        assert_eq!(
            apply_resume_command(
                "Show",
                &apply::Mode::Apply {
                    backup: false,
                    full: true,
                },
                false,
            ),
            "subcheck apply Show --no-backup"
        );
        assert_eq!(
            apply_resume_command(
                "Show",
                &apply::Mode::Apply {
                    backup: true,
                    full: true,
                },
                false,
            ),
            "subcheck apply Show --full"
        );
    }

    #[test]
    fn run_apply_target_prepares_switches_and_preserves_cancel_handoff() {
        let mut m = Review::empty();
        assert!(!m.has_review);
        let mode = apply::Mode::TracksOnly(PathBuf::from("/tmp/out"));
        let effects = act(
            &mut m,
            apply_request(ApplyTarget::Folder("/m/Show".into()), mode.clone(), true),
        );
        assert_eq!(
            effects,
            [Effect::Task(Task::StartApplyTarget {
                target: ApplyTarget::Folder("/m/Show".into()),
                mode: mode.clone(),
                karaoke: true,
            })]
        );
        assert!(m.progress.applying());
        assert!(m.progress.preparing());
        assert_eq!(
            m.progress.job(&|p| m.label(p)),
            Some(crate::review::progress::Job::PreparingApply {
                kind: apply::ApplyKind::TracksOnly,
                cancelling: false,
            })
        );

        assert_eq!(
            act(&mut m, Action::CancelJob),
            [Effect::Task(Task::CancelJob)]
        );
        assert_eq!(
            m.progress.job(&|p| m.label(p)),
            Some(crate::review::progress::Job::PreparingApply {
                kind: apply::ApplyKind::TracksOnly,
                cancelling: true,
            })
        );

        let mut run = tests_support::run();
        run.name = "'/m/Show'".into();
        run.of_paths = true;
        run.paths = vec![PathBuf::from("/m/Show")];
        let effects = update(
            &mut m,
            Input::ApplyPrepared(ApplyPrepared::Run {
                run,
                mode,
                karaoke: true,
            }),
            now(),
        );
        assert!(m.has_review);
        assert!(m.progress.apply_preparing.is_none());
        assert_ne!(effects, []);
        assert!(matches!(
            m.progress.job(&|p| m.label(p)),
            Some(crate::review::progress::Job::Applying {
                kind: apply::ApplyKind::TracksOnly,
                cancelling: true,
                ..
            })
        ));
        assert_eq!(
            m.progress.apply.as_ref().unwrap().resume,
            "subcheck apply '/m/Show' --tracks-only '/tmp/out' --karaoke"
        );
        assert_eq!(
            m.progress.apply.as_ref().unwrap().check_hint.as_deref(),
            Some("subcheck apply '/m/Show' --check --karaoke")
        );

        let ended = update(
            &mut m,
            Input::ApplyEnded(super::super::jobs::JobEnd::Cancelled(
                apply::Summary::default(),
            )),
            now(),
        );
        assert_eq!(ended, []);
        assert!(!m.progress.busy());
        assert!(!m.progress.apply.as_ref().unwrap().cancelling);

        // Target preparation invalidates any active line-break preview before switching.
        let mut with_preview = accepted();
        with_preview.run.applied.remove(&3);
        with_preview.selected = 1;
        offer_line_break(&mut with_preview);
        assert!(with_preview.line_break_preview().is_some());
        let prep_effects = act(
            &mut with_preview,
            apply_request(
                ApplyTarget::Folder("/m/Other".into()),
                apply::Mode::DryRun,
                false,
            ),
        );
        assert!(with_preview.line_break_preview().is_none());
        assert!(matches!(
            prep_effects.as_slice(),
            [Effect::Task(Task::StartApplyTarget { .. })]
        ));
    }

    #[test]
    fn apply_prepared_handles_no_accepted_fixes_cancelled_and_failed() {
        // NoAcceptedFixes switches m (has_review == true), sets Refusal::NoAcceptedFixes, emits first_effects.
        let mut m = Review::empty();
        let mode = apply::Mode::DryRun;
        act(
            &mut m,
            apply_request(ApplyTarget::Folder("/m/Show".into()), mode.clone(), false),
        );
        let mut run = tests_support::run();
        run.of_paths = true;
        run.paths = vec![PathBuf::from("/m/Show")];
        let effects = update(
            &mut m,
            Input::ApplyPrepared(ApplyPrepared::NoAcceptedFixes(run)),
            now(),
        );
        assert!(m.has_review);
        assert!(!m.progress.busy());
        assert_ne!(effects, []);
        assert_eq!(m.status, Some(Status::Refused(Refusal::NoAcceptedFixes)));

        // Cancelled keeps current view intact and sets Status::ApplyCancelled.
        let before = m.run.clone();
        act(
            &mut m,
            apply_request(ApplyTarget::Folder("/m/Other".into()), mode.clone(), false),
        );
        act(&mut m, Action::Quit);
        assert_eq!(m.confirm, Some(Confirm::Quit));
        let effects = update(
            &mut m,
            Input::ApplyPrepared(ApplyPrepared::Cancelled),
            now(),
        );
        assert_eq!(effects, []);
        assert_eq!(m.run, before);
        assert!(!m.progress.busy());
        assert_eq!(m.confirm, None);
        assert_eq!(m.status, Some(Status::ApplyCancelled));

        // Failed keeps current view intact and sets Status::Failed { what: Failure::Apply, error }.
        act(
            &mut m,
            apply_request(ApplyTarget::Folder("/m/Other".into()), mode, false),
        );
        let effects = update(
            &mut m,
            Input::ApplyPrepared(ApplyPrepared::Failed("err".into())),
            now(),
        );
        assert_eq!(effects, []);
        assert_eq!(m.run, before);
        assert!(!m.progress.busy());
        assert_eq!(
            m.status,
            Some(Status::Failed {
                what: Failure::Apply,
                error: "err".into(),
            })
        );
    }

    #[test]
    fn applied_event_invalidates_line_break_only_for_mutating_apply_and_marks_by_kind() {
        // TracksOnly and Check keep line_break on Event::Done and Event::Failed, and mark Failed (not WouldFail).
        for mode in [
            apply::Mode::TracksOnly(PathBuf::from("/tmp/out")),
            apply::Mode::Check { full: false },
        ] {
            let mut m = accepted();
            m.run.applied.remove(&3);
            m.selected = 1;
            let (preview_id, _) = offer_line_break(&mut m);
            act(&mut m, apply_request(ApplyTarget::Current, mode, false));
            update(
                &mut m,
                Input::Apply(apply::Event::Queued(vec![path(2)])),
                now(),
            );
            update(
                &mut m,
                file_done(path(2), vec![(3, Outcome::Patched)], vec![], None),
                now(),
            );
            assert_eq!(m.line_break_preview().unwrap().id, preview_id);
            assert_eq!(m.marks.get(&3), None);

            update(
                &mut m,
                file_done(path(2), vec![(3, Outcome::AlreadyApplied)], vec![], None),
                now(),
            );
            assert_eq!(m.marks.get(&3), Some(&Mark::AlreadyApplied));

            update(&mut m, file_failed(path(2), vec![3]), now());
            assert_eq!(m.line_break_preview().unwrap().id, preview_id);
            assert!(matches!(m.marks.get(&3), Some(Mark::Failed(_))));
        }

        // DryRun keeps line_break and marks Event::Failed as WouldFail.
        let mut m = accepted();
        m.run.applied.remove(&3);
        m.selected = 1;
        let (preview_id, _) = offer_line_break(&mut m);
        act(
            &mut m,
            apply_request(ApplyTarget::Current, apply::Mode::DryRun, false),
        );
        update(
            &mut m,
            Input::Apply(apply::Event::Queued(vec![path(2)])),
            now(),
        );
        update(&mut m, file_failed(path(2), vec![3]), now());
        assert_eq!(m.line_break_preview().unwrap().id, preview_id);
        assert!(matches!(m.marks.get(&3), Some(Mark::WouldFail(_))));

        // Mutating Apply invalidates line_break on Event::Failed and Event::Done.
        let mut m = accepted();
        m.run.applied.remove(&3);
        act(
            &mut m,
            apply_request(
                ApplyTarget::Current,
                apply::Mode::Apply {
                    backup: true,
                    full: false,
                },
                false,
            ),
        );
        update(
            &mut m,
            Input::Apply(apply::Event::Queued(vec![path(1)])),
            now(),
        );
        m.selected = 1;
        offer_line_break(&mut m);
        update(&mut m, file_failed(path(2), vec![3]), now());
        assert!(m.line_break_preview().is_none());
        assert!(matches!(m.marks.get(&3), Some(Mark::Failed(_))));

        offer_line_break(&mut m);
        update(
            &mut m,
            file_done(path(2), vec![(3, Outcome::Patched)], vec![3], None),
            now(),
        );
        assert!(m.line_break_preview().is_none());
    }

    fn retime_review_fixture() -> Review {
        use crate::asr::place::{CueFlag, PlaceSummary, PlacementClass};
        use crate::store::{RetimeCue, RetimeFix, RetimeTrackKind};

        let retime_finding = crate::store::Finding {
            id: 1,
            file: path(1),
            style: String::new(),
            original: "ASR retime: median 1500 ms".into(),
            suggestion: "retime 3 cues".into(),
            reason: "90% word match".into(),
            source: "asr".into(),
            occurrences: vec![],
            before: vec![],
            after: vec![],
            timing: None,
            retime: Some(Box::new(RetimeFix {
                track: 5,
                kind: RetimeTrackKind::Srt,
                block_count: 3,
                phase_ms: 0,
                untouched_blocks: 0,
                audio_track: 1,
                audio_name: "English".into(),
                audio_language: "eng".into(),
                lead_ms: 150,
                summary: PlaceSummary {
                    total_cues: 3,
                    total_words: 10,
                    matched_words: 9,
                    word_match_pct: 90,
                    has_vad: true,
                    median_move_ms: 1_500,
                    p90_move_ms: 1_800,
                    max_move_ms: 1_800,
                    vad_confirmed: 1,
                    word_only: 1,
                    gap_filled: 0,
                    shifted: 1,
                    sound: 0,
                    flagged: 2,
                },
                cues: vec![
                    RetimeCue {
                        block: 0,
                        style: String::new(),
                        raw: "First.".into(),
                        before_ns: (1_000_000_000, 2_000_000_000),
                        after_ns: (1_400_000_000, 2_400_000_000),
                        old_start_ms: 1_000,
                        old_end_ms: 2_000,
                        new_start_ms: 1_400,
                        new_end_ms: 2_400,
                        class: PlacementClass::VadConfirmed,
                        flags: vec![],
                        move_ms: 400,
                        text_preview: String::new(),
                    },
                    RetimeCue {
                        block: 1,
                        style: String::new(),
                        raw: "Second.".into(),
                        before_ns: (3_000_000_000, 4_000_000_000),
                        after_ns: (4_500_000_000, 5_500_000_000),
                        old_start_ms: 3_000,
                        old_end_ms: 4_000,
                        new_start_ms: 4_500,
                        new_end_ms: 5_500,
                        class: PlacementClass::WordOnly,
                        flags: vec![CueFlag::LowConfWordOnly],
                        move_ms: 1_500,
                        text_preview: "Second.".into(),
                    },
                    RetimeCue {
                        block: 2,
                        style: String::new(),
                        raw: "Third.".into(),
                        before_ns: (4_200_000_000, 5_000_000_000),
                        after_ns: (6_000_000_000, 6_800_000_000),
                        old_start_ms: 4_200,
                        old_end_ms: 5_000,
                        new_start_ms: 6_000,
                        new_end_ms: 6_800,
                        class: PlacementClass::Shifted,
                        flags: vec![CueFlag::UnanchoredDialogue],
                        move_ms: 1_800,
                        text_preview: "Third.".into(),
                    },
                ],
                flagged_order: vec![1, 2],
                paired: vec![],
            })),
        };
        let typo_finding = tests_support::finding(2, 1, TYPO, FIXED, 10_000);
        let run = crate::store::Run {
            files: vec![tests_support::file(1)],
            findings: vec![retime_finding, typo_finding],
            ..crate::store::Run::default()
        };
        Review::new(run, HashMap::new())
    }

    #[test]
    fn toggle_retime_skip_writes_without_advancing_and_supports_undo() {
        let mut m = retime_review_fixture();
        m.status = Some(Status::Opened { paused: true });
        m.marks.insert(1, Mark::WouldApply);

        let effects = act(&mut m, Action::ToggleRetimeSkip { cue_index: 1 });
        // `answers_later` preserves existing status until Input::Written arrives.
        assert_eq!(m.status, Some(Status::Opened { paused: true }));
        assert_eq!(effects.len(), 1);
        let Effect::Task(Task::Write {
            purpose,
            decisions,
            expected,
        }) = effects.into_iter().next().unwrap()
        else {
            panic!("expected Task::Write");
        };
        assert_eq!(expected, None);
        assert!(matches!(
            purpose,
            WriteFor::RetimeSkip {
                cue_index: 1,
                skipped: true,
                ..
            }
        ));
        assert_eq!(decisions.len(), 1);
        assert_eq!(decisions[0].finding, 1);
        assert_eq!(decisions[0].state, State::Pending);
        assert_eq!(decisions[0].retime_skipped, vec![1]);

        let follow_up = update(
            &mut m,
            Input::Written {
                purpose,
                decisions,
                result: Ok(vec![Decided::Written]),
            },
            now(),
        );
        assert_eq!(follow_up, []);
        assert_eq!(m.selected, 0);
        assert_eq!(
            m.status,
            Some(Status::RetimeSkip {
                cue_index: 1,
                skipped: true,
            })
        );
        assert_eq!(m.run.decisions[&1].retime_skipped, vec![1]);
        assert!(!m.marks.contains_key(&1));

        let undo_effects = act(&mut m, Action::Undo);
        written(&mut m, undo_effects);
        assert_eq!(m.run.decisions[&1].retime_skipped, Vec::<usize>::new());
    }

    #[test]
    fn toggle_retime_skip_refuses_applied_conflict_and_out_of_range() {
        let mut m = retime_review_fixture();

        // Applied retime finding is locked.
        m.run.applied.insert(1);
        assert_eq!(act(&mut m, Action::ToggleRetimeSkip { cue_index: 1 }), []);
        assert_eq!(m.status, Some(Status::Refused(Refusal::RetimeApplied)));

        // Unapplied retime finding refuses order-inverting skip (cue 2 old_start 4200 <= cue 1 new_start 4500).
        m.run.applied.remove(&1);
        assert_eq!(act(&mut m, Action::ToggleRetimeSkip { cue_index: 2 }), []);
        assert!(matches!(
            m.status,
            Some(Status::Refused(Refusal::RetimeSkipConflict { .. }))
        ));

        // Out-of-range cue index refuses with SelectionStays.
        assert_eq!(act(&mut m, Action::ToggleRetimeSkip { cue_index: 99 }), []);
        assert_eq!(m.status, Some(Status::Refused(Refusal::SelectionStays)));
    }

    #[test]
    fn toggle_retime_skip_ass_grid_allows_overlap_and_refuses_inversion() {
        use crate::asr::place::{CueFlag, PlaceSummary, PlacementClass};
        use crate::store::{RetimeCue, RetimeFix, RetimeTrackKind};

        let ass_cue =
            |block: usize, old: (i64, i64), new: (i64, i64), flagged: bool, text: &str| RetimeCue {
                block,
                style: "Default".into(),
                raw: format!("0,Default,,0,0,0,,{text}"),
                before_ns: (old.0 * 1_000_000, old.1 * 1_000_000),
                after_ns: (new.0 * 1_000_000, new.1 * 1_000_000),
                old_start_ms: old.0,
                old_end_ms: old.1,
                new_start_ms: new.0,
                new_end_ms: new.1,
                class: if flagged {
                    PlacementClass::WordOnly
                } else {
                    PlacementClass::VadConfirmed
                },
                flags: if flagged {
                    vec![CueFlag::LowConfWordOnly]
                } else {
                    Vec::new()
                },
                move_ms: new.0 - old.0,
                text_preview: if flagged { text.into() } else { String::new() },
            };

        let mut m = retime_review_fixture();
        m.run.findings[0].retime = Some(Box::new(RetimeFix {
            track: 5,
            kind: RetimeTrackKind::Ass,
            block_count: 10,
            phase_ms: 0,
            untouched_blocks: 6,
            audio_track: 1,
            audio_name: "English".into(),
            audio_language: "eng".into(),
            lead_ms: 150,
            summary: PlaceSummary {
                total_cues: 4,
                total_words: 8,
                matched_words: 8,
                word_match_pct: 100,
                has_vad: true,
                median_move_ms: 150,
                p90_move_ms: 200,
                max_move_ms: 200,
                vad_confirmed: 2,
                word_only: 2,
                gap_filled: 0,
                shifted: 0,
                sound: 0,
                flagged: 2,
            },
            cues: vec![
                ass_cue(0, (1_000, 3_000), (1_100, 3_100), false, "Speaker A"),
                ass_cue(1, (1_100, 3_100), (1_200, 3_200), true, "Speaker B"),
                ass_cue(2, (5_000, 7_000), (5_200, 7_200), false, "Speaker C"),
                ass_cue(3, (5_100, 7_100), (5_300, 7_300), true, "Speaker D"),
            ],
            flagged_order: vec![1, 3],
            paired: vec![],
        }));

        // Skipping originally-overlapping cue 1 places it at 1100 == cue 0's 1100 -> allowed on ASS grid.
        let effects = act(&mut m, Action::ToggleRetimeSkip { cue_index: 1 });
        assert_eq!(effects.len(), 1);
        written(&mut m, effects);
        assert_eq!(m.run.decisions[&1].retime_skipped, vec![1]);

        // Skipping cue 3 places it at 5100 < cue 2's 5200 (start-order inversion) -> refused.
        assert_eq!(act(&mut m, Action::ToggleRetimeSkip { cue_index: 3 }), []);
        assert!(matches!(
            m.status,
            Some(Status::Refused(Refusal::RetimeSkipConflict { .. }))
        ));
        assert_eq!(m.run.decisions[&1].retime_skipped, vec![1]);
    }

    #[test]
    fn play_retime_cue_seeks_new_or_old_start_and_does_not_snap_back_under_following() {
        let mut m = retime_review_fixture();
        act(&mut m, Action::SetFollowing(true));

        // Action::Play opens default jump cue (cue 1) at new_start_ms with sid 1.
        let play_moment = asked(act_at(&mut m, Action::Play, 100));
        assert_eq!(play_moment.start_us, player::line_start_us(4_500));
        assert_eq!(play_moment.sid, Some(1));
        update(
            &mut m,
            Input::Stamped {
                moment: play_moment,
                stamp: Some((1000, now())),
            },
            at(110),
        );
        update(&mut m, Input::Opened(Ok(Opened { paused: true })), at(120));

        // Action::PlayRetimeCue on cue 2 (unskipped) seeks to cue 2's new_start_ms without follow snap-back.
        let cue2_moment = asked(act_at(&mut m, Action::PlayRetimeCue { cue_index: 2 }, 200));
        assert_eq!(cue2_moment.start_us, player::line_start_us(6_000));
        assert_eq!(cue2_moment.sid, Some(1));
        assert_eq!(m.follow_due, None);
        assert_eq!(act_at(&mut m, Action::Wake, 1_000), []);

        // When cue 2 is skipped, Action::PlayRetimeCue seeks to cue 2's old_start_ms.
        m.run.decisions.insert(
            1,
            Decision {
                finding: 1,
                state: State::Pending,
                edited: None,
                layout: None,
                retime_skipped: vec![1, 2],
                at: now(),
            },
        );
        let skipped_moment = asked(act_at(
            &mut m,
            Action::PlayRetimeCue { cue_index: 2 },
            1_100,
        ));
        assert_eq!(skipped_moment.start_us, player::line_start_us(4_200));
        assert_eq!(skipped_moment.sid, Some(1));
        assert_eq!(m.follow_due, None);
    }

    #[test]
    fn play_retime_cue_keeps_video_row_and_unpauses_without_snapping_back_when_following_off() {
        let mut m = retime_review_fixture();
        act(&mut m, Action::SetFollowing(false));

        let cue2 = asked(act_at(&mut m, Action::PlayRetimeCue { cue_index: 2 }, 100));
        assert_eq!(cue2.start_us, player::line_start_us(6_000));
        update(
            &mut m,
            Input::Stamped {
                moment: cue2,
                stamp: Some((1000, now())),
            },
            at(110),
        );
        update(&mut m, Input::Opened(Ok(Opened { paused: true })), at(120));

        // Non-default cue still belongs to row 0 while playing.
        assert_eq!(video_row(&m), Some(0));

        // Pressing Play/Pause (or Space) unpauses cue 2 instead of snapping back to cue 1.
        assert_eq!(
            act(
                &mut m,
                Action::PlayPause {
                    shows_play: Some(true),
                    may_open: true,
                }
            ),
            [Effect::Player(PlayerCommand::Playback(Playback::Pause))]
        );
        assert_eq!(
            act(&mut m, Action::Playback(Playback::Pause)),
            [Effect::Player(PlayerCommand::Playback(Playback::Pause))]
        );

        // Turning following on while already viewing cue 2 does not schedule a snap-back to cue 1.
        act_at(&mut m, Action::SetFollowing(true), 200);
        assert_eq!(m.follow_due, None);

        // Moving to another row with following off still switches on Space.
        act_at(&mut m, Action::SetFollowing(false), 210);
        act_at(&mut m, Action::Move(1), 220);
        assert_eq!(m.selected, 1);
        assert_eq!(video_row(&m), Some(0));
        let typo_moment = asked(act_at(
            &mut m,
            Action::PlayPause {
                shows_play: Some(true),
                may_open: true,
            },
            230,
        ));
        assert_eq!(typo_moment.start_us, player::line_start_us(10_000));
    }

    #[test]
    fn undo_refuses_applied_retime_skip_change_but_allows_non_skip_undo() {
        let mut m = retime_review_fixture();

        // Toggle skip on cue 1, then accept the retime finding.
        let skip_effects = act(&mut m, Action::ToggleRetimeSkip { cue_index: 1 });
        written(&mut m, skip_effects);
        let accept_effects = act(&mut m, Action::Accept);
        written(&mut m, accept_effects);
        assert_eq!(m.run.decisions[&1].state, State::Accepted);
        assert_eq!(m.run.decisions[&1].retime_skipped, vec![1]);

        // Mark finding 1 applied.
        m.run.applied.insert(1);

        // Undoing Accept does not change retime_skipped, so it is allowed.
        let undo_accept = act(&mut m, Action::Undo);
        written(&mut m, undo_accept);
        assert_eq!(m.run.decisions[&1].state, State::Pending);
        assert_eq!(m.run.decisions[&1].retime_skipped, vec![1]);

        // Undoing the RetimeSkip step would change retime_skipped on an applied finding -> refused.
        assert_eq!(act(&mut m, Action::Undo), []);
        assert_eq!(m.status, Some(Status::Refused(Refusal::RetimeApplied)));
        assert_eq!(m.run.decisions[&1].retime_skipped, vec![1]);

        // Undoing a newer non-retime step still succeeds.
        act(&mut m, Action::Move(1));
        let typo_accept = act(&mut m, Action::Accept);
        written(&mut m, typo_accept);
        assert_eq!(m.run.decisions[&2].state, State::Accepted);
        let undo_typo = act(&mut m, Action::Undo);
        written(&mut m, undo_typo);
        assert_eq!(m.run.decisions[&2].state, State::Pending);
    }

    #[test]
    fn toggle_retime_skip_refuses_during_mutating_apply_but_allows_non_mutating_and_ended() {
        // Preparing a mutating apply refuses ToggleRetimeSkip with ApplyRunning.
        let mut m = retime_review_fixture();
        m.progress.start_preparing_apply(apply::ApplyKind::Apply);
        assert_eq!(act(&mut m, Action::ToggleRetimeSkip { cue_index: 1 }), []);
        assert_eq!(m.status, Some(Status::Refused(Refusal::ApplyRunning)));

        // Actively running a mutating apply refuses ToggleRetimeSkip with ApplyRunning.
        m.progress
            .start_apply(apply::ApplyKind::Apply, "subcheck apply r".into(), None);
        assert_eq!(act(&mut m, Action::ToggleRetimeSkip { cue_index: 1 }), []);
        assert_eq!(m.status, Some(Status::Refused(Refusal::ApplyRunning)));

        // Already-applied findings keep the permanent RetimeApplied refusal even while apply runs.
        m.run.applied.insert(1);
        assert_eq!(act(&mut m, Action::ToggleRetimeSkip { cue_index: 1 }), []);
        assert_eq!(m.status, Some(Status::Refused(Refusal::RetimeApplied)));
        m.run.applied.remove(&1);

        // Once the mutating apply ends without marking the finding applied, toggling works again.
        m.progress
            .apply_ended(JobEnd::Cancelled(apply::Summary::default()));
        let effects = act(&mut m, Action::ToggleRetimeSkip { cue_index: 1 });
        assert_eq!(effects.len(), 1);
        assert!(matches!(
            effects[0],
            Effect::Task(Task::Write {
                purpose: WriteFor::RetimeSkip {
                    cue_index: 1,
                    skipped: true,
                    ..
                },
                ..
            })
        ));

        // Non-mutating apply modes (DryRun, TracksOnly, Check) still allow ToggleRetimeSkip.
        for kind in [
            apply::ApplyKind::DryRun,
            apply::ApplyKind::TracksOnly,
            apply::ApplyKind::Check,
        ] {
            let mut other = retime_review_fixture();
            other.progress.start_preparing_apply(kind);
            let prep_effects = act(&mut other, Action::ToggleRetimeSkip { cue_index: 1 });
            assert_eq!(prep_effects.len(), 1, "preparing {kind:?} should allow");
            other
                .progress
                .start_apply(kind, "subcheck apply r".into(), None);
            let run_effects = act(&mut other, Action::ToggleRetimeSkip { cue_index: 1 });
            assert_eq!(run_effects.len(), 1, "running {kind:?} should allow");
        }
    }

    #[test]
    fn undo_refuses_retime_skip_change_during_mutating_apply_but_allows_non_skip_or_dry_run() {
        let mut m = retime_review_fixture();

        // Toggle skip on cue 1, then accept finding 1.
        let skip_effects = act(&mut m, Action::ToggleRetimeSkip { cue_index: 1 });
        written(&mut m, skip_effects);
        let accept_effects = act(&mut m, Action::Accept);
        written(&mut m, accept_effects);
        assert_eq!(m.run.decisions[&1].state, State::Accepted);
        assert_eq!(m.run.decisions[&1].retime_skipped, vec![1]);

        // Start a mutating apply.
        m.progress
            .start_apply(apply::ApplyKind::Apply, "subcheck apply r".into(), None);

        // Undoing Accept does not mutate retime_skipped, so it is allowed.
        let undo_accept = act(&mut m, Action::Undo);
        written(&mut m, undo_accept);
        assert_eq!(m.run.decisions[&1].state, State::Pending);
        assert_eq!(m.run.decisions[&1].retime_skipped, vec![1]);

        // Undoing the RetimeSkip step while mutating apply runs is refused with ApplyRunning.
        assert_eq!(act(&mut m, Action::Undo), []);
        assert_eq!(m.status, Some(Status::Refused(Refusal::ApplyRunning)));
        assert_eq!(m.run.decisions[&1].retime_skipped, vec![1]);

        // Already-applied findings keep RetimeApplied precedence over ApplyRunning on undo too.
        m.run.applied.insert(1);
        assert_eq!(act(&mut m, Action::Undo), []);
        assert_eq!(m.status, Some(Status::Refused(Refusal::RetimeApplied)));
        assert_eq!(m.run.decisions[&1].retime_skipped, vec![1]);
        m.run.applied.remove(&1);

        // Preparing a mutating apply also refuses the retime-skip undo.
        m.progress
            .apply_ended(JobEnd::Cancelled(apply::Summary::default()));
        m.progress.start_preparing_apply(apply::ApplyKind::Apply);
        assert_eq!(act(&mut m, Action::Undo), []);
        assert_eq!(m.status, Some(Status::Refused(Refusal::ApplyRunning)));
        assert_eq!(m.run.decisions[&1].retime_skipped, vec![1]);

        // Under DryRun, undoing the RetimeSkip step succeeds.
        m.progress.finish_preparing_apply();
        m.progress.start_apply(
            apply::ApplyKind::DryRun,
            "subcheck apply r --dry-run".into(),
            None,
        );
        let undo_skip = act(&mut m, Action::Undo);
        written(&mut m, undo_skip);
        assert_eq!(m.run.decisions[&1].retime_skipped, Vec::<usize>::new());
    }

    #[test]
    fn typo_matching_retime_cue_old_start_does_not_suppress_retime_default_jump() {
        let mut m = retime_review_fixture();
        // Put the LLM typo finding on the same file and track (sid 1) at cue 2's old_start_ms (4200 ms),
        // which differs from the retime finding's default cue moment (cue 1 new_start_ms = 4500 ms).
        m.run.findings[1].occurrences[0].start_ms = 4_200;
        m.run.findings[1].occurrences[0].end_ms = 5_000;

        // Open the typo finding first while following is off.
        act_at(&mut m, Action::SetFollowing(false), 100);
        act_at(&mut m, Action::Move(1), 110);
        assert_eq!(m.selected, 1);
        let typo_moment = asked(act_at(&mut m, Action::Play, 120));
        assert_eq!(typo_moment.start_us, player::line_start_us(4_200));
        assert_eq!(typo_moment.sid, Some(1));
        assert_eq!(m.opened_for_finding, Some(2));
        update(
            &mut m,
            Input::Stamped {
                moment: typo_moment,
                stamp: Some((1000, now())),
            },
            at(130),
        );
        update(&mut m, Input::Opened(Ok(Opened { paused: true })), at(140));

        // Navigate back to the Retime finding: `opened_for` matches cue 2's old_start_ms on the
        // same track, but it was opened for finding 2, not finding 1.
        act_at(&mut m, Action::Move(-1), 200);
        assert_eq!(m.selected, 0);

        // Turning following on schedules an immediate follow to the Retime finding's default cue (4500 ms).
        assert_eq!(act_at(&mut m, Action::SetFollowing(true), 210), []);
        assert_eq!(m.follow_due, Some(at(210)));
        let follow_moment = asked(wake_at(&mut m, 210));
        assert_eq!(follow_moment.start_us, player::line_start_us(4_500));
        assert_eq!(m.opened_for_finding, Some(1));
        update(
            &mut m,
            Input::Stamped {
                moment: follow_moment,
                stamp: Some((1000, now())),
            },
            at(220),
        );
        update(&mut m, Input::Opened(Ok(Opened { paused: true })), at(230));

        // With following on, move to the typo (let follow settle via Wake), then move back to
        // Retime and verify Wake jumps to Retime's default cue (4500 ms).
        act_at(&mut m, Action::Move(1), 240);
        let follow_typo = asked(wake_at(&mut m, 500));
        assert_eq!(follow_typo.start_us, player::line_start_us(4_200));
        assert_eq!(m.opened_for_finding, Some(2));
        update(
            &mut m,
            Input::Stamped {
                moment: follow_typo,
                stamp: Some((1000, now())),
            },
            at(510),
        );
        update(&mut m, Input::Opened(Ok(Opened { paused: true })), at(520));

        act_at(&mut m, Action::Move(-1), 600);
        assert_eq!(m.selected, 0);
        let wake_retime = asked(wake_at(&mut m, 900));
        assert_eq!(wake_retime.start_us, player::line_start_us(4_500));
        assert_eq!(m.opened_for_finding, Some(1));
        update(
            &mut m,
            Input::Stamped {
                moment: wake_retime,
                stamp: Some((1000, now())),
            },
            at(910),
        );
        update(&mut m, Input::Opened(Ok(Opened { paused: true })), at(920));

        // Re-open the typo finding, move back to Retime with following off, and verify Space
        // (`PlayPause` with `following == Some(false)`) still jumps to Retime's default cue.
        act_at(&mut m, Action::SetFollowing(false), 1_000);
        act_at(&mut m, Action::Move(1), 1_010);
        let typo_again = asked(act_at(&mut m, Action::Play, 1_020));
        assert_eq!(typo_again.start_us, player::line_start_us(4_200));
        update(
            &mut m,
            Input::Stamped {
                moment: typo_again,
                stamp: Some((1000, now())),
            },
            at(1_030),
        );
        update(
            &mut m,
            Input::Opened(Ok(Opened { paused: true })),
            at(1_040),
        );

        act_at(&mut m, Action::Move(-1), 1_100);
        assert_eq!(m.selected, 0);
        let space_moment = asked(act_at(
            &mut m,
            Action::PlayPause {
                shows_play: Some(true),
                may_open: true,
            },
            1_110,
        ));
        assert_eq!(space_moment.start_us, player::line_start_us(4_500));
        assert_eq!(m.opened_for_finding, Some(1));
    }
}
