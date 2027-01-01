//! Review on a thread of its own, for a UI whose own loop must not wait on the store or a job:
//! [`Session`] takes the UI's actions on a queue and runs `update` and the [`Runner`] behind it,
//! and the UI hears what happened as one ordered stream of events.
//!
//! The stream is the only way state reaches a UI. A direct read would wait on the core thread, or
//! read a copy newer than the events still queued, and a splice applied to a newer list than the
//! one it was cut from corrupts the rows. The rows are compared, not reported: `update` would have
//! to name every row it touches, and one it missed would leave the UI silently out of step.

use std::collections::{HashMap, HashSet, VecDeque};
use std::ops::Range;
use std::panic::{self, AssertUnwindSafe};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use jiff::Timestamp;

use super::detail::Detail;
use super::jobs::{Page, panic_text};
pub use super::model::FindOutcome;
use super::model::{
    Entry, EntryKey, FileNote, Fix, LineBreakPreview, ListTrack, MarkKind, Pane, Question, Review,
};
use super::progress::{ApplyStage, FileProgress, Job, Stage};
use super::runner::Runner;
use super::status::Status;
use super::update::{self, Action, Effect, Input, Task, WriteFor};
use crate::group;
use crate::list::Filter;
use crate::llm::{Spent, Wait};
use crate::player::{self, PlayState, PlayerCommand, PlayerError};
use crate::store::{self, Check, Run, Selector, ShowFolder, State, Store};

/// What a UI hears, in order ([`Session::next_event`]).
#[derive(Debug, Clone, PartialEq)]
#[allow(clippy::large_enum_variant)] // each is made once and moved to the UI: a box adds only noise
#[allow(clippy::option_option)] // `detail`, `logs`: absent when as last sent; none is a change too
pub enum Event {
    /// What the UI shows changed. `rows`, `files`, `detail`, `logs` and `folders` are `None` when
    /// they did not, but never in the first event, which carries each.
    Changed {
        rows: Option<Splice>,
        summary: Summary,
        /// The selected finding's detail ([`Review::detail`]); none when nothing is selected.
        detail: Option<Option<Detail>>,
        /// The files list's change, as `rows` is the findings list's.
        files: Option<Splice<FileView>>,
        /// What the scan and apply wrote for the selected file; none when the files list is empty.
        logs: Option<Option<FileLogs>>,
        /// The store's show folders, whole: a short list, sent again when any of it changes.
        folders: Option<Vec<FolderView>>,
    },
    /// Review took one of the UI's actions, and nothing the UI shows changed: the count of actions
    /// taken alone ([`Summary::answered`]), the rest of the summary as last sent.
    Answered { answered: u64 },
    /// For the UI's player, which runs it and says how it went ([`Session::report`]).
    Player(PlayerCommand),
    /// The last event: why review could not go on, if it could not, and what is left to say of the
    /// jobs it ran ([`Review::outro`]). A job's process groups are ended before it comes. After
    /// [`Session::close`], it is `close`'s, with no `fatal` and the outro as of the last step
    /// review finished; unless review, ending by itself as `close` ran, put its own on the stream
    /// first, which says the same of the jobs and can carry review's `fatal`.
    Ended {
        fatal: Option<String>,
        outro: Vec<String>,
    },
}

/// A change to a list the UI holds, the rows unless it says so: the `removed` items at `at` give
/// way to `inserted`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Splice<T = EntryView> {
    pub at: usize,
    pub removed: usize,
    pub inserted: Vec<T>,
}

// By hand: a derived default would ask the same of the items.
impl<T> Default for Splice<T> {
    fn default() -> Splice<T> {
        Splice {
            at: 0,
            removed: 0,
            inserted: Vec::new(),
        }
    }
}

/// What a UI shows beside the list. Sent whole, with any change to it.
#[derive(Debug, Clone, PartialEq)]
#[allow(clippy::struct_excessive_bools)] // each says a thing of its own that a UI shows
pub struct Summary {
    /// Whether a review view is open (`Review::has_review`); `false` on an empty-store launch
    /// before any scan or view has opened.
    pub has_review: bool,
    /// What the view is called ([`crate::store::Run::shown_name`]).
    pub title: String,
    /// An index into the rows the UI holds; `None` when it holds none.
    pub selected: Option<usize>,
    /// Review's message ([`Review::status`]), which a UI words, as it does the question and the
    /// job, fields of their own.
    pub status: Option<Status>,
    /// Findings pending, accepted and rejected ([`Review::counts`]): the whole view's, whatever
    /// the filter shows.
    pub pending: usize,
    pub accepted: usize,
    pub rejected: usize,
    /// Distinct files holding accepted fixes (`Review::apply_counts`).
    pub apply_files: usize,
    /// Accepted fixes already recorded as applied in their files (`Review::apply_counts`).
    pub apply_already: usize,
    /// Whether a job runs ([`crate::review::progress::Progress::busy`]).
    pub busy: bool,
    /// `Play` waits for its file's check ([`Review::stamping`]), which on a slow share takes long,
    /// before the player is asked anything: a UI shows the video loading from the press.
    pub stamping: bool,
    /// The player is asked to open a file right after this change: a [`PlayerCommand::Open`] is
    /// among the effects still to run as it is published. A UI shows the video loading from it, as
    /// from `stamping`, so that `Play`'s wait is one from the press to the open, though the change
    /// that ends the wait for the file's check, which the Open follows, has `stamping` off. Off in
    /// every other change. A UI takes the Open for using this up: it reads `Event::Player(Open)` as
    /// clearing it, and a later change that says true is published even when nothing else in it
    /// differs from the last.
    pub open_follows: bool,
    /// Review saves decisions right after this change: a [`Task::Write`] is among the effects
    /// still to run as it is published. The write's answer is the next change: a UI waits for that
    /// one before it ends what it shows for the action.
    pub saving: bool,
    /// A video is open ([`Review::video_open`]): Play/Pause toggles it, where with none it opens
    /// the focused finding to play.
    pub video_open: bool,
    /// An index into the rows the UI holds: the row the video was opened for, while a video is
    /// open and the list shows it ([`update::video_row`]).
    pub video_row: Option<usize>,
    /// A Space is held for the open under way ([`Review::held`]): the video lands playing.
    pub held: bool,
    /// When review wants the UI to send `Wake` ([`Review::wake`]), on the clock review reads its
    /// `now` from: the follow of the selection comes due then. None while nothing is due, or while
    /// a question or an edit holds a due follow back.
    pub wake: Option<Timestamp>,
    /// The findings the list shows.
    pub filter: Filter,
    /// Which list the UI shows.
    pub pane: Pane,
    /// The edit under way: none once it ends, or when what it edits has gone.
    pub edit: Option<Editing>,
    /// The selection can ask for an ASS line-break offer.
    pub can_preview_line_break: bool,
    /// An offer ready for confirmation; absent during either file read.
    pub line_break_preview: Option<LineBreakPreview>,
    /// The open question ([`Review::question`]).
    pub question: Option<Question>,
    /// The job under way, or the last to end ([`Job`]), its files by the list's names for them.
    pub job: Option<Job>,
    /// What the running scan waits on ([`Progress::waiting`]), a server that asked for time say:
    /// here so that its start and its end are each a change, for a UI that shows
    /// [`Progress::line`].
    ///
    /// [`Progress::waiting`]: crate::review::progress::Progress::waiting
    /// [`Progress::line`]: crate::review::progress::Progress::line
    pub waiting: Option<Wait>,
    /// An index into the files list the UI holds; `None` when it holds none.
    pub file_selected: Option<usize>,
    /// What the view's LLM calls used ([`Run::spent`]), which the terminal's box of keys shows.
    pub spent: Spent,
    /// The view is of paths (a folder's, the newest run's folders, files), not a run's
    /// ([`Run::of_paths`]): what `SwitchView` opens from it, the newest run that named the
    /// selected file where a run's view opens the run's folders.
    pub of_paths: bool,
    /// Active view paths when a paths/folder view is open; empty in a run view or before any view
    /// opens ([`Review::view_paths`]).
    pub view_paths: Vec<String>,
    /// Outcome of the last non-empty `Find`, if any.
    pub last_find: Option<FindOutcome>,
    /// How many of the UI's actions review has taken ([`Session::send`]). Each one adds to it, so
    /// every action is answered, the first event to carry its count: a change, or
    /// [`Event::Answered`] when nothing else a UI shows changed. A UI that counts what it sends
    /// knows which event answers which action.
    pub answered: u64,
    /// A higher number each time the detail comes to show another finding, or none, and as it is
    /// while it shows the same ([`Review::still_shows`]): a UI's details go to their top as it
    /// changes. No two sessions of a process give one number to a finding, so that a UI which goes
    /// on from one to the next sees it change there too. Neither the selected entry's key nor the
    /// detail's words can tell: a re-check names the same finding anew, a filter changes which of a
    /// row's is shown, and two members of a row can read alike.
    pub finding: u64,
}

/// An edit under way, for a UI's editor ([`Review::editing`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Editing {
    /// The entry it was opened on, which `Reword` decides.
    pub entry: EntryKey,
    /// The wording to start from ([`Review::edit_wording`]).
    pub wording: String,
}

/// One line of the list, as a UI shows it: a row, or a member of an expanded row.
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)] // each says a thing of its own that a UI shows
pub struct EntryView {
    /// What names it to [`Action::Select`].
    pub key: EntryKey,
    /// Its colour in the list ([`Review::entry_state`]).
    pub state: Option<State>,
    pub is_member: bool,
    /// Whether its members are the lines below it: never for a member, or a row of one.
    pub expanded: bool,
    /// The name its file goes by in the list, of a row's first shown member.
    pub label: String,
    /// The members the filter shows, and all it has. A member counts itself.
    pub shown: usize,
    pub total: usize,
    /// For a row, this, `original`, `wording`, `style` and `track` are its first shown member's.
    pub at_ms: i64,
    pub original: String,
    pub wording: String,
    pub style: String,
    /// What apply did or would do with the findings it shows ([`Review::mark_counts`]): each kind
    /// with how many have it; none when none has a mark.
    pub marks: Vec<(MarkKind, usize)>,
    /// A timing finding's track, as the list tells it apart; none for others.
    pub track: Option<ListTrack>,
    /// A timing finding's fixes, of the findings it shows ([`Review::fixes`]): each with how many
    /// have it, the most common first; none for others.
    pub fixes: Vec<(Fix, usize)>,
    /// A scan is checking its file again ([`Review::checking_among`]): any shown member's, for
    /// a row.
    pub checking: bool,
    /// How its file differs from when it was scanned: of a row's first shown member, as `label`.
    pub note: Option<FileNote>,
    /// Its shown members' decisions differ ([`Review::shown_state`]): never a member's.
    pub mixed: bool,
    /// The check that found it ([`store::Finding::check`]): of a row's first shown member, as
    /// `original` is.
    pub check: Check,
    /// The part of `original` that differs from `wording`, in characters ([`Review::changes`]),
    /// as the detail has it.
    pub original_changed: Range<usize>,
    /// The part of `wording` that differs from `original`, in characters ([`Review::changes`]),
    /// as the detail has it.
    pub wording_changed: Range<usize>,
    /// Why it was found, empty when nothing says: of a row's first shown member, as `label`.
    pub reason: String,
    /// Its file, as the store names it: of a row's first shown member, as `label`.
    pub file: String,
    /// Whether `Edit` on it opens an edit ([`Review::rewordable`]): `Edit`'s own rule, so that a
    /// UI greys what review would refuse.
    pub editable: bool,
}

/// The list as `m` shows it now.
fn entry_views(m: &Review) -> Vec<EntryView> {
    let checked = m.progress.checked();
    m.entries()
        .into_iter()
        .map(|e| entry_view(m, e, &checked))
        .collect()
}

/// Entry `e` as a UI shows it, given the files a scan is checking (`Progress::checked`).
fn entry_view(m: &Review, e: Entry, checked: &HashSet<&str>) -> EntryView {
    let shown = m.targets(e);
    let first = shown[0];
    let f = m.finding(first);
    let (original_changed, wording_changed) = m.changes(first);
    let (is_member, expanded, total, mixed) = match e {
        // As `entries` has it: an expanded row that a re-check left with one member shows none.
        Entry::Row(r) => {
            let total = m.rows[r].members.len();
            let expanded = total > 1 && m.expanded.contains(&r);
            (false, expanded, total, m.shown_state(r).is_none())
        }
        Entry::Member(..) => (true, false, 1, false),
    };
    EntryView {
        key: m.entry_key(e),
        state: m.entry_state(e),
        is_member,
        expanded,
        label: m.label(&f.file),
        shown: shown.len(),
        total,
        at_ms: m.start_ms(first),
        original: f.original.clone(),
        wording: m.wording(first).to_string(),
        style: f.style.clone(),
        marks: m.mark_counts(e),
        track: m.list_track(first).cloned(),
        fixes: m.fixes(&shown),
        checking: m.checking_among(e, checked),
        note: m.notes.get(&f.file).copied(),
        mixed,
        check: f.check(),
        original_changed,
        wording_changed,
        reason: f.reason.clone(),
        file: f.file.clone(),
        editable: m.rewordable(e),
    }
}

/// One line of the files list, as a UI shows it: a file of the run, and where the scan and apply
/// are with it ([`FileProgress`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileView {
    /// The file as the store names it, which `SelectFile` takes.
    pub path: String,
    /// The name it goes by in the list.
    pub label: String,
    /// Where the scan is with it; for a file not scanned since the view opened, as recorded.
    pub stage: Stage,
    /// Where the latest apply or dry run is with it, which a UI shows in place of `stage`: none
    /// until that apply queues it, and once a later scan checks it again.
    pub applying: Option<ApplyStage>,
    /// Distinct lines checked, from its record.
    pub lines: Option<usize>,
    /// Checked for timing alone, with no lines checked by the LLM to count.
    pub timing_only: bool,
}

impl FileView {
    fn of(m: &Review, file: &FileProgress) -> FileView {
        FileView {
            path: file.path.clone(),
            label: m.label(&file.path),
            stage: file.stage.clone(),
            applying: file.applying.clone(),
            lines: file.lines,
            timing_only: file.timing_only,
        }
    }
}

/// What the scan and the screen's applies wrote for the selected file, for a UI to show beside the
/// files list ([`FileProgress::log`], [`FileProgress::apply_log`]): lines of text, as the jobs
/// wrote them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileLogs {
    pub log: Vec<String>,
    pub apply_log: Vec<String>,
}

/// One of the store's show folders, as a UI lists it to open ([`Store::show_folders`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FolderView {
    /// The folder as the store names its files' paths, which `OpenFolder` takes.
    pub path: String,
    /// What its view is called once open ([`store::path_name`]).
    pub name: String,
    /// How many of the findings recorded under it are pending.
    pub to_review: usize,
    /// The view shown is of paths, one of which is this folder or a path inside it: a folder's
    /// view, the newest run's folders, or a view of files in it. A run's view is no folder's.
    pub open: bool,
}

impl FolderView {
    fn of(folder: &ShowFolder, view: &Run) -> FolderView {
        FolderView {
            path: folder.path.to_string_lossy().into_owned(),
            name: store::path_name(&folder.path),
            to_review: folder.to_review,
            open: view.of_paths && view.paths.iter().any(|p| p.starts_with(&folder.path)),
        }
    }
}

/// The files list as `m` shows it now.
fn file_views(m: &Review) -> Vec<FileView> {
    m.progress
        .files
        .iter()
        .map(|file| FileView::of(m, file))
        .collect()
}

/// The selected file's logs; none when the files list is empty.
fn file_logs(m: &Review) -> Option<FileLogs> {
    let file = m.progress.files.get(m.file_selected)?;
    Some(FileLogs {
        log: file.log.clone(),
        apply_log: file.apply_log.clone(),
    })
}

/// What `m` shows beside a list of `rows` rows and `files` files, once review has taken `answered`
/// of the UI's actions, with an Open to follow or not, and a save.
fn summary(
    m: &Review,
    rows: usize,
    files: usize,
    answered: u64,
    open_follows: bool,
    saving: bool,
    finding: u64,
) -> Summary {
    let (pending, accepted, rejected) = m.counts();
    let (_, apply_files, apply_already) = m.apply_counts();
    Summary {
        has_review: m.has_review,
        title: m.run.shown_name(),
        selected: (m.selected < rows).then_some(m.selected),
        status: m.status.clone(),
        pending,
        accepted,
        rejected,
        apply_files,
        apply_already,
        busy: m.progress.busy(),
        stamping: m.stamping.is_some(),
        open_follows,
        saving,
        video_open: m.video_open,
        video_row: update::video_row(m),
        held: m.held,
        wake: m.wake(),
        filter: m.filter,
        pane: m.pane,
        edit: m.editing.as_ref().and_then(|edit| {
            Some(Editing {
                entry: edit.entry.clone(),
                wording: m.edit_wording()?.to_string(),
            })
        }),
        can_preview_line_break: m.can_preview_line_break(),
        line_break_preview: m.line_break_preview(),
        question: m.question(),
        job: m.progress.job(&|p| m.label(p)),
        waiting: m.progress.waiting().cloned(),
        file_selected: (m.file_selected < files).then_some(m.file_selected),
        spent: m.run.spent.clone(),
        of_paths: m.run.of_paths,
        view_paths: m.view_paths(),
        last_find: m.last_find,
        answered,
        finding,
    }
}

/// `old` into `new` as one splice, the items between their matching start and their matching end;
/// `None` when they are the same. Two far-apart changes resend the items between them: a UI applies
/// any splice the same way, and that costs less than a second kind of event would.
fn splice<T: PartialEq + Clone>(old: &[T], new: &[T]) -> Option<Splice<T>> {
    let at = old.iter().zip(new).take_while(|(a, b)| a == b).count();
    let tail = old[at..]
        .iter()
        .rev()
        .zip(new[at..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    let removed = old.len() - at - tail;
    let inserted = &new[at..new.len() - tail];
    (removed > 0 || !inserted.is_empty()).then(|| Splice {
        at,
        removed,
        inserted: inserted.to_vec(),
    })
}

/// The last number a finding that came to be shown was given ([`Summary::finding`]).
static SHOWN: AtomicU64 = AtomicU64::new(0);

/// What the UI has been told, to work out what to tell it next; and the show folders as the store
/// last gave them, which each change says with the view's own marked open.
#[derive(Default)]
struct Sent {
    rows: Vec<EntryView>,
    files: Vec<FileView>,
    /// `None` until the first event.
    summary: Option<Summary>,
    detail: Option<Detail>,
    /// The ID of the finding `detail` is of, and the number that says so ([`Summary::finding`]).
    shows: Option<u64>,
    finding: u64,
    logs: Option<FileLogs>,
    folders: Vec<FolderView>,
    shelf: Vec<ShowFolder>,
    /// The UI's actions taken so far, which each summary says.
    answered: u64,
    /// Whether an Open is among the effects still to run, which the next summary says
    /// ([`Summary::open_follows`]); each publish sets it.
    open_follows: bool,
    /// Whether a write is among the effects still to run, which the next summary says
    /// ([`Summary::saving`]); each publish sets it.
    saving: bool,
    /// Whether another action of the UI's was already waiting as the step under way began
    /// (`serve`): its decision's write then leaves the folders to the queue's next quiet moment
    /// (`moved`).
    behind: bool,
    /// Whether a decision was written since the folders were read, which are still to be read.
    shelf_is: Shelf,
}

/// The show folders as [`Sent`] has them: as the store gave them after the last input that moved
/// them, or left unread by a decision's write since ([`Sent::moved`]).
#[derive(Default, PartialEq, Eq)]
enum Shelf {
    #[default]
    Read,
    Unread,
}

impl Sent {
    /// The event that brings the UI up to `m`: a change, or an answer alone when only the count
    /// of actions taken changed; `None` when nothing did. The first always comes, with a splice of
    /// each list even for none, and the detail, the logs and the folders even when there are none:
    /// it tells the UI the run has opened, and what it starts at.
    fn change(&mut self, m: &Review) -> Option<Event> {
        let rows = entry_views(m);
        let files = file_views(m);
        if !m.still_shows(self.shows) {
            self.finding = SHOWN.fetch_add(1, Ordering::Relaxed) + 1;
        }
        self.shows = m.focus().map(|i| m.finding(i).id);
        let summary = summary(
            m,
            rows.len(),
            files.len(),
            self.answered,
            self.open_follows,
            self.saving,
            self.finding,
        );
        let detail = m.detail();
        let logs = file_logs(m);
        let folders: Vec<FolderView> = self
            .shelf
            .iter()
            .map(|f| FolderView::of(f, &m.run))
            .collect();
        let first = self.summary.is_none();
        let row_splice = splice(&self.rows, &rows).or_else(|| first.then(Splice::default));
        let file_splice = splice(&self.files, &files).or_else(|| first.then(Splice::default));
        let detail_now = (first || detail != self.detail).then(|| detail.clone());
        let logs_now = (first || logs != self.logs).then(|| logs.clone());
        let folders_now = (first || folders != self.folders).then(|| folders.clone());
        // Nothing else to send, and the summary as last sent once its count is set aside: either an
        // action's count alone changed, said as an answer alone, or nothing did. The count is kept
        // as sent either way.
        if row_splice.is_none()
            && file_splice.is_none()
            && detail_now.is_none()
            && logs_now.is_none()
            && folders_now.is_none()
            && let Some(last) = &mut self.summary
        {
            let told = std::mem::replace(&mut last.answered, summary.answered);
            if *last == summary {
                return (told != summary.answered).then_some(Event::Answered {
                    answered: summary.answered,
                });
            }
        }
        self.rows = rows;
        self.files = files;
        self.summary = Some(summary.clone());
        self.detail = detail;
        self.logs = logs;
        self.folders = folders;
        Some(Event::Changed {
            rows: row_splice,
            summary,
            detail: detail_now,
            files: file_splice,
            logs: logs_now,
            folders: folders_now,
        })
    }

    /// The show folders as the store gives them now. A read that fails leaves the list as it
    /// was, empty if no read has succeeded yet, and says nothing: the list only offers views to
    /// open, and review goes on without it.
    fn read(&mut self, folders: rusqlite::Result<Vec<ShowFolder>>) {
        if let Ok(folders) = folders {
            self.shelf = folders;
        }
    }

    /// Read the folders again after an input that moves them ([`moves_folders`]), `decision`
    /// when it is a decision's write. The read takes every run's files and a count for each
    /// folder, on the thread the next action waits for: with one waiting already, a decision's
    /// write leaves it to `serve`, which reads once the queue is empty, so a run of decisions
    /// (a held key, a UI catching up) reads the folders once, not once each. Any other input
    /// reads at once, as a decision's does with no action waiting, and its change says the count.
    fn moved(&mut self, decision: bool, runner: &Runner<Msg>) {
        if decision && self.behind {
            self.shelf_is = Shelf::Unread;
        } else {
            self.read(runner.show_folders());
            self.shelf_is = Shelf::Read;
        }
    }

    /// Tell `emit` what [`Sent::change`] finds, if it finds anything, `next` being the effects
    /// still to run after it: the summary says whether a player's Open is among them, and whether a
    /// write is. A seek in the open file or a close is no Open: it waits on no file to open. A
    /// change that differs from the last in either alone is a change all the same, so the one after
    /// says that none follows. So is a true `open_follows` after a player's Open went out
    /// (`emitted`), as a UI reads the Open as clearing it.
    fn publish<'a>(
        &mut self,
        m: &Review,
        next: impl IntoIterator<Item = &'a Effect>,
        emit: &mut dyn FnMut(Event),
    ) {
        (self.open_follows, self.saving) = (false, false);
        for effect in next {
            match effect {
                Effect::Player(PlayerCommand::Open { .. }) => self.open_follows = true,
                Effect::Task(Task::Write { .. }) => self.saving = true,
                _ => {}
            }
        }
        if let Some(event) = self.change(m) {
            emit(event);
        }
    }

    /// Note that `command` went to the UI. The bridge counts a player's Open as using up
    /// `open_follows`, so the summary last sent must say false too, or a later true, from any
    /// step's Open, would be taken for no change and never reach it.
    fn emitted(&mut self, command: &PlayerCommand) {
        if matches!(command, PlayerCommand::Open { .. })
            && let Some(last) = &mut self.summary
        {
            last.open_follows = false;
        }
    }
}

/// What the UI's player says of a [`PlayerCommand`] it ran, or later of a file it had said was
/// open ([`Session::report`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlayerReport {
    Opened(Result<player::Opened, PlayerError>),
    Played(Result<PlayState, PlayerError>),
    Closed(Result<(), PlayerError>),
    Failed(PlayerError),
}

/// What the core thread takes: an input for `update`, from the UI or a job; or the stop that
/// [`Session::close`] queues.
#[allow(clippy::large_enum_variant)] // as `Input`, which it carries: a read-back is rare
enum Msg {
    Input(Input),
    Stop,
}

impl From<Input> for Msg {
    fn from(input: Input) -> Msg {
        Msg::Input(input)
    }
}

/// What the event channel carries: an event, or [`Session::close`]'s end marker.
#[allow(clippy::large_enum_variant)] // as `Event`, which it carries
enum Item {
    Event(Event),
    End,
}

/// The receiving end of the stream, and whether it is over.
struct Stream {
    items: Receiver<Item>,
    over: bool,
}

/// What [`Session::close`] knows of the core thread without waiting on it: only that thread holds
/// the `Review`, and it can be stuck in a task. Neither holds the lock across slow work.
#[derive(Default)]
struct Shared {
    /// `close` has run: no effect runs after it, and the session's end is its.
    closed: bool,
    /// A job runs or is starting, or review would end its groups anyway: `close` ends them.
    job: bool,
    /// What `close` says of the jobs ([`Review::outro`]), as of the last step the core thread
    /// finished: what the jobs said since, queued behind a task the thread is stuck in, or a job
    /// the step under way is starting, is not in it.
    outro: Vec<String>,
    /// The cancel flag of the job the runner last started ([`Runner::job_cancel`]), which `close`
    /// sets: ending the groups stops a job's processes, and a job with none (a scan through an
    /// LLM server, or whisper in this process) would go on calling the server and writing to the
    /// store for as long as the process lives. Setting the flag of a job that has ended does
    /// nothing.
    cancel: Option<Arc<AtomicBool>>,
}

impl Shared {
    /// `close`'s part under the lock: whether this is the first `close`, whether a job runs or is
    /// starting (for a later `close`, whether one did for the first), and the outro to end with.
    /// The job it knows of is told to stop.
    fn close(&mut self) -> (bool, bool, Vec<String>) {
        let first = !std::mem::replace(&mut self.closed, true);
        if let Some(cancel) = &self.cancel {
            cancel.store(true, Ordering::Release);
        }
        (first, self.job, std::mem::take(&mut self.outro))
    }
}

/// Give `close` the cancel flag of the job the runner last started (`cancel`), once the task that
/// starts one has run. A `close` that ran while the task did found no flag to set: the job is told
/// to stop here.
fn share_cancel(cancel: Option<Arc<AtomicBool>>, shared: &Mutex<Shared>) {
    let mut shared = lock(shared);
    if shared.closed
        && let Some(cancel) = &cancel
    {
        cancel.store(true, Ordering::Release);
    }
    shared.cancel = cancel;
}

/// `shared`, locked. A panic while it was held left it whole: each change is one assignment.
fn lock(shared: &Mutex<Shared>) -> MutexGuard<'_, Shared> {
    shared.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What a session says that opens once the process's groups have ended: no job of its could start.
const GROUPS_ENDED: &str =
    "a review in this process stopped a job, or failed, so no other can open here";

/// One run under review, for a UI on any thread. `Send + Sync`: `next_event` blocks, so a UI calls
/// it from a thread of its own, and the others from wherever it likes. One per process at a time:
/// once one has ended the groups (it stopped a job, or failed), [`group::end`] has stopped new
/// process groups for the life of the process, and a session opened after that ends at once.
pub struct Session {
    inputs: Sender<Msg>,
    /// `close`'s way onto the stream. It also means the channel never disconnects, not even once
    /// the core thread has gone, so a `recv` alone would wait forever after [`Event::Ended`]:
    /// `Stream::over` is what ends the stream.
    events: Sender<Item>,
    stream: Mutex<Stream>,
    shared: Arc<Mutex<Shared>>,
}

/// What the core thread serves: all it needs, once the slow part of opening is done.
struct Opened {
    store: Store,
    state: PathBuf,
    review: Review,
}

/// `selector`'s view of `store` as a review ready to serve, with no file notes yet: no file is
/// checked here, as a check of a file on a dead share never answers. Review asks for the notes once
/// it is served and its view shown ([`update::first_effects`]), and they come from a lane of their
/// own.
fn opened(
    store: Store,
    state: PathBuf,
    selector: &[String],
    karaoke: bool,
) -> anyhow::Result<Opened> {
    let mut review = match Selector::parse(selector)? {
        Selector::NewestFolders => {
            // Bare launch opens the newest scan that actually recorded checks, skipping any
            // legacy 0-check scan rows, and stays open on an empty model when none exist.
            let mut found = None;
            for scan in store.scans_newest_first()? {
                if store.scan_has_checks(scan.id)? {
                    found = Some(store.folders_view(&scan)?);
                    break;
                }
            }
            match found {
                Some(run) => Review::new(run, HashMap::new()),
                None => Review::empty(),
            }
        }
        other => Review::new(store.view(&other)?, HashMap::new()),
    };
    review.karaoke = karaoke;
    Ok(Opened {
        store,
        state,
        review,
    })
}

impl Session {
    /// Open the view `selector` names (`[run | paths…]`, as `subcheck review` takes it) in the
    /// process's store. Returns at once and cannot fail: what goes wrong opening it is
    /// [`Event::Ended`], as is opening in a process whose groups an earlier session ended; actions
    /// sent before then wait their turn. `karaoke`: its apply re-spaces per-letter karaoke, as
    /// `apply --karaoke` does.
    pub fn open(selector: Vec<String>, karaoke: bool) -> Session {
        Session::start(move || {
            let state = store::state_dir()?;
            let store = Store::open()?;
            opened(store, state, &selector, karaoke)
        })
    }

    /// The session over what `open` makes, on the core thread. `Session::open` reads the
    /// environment and the state directory there, so this is the seam a test comes in by, with a
    /// store and a review of its own.
    fn start(open: impl FnOnce() -> anyhow::Result<Opened> + Send + 'static) -> Session {
        Session::start_with(open, |runner| runner)
    }

    /// [`Session::start`], with `fit` done to the runner before review is served: the seam a
    /// test's disk checks come in by.
    fn start_with(
        open: impl FnOnce() -> anyhow::Result<Opened> + Send + 'static,
        fit: impl FnOnce(Runner<Msg>) -> Runner<Msg> + Send + 'static,
    ) -> Session {
        let (inputs, queue) = mpsc::channel();
        let (events, items) = mpsc::channel();
        let shared = Arc::new(Mutex::new(Shared::default()));
        let session = Session {
            inputs: inputs.clone(),
            events: events.clone(),
            stream: Mutex::new(Stream { items, over: false }),
            shared: Arc::clone(&shared),
        };
        // Its jobs would wait for good to start a group: it ends before it opens anything.
        if group::ended() {
            let _ = events.send(Item::Event(Event::Ended {
                fatal: Some(GROUPS_ENDED.into()),
                outro: Vec::new(),
            }));
            return session;
        }
        let on_thread = events.clone();
        let spawned = std::thread::Builder::new()
            .name("review".into())
            .spawn(move || {
                // What `core` catches has a review to say more from. This is the rest: `open`
                // panicking, say. The stream must end whatever happens here: for a UI that never
                // calls `close`, nothing else ends it.
                let last = panic::catch_unwind(AssertUnwindSafe(|| {
                    core(open, fit, &queue, inputs, &on_thread, &shared)
                }))
                .unwrap_or_else(|panic| {
                    Some(Event::Ended {
                        fatal: Some(panicked(panic.as_ref())),
                        outro: Vec::new(),
                    })
                });
                if let Some(last) = last {
                    let _ = on_thread.send(Item::Event(last));
                }
            });
        if let Err(e) = spawned {
            let _ = events.send(Item::Event(Event::Ended {
                fatal: Some(format!("starting review's thread: {e}")),
                outro: Vec::new(),
            }));
        }
        session
    }

    /// Queue `action` and return. After the end it goes nowhere.
    pub fn send(&self, action: Action) {
        let _ = self.inputs.send(Msg::Input(Input::Action(action)));
    }

    /// Say how the player's last command went, as `update` hears it from a player of its own.
    pub fn report(&self, report: PlayerReport) {
        let input = match report {
            PlayerReport::Opened(result) => Input::Opened(result),
            PlayerReport::Played(result) => Input::Played(result),
            PlayerReport::Closed(result) => Input::Closed(result),
            PlayerReport::Failed(error) => Input::PlayerFailed(error),
        };
        let _ = self.inputs.send(Msg::Input(input));
    }

    /// The next event, waiting for one; `None` once the session is over, every time and at once:
    /// after [`Event::Ended`], which [`Session::close`] puts after what was queued before it.
    pub fn next_event(&self) -> Option<Event> {
        let mut stream = self.stream.lock().unwrap_or_else(PoisonError::into_inner);
        if stream.over {
            return None;
        }
        let event = match stream.items.recv() {
            Ok(Item::Event(event)) => Some(event),
            // `self.events` keeps the channel open, so only the marker gets here.
            Ok(Item::End) | Err(_) => None,
        };
        stream.over = matches!(event, None | Some(Event::Ended { .. }));
        event
    }

    /// End the stream and stop the core thread when it can next be stopped; nothing the core
    /// thread was to do runs after this, a job's start among it. This never waits for the core
    /// thread, which can be stuck in a task on a stalled mount: with no job running or starting,
    /// and review not failed, it returns at once. Otherwise it first tells the job to stop (its
    /// cancel flag, which a job with no process of its own, a scan through an LLM server, stops
    /// by, between chunks), then ends the process groups
    /// ([`group::end`]), so that a process that exits at once leaves none running, and that can
    /// wait, for a start stuck in exec or a file to remove on a stalled mount. Its own
    /// [`Event::Ended`] ends the stream, with the outro, which says how to finish a job it stopped,
    /// and with no `fatal`, whatever the groups ended for; unless review, ending by itself as this
    /// ran, put its own `Ended` on the stream first, which can carry review's `fatal`. A later
    /// call writes nothing, and returns once the groups the first is ending have ended, at once
    /// when the first ended none; letting the session go after a `close` returns at once. The
    /// core thread, if still stuck, ends with the process.
    pub fn close(&self) {
        // The core thread checks `closed` under the same lock before it starts a job, and marks
        // the job first: either it sees `closed` and starts nothing, or this sees the job.
        let (first, job, outro) = lock(&self.shared).close();
        // A later `close` too, so that it keeps the promise: `group::end` runs once, and a second
        // call returns once the first's is done, even one that panicked.
        if job {
            group::end();
        }
        // Only the first `close` writes to the stream: a later one's marker, from another thread,
        // could come before the first's `Ended` and end the stream there, without the outro that
        // says how to finish the job.
        if !first {
            return;
        }
        // Sends alone: `next_event` holds `stream`'s lock while it waits, so taking it here would
        // wait for the very event this ends.
        let _ = self
            .events
            .send(Item::Event(Event::Ended { fatal: None, outro }));
        let _ = self.events.send(Item::End);
        let _ = self.inputs.send(Msg::Stop);
    }
}

impl Drop for Session {
    /// A session let go of ends as a closed one does: the runner keeps the queue open, so the core
    /// thread would otherwise wait on it for good, with any job it started left running. After a
    /// `close`, it returns at once: that `close` ends the groups, and letting go, on whichever
    /// thread does it, must not wait for them on a stalled mount.
    fn drop(&mut self) {
        if lock(&self.shared).closed {
            return;
        }
        self.close();
    }
}

/// One run under review with no thread of its own, for a browser's worker, which has one thread for
/// everything: review moves when it is handed something ([`Turns::take`]), and what it says comes
/// back at once, the same events in the same order as a [`Session`]'s. Its scans run in a
/// [`Page`], and its applies before `take` returns.
pub struct Turns {
    review: Review,
    runner: Runner<Msg>,
    sent: Sent,
    queue: Receiver<Msg>,
    shared: Mutex<Shared>,
    over: bool,
}

impl Turns {
    /// Open the view `selector` names in `store`, with its first events, as [`Session::open`]
    /// does in the process's.
    pub fn open(
        store: Store,
        state: PathBuf,
        selector: &[String],
        karaoke: bool,
        page: Rc<dyn Page>,
    ) -> anyhow::Result<(Turns, Vec<Event>)> {
        let Opened {
            store,
            state,
            review,
        } = opened(store, state, selector, karaoke)?;
        let (inputs, queue) = mpsc::channel();
        let mut turns = Turns {
            review,
            runner: Runner::new(store, state, inputs).on_page(page),
            sent: Sent::default(),
            queue,
            shared: Mutex::default(),
            over: false,
        };
        let mut events = Vec::new();
        begin(
            &mut turns.review,
            &mut turns.runner,
            &mut turns.sent,
            &mut |event| events.push(event),
            &turns.shared,
        );
        events.extend(turns.take(None));
        Ok((turns, events))
    }

    /// Take `action`, when there is one, then everything the jobs have sent since, and say what
    /// changed. After [`Event::Ended`] it takes nothing.
    pub fn take(&mut self, action: Option<Action>) -> Vec<Event> {
        let mut events = Vec::new();
        let mut next = action.map(Input::Action);
        while !self.over {
            let input = match next.take() {
                Some(input) => input,
                None => match self.queue.try_recv() {
                    Ok(Msg::Input(input)) => input,
                    Ok(Msg::Stop) | Err(_) => break,
                },
            };
            step(
                &mut self.review,
                &mut self.runner,
                &mut self.sent,
                input,
                &mut |event| events.push(event),
                &self.shared,
            );
            if self.review.should_quit {
                self.over = true;
                self.stop_job();
                let fatal = self.review.fatal.take();
                let outro = self.review.outro();
                events.push(Event::Ended { fatal, outro });
            }
        }
        events
    }

    /// Review as it is, for the words a UI in this process makes of it.
    pub fn review(&self) -> &Review {
        &self.review
    }

    /// The store review writes through, for what is done to it between turns: its export, and an
    /// import, after which review is opened anew.
    pub fn store(&mut self) -> &mut Store {
        self.runner.store()
    }

    /// Tells the job under way to stop, since nothing hears it from here on: it would otherwise
    /// ask the LLM for every chunk left.
    fn stop_job(&self) {
        if let Some(cancel) = self.runner.job_cancel() {
            cancel.store(true, Ordering::Release);
        }
    }
}

impl Drop for Turns {
    fn drop(&mut self) {
        self.stop_job();
    }
}

/// What a panic becomes, for [`Event::Ended`].
fn panicked(panic: &(dyn std::any::Any + Send)) -> String {
    format!("review panicked: {}", panic_text(panic))
}

/// The core thread: open, serve with the runner as `fit` leaves it, and end; returns the last
/// event. None once `close` has run while review was served, as `close`'s own is then the
/// stream's end; an open that fails returns its end all the same, which no one reads after a
/// `close`.
fn core(
    open: impl FnOnce() -> anyhow::Result<Opened>,
    fit: impl FnOnce(Runner<Msg>) -> Runner<Msg>,
    queue: &Receiver<Msg>,
    inputs: Sender<Msg>,
    events: &Sender<Item>,
    shared: &Mutex<Shared>,
) -> Option<Event> {
    let Opened {
        store,
        state,
        mut review,
    } = match open() {
        Ok(opened) => opened,
        Err(e) => {
            return Some(Event::Ended {
                fatal: Some(format!("{e:#}")),
                outro: Vec::new(),
            });
        }
    };
    let mut runner = fit(Runner::new(store, state, inputs));
    let served = panic::catch_unwind(AssertUnwindSafe(|| {
        serve(&mut review, &mut runner, queue, events, shared);
    }));
    let crash = served.err().map(|panic| panicked(panic.as_ref()));
    // However review stopped being served, nothing hears its job from here on: the job is told to
    // stop, before the groups end, which takes its processes but not its thread. A job with no
    // process, a scan through an LLM server, would otherwise call it for every chunk left.
    if let Some(cancel) = runner.job_cancel() {
        cancel.store(true, Ordering::Release);
    }
    // `close` has ended the groups if a job ran, and no job started after it.
    if lock(shared).closed {
        return None;
    }
    // As the terminal's UI ends, on every way out: a job left running would outlive the process,
    // its mkvmerge or LLM calls being process groups of their own. `crash` decides the outro
    // alone, as there ([`Review::ending`]): were a panic in the loop to end the groups, the panic
    // tests run in-process would reach `group::end`, and under `cargo test` every later test that
    // starts a group would then wait forever.
    let ending = review.ending(crash.is_some());
    if ending.groups {
        group::end();
    }
    let fatal = crash.or_else(|| review.fatal.take());
    // After a panic, the outro is caught on its own: should it panic too, the outer catch would
    // report that one, and the first panic's text is the one that says what went wrong. A clean
    // end's is left to the outer catch, which reports its panic as fatal.
    let outro = if !ending.outro {
        Vec::new()
    } else if fatal.is_none() {
        review.outro()
    } else {
        panic::catch_unwind(AssertUnwindSafe(|| review.outro())).unwrap_or_default()
    };
    Some(Event::Ended { fatal, outro })
}

/// Publish the opening state, then ask for what review asks as a view opens, its files' notes
/// ([`update::first_effects`]), then take each input until `update` quits or the UI stops it. The
/// view shows before its files are checked: on a dead share their check never answers. The show
/// folders a decision's write left unread ([`Sent::moved`]) are read when no input waits.
fn serve(
    review: &mut Review,
    runner: &mut Runner<Msg>,
    queue: &Receiver<Msg>,
    events: &Sender<Item>,
    shared: &Mutex<Shared>,
) {
    let mut sent = Sent::default();
    let mut emit = |event| {
        let _ = events.send(Item::Event(event));
    };
    // The record as it opens is `Shared::default()`'s: no job, and no outro yet.
    begin(review, runner, &mut sent, &mut emit, shared);
    // The message after the one a step takes, when it was waiting already: looked for so that the
    // step knows whether it is behind ([`Sent::moved`]), and taken next.
    let mut waiting: Option<Msg> = None;
    while !review.should_quit {
        // The runner holds a sender, so `recv` cannot fail while this runs.
        let Some(Msg::Input(input)) = waiting.take().or_else(|| queue.recv().ok()) else {
            break;
        };
        waiting = queue.try_recv().ok();
        // A check's answer or a job's word that waits holds no key of the user's up, and comes at
        // a time of its own: only an action counts, so that one action alone is always answered
        // by the same changes.
        sent.behind = matches!(waiting, Some(Msg::Input(Input::Action(_))));
        step(review, runner, &mut sent, input, &mut emit, shared);
        // What `close` left queued is dropped.
        if note(review, shared) {
            break;
        }
        // The folders a decision left unread, now that nothing waits: a change of their own.
        if sent.shelf_is == Shelf::Unread {
            waiting = waiting.or_else(|| queue.try_recv().ok());
            if waiting.is_none() {
                sent.moved(false, runner);
                sent.publish(review, &[], &mut emit);
            }
        }
    }
}

/// The opening state said, then what review asks as a view opens.
fn begin(
    review: &mut Review,
    runner: &mut Runner<Msg>,
    sent: &mut Sent,
    emit: &mut dyn FnMut(Event),
    shared: &Mutex<Shared>,
) {
    sent.read(runner.show_folders());
    sent.publish(review, &[], emit);
    let first = update::first_effects(review);
    run_effects(review, runner, sent, first, emit, shared);
}

/// `review` as `close` needs it after a step ([`Review::ending`]): whether ending now would end
/// the groups, and the outro. Whether `close` has run.
fn note(review: &Review, shared: &Mutex<Shared>) -> bool {
    let ending = review.ending(false);
    // An outro that panics, which only the end needs, must not end review in the middle: the
    // record keeps none, and the end makes it again, where its panic is reported.
    let outro = if ending.outro {
        panic::catch_unwind(AssertUnwindSafe(|| review.outro())).unwrap_or_default()
    } else {
        Vec::new()
    };
    let mut shared = lock(shared);
    // Once closed, the record stays as the first `close` read it: a later `close` ends the groups
    // by it, and must end none the first left alone, as when review says a job runs whose start
    // `close` stopped.
    if !shared.closed {
        shared.job = ending.groups;
        shared.outro = outro;
    }
    shared.closed
}

/// Whether `effect` may run: none after `close`. A job's start is marked under the lock that
/// `close` takes, before the job starts, so that `close` ends its groups.
fn may_run(effect: &Effect, shared: &Mutex<Shared>) -> bool {
    let mut shared = lock(shared);
    if shared.closed {
        return false;
    }
    if matches!(effect, Effect::Task(task) if starts_job(task)) {
        shared.job = true;
    }
    true
}

/// Whether `task` starts a job when it runs.
fn starts_job(task: &Task) -> bool {
    matches!(
        task,
        Task::StartApply { .. }
            | Task::StartApplyTarget { .. }
            | Task::Recheck { .. }
            | Task::StartScan(_)
    )
}

/// Whether the show folders are read again after `input`: a decision written, whose finding a
/// folder's count holds; a prepared scan opening or cleaning up; a prepared apply target switching
/// views; a check or an apply ended, or another view taken, after which what another process
/// recorded since shows too. After a decision's write the read may wait for the queue to empty
/// ([`Sent::moved`]).
fn moves_folders(input: &Input) -> bool {
    matches!(
        input,
        Input::Written { result: Ok(_), .. }
            | Input::ScanPrepared(_)
            | Input::ScanEnded(_)
            | Input::ApplyPrepared(
                update::ApplyPrepared::Run { .. } | update::ApplyPrepared::NoAcceptedFixes(_)
            )
            | Input::ApplyEnded(_)
            | Input::Switched { result: Ok(_), .. }
    )
}

/// Whether `input` is the write of a decision the user took: of the inputs that move the folders,
/// the one that comes as often as a key repeats, and changes a count alone. Not the write of a
/// decision a scan's new finding inherits, which is said in the one change that shows the finding.
fn is_decision(input: &Input) -> bool {
    matches!(input, Input::Written { purpose, .. } if !matches!(purpose, WriteFor::Inherit { .. }))
}

/// One input: through `update`, the change published before any effect runs, so that a UI shows
/// what is about to happen before it does ("opening E02…" while its file is checked); then each
/// effect ([`run_effects`]).
fn step(
    review: &mut Review,
    runner: &mut Runner<Msg>,
    sent: &mut Sent,
    input: Input,
    emit: &mut dyn FnMut(Event),
    shared: &Mutex<Shared>,
) {
    // Counted before the event this step publishes, which then always comes and says it: the UI's
    // answer to the action, alone when nothing else it shows changed.
    if matches!(input, Input::Action(_)) {
        sent.answered += 1;
    }
    let (moved, decision) = (moves_folders(&input), is_decision(&input));
    let effects = update::update(review, input, Timestamp::now());
    if moved {
        sent.moved(decision, runner);
    }
    sent.publish(review, &effects, emit);
    run_effects(review, runner, sent, effects, emit, shared);
}

/// Whether any queued effect writes an inherited decision from a read-back.
fn has_pending_inherit(effects: &VecDeque<Effect>) -> bool {
    effects.iter().any(|effect| {
        matches!(
            effect,
            Effect::Task(Task::Write {
                purpose: WriteFor::Inherit { .. },
                ..
            })
        )
    })
}

/// `effects` in turn, and those each leads to; none once `close` has run. A task's result goes
/// back through `update` and is published in turn. A disk check's comes later instead, on the
/// queue as an input of its own, from the lane the runner hands it to: a check stuck on a dead
/// share holds no action after it, and `close` never waits for a lane. A player command goes to
/// the UI, whose reply comes later as an input of its own.
fn run_effects(
    review: &mut Review,
    runner: &mut Runner<Msg>,
    sent: &mut Sent,
    effects: Vec<Effect>,
    emit: &mut dyn FnMut(Event),
    shared: &Mutex<Shared>,
) {
    let mut effects: VecDeque<Effect> = effects.into();
    while let Some(effect) = effects.pop_front() {
        if !may_run(&effect, shared) {
            return;
        }
        match effect {
            Effect::Task(task) => {
                let started = starts_job(&task);
                let result = runner.run(task);
                if started {
                    share_cancel(runner.job_cancel(), shared);
                }
                let Some(result) = result else {
                    continue;
                };
                let (moved, decision) = (moves_folders(&result), is_decision(&result));
                effects.extend(update::update(review, result, Timestamp::now()));
                if moved {
                    sent.moved(decision, runner);
                }
                // Hold publish while a read-back's inherited write is queued so the UI never
                // flashes refreshed rows as Pending with `saving: true` before inheritance lands.
                if !has_pending_inherit(&effects) {
                    sent.publish(review, &effects, emit);
                }
            }
            Effect::Player(command) => {
                sent.emitted(&command);
                emit(Event::Player(command));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::collections::HashMap;
    use std::fs::OpenOptions;
    use std::os::unix::fs::OpenOptionsExt;
    use std::os::unix::process::ExitStatusExt;
    use std::path::Path;
    use std::process::{Child, Command, Stdio};
    use std::sync::TryLockError;
    use std::time::{Duration, Instant};

    use rustix::process::{Resource, Rlimit, setrlimit};

    use crate::apply;
    use crate::list::Filter;
    use crate::llm::wire::{NoAnswer, Request, Response};
    use crate::player::{How, Moment, Playback};
    use crate::review::checks::{self, Stat, ViewOf};
    use crate::review::jobs::{self, JobEnd};
    use crate::review::model::tests_support::{self, finding, many, sample, with_timing};
    use crate::review::model::{Mark, Row, UndoRecord};
    use crate::review::progress::{ApplyAt, Counts, Scan};
    use crate::review::status::{Asked, Failure, Refusal};
    use crate::review::update::tests_support::{FIXED, TYPO, decide_as, now, saved, taken};
    use crate::scan;
    use crate::store::{
        Attempt, CheckedWith, Decision, FileRecord, Finding, Made, Record, Run, RunHeader, ScanRow,
    };

    fn act(m: &mut Review, action: Action) -> Vec<Effect> {
        update::update(m, Input::Action(action), now())
    }

    /// The message once `findings` findings are accepted, none of them reworded, none kept.
    fn accepted(findings: usize) -> Status {
        Status::Decided {
            state: State::Accepted,
            findings,
            replaced: 0,
            kept: None,
        }
    }

    /// The message as `Play` asks to open E01's first finding.
    fn opening_e01() -> Status {
        Status::Opening {
            label: "E01".into(),
            at_ms: 165_060,
            play: false,
        }
    }

    /// `sent` up to `m`, what it says of the rows, and the summary; an event must be due.
    fn changed(sent: &mut Sent, m: &Review) -> (Option<Splice>, Summary) {
        match sent.change(m) {
            Some(Event::Changed { rows, summary, .. }) => (rows, summary),
            other => panic!("expected a change: {other:?}"),
        }
    }

    /// `m` and what has been told of it so far.
    fn told(m: &Review) -> Sent {
        let mut sent = Sent::default();
        sent.change(m);
        sent
    }

    /// Whether the details still show the finding they did once `change` is done to `m`, by what a
    /// UI is told.
    fn stays(m: &mut Review, change: impl FnOnce(&mut Review)) -> bool {
        let mut sent = told(m);
        let was = sent.finding;
        change(m);
        sent.change(m);
        sent.finding == was
    }

    fn select(key: EntryKey) -> impl FnOnce(&mut Review) {
        move |m| {
            act(m, Action::Select(key));
        }
    }

    /// Of each move in the timing row of findings 11, 12 and 13, a fix for each episode, whether
    /// the finding stays.
    #[test]
    fn a_timing_row_shows_its_first_members_finding_and_another_members_is_another() {
        let mut m = with_timing();
        let row = EntryKey::Row(vec![11, 12, 13]);
        let at = m.resolve(&row).unwrap();
        m.expanded.insert(at.row());
        act(&mut m, Action::Select(row.clone()));
        let mut moves = |to: [EntryKey; 6]| to.map(|key| stays(&mut m, select(key)));
        let member = EntryKey::Member;
        assert_eq!(
            moves([
                member(11),
                row.clone(),
                member(12),
                row.clone(),
                member(13),
                member(12),
            ]),
            [true, true, false, false, false, false]
        );
    }

    #[test]
    fn a_row_shows_the_finding_of_the_first_member_that_the_filter_does() {
        let mut m = with_timing();
        let row = EntryKey::Row(vec![11, 12, 13]);
        let at = m.resolve(&row).unwrap();
        m.expanded.insert(at.row());
        decide_as(&mut m, &[11], State::Accepted, None);
        act(&mut m, Action::Select(row.clone()));
        let filter = |filter| {
            move |m: &mut Review| {
                act(m, Action::SetFilter(filter));
            }
        };
        // The row's key is the same with the filter and without.
        assert!(!stays(&mut m, filter(Filter::Only(State::Pending))));
        assert_eq!(m.selected_key(), Some(row.clone()));
        assert!(stays(&mut m, select(EntryKey::Member(12))));
        assert!(stays(&mut m, select(row.clone())));
        assert!(!stays(&mut m, select(EntryKey::Member(13))));
        assert!(!stays(&mut m, select(row)));
        assert!(!stays(&mut m, filter(Filter::All)));
    }

    #[test]
    fn a_finding_that_joins_a_row_at_its_front_is_the_one_shown_and_one_after_it_is_not() {
        for (joins, same) in [(1, false), (3, true)] {
            let mut run = tests_support::run();
            let whole = run.clone();
            run.findings
                .retain(|f| f.file != tests_support::path(joins));
            let mut m = Review::new(run, HashMap::new());
            m.selected = m
                .entries()
                .iter()
                .position(|&e| m.finding(m.targets(e)[0]).original == TYPO)
                .unwrap();
            let theirs = whole.findings.into_iter();
            let theirs = theirs.filter(|f| f.file == tests_support::path(joins));
            let view = tests_support::read_back(&m, joins, theirs.collect());
            let joined = stays(&mut m, |m| {
                m.refresh(&tests_support::path(joins), view);
            });
            assert_eq!(m.selected_key(), Some(EntryKey::Row(vec![1, 2, 4])));
            assert_eq!(joined, same, "E0{joins}");
        }
    }

    #[test]
    fn a_finding_checked_again_is_the_same_and_the_one_selected_as_it_goes_is_not() {
        let mut m = sample();
        let (lyric, snacks) = (m.finding(1).clone(), m.finding(2).clone());
        let check = |ids: [Option<u64>; 2]| {
            let findings = [&lyric, &snacks].into_iter().zip(ids);
            let findings = findings.filter_map(|(f, id)| {
                Some(Finding {
                    id: id?,
                    ..f.clone()
                })
            });
            let view = Run {
                files: vec![tests_support::file(2)],
                findings: findings.collect(),
                ..Run::default()
            };
            |m: &mut Review| {
                m.refresh(&tests_support::path(2), view);
            }
        };
        act(&mut m, Action::Select(EntryKey::Row(vec![3])));
        assert!(stays(&mut m, check([Some(6), Some(7)])));
        assert!(stays(&mut m, check([Some(8), Some(9)])));
        assert_eq!(m.selected_key(), Some(EntryKey::Row(vec![9])));
        assert!(!stays(&mut m, check([Some(10), None])));
        assert_eq!(m.selected_key(), Some(EntryKey::Row(vec![1, 10, 4])));
        assert!(stays(&mut m, check([None, None])), "E01's stays the first");
    }

    #[test]
    fn a_view_opened_after_another_gives_its_finding_another_number() {
        let m = sample();
        assert_ne!(told(&m).finding, told(&m).finding);
    }

    #[test]
    fn the_first_event_is_a_splice_from_an_empty_list() {
        let m = sample();
        let (rows, summary) = changed(&mut Sent::default(), &m);
        let rows = rows.unwrap();
        assert_eq!((rows.at, rows.removed, rows.inserted.len()), (0, 0, 2));
        assert_eq!(rows.inserted, entry_views(&m));
        assert_eq!(
            summary,
            Summary {
                has_review: true,
                title: "run 2026-10-17T04-39-18".into(),
                selected: Some(0),
                status: None,
                pending: 4,
                accepted: 0,
                rejected: 0,
                apply_files: 0,
                apply_already: 0,
                busy: false,
                filter: Filter::All,
                pane: Pane::Findings,
                edit: None,
                can_preview_line_break: false,
                line_break_preview: None,
                question: None,
                job: None,
                waiting: None,
                file_selected: Some(0),
                spent: Spent::default(),
                of_paths: false,
                view_paths: Vec::new(),
                last_find: None,
                answered: 0,
                finding: summary.finding,
                stamping: false,
                open_follows: false,
                saving: false,
                video_open: false,
                video_row: None,
                held: false,
                wake: None,
            }
        );
    }

    #[test]
    fn a_run_with_no_findings_still_opens_with_a_splice_and_selects_nothing() {
        let run = Run {
            name: "r".into(),
            ..Run::default()
        };
        let m = Review::new(run, HashMap::new());
        let mut sent = Sent::default();
        let (rows, summary) = changed(&mut sent, &m);
        assert_eq!(rows, Some(Splice::default()));
        assert_eq!(summary.selected, None);
        assert_eq!(summary.title, "run r");
        assert_eq!(sent.change(&m), None, "nothing since");
    }

    #[test]
    fn a_filter_that_shows_nothing_empties_the_list_and_selects_nothing() {
        let mut m = sample();
        let mut sent = told(&m);
        act(&mut m, Action::SetFilter(Filter::Only(State::Accepted)));
        let (rows, summary) = changed(&mut sent, &m);
        assert_eq!(
            rows,
            Some(Splice {
                at: 0,
                removed: 2,
                inserted: vec![],
            })
        );
        assert_eq!(summary.selected, None);
    }

    #[test]
    fn the_first_event_carries_the_files_the_detail_and_the_selected_files_logs() {
        let m = sample();
        let Some(Event::Changed {
            summary,
            detail,
            files,
            logs,
            ..
        }) = Sent::default().change(&m)
        else {
            panic!("no change");
        };
        let files = files.unwrap();
        assert_eq!((files.at, files.removed), (0, 0));
        let labels: Vec<&str> = files.inserted.iter().map(|f| f.label.as_str()).collect();
        assert_eq!(labels, ["E01", "E02", "E03"]);
        assert_eq!(
            files.inserted[1],
            FileView {
                path: tests_support::path(2),
                label: "E02".into(),
                stage: Stage::Done { findings: 2 },
                applying: None,
                lines: Some(400),
                timing_only: false,
            }
        );
        assert_eq!(summary.file_selected, Some(0));
        assert_eq!(detail, Some(m.detail()));
        assert_eq!(detail.flatten().unwrap().label, "E01");
        assert_eq!(
            logs,
            Some(Some(FileLogs {
                log: vec![
                    "400 lines, 1 finding".into(),
                    "    track 5 English Full: cues".into(),
                    "    track 6 English Signs: cues".into(),
                ],
                apply_log: vec![],
            }))
        );
        // A run with no files: each part says so, and nothing is selected in either list.
        let run = Run {
            name: "r".into(),
            ..Run::default()
        };
        let empty = Review::new(run, HashMap::new());
        let Some(Event::Changed {
            summary,
            detail,
            files,
            logs,
            ..
        }) = Sent::default().change(&empty)
        else {
            panic!("no change");
        };
        assert_eq!(files, Some(Splice::default()));
        assert_eq!((detail, logs), (Some(None), Some(None)));
        assert_eq!(summary.file_selected, None);
    }

    /// Two show folders as the store would give them: S1, with three to review, and S2.
    fn shelf() -> Vec<ShowFolder> {
        vec![
            ShowFolder {
                path: "/m/S1".into(),
                to_review: 3,
            },
            ShowFolder {
                path: "/m/S2".into(),
                to_review: 0,
            },
        ]
    }

    // The folders, whole, in the first event even when there are none, and again only when what
    // the store gives or which the view shows changes them.
    #[test]
    fn the_folders_come_whole_first_and_again_when_they_change() {
        let mut m = sample();
        let mut sent = Sent::default();
        let folders = |sent: &mut Sent, m: &Review| match sent.change(m) {
            Some(Event::Changed { folders, .. }) => folders,
            other => panic!("expected a change: {other:?}"),
        };
        assert_eq!(folders(&mut sent, &m), Some(vec![]));
        sent.read(Ok(shelf()));
        let s1 = |to_review, open| FolderView {
            path: "/m/S1".into(),
            name: "S1".into(),
            to_review,
            open,
        };
        let s2 = FolderView {
            path: "/m/S2".into(),
            name: "S2".into(),
            to_review: 0,
            open: false,
        };
        assert_eq!(folders(&mut sent, &m), Some(vec![s1(3, false), s2.clone()]));
        // The store read again: unchanged is no event; a read that fails keeps them.
        sent.read(Ok(shelf()));
        assert_eq!(sent.change(&m), None);
        sent.read(Err(rusqlite::Error::InvalidQuery));
        assert_eq!(sent.change(&m), None);
        // S1's view: S1 is open.
        m.run.of_paths = true;
        m.run.paths = vec!["/m/S1".into()];
        assert_eq!(folders(&mut sent, &m), Some(vec![s1(3, true), s2.clone()]));
        let mut fewer = shelf();
        fewer[0].to_review = 2;
        sent.read(Ok(fewer));
        assert_eq!(folders(&mut sent, &m), Some(vec![s1(2, true), s2]));
    }

    // Open when the view is of paths, one of them the folder or a path inside it: a folder's own
    // view, the newest run's folders, or a view of a file in it; a run's view is no folder's. A
    // folder whose name starts as this one's, or the folder above it, is another.
    #[test]
    fn a_folder_is_open_when_the_view_is_of_it_or_of_a_path_inside_it() {
        let s1 = &shelf()[0];
        let view = |of_paths: bool, paths: &[&str]| Run {
            of_paths,
            paths: paths.iter().map(PathBuf::from).collect(),
            ..Run::default()
        };
        let open = |view: &Run| FolderView::of(s1, view).open;
        assert!(open(&view(true, &["/m/S1"])));
        assert!(open(&view(true, &["/m/S2", "/m/S1/Specials"])));
        assert!(open(&view(true, &["/m/S1/E01.mkv"])));
        assert!(!open(&view(true, &["/m/S1 Season 2", "/m"])));
        assert!(!open(&view(false, &[])));
        assert!(!open(&view(false, &["/m/S1"])));
        assert_eq!(
            FolderView::of(s1, &view(false, &[])),
            FolderView {
                path: "/m/S1".into(),
                name: "S1".into(),
                to_review: 3,
                open: false,
            }
        );
    }

    // A paths view says so, and a run's view does not: what a UI's switch between the two is
    // called depends on it.
    #[test]
    fn the_summary_says_whether_the_view_is_of_paths() {
        let mut m = sample();
        let mut sent = Sent::default();
        assert!(!changed(&mut sent, &m).1.of_paths);
        m.run.of_paths = true;
        assert!(changed(&mut sent, &m).1.of_paths);
    }

    // Each input after which the folders are read again, and some after which they are not: a
    // write that failed, a view that could not be read, a file read back, a scan's step and an
    // action of the user's.
    #[test]
    fn the_folders_are_read_again_after_a_decision_a_jobs_end_or_another_view() {
        let written = |result| Input::Written {
            purpose: update::WriteFor::Undo { edit_gen: 0 },
            decisions: vec![],
            result,
        };
        let cases = [
            (written(Ok(vec![])), true),
            (written(Err("locked".into())), false),
            (Input::ScanPrepared(update::ScanPrepared::Cancelled), true),
            (Input::ScanEnded(JobEnd::Failed("no LLM".into())), true),
            (
                Input::ScanEnded(JobEnd::Cancelled(scan::Summary::default())),
                true,
            ),
            (
                Input::ApplyEnded(JobEnd::Done(apply::Summary::default())),
                true,
            ),
            (
                Input::ApplyEnded(JobEnd::Cancelled(apply::Summary::default())),
                true,
            ),
            (
                Input::Switched {
                    asked: 1,
                    result: Ok(Run::default()),
                },
                true,
            ),
            (
                Input::Switched {
                    asked: 1,
                    result: Err("disk I/O error".into()),
                },
                false,
            ),
            (
                Input::ReadBack {
                    path: tests_support::path(1),
                    view: Err("gone".into()),
                    layout_replacements: HashSet::new(),
                },
                false,
            ),
            (Input::Scan(scan::Event::Queued(vec![])), false),
            (Input::Action(Action::Dismiss), false),
        ];
        for (input, moves) in cases {
            assert_eq!(moves_folders(&input), moves, "{input:?}");
        }
    }

    #[test]
    fn the_summary_carries_what_the_views_llm_calls_used() {
        let mut m = sample();
        let mut sent = told(&m);
        m.run.spent.add(Some(&crate::llm::Usage {
            input_tokens: 1200,
            output_tokens: 40,
            cost_usd: Some(0.25),
            ..crate::llm::Usage::default()
        }));
        let (_, summary) = changed(&mut sent, &m);
        assert_eq!(summary.spent, m.run.spent);
        assert_eq!((summary.spent.calls, summary.spent.priced), (1, 1));
    }

    #[test]
    fn the_detail_is_sent_when_it_changes_and_none_once_nothing_is_selected() {
        let mut m = sample();
        let mut sent = told(&m);
        // The files list shown: the detail is still the findings list's selection's, unchanged.
        act(&mut m, Action::ShowPane(Pane::Files));
        let Some(Event::Changed {
            summary, detail, ..
        }) = sent.change(&m)
        else {
            panic!("no change");
        };
        assert_eq!((summary.pane, detail), (Pane::Files, None));
        act(&mut m, Action::ShowPane(Pane::Findings));
        changed(&mut sent, &m);
        act(&mut m, Action::Move(1));
        let Some(Event::Changed { detail, .. }) = sent.change(&m) else {
            panic!("no change");
        };
        assert_eq!(
            detail.flatten().unwrap().original,
            "Let's have snacks together everyday."
        );
        // A filter that shows nothing: none, which is a change too.
        act(&mut m, Action::SetFilter(Filter::Only(State::Accepted)));
        let Some(Event::Changed { detail, .. }) = sent.change(&m) else {
            panic!("no change");
        };
        assert_eq!(detail, Some(None));
        assert_eq!(sent.change(&m), None, "nothing since");
    }

    #[test]
    fn the_files_and_the_selected_files_logs_are_sent_when_they_change() {
        let mut m = sample();
        let mut sent = told(&m);
        // Another file selected: its logs, and the list itself left out.
        act(&mut m, Action::SelectFile(tests_support::path(2)));
        let Some(Event::Changed {
            summary,
            files,
            logs,
            ..
        }) = sent.change(&m)
        else {
            panic!("no change");
        };
        assert_eq!((summary.file_selected, files), (Some(1), None));
        assert_eq!(logs.flatten().unwrap().log[0], "400 lines, 2 findings");
        // A scan of E02: its line, and its logs, as it goes.
        m.progress.start("r", "subcheck scan --run r".into(), true);
        let queued = scan::Event::Queued(vec![tests_support::path(2).into()]);
        update::update(&mut m, Input::Scan(queued), now());
        let Some(Event::Changed { files, logs, .. }) = sent.change(&m) else {
            panic!("no change");
        };
        let files = files.unwrap();
        assert_eq!((files.at, files.removed, files.inserted.len()), (1, 1, 1));
        assert_eq!(files.inserted[0].stage, Stage::Queued);
        assert_eq!(logs.flatten().unwrap().log, Vec::<String>::new());
        let done = scan::Event::Finished {
            path: tests_support::path(2).into(),
            error: None,
            findings: 0,
            lines: vec!["E02: no findings".into()],
        };
        update::update(&mut m, Input::Scan(done), now());
        let Some(Event::Changed { files, logs, .. }) = sent.change(&m) else {
            panic!("no change");
        };
        assert_eq!(
            files.unwrap().inserted[0].stage,
            Stage::Done { findings: 0 }
        );
        assert_eq!(logs.flatten().unwrap().log, ["E02: no findings"]);
        // A decision touches neither.
        let effects = act(&mut m, Action::Accept);
        update::update(&mut m, taken(effects), now());
        let Some(Event::Changed { files, logs, .. }) = sent.change(&m) else {
            panic!("no change");
        };
        assert_eq!((files, logs), (None, None));
    }

    #[test]
    fn rows_and_summary_both_unchanged_is_no_event() {
        let mut m = sample();
        let mut sent = told(&m);
        assert_eq!(sent.change(&m), None);
        assert_eq!(act(&mut m, Action::Dismiss), []);
        assert_eq!(sent.change(&m), None);
        // A row of one has nothing to expand.
        m.selected = 1;
        changed(&mut sent, &m);
        assert_eq!(act(&mut m, Action::Toggle), []);
        assert_eq!(sent.change(&m), None);
        // Selecting what is selected already.
        let snacks = m.selected_key().unwrap();
        assert_eq!(act(&mut m, Action::Select(snacks)), []);
        assert_eq!(sent.change(&m), None);
    }

    #[test]
    fn a_change_to_the_summary_alone_leaves_the_rows_out() {
        let mut m = sample();
        let mut sent = told(&m);
        let snacks = entry_views(&m)[1].key.clone();
        act(&mut m, Action::Select(snacks));
        let (rows, summary) = changed(&mut sent, &m);
        assert_eq!(rows, None);
        assert_eq!(summary.selected, Some(1));
    }

    #[test]
    fn a_decision_changes_its_row_in_place() {
        let mut m = sample();
        let mut sent = told(&m);
        let effects = act(&mut m, Action::Accept);
        // Not written yet: nothing to show.
        assert_eq!(sent.change(&m), None);
        update::update(&mut m, taken(effects), now());
        let (rows, summary) = changed(&mut sent, &m);
        let rows = rows.unwrap();
        assert_eq!((rows.at, rows.removed, rows.inserted.len()), (0, 1, 1));
        assert_eq!(rows.inserted[0].state, Some(State::Accepted));
        assert_eq!(summary.selected, Some(1), "the selection moved on");
        assert_eq!(summary.status, Some(accepted(3)));
        assert_eq!((summary.pending, summary.accepted), (1, 3));
    }

    #[test]
    fn a_row_expanding_brings_its_members_and_collapsing_takes_them() {
        let mut m = sample();
        let mut sent = told(&m);
        act(&mut m, Action::Toggle);
        let (rows, _) = changed(&mut sent, &m);
        let rows = rows.unwrap();
        // The row itself, expanded now, and its three members; the row after it is left out.
        assert_eq!((rows.at, rows.removed, rows.inserted.len()), (0, 1, 4));
        assert!(rows.inserted[0].expanded && !rows.inserted[0].is_member);
        let members: Vec<(bool, &str)> = rows.inserted[1..]
            .iter()
            .map(|v| (v.is_member, v.label.as_str()))
            .collect();
        assert_eq!(members, [(true, "E01"), (true, "E02"), (true, "E03")]);
        act(&mut m, Action::Toggle);
        let (rows, _) = changed(&mut sent, &m);
        let rows = rows.unwrap();
        assert_eq!((rows.at, rows.removed, rows.inserted.len()), (0, 4, 1));
        assert!(!rows.inserted[0].expanded);
    }

    #[test]
    fn a_row_leaves_under_a_filter_when_its_last_shown_member_is_decided() {
        let mut m = sample();
        act(&mut m, Action::SetFilter(Filter::Only(State::Pending)));
        let mut sent = told(&m);
        // The lyric's row, a member of it decided: one fewer shown, the row still there.
        act(&mut m, Action::Toggle);
        changed(&mut sent, &m);
        let e02 = entry_views(&m)[2].key.clone();
        act(&mut m, Action::Select(e02));
        changed(&mut sent, &m);
        let effects = act(&mut m, Action::Reject);
        update::update(&mut m, taken(effects), now());
        let (rows, _) = changed(&mut sent, &m);
        let rows = rows.unwrap();
        // The row's count, and the member gone from under it, as one splice.
        assert_eq!((rows.at, rows.removed, rows.inserted.len()), (0, 3, 2));
        assert_eq!((rows.inserted[0].shown, rows.inserted[0].total), (2, 3));
        // The snacks row, alone in its row: the row goes.
        let snacks = entry_views(&m)[3].key.clone();
        act(&mut m, Action::Select(snacks));
        changed(&mut sent, &m);
        let effects = act(&mut m, Action::Accept);
        update::update(&mut m, taken(effects), now());
        let (rows, summary) = changed(&mut sent, &m);
        assert_eq!(
            rows,
            Some(Splice {
                at: 3,
                removed: 1,
                inserted: vec![],
            })
        );
        assert_eq!(summary.selected, Some(2), "the last entry left");
    }

    #[test]
    fn a_regroup_is_one_splice_over_what_it_moved() {
        let mut m = sample();
        let mut sent = told(&m);
        // E02 checked again: its lyric is gone, its snacks line stays, and a new line comes early
        // in the episode. The lyric's row loses a member and the new row comes after it; the
        // snacks row, last, is left out.
        let mut again = saved(
            &m,
            2,
            vec![finding(6, 2, "An erly line.", "An early line.", 1_000)],
        );
        if let Input::ReadBack { view: Ok(view), .. } = &mut again {
            view.findings.retain(|f| f.id != 2);
        }
        update::update(&mut m, again, now());
        let (rows, _) = changed(&mut sent, &m);
        let rows = rows.unwrap();
        assert_eq!((rows.at, rows.removed, rows.inserted.len()), (0, 1, 2));
        assert_eq!(rows.inserted[0].key, EntryKey::Row(vec![1, 4]));
        assert_eq!(rows.inserted[1].key, EntryKey::Row(vec![6]));
    }

    #[test]
    fn two_far_apart_changes_resend_the_rows_between() {
        let mut m = many(5);
        let mut sent = told(&m);
        decide_as(&mut m, &[2, 4], State::Rejected, None);
        let (rows, _) = changed(&mut sent, &m);
        let rows = rows.unwrap();
        assert_eq!((rows.at, rows.removed, rows.inserted.len()), (1, 3, 3));
    }

    #[test]
    fn a_rows_view_says_what_its_list_line_says() {
        let mut m = sample();
        let views = entry_views(&m);
        let lyric = &views[0];
        assert_eq!(lyric.key, EntryKey::Row(vec![1, 2, 4]));
        assert_eq!(lyric.state, Some(State::Pending));
        assert!(!lyric.is_member && !lyric.expanded);
        assert_eq!(lyric.label, "E01");
        assert_eq!((lyric.shown, lyric.total), (3, 3));
        assert_eq!(lyric.at_ms, 165_060);
        assert_eq!(lyric.original, TYPO);
        assert_eq!(lyric.wording, FIXED);
        assert_eq!(lyric.style, "OP en");
        assert_eq!((lyric.marks.as_slice(), &lyric.track), (&[][..], &None));
        assert_eq!(lyric.fixes, []);
        // `trough` and `through`, in characters, as the detail marks them.
        assert_eq!(lyric.check, Check::Llm);
        assert_eq!(
            (
                lyric.original_changed.clone(),
                lyric.wording_changed.clone()
            ),
            (14..20, 14..21)
        );
        let detail = m.detail().unwrap();
        assert_eq!(
            (detail.original_changed, detail.wording_changed),
            (14..20, 14..21)
        );
        // Decided differently, and a filter leaving two of three: the rule is the list's.
        decide_as(&mut m, &[1], State::Accepted, Some("My own."));
        decide_as(&mut m, &[2], State::Rejected, None);
        decide_as(&mut m, &[4], State::Rejected, None);
        m.run.applied.insert(2);
        let lyric = &entry_views(&m)[0];
        assert_eq!(lyric.state, None, "decided members differ");
        assert_eq!(lyric.wording, "My own.");
        assert_eq!(lyric.marks, [(MarkKind::Applied, 1)]);
        // What changed is the user's wording against the line: all of both.
        assert_eq!(
            (
                lyric.original_changed.clone(),
                lyric.wording_changed.clone()
            ),
            (0..TYPO.chars().count(), 0..7)
        );
        m.filter = Filter::Only(State::Rejected);
        let lyric = &entry_views(&m)[0];
        assert_eq!(lyric.state, Some(State::Rejected));
        assert_eq!(lyric.label, "E02", "the first it shows");
        assert_eq!((lyric.shown, lyric.total), (2, 3));
    }

    // A row's reason and file are its first shown member's, as its label is. `editable` is `Edit`'s
    // own rule: a timing row cannot be reworded.
    #[test]
    fn a_rows_view_says_why_which_file_and_whether_it_can_be_reworded() {
        let mut m = sample();
        let first = &m.run.findings[m.rows[0].members[0]];
        let lyric = &entry_views(&m)[0];
        assert_eq!((&lyric.reason, &lyric.file), (&first.reason, &first.file));
        assert!(lyric.editable);
        assert!(!entry_views(&with_timing())[1].editable, "a timing row");
        // The filter that shows E02's member first, as `a_rows_view_says_what_its_list_line_says`
        // ends with.
        decide_as(&mut m, &[1], State::Accepted, Some("My own."));
        decide_as(&mut m, &[2, 4], State::Rejected, None);
        m.filter = Filter::Only(State::Rejected);
        let lyric = &entry_views(&m)[0];
        assert_eq!(lyric.label, "E02");
        let e02 = &m.run.findings[m.rows[0].members[1]];
        assert_eq!((&lyric.reason, &lyric.file), (&e02.reason, &e02.file));
    }

    // What the list sends is what `Edit` does, entry for entry, members included.
    #[test]
    fn an_entry_can_be_reworded_exactly_when_its_view_says_so() {
        for fresh in [sample as fn() -> Review, with_timing] {
            let mut m = fresh();
            m.expanded = (0..m.rows.len()).collect();
            let views = entry_views(&m);
            for (i, view) in views.iter().enumerate() {
                m.selected = i;
                m.editing = None;
                m.status = None;
                act(&mut m, Action::Edit);
                assert_eq!(m.editing.is_some(), view.editable, "{:?}", view.key);
            }
        }
    }

    #[test]
    fn a_members_view_is_its_own_finding_and_counts_itself() {
        let mut m = sample();
        m.expanded.insert(0);
        decide_as(&mut m, &[2], State::Accepted, None);
        m.run.applied.insert(2);
        let views = entry_views(&m);
        let e02 = &views[2];
        assert_eq!(e02.key, EntryKey::Member(2));
        assert_eq!(e02.state, Some(State::Accepted));
        assert!(e02.is_member && !e02.expanded);
        assert_eq!(e02.label, "E02");
        assert_eq!((e02.shown, e02.total), (1, 1));
        assert_eq!(e02.marks, [(MarkKind::Applied, 1)]);
        assert_eq!(
            views[0].state,
            Some(State::Pending),
            "the row: two still to do"
        );
        assert!(views[0].expanded);
    }

    #[test]
    fn a_timing_rows_view_has_its_track_and_its_fix_and_a_member_its_own() {
        let mut m = with_timing();
        let row = entry_views(&m)[1].clone();
        assert_eq!(row.key, EntryKey::Row(vec![11, 12, 13]));
        let english = ListTrack {
            id: 5,
            name: Some("English Full".into()),
            language: Some("eng".into()),
            apart: true,
        };
        assert_eq!(row.track.as_ref(), Some(&english));
        assert_eq!(row.fixes, [(Fix::Shift(1), 2), (Fix::Partial, 1)]);
        // A timing finding's two sides are descriptions: all of each is marked.
        assert_eq!(row.check, Check::Timing);
        assert_eq!(
            (row.original_changed.clone(), row.wording_changed.clone()),
            (
                0..row.original.chars().count(),
                0..row.wording.chars().count()
            )
        );
        m.expanded.insert(1);
        let partial = entry_views(&m)[3].clone();
        assert_eq!(partial.key, EntryKey::Member(12));
        assert_eq!(partial.track, Some(english));
        assert_eq!(partial.fixes, [(Fix::Partial, 1)]);
    }

    // A row's marks as data: by kind, so that two findings left by hand for different reasons
    // count as one, with members that have none left out; a member's own, counting itself.
    #[test]
    fn a_rows_marks_count_each_kind_its_shown_members_have() {
        let mut m = sample();
        m.marks
            .insert(1, Mark::ByHand("two fixes on one line".into()));
        m.marks
            .insert(2, Mark::ByHand("the fix has markup characters".into()));
        let views = entry_views(&m);
        assert_eq!(views[0].marks, [(MarkKind::ByHand, 2)]);
        m.run.applied.insert(4);
        m.expanded.insert(0);
        let views = entry_views(&m);
        assert_eq!(
            views[0].marks,
            [(MarkKind::ByHand, 2), (MarkKind::Applied, 1)]
        );
        assert_eq!(views[3].marks, [(MarkKind::Applied, 1)]);
        // The filter's members alone.
        decide_as(&mut m, &[4], State::Accepted, None);
        m.filter = Filter::Only(State::Accepted);
        assert_eq!(entry_views(&m)[0].marks, [(MarkKind::Applied, 1)]);
    }

    #[test]
    fn a_row_left_with_one_member_is_not_expanded_though_it_is_marked_so() {
        let mut m = many(1);
        m.expanded.insert(0);
        let views = entry_views(&m);
        assert_eq!(views.len(), 1, "as `entries` has it");
        assert!(!views[0].expanded);
    }

    #[test]
    fn a_views_file_being_checked_again_its_note_and_its_members_differing_are_data() {
        let mut m = sample();
        m.expanded.insert(0);
        m.notes.insert(tests_support::path(1), FileNote::Missing);
        m.notes.insert(tests_support::path(3), FileNote::Changed);
        decide_as(&mut m, &[1], State::Accepted, None);
        // E02 read again: the lyric's row, which shows it, its member E02, and E02's snacks row.
        m.progress
            .scan_event(&scan::Event::Queued(vec![tests_support::path(2).into()]));
        m.progress
            .scan_event(&scan::Event::Reading(tests_support::path(2).into()));
        let views = entry_views(&m);
        let what = |v: &EntryView| (v.label.clone(), v.checking, v.note, v.mixed);
        assert_eq!(
            views.iter().map(what).collect::<Vec<_>>(),
            [
                ("E01".into(), true, Some(FileNote::Missing), true),
                ("E01".into(), false, Some(FileNote::Missing), false),
                ("E02".into(), true, None, false),
                ("E03".into(), false, Some(FileNote::Changed), false),
                ("E02".into(), true, None, false),
            ]
        );
        // Still to do, as a member is pending, though its decided member differs.
        assert_eq!(views[0].state, Some(State::Pending));
        // Shown alone, E01 is the row: not being checked, and one decision.
        m.filter = Filter::Only(State::Accepted);
        let row = &entry_views(&m)[0];
        assert_eq!((row.checking, row.mixed), (false, false));
    }

    #[test]
    fn the_summary_says_the_filter_the_pane_the_edit_and_the_question_as_each_changes() {
        let mut m = sample();
        let mut sent = told(&m);
        act(&mut m, Action::SetFilter(Filter::Only(State::Pending)));
        assert_eq!(
            changed(&mut sent, &m).1.filter,
            Filter::Only(State::Pending)
        );
        act(&mut m, Action::SetFilter(Filter::All));
        changed(&mut sent, &m);
        act(&mut m, Action::ShowPane(Pane::Files));
        assert_eq!(changed(&mut sent, &m).1.pane, Pane::Files);
        act(&mut m, Action::ShowPane(Pane::Findings));
        changed(&mut sent, &m);
        // An edit starts from the wording its findings have: the user's, here.
        decide_as(&mut m, &[1, 2, 4], State::Accepted, Some("My own."));
        changed(&mut sent, &m);
        act(&mut m, Action::Edit);
        assert_eq!(
            changed(&mut sent, &m).1.edit,
            Some(Editing {
                entry: EntryKey::Row(vec![1, 2, 4]),
                wording: "My own.".into(),
            })
        );
        act(&mut m, Action::CancelEdit);
        assert_eq!(changed(&mut sent, &m).1.edit, None);
        act(&mut m, Action::Apply { dry_run: false });
        assert_eq!(
            changed(&mut sent, &m).1.question,
            Some(Question::Apply {
                fixes: 3,
                files: 3,
                applied: 0,
            })
        );
        act(&mut m, Action::Answer(false));
        assert_eq!(changed(&mut sent, &m).1.question, None);
        assert_eq!(sent.change(&m), None, "nothing since");
    }

    // A UI keeps the words typed while the edit crosses, so the edit crosses until its save says
    // they are kept: the change that ends it is the one that says the decision.
    #[test]
    fn the_edit_stays_in_the_summary_until_its_save_answers() {
        let dir = tempfile::tempdir().unwrap();
        let s = session(dir.path(), |_| {});
        next_change(&s);
        s.send(Action::Move(1));
        next_change(&s);
        s.send(Action::Edit);
        let edit = next_change(&s).1.edit.expect("the edit opens");
        s.send(Action::Reword(format!("{}!", edit.wording)));
        // The Reword's answer: its save follows, and the edit is still under way.
        let (_, summary) = next_change(&s);
        assert!(summary.saving);
        assert!(summary.edit.is_some());
        let (_, summary) = next_change(&s);
        assert!(!summary.saving);
        assert_eq!((summary.edit, summary.status), (None, Some(accepted(1))));
        s.send(Action::Undo);
        assert!(next_change(&s).1.saving);
        assert_eq!(next_change(&s).1.accepted, 0);
    }

    // The job crosses as data, for each UI to word: the summary leaves it out of the message, as it
    // runs and once it has ended.
    #[test]
    fn the_summary_carries_the_job_and_its_status_is_reviews_message_alone() {
        let mut m = sample();
        let mut sent = told(&m);
        decide_as(&mut m, &[3], State::Accepted, None);
        changed(&mut sent, &m);
        act(&mut m, Action::Apply { dry_run: true });
        let summary = changed(&mut sent, &m).1;
        assert_eq!(m.progress.line().as_deref(), Some("dry run 0/0"));
        assert_eq!(summary.status, None);
        assert_eq!(
            summary.job,
            Some(Job::Applying {
                kind: apply::ApplyKind::DryRun,
                done: 0,
                queued: 0,
                at: ApplyAt::Starting,
                so_far: apply::Summary::default(),
                cancelling: false,
            })
        );
        update::update(
            &mut m,
            Input::ApplyEnded(JobEnd::Failed("no threads".into())),
            now(),
        );
        assert_eq!(
            changed(&mut sent, &m).1.job,
            Some(Job::Applied {
                kind: apply::ApplyKind::DryRun,
                ended: JobEnd::Failed("no threads".into()),
                commands: Vec::new(),
                check_hint: None,
            })
        );
    }

    /// How long a test waits for what should come at once: a session that hangs fails its test,
    /// and does not hang the run.
    const LIMIT: Duration = Duration::from_secs(30);

    /// How long a test gives what must come though a check is stuck: it comes at once, or not at
    /// all while the check waits.
    const SOON: Duration = Duration::from_secs(2);

    /// What `f` returns, which must come within `limit`.
    fn within_for<T: Send + 'static>(limit: Duration, f: impl FnOnce() -> T + Send + 'static) -> T {
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(f());
        });
        rx.recv_timeout(limit).expect("this should not wait")
    }

    /// What `f` returns, which must come within [`LIMIT`].
    fn within<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
        within_for(LIMIT, f)
    }

    /// The next event, which must come within `limit`.
    fn next_within(s: &Arc<Session>, limit: Duration) -> Option<Event> {
        let s = Arc::clone(s);
        within_for(limit, move || s.next_event())
    }

    fn next(s: &Arc<Session>) -> Option<Event> {
        next_within(s, LIMIT)
    }

    /// The events up to and including `Ended`, which must come.
    fn to_the_end(s: &Arc<Session>) -> Vec<Event> {
        let mut events = Vec::new();
        loop {
            let event = next(s).expect("the stream ended without `Ended`");
            let last = matches!(event, Event::Ended { .. });
            events.push(event);
            if last {
                return events;
            }
        }
    }

    /// The last of `events`, which must be the end: its text and its outro.
    fn end_of(events: &[Event]) -> (Option<&str>, &[String]) {
        let Some(Event::Ended { fatal, outro }) = events.last() else {
            panic!("no end: {events:?}");
        };
        (fatal.as_deref(), outro)
    }

    /// A check of `record`'s file saved into scan `scan`, with `findings`.
    fn save(store: &mut Store, scan: i64, record: &FileRecord, findings: Vec<Finding>) {
        let attempt = Attempt {
            scan,
            path: &record.path,
            size: record.size,
            mtime: record.mtime,
            tracks: &record.tracks,
            truncated: None,
            at: Timestamp::UNIX_EPOCH,
        };
        let made = Made {
            with: CheckedWith::new("claude", &["eng".into()], 1),
            lines: 1,
            findings,
        };
        store.save(&attempt, vec![made]).unwrap();
    }

    /// The header of the runs these tests make.
    fn header() -> RunHeader {
        RunHeader {
            started: Timestamp::UNIX_EPOCH,
            backend: "claude".into(),
            command: vec![],
            prompt_version: 1,
            version: "0".into(),
            langs: vec!["eng".into()],
            asr_backend: None,
        }
    }

    fn begin(store: &mut Store, paths: &[PathBuf]) -> ScanRow {
        store.begin_scan(&header(), paths).unwrap()
    }

    fn ass_line_break_episode() -> (tempfile::TempDir, Store, FileRecord) {
        let (dir, fixture) = crate::test_support::copied("ass-line-break.mkv");
        let file = dir.path().join("E07.mkv");
        std::fs::rename(fixture, &file).unwrap();
        let mut store = Store::open_at(&dir.path().join("subcheck.db")).unwrap();
        let scan = begin(&mut store, std::slice::from_ref(&file));
        let (size, mtime) = scan::file_stamp(&file).unwrap();
        let record = FileRecord {
            path: file.to_str().unwrap().into(),
            size,
            mtime,
            ..tests_support::file(7)
        };
        let sign = Finding {
            file: record.path.clone(),
            style: "Sign".into(),
            occurrences: (0..14)
                .flat_map(|i| {
                    [1, 2].map(|track| crate::text::Occurrence {
                        track,
                        start_ms: 1000 + 40 * i,
                        end_ms: 1040 + 40 * i,
                    })
                })
                .collect(),
            ..finding(0, 7, "Grape fruit water", "Grapefruit", 1000)
        };
        save(&mut store, scan.id, &record, vec![sign]);
        (dir, store, record)
    }

    fn run_one(
        review: &mut Review,
        runner: &mut Runner<Input>,
        effects: Vec<Effect>,
    ) -> Vec<Effect> {
        let [effect]: [Effect; 1] = effects.try_into().unwrap();
        let Effect::Task(task) = effect else {
            panic!("{effect:?}")
        };
        update::update(review, runner.run(task).unwrap(), now())
    }

    fn peer_approve(peer: &mut Store, view: &Run, finding: &Finding) -> Decision {
        let decision = Decision {
            finding: finding.id,
            state: State::Accepted,
            edited: None,
            layout: Some(apply::preview_layout(view, finding).unwrap()),
            at: now(),
            retime_skipped: Vec::new(),
        };
        assert_eq!(
            peer.decide_layout(&[(decision.clone(), view.decisions.get(&finding.id).cloned())])
                .unwrap(),
            store::Decided::Written
        );
        decision
    }

    fn accepted_as_written(finding: u64) -> Decision {
        Decision {
            finding,
            state: State::Accepted,
            edited: None,
            layout: None,
            at: now(),
            retime_skipped: Vec::new(),
        }
    }

    fn recheck_read_back(review: &mut Review, record: FileRecord) -> Vec<Effect> {
        update::update(
            review,
            Input::Scan(scan::Event::Appended(vec![Record::File(record)])),
            now(),
        )
    }

    fn with_accepted_donors(
        peer: &mut Store,
        record: &FileRecord,
        donors: Vec<Finding>,
    ) -> ScanRow {
        let path = Path::new(&record.path).with_file_name("E08.mkv");
        let donor_record = FileRecord {
            path: path.to_str().unwrap().into(),
            ..record.clone()
        };
        let scan = begin(peer, &[PathBuf::from(&record.path), path]);
        save(
            peer,
            scan.id,
            &donor_record,
            donors
                .into_iter()
                .map(|f| Finding {
                    file: donor_record.path.clone(),
                    ..f
                })
                .collect(),
        );
        let donor_view = peer.file_view(&donor_record.path).unwrap();
        let decisions: Vec<_> = donor_view
            .findings
            .iter()
            .map(|f| accepted_as_written(f.id))
            .collect();
        peer.decide(&decisions).unwrap();
        scan
    }

    #[test]
    fn ass_line_break_recheck_keeps_other_style_carry_with_equal_legacy_key() {
        for layout_last in [false, true] {
            recheck_with_peer_layout("Grapefruit", layout_last, State::Accepted);
        }
    }

    #[test]
    fn ass_line_break_recheck_does_not_inherit_for_peer_layout_with_changed_suggestion() {
        recheck_with_peer_layout("Grapefruit water", false, State::Pending);
    }

    fn recheck_with_peer_layout(suggestion: &str, layout_last: bool, other_after_carry: State) {
        let (dir, store, record) = ass_line_break_episode();
        let mut peer = store.reopen().unwrap();
        let original = store.file_view(&record.path).unwrap().findings.remove(0);
        let other_style = Finding {
            style: "Other".into(),
            ..original.clone()
        };
        let scan = with_accepted_donors(
            &mut peer,
            &record,
            vec![Finding {
                suggestion: suggestion.into(),
                ..original.clone()
            }],
        );
        save(
            &mut peer,
            scan.id,
            &record,
            vec![original.clone(), other_style.clone()],
        );
        let mut review = Review::new(store.run_view(&scan).unwrap(), HashMap::new());
        let loaded = peer.file_view(&record.path).unwrap();
        let ordinary = accepted_as_written(loaded.findings[1].id);
        if layout_last {
            peer.decide(std::slice::from_ref(&ordinary)).unwrap();
        }
        peer_approve(&mut peer, &loaded, &loaded.findings[0]);
        if !layout_last {
            peer.decide(&[ordinary]).unwrap();
        }
        assert!(review.run.decisions.values().all(|d| d.layout.is_none()));
        let replacements = [original, other_style].map(|f| Finding {
            suggestion: suggestion.into(),
            ..f
        });
        save(&mut peer, scan.id, &record, replacements.to_vec());
        let saved = peer.file_view(&record.path).unwrap();
        assert_eq!(saved.findings[0].style, "Sign");
        assert_eq!(saved.findings[1].style, "Other");
        assert_eq!(
            saved.state_of(saved.findings[0].id),
            State::Pending,
            "store carry"
        );
        assert_eq!(saved.state_of(saved.findings[1].id), other_after_carry);
        let (send, _) = std::sync::mpsc::channel::<Input>();
        let mut runner = Runner::new(store, dir.path().join("state"), send);
        let effects = recheck_read_back(&mut review, record.clone());
        let effects = run_one(&mut review, &mut runner, effects);
        if !effects.is_empty() {
            assert_eq!(run_one(&mut review, &mut runner, effects), []);
        }
        let current = peer.file_view(&record.path).unwrap();
        assert_eq!(
            current.state_of(current.findings[0].id),
            State::Pending,
            "{suggestion}, layout last: {layout_last}"
        );
        assert_eq!(current.state_of(current.findings[1].id), State::Accepted);
        for f in &current.findings {
            assert_eq!(
                review.run.decisions.get(&f.id),
                current.decisions.get(&f.id)
            );
        }
    }

    #[test]
    fn ass_line_break_inheritance_cannot_overwrite_approval_after_read_back() {
        let (dir, store, record) = ass_line_break_episode();
        let mut peer = store.reopen().unwrap();
        let view = peer.file_view(&record.path).unwrap();
        let original = view.findings[0].clone();
        let unrelated = Finding {
            original: "A freesh typo".into(),
            suggestion: "A fresh typo".into(),
            ..original.clone()
        };
        let scan = with_accepted_donors(
            &mut peer,
            &record,
            vec![original.clone(), unrelated.clone()],
        );
        let mut review = Review::new(store.run_view(&scan).unwrap(), HashMap::new());
        save(&mut peer, scan.id, &record, vec![original, unrelated]);
        let (send, _) = std::sync::mpsc::channel::<Input>();
        let mut runner = Runner::new(store, dir.path().join("state"), send);
        let effects = recheck_read_back(&mut review, record.clone());
        let proposed = run_one(&mut review, &mut runner, effects);
        let [Effect::Task(Task::Write { decisions, .. })] = proposed.as_slice() else {
            panic!("{proposed:?}");
        };
        assert_eq!(decisions.len(), 2);
        let view = peer.file_view(&record.path).unwrap();
        let approved = peer_approve(&mut peer, &view, &view.findings[0]);
        let effects = run_one(&mut review, &mut runner, proposed);
        let current = peer.file_view(&record.path).unwrap();
        assert_eq!(current.decisions[&approved.finding], approved);
        assert_eq!(current.state_of(view.findings[1].id), State::Accepted);
        assert_eq!(run_one(&mut review, &mut runner, effects), []);
        for f in &current.findings {
            assert_eq!(
                review.run.decisions.get(&f.id),
                current.decisions.get(&f.id)
            );
        }
        let undo = act(&mut review, Action::Undo);
        assert_eq!(run_one(&mut review, &mut runner, undo), []);
        let current = peer.file_view(&record.path).unwrap();
        assert_eq!(current.decisions[&approved.finding], approved);
        assert_eq!(current.state_of(view.findings[1].id), State::Pending);
    }

    fn legacy_undo_against_peer_layout(replace: bool) {
        let (dir, store, record) = ass_line_break_episode();
        let mut peer = store.reopen().unwrap();
        let mut review = Review::new(store.file_view(&record.path).unwrap(), HashMap::new());
        let (send, _) = mpsc::channel::<Input>();
        let mut runner = Runner::new(store, dir.path().join("state"), send);
        let effects = act(&mut review, Action::Accept);
        assert_eq!(run_one(&mut review, &mut runner, effects), []);
        if replace {
            let scan = begin(&mut peer, &[PathBuf::from(&record.path)]);
            let first = review.run.findings[0].clone();
            let second = Finding {
                reason: "Similar sign".into(),
                ..first.clone()
            };
            save(&mut peer, scan.id, &record, vec![first, second]);
        }
        let view = peer.file_view(&record.path).unwrap();
        let finding = view.findings.last().unwrap();
        peer_approve(&mut peer, &view, finding);
        let expected = peer.file_view(&record.path).unwrap();
        let effects = act(&mut review, Action::Undo);
        let read_back = run_one(&mut review, &mut runner, effects);
        assert_eq!(
            peer.file_view(&record.path).unwrap().decisions,
            expected.decisions
        );
        assert!(matches!(review.status, Some(Status::LineBreak { .. })));
        assert_eq!(run_one(&mut review, &mut runner, read_back), []);
        assert_eq!(review.run.decisions, expected.decisions);
        assert_eq!(review.run.findings, view.findings);
    }

    #[test]
    fn ass_line_break_legacy_undo_protects_peer_layout() {
        legacy_undo_against_peer_layout(false);
    }

    #[test]
    fn ass_line_break_legacy_undo_protects_peer_layout_on_carry_destination() {
        legacy_undo_against_peer_layout(true);
    }

    fn preview_conflict_refreshes(replace: bool) {
        let (dir, store, record) = ass_line_break_episode();
        let mut peer = store.reopen().unwrap();
        let mut review = Review::new(store.file_view(&record.path).unwrap(), HashMap::new());
        let (send, receive) = mpsc::channel::<Input>();
        let mut runner = Runner::new(store, dir.path().join("state"), send);
        let read = |review: &mut Review, runner: &mut Runner<Input>, action| {
            let effects = act(review, action);
            let [Effect::Task(task @ Task::ReadLineBreak { .. })] = effects.as_slice() else {
                panic!("{effects:?}")
            };
            assert_eq!(runner.run(task.clone()), None);
            update::update(review, receive.recv_timeout(LIMIT).unwrap(), now())
        };
        if replace {
            let scan = begin(&mut peer, &[PathBuf::from(&record.path)]);
            save(&mut peer, scan.id, &record, review.run.findings.clone());
        } else {
            assert_eq!(read(&mut review, &mut runner, Action::PreviewLineBreak), []);
            peer.decide(&[Decision {
                finding: review.run.findings[0].id,
                state: State::Rejected,
                edited: None,
                layout: None,
                at: now(),
                retime_skipped: Vec::new(),
            }])
            .unwrap();
        }
        let action = if replace {
            Action::PreviewLineBreak
        } else {
            Action::UseLineBreak {
                preview: review.line_break_preview().unwrap().id,
            }
        };
        let effects = read(&mut review, &mut runner, action);
        assert!(review.line_break_preview().is_none());
        assert!(matches!(review.status, Some(Status::LineBreak { .. })));
        assert!(
            matches!(
                effects.as_slice(),
                [Effect::Task(Task::ReadBackAfterLayoutConflict(_))]
            ),
            "{effects:?}"
        );
        assert_eq!(run_one(&mut review, &mut runner, effects), []);
        let current = peer.file_view(&record.path).unwrap();
        assert_eq!(review.run.decisions, current.decisions);
        assert_eq!(review.run.findings, current.findings);
        assert_eq!(read(&mut review, &mut runner, Action::PreviewLineBreak), []);
        assert_eq!(review.line_break_preview().unwrap().events, 28);
        assert_eq!(
            peer.file_view(&record.path).unwrap().decisions,
            current.decisions
        );
    }

    #[test]
    fn ass_line_break_preview_refreshes_a_replaced_finding() {
        preview_conflict_refreshes(true);
    }

    #[test]
    fn ass_line_break_confirmation_refreshes_a_changed_decision() {
        preview_conflict_refreshes(false);
    }

    #[test]
    fn ass_line_break_late_preview_cannot_follow_a_quiet_episode_click() {
        for (quiet_already_selected, return_before_reply) in
            [(false, false), (false, true), (true, false)]
        {
            let (dir, store, record) = ass_line_break_episode();
            let mut run = store.file_view(&record.path).unwrap();
            let quiet = dir.path().join("E08.mkv").to_str().unwrap().to_owned();
            std::fs::copy(&record.path, &quiet).unwrap();
            run.files.push(FileRecord {
                path: quiet.clone(),
                ..record.clone()
            });
            let mut review = Review::new(run, HashMap::new());
            let selected = review.selected_entry();
            assert!(selected.is_some());
            if quiet_already_selected {
                assert_eq!(act(&mut review, Action::SelectFile(quiet.clone())), []);
            }

            let (send, receive) = mpsc::channel::<Input>();
            let mut runner = Runner::new(store, dir.path().join("state"), send);
            let effects = act(&mut review, Action::PreviewLineBreak);
            let [Effect::Task(task @ Task::ReadLineBreak { id, .. })] = effects.as_slice() else {
                panic!("{effects:?}")
            };
            assert_eq!(runner.run(task.clone()), None);
            let reply = receive.recv_timeout(LIMIT).unwrap();
            assert!(matches!(
                &reply,
                Input::LineBreakRead { result: Ok(layout), .. } if layout.events.len() == 28
            ));

            assert_eq!(act(&mut review, Action::SelectFile(quiet.clone())), []);
            assert_eq!(review.progress.files[review.file_selected].path, quiet);
            assert_eq!(review.selected_entry(), selected);
            if return_before_reply {
                assert_eq!(
                    act(&mut review, Action::SelectFile(record.path.clone())),
                    []
                );
            }
            assert_eq!(update::update(&mut review, reply, now()), []);
            assert!(
                review.line_break_preview().is_none(),
                "the delayed preview appeared after opening the quiet log"
            );
            assert_eq!(act(&mut review, Action::SelectFile(record.path)), []);
            assert!(review.line_break_preview().is_none());
            assert_eq!(act(&mut review, Action::UseLineBreak { preview: *id }), []);
            assert!(review.run.decisions.is_empty());
        }
    }

    #[test]
    fn ass_line_break_confirmation_survives_opening_a_quiet_episode() {
        let (dir, mut store, record) = ass_line_break_episode();
        let original = PathBuf::from(&record.path);
        let quiet = dir.path().join("E08.mkv");
        std::fs::copy(&original, &quiet).unwrap();
        let quiet_record = FileRecord {
            path: quiet.to_str().unwrap().into(),
            ..record.clone()
        };
        let scan = begin(&mut store, std::slice::from_ref(&quiet));
        save(&mut store, scan.id, &quiet_record, vec![]);
        let run = store.paths_view(&[original, quiet]).unwrap();
        let [finding] = run.findings.as_slice() else {
            panic!("expected only the E07 finding");
        };
        assert_eq!(finding.file, record.path);
        let finding_id = finding.id;
        let observing = store.reopen().unwrap();
        let mut review = Review::new(run, HashMap::new());
        let selected = review.selected_entry();

        let (send, receive) = mpsc::channel::<Input>();
        let mut runner = Runner::new(store, dir.path().join("state"), send);
        let mut read = |review: &mut Review, action| {
            let effects = act(review, action);
            let [Effect::Task(task @ Task::ReadLineBreak { .. })] = effects.as_slice() else {
                panic!("{effects:?}");
            };
            assert_eq!(runner.run(task.clone()), None);
            receive.recv_timeout(LIMIT).unwrap()
        };
        let reply = read(&mut review, Action::PreviewLineBreak);
        assert_eq!(update::update(&mut review, reply, now()), []);
        let preview = review.line_break_preview().unwrap().id;
        let validated = read(&mut review, Action::UseLineBreak { preview });
        assert!(
            matches!(&validated, Input::LineBreakRead { result: Ok(layout), .. } if layout.events.len() == 28)
        );
        assert!(review.line_break_preview().is_none());

        assert_eq!(
            act(&mut review, Action::SelectFile(quiet_record.path.clone())),
            []
        );
        assert_eq!(
            review.progress.files[review.file_selected].path,
            quiet_record.path
        );
        assert_eq!(review.selected_entry(), selected);
        assert!(review.line_break_preview().is_none());
        assert!(
            observing
                .file_view(&record.path)
                .unwrap()
                .decisions
                .is_empty()
        );

        let effects = update::update(&mut review, validated, now());
        assert!(
            matches!(effects.as_slice(), [Effect::Task(Task::Write { .. })]),
            "expected a write for the confirmed layout, got {effects:?}"
        );
        assert!(review.line_break_preview().is_none());
        assert_eq!(run_one(&mut review, &mut runner, effects), []);
        let saved = observing.file_view(&record.path).unwrap();
        assert_eq!(saved.decisions.len(), 1);
        assert_eq!(saved.decisions[&finding_id].state, State::Accepted);
        assert_eq!(
            saved.decisions[&finding_id]
                .layout
                .as_ref()
                .unwrap()
                .events
                .len(),
            28
        );
        assert!(
            observing
                .file_view(&quiet_record.path)
                .unwrap()
                .decisions
                .is_empty()
        );
        assert!(review.line_break_preview().is_none());
    }

    #[test]
    fn ass_line_break_session_publishes_preview_and_saves_only_on_confirmation() {
        let (dir, store, record) = ass_line_break_episode();
        let observing = store.reopen().unwrap();
        let path = record.path;
        let selector = vec![path.clone()];
        let state = dir.path().join("state");
        let s = Arc::new(Session::start(move || {
            opened(store, state, &selector, false)
        }));
        assert!(next_change(&s).1.can_preview_line_break);
        s.send(Action::PreviewLineBreak);
        assert!(matches!(
            next_change(&s).1.status,
            Some(Status::LineBreak { .. })
        ));
        let preview = next_change(&s).1.line_break_preview.unwrap();
        assert_eq!(preview.source_rows, ["Grape", "fruit", "water"]);
        assert_eq!(preview.result_rows, ["Grape-", "fruit"]);
        assert_eq!((preview.events, preview.tracks), (28, 2));
        assert!(observing.file_view(&path).unwrap().decisions.is_empty());
        s.send(Action::UseLineBreak {
            preview: preview.id,
        });
        assert!(next_change(&s).1.line_break_preview.is_none());
        assert!(next_change(&s).1.saving);
        assert_eq!(next_change(&s).1.accepted, 1);
        let saved = observing.file_view(&path).unwrap();
        let layout = saved.decisions[&1].layout.as_ref().unwrap();
        assert_eq!(layout.events.len(), 28);
        let save_action = |action| {
            s.send(action);
            assert!(next_change(&s).1.saving);
            next_change(&s).1
        };
        assert_eq!(save_action(Action::Accept).accepted, 1);
        assert!(
            observing.file_view(&path).unwrap().decisions[&1]
                .layout
                .is_none()
        );
        s.send(Action::Edit);
        assert!(next_change(&s).1.edit.is_some());
        save_action(Action::Reword("Another wording".into()));
        assert_eq!(save_action(Action::Undo).accepted, 1);
        assert!(
            observing.file_view(&path).unwrap().decisions[&1]
                .edited
                .is_none()
        );
        assert_eq!(save_action(Action::Undo).accepted, 1);
        assert_eq!(
            observing.file_view(&path).unwrap().decisions[&1]
                .layout
                .as_ref(),
            Some(layout)
        );
        assert_eq!(save_action(Action::Undo).pending, 1);
        let restored = observing.file_view(&path).unwrap();
        assert!(restored.decisions[&1].layout.is_none());

        s.send(Action::PreviewLineBreak);
        assert!(matches!(
            next_change(&s).1.status,
            Some(Status::LineBreak { .. })
        ));
        let preview = next_change(&s).1.line_break_preview.unwrap();
        std::fs::remove_file(&path).unwrap();
        s.send(Action::UseLineBreak {
            preview: preview.id,
        });
        assert!(next_change(&s).1.line_break_preview.is_none());
        let refused = next_change(&s).1;
        assert!(!refused.saving);
        assert!(
            matches!(&refused.status, Some(Status::LineBreak { message }) if message.contains("Cannot read E07"))
        );
        assert_eq!(
            observing.file_view(&path).unwrap().decisions,
            restored.decisions
        );
    }

    #[test]
    fn ass_line_break_guarded_write_conflict_refreshes_without_an_undo_step() {
        for replace in [false, true] {
            let (dir, store, record) = ass_line_break_episode();
            let path = &record.path;
            let mut concurrent = store.reopen().unwrap();
            let run = store.file_view(path).unwrap();
            let original = run.findings[0].clone();
            let mut review = Review::new(run, HashMap::new());
            let (send, receive) = std::sync::mpsc::channel::<Input>();
            let mut runner = Runner::new(store, dir.path().join("state"), send);
            for action in [
                Action::PreviewLineBreak,
                Action::UseLineBreak { preview: 1 },
            ] {
                let effects = act(&mut review, action);
                let [Effect::Task(task @ Task::ReadLineBreak { .. })] = effects.as_slice() else {
                    panic!("{effects:?}");
                };
                assert_eq!(runner.run(task.clone()), None);
                if matches!(task, Task::ReadLineBreak { approval: None, .. }) {
                    assert_eq!(
                        update::update(&mut review, receive.recv_timeout(LIMIT).unwrap(), now()),
                        []
                    );
                    assert_eq!(review.line_break_preview().unwrap().id, 1);
                }
            }
            let validated = receive.recv_timeout(LIMIT).unwrap();
            assert!(
                matches!(validated, Input::LineBreakRead { result: Ok(_), .. }),
                "{validated:?}"
            );
            if replace {
                let scan = begin(&mut concurrent, &[PathBuf::from(path)]);
                save(&mut concurrent, scan.id, &record, vec![original]);
            } else {
                concurrent
                    .decide(&[Decision {
                        finding: original.id,
                        state: State::Rejected,
                        at: now(),
                        edited: None,
                        layout: None,
                        retime_skipped: Vec::new(),
                    }])
                    .unwrap();
            }
            let effects = update::update(&mut review, validated, now());
            let [Effect::Task(task @ Task::Write { .. })] = effects.as_slice() else {
                panic!("{effects:?}");
            };
            assert!(review.run.decisions.is_empty());
            let answer = runner.run(task.clone()).unwrap();
            let reads = update::update(&mut review, answer, now());
            assert!(
                matches!(&review.status, Some(Status::LineBreak { message }) if message.contains("fresh"))
            );
            assert_eq!(review.undo, []);
            assert!(review.run.decisions.is_empty());
            let [Effect::Task(read_back)] = reads.as_slice() else {
                panic!("{reads:?}")
            };
            let answer = runner.run(read_back.clone()).unwrap();
            // The source changed after validation. A store-only refresh cannot clear this note
            // or preempt a disk check that is still in flight.
            std::fs::File::open(path)
                .unwrap()
                .set_modified(
                    std::fs::metadata(path).unwrap().modified().unwrap() + Duration::from_secs(2),
                )
                .unwrap();
            let changed = scan::file_stamp(Path::new(path)).unwrap();
            if replace {
                review.notes.insert(path.clone(), FileNote::Changed);
                review.fresh.insert(path.clone());
            }
            let freshness = review.fresh.clone();
            assert_eq!(update::update(&mut review, answer, now()), []);
            assert_eq!(review.fresh, freshness);
            if !replace {
                let view = review.view_number;
                let noted = Input::Noted {
                    view,
                    stamps: [(path.clone(), Some(changed))].into(),
                };
                assert_eq!(update::update(&mut review, noted, now()), []);
            }
            assert_eq!(review.notes.get(path), Some(&FileNote::Changed));
            let fresh = concurrent.file_view(path).unwrap();
            assert_eq!(review.run.findings, fresh.findings);
            assert_eq!(review.run.decisions, fresh.decisions);
            assert_eq!(review.undo, []);
            assert_eq!(review.selected, 0);
        }
    }

    /// A database in `dir` with the sample run's findings saved in it (IDs 1 to 4, as the sample's;
    /// two rows), and the run's name.
    fn seeded(dir: &Path) -> (Store, String) {
        let mut store = Store::open_at(&dir.join("subcheck.db")).unwrap();
        let sample = tests_support::run();
        let paths: Vec<PathBuf> = sample
            .files
            .iter()
            .map(|f| PathBuf::from(&f.path))
            .collect();
        let scan = begin(&mut store, &paths);
        for record in &sample.files {
            let of_file = |f: &&Finding| f.file == record.path;
            let findings = sample.findings.iter().filter(of_file).cloned().collect();
            save(&mut store, scan.id, record, findings);
        }
        (store, scan.name)
    }

    /// A stat that finds each of the sample's files as its scan recorded it, as on a share that
    /// answers, though none is on disk; and any other path on disk.
    fn as_scanned() -> Stat {
        let scanned: HashMap<String, (u64, Timestamp)> = tests_support::run()
            .files
            .into_iter()
            .map(|f| (f.path, (f.size, f.mtime)))
            .collect();
        let disk = checks::disk_stat();
        Arc::new(
            move |path: &Path| match scanned.get(path.to_string_lossy().as_ref()) {
                Some(&stamp) => Some(stamp),
                None => disk(path),
            },
        )
    }

    /// `runner` as a session test has it unless it says otherwise: its checks find the sample's
    /// files as scanned ([`as_scanned`]), so that no note comes, at a time of its own, to change
    /// what a test reads, and `Play` opens them; and no check is said to be slow while a test
    /// waits for something else.
    fn answering(runner: Runner<Msg>) -> Runner<Msg> {
        runner.with_stat(as_scanned()).with_slow_after(LIMIT)
    }

    /// A session on `seeded`'s run, `change` done to its review as it opens, and `fit` to its
    /// runner, after [`answering`]: the test's own stat or view switch.
    fn session_with(
        dir: &Path,
        change: impl FnOnce(&mut Review) + Send + 'static,
        fit: impl FnOnce(Runner<Msg>) -> Runner<Msg> + Send + 'static,
    ) -> Arc<Session> {
        let (store, name) = seeded(dir);
        let state = dir.join("state");
        let open = move || {
            let mut opened = opened(store, state, &[name], false)?;
            change(&mut opened.review);
            Ok(opened)
        };
        Arc::new(Session::start_with(open, |runner| fit(answering(runner))))
    }

    /// A session on `seeded`'s run, `change` done to its review as it opens, its runner
    /// [`answering`].
    fn session(dir: &Path, change: impl FnOnce(&mut Review) + Send + 'static) -> Arc<Session> {
        session_with(dir, change, |runner| runner)
    }

    /// The next event, a change, which must come within `limit`; what it says of the rows, and
    /// the summary.
    fn change_within(s: &Arc<Session>, limit: Duration) -> (Option<Splice>, Summary) {
        match next_within(s, limit) {
            Some(Event::Changed { rows, summary, .. }) => (rows, summary),
            other => panic!("expected a change: {other:?}"),
        }
    }

    /// The next event, a change; what it says of the rows, and the summary.
    fn next_change(s: &Arc<Session>) -> (Option<Splice>, Summary) {
        change_within(s, LIMIT)
    }

    /// What a [`Share`] saw a check of a path do.
    #[derive(Debug, Clone, PartialEq, Eq)]
    enum Seen {
        Started(String),
        Ended(String),
    }

    /// A share for a session's checks to read, through the stat `Share::new` gives with it: each
    /// path as `look` finds it, but that a check of a path the share holds waits until the share
    /// lets go, of that path and every other (`let_go`, or the share dropped, so that a test that
    /// fails leaves no lane stuck). Each check is told on `seen` as it starts and as it ends.
    struct Share {
        held: Arc<Mutex<HashSet<String>>>,
        let_go: Option<Sender<()>>,
        seen: Receiver<Seen>,
    }

    impl Share {
        fn new(look: Stat) -> (Share, Stat) {
            let held = Arc::new(Mutex::new(HashSet::new()));
            let holding = Arc::clone(&held);
            let (let_go, gone) = mpsc::channel::<()>();
            let gone = Mutex::new(gone);
            let (saw, seen) = mpsc::channel();
            let stat: Stat = Arc::new(move |path: &Path| {
                let name = path.to_string_lossy().into_owned();
                let _ = saw.send(Seen::Started(name.clone()));
                if holding.lock().unwrap().contains(&name) {
                    // Nothing is sent: the sender's going is the word, and it lets every held
                    // check through, this one and each after it.
                    let _ = gone.lock().unwrap().recv_timeout(LIMIT);
                }
                let stamp = look(path);
                let _ = saw.send(Seen::Ended(name));
                stamp
            });
            let share = Share {
                held,
                let_go: Some(let_go),
                seen,
            };
            (share, stat)
        }

        /// Each check of `path` from here on waits for the share to let go.
        fn hold(&self, path: &str) {
            self.held.lock().unwrap().insert(path.into());
        }

        fn let_go(&mut self) {
            self.let_go = None;
        }

        /// What a check did next, which must come within [`LIMIT`].
        fn next(&self) -> Seen {
            self.seen
                .recv_timeout(LIMIT)
                .expect("no check did anything")
        }

        /// What checks did since, that has come.
        fn since(&self) -> Vec<Seen> {
            self.seen.try_iter().collect()
        }
    }

    /// A view switch's read that waits for a word on, or the going of, the returned sender, and
    /// then reads `view`, whatever the switch asked for.
    fn held_view(view: Run) -> (ViewOf, Sender<()>) {
        let (let_go, gone) = mpsc::channel::<()>();
        let gone = Mutex::new(gone);
        let view_of: ViewOf = Arc::new(move |_: &update::Switch| -> anyhow::Result<Run> {
            let _ = gone.lock().unwrap().recv_timeout(LIMIT);
            Ok(view.clone())
        });
        (view_of, let_go)
    }

    #[test]
    fn a_session_can_be_shared_between_threads() {
        fn shared<T: Send + Sync>() {}
        shared::<Session>();
    }

    #[test]
    fn opening_reads_the_view_but_not_its_files_and_takes_karaoke() {
        let dir = tempfile::tempdir().unwrap();
        let (store, name) = seeded(dir.path());
        let state = dir.path().join("state");
        let opened = opened(store, state.clone(), &[name], true).unwrap();
        assert_eq!(opened.state, state);
        assert_eq!(opened.review.rows.len(), 2);
        assert!(opened.review.karaoke);
        // The sample's three files are not on disk, and no note says so yet.
        assert!(opened.review.notes.is_empty());
    }

    #[test]
    fn a_run_with_no_findings_opens_on_zero_rows() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::open_at(&dir.path().join("subcheck.db")).unwrap();
        let name = begin(&mut store, &[]).name;
        let title = format!("run {name}");
        let state = dir.path().join("state");
        let s = Arc::new(Session::start(move || opened(store, state, &[name], false)));
        let (rows, summary) = next_change(&s);
        assert_eq!(rows, Some(Splice::default()));
        assert_eq!(summary.selected, None);
        assert_eq!(summary.title, title);
    }

    #[test]
    fn an_action_sent_before_the_store_has_opened_waits_its_turn() {
        let dir = tempfile::tempdir().unwrap();
        let (open_up, gate) = mpsc::channel::<()>();
        let s = session(dir.path(), move |_| {
            let _ = gate.recv();
        });
        s.send(Action::Accept);
        open_up.send(()).unwrap();
        let (first, summary) = next_change(&s);
        assert_eq!(first.unwrap().inserted.len(), 2);
        assert_eq!(summary.accepted, 0, "the first shows the run as it opened");
        assert_eq!(summary.answered, 0);
        // The accept's answer, which says its save follows, then its write's.
        let (rows, summary) = next_change(&s);
        assert_eq!((rows, summary.saving, summary.answered), (None, true, 1));
        let (rows, summary) = next_change(&s);
        assert_eq!(rows.unwrap().at, 0);
        assert_eq!(summary.accepted, 3);
    }

    #[test]
    fn a_change_is_published_before_its_effects_run_and_a_tasks_result_after_it() {
        let dir = tempfile::tempdir().unwrap();
        // E01 on disk, under its own name and as recorded, so that the check `Play` asks for finds
        // it as it was scanned.
        let e01 = dir.path().join("K-On! - E01 - Episode.mkv");
        std::fs::write(&e01, "1").unwrap();
        let (size, mtime) = crate::scan::file_stamp(&e01).unwrap();
        let file = e01.to_string_lossy().into_owned();
        let on_disk = file.clone();
        let change = move |m: &mut Review| {
            for f in &mut m.run.findings {
                if f.file == tests_support::path(1) {
                    f.file.clone_from(&on_disk);
                }
            }
            for f in &mut m.run.files {
                if f.path == tests_support::path(1) {
                    f.path.clone_from(&on_disk);
                    (f.size, f.mtime) = (size, mtime);
                }
            }
        };
        let s = session_with(dir.path(), change, |r| r.with_stat(checks::disk_stat()));
        next(&s);
        // The view's notes, once its files are checked: E02's and E03's are not on disk, and the
        // second row's first finding is E02's.
        let (rows, _) = next_change(&s);
        let rows = rows.unwrap();
        assert_eq!((rows.at, rows.inserted.len()), (1, 1));
        assert_eq!(rows.inserted[0].note, Some(FileNote::Missing));
        // A player command: what is about to happen, while the file's check is under way; then,
        // once the check's lane has answered, which changes nothing else shown, the wait's end,
        // and the command. The report comes back as an input of its own.
        s.send(Action::Play);
        for stamping in [true, false] {
            let (rows, summary) = next_change(&s);
            assert_eq!((rows, summary.status), (None, Some(opening_e01())));
            assert_eq!(summary.stamping, stamping);
        }
        assert_eq!(
            next(&s),
            Some(Event::Player(PlayerCommand::Open {
                moment: Moment {
                    file,
                    start_us: 165_064_500,
                    sid: Some(1),
                    aid: None,
                },
                how: How::Load,
                options: player::load_options(),
                play: false,
                force_pause: false,
                existing_only: false,
            }))
        );
        s.report(PlayerReport::Opened(Ok(player::Opened { paused: true })));
        let (rows, summary) = next_change(&s);
        assert_eq!(rows, None);
        assert_eq!(summary.status, Some(Status::Opened { paused: true }));
        // A task whose result changes the rows: the action's answer says the write is still to run,
        // the line kept for the write's own message; then the rows once the store has said.
        s.send(Action::Accept);
        let (rows, summary) = next_change(&s);
        assert_eq!(rows, None);
        assert_eq!(
            (summary.saving, summary.status, summary.answered),
            (true, Some(Status::Opened { paused: true }), 2)
        );
        let (rows, summary) = next_change(&s);
        assert_eq!(rows.unwrap().inserted[0].state, Some(State::Accepted));
        assert_eq!(summary.status, Some(accepted(3)));
        assert_eq!(summary.accepted, 3);
        // The other two commands, and what their reports say. Each action's answer comes before its
        // command, alone when nothing else it shows changed.
        s.send(Action::Playback(Playback::Pause));
        assert_eq!(next(&s), Some(Event::Answered { answered: 3 }));
        assert_eq!(
            next(&s),
            Some(Event::Player(PlayerCommand::Playback(Playback::Pause)))
        );
        let played = PlayState {
            paused: true,
            at_ms: 1000,
        };
        s.report(PlayerReport::Played(Ok(played)));
        let (_, summary) = next_change(&s);
        assert_eq!(summary.status, Some(Status::Played(played)));
        s.send(Action::ClosePlayer);
        next_change(&s);
        assert_eq!(next(&s), Some(Event::Player(PlayerCommand::Close)));
        s.report(PlayerReport::Closed(Err(PlayerError::NotOpen)));
        let (_, summary) = next_change(&s);
        assert_eq!(
            summary.status,
            Some(Status::NotOpen {
                asked: Asked::Close
            })
        );
        // The selection on E02 since the accept, a file that is not on disk: the check says so,
        // once it has answered, and nothing goes to the player.
        s.send(Action::Play);
        assert!(next_change(&s).1.stamping);
        let (_, summary) = next_change(&s);
        assert!(!summary.stamping);
        assert_eq!(
            summary.status,
            Some(Status::Refused(Refusal::FileMissing {
                path: tests_support::path(2)
            }))
        );
    }

    // Another review in the same session, as `SwitchView` or `OpenView` swaps the view: B's rows in
    // place of A's, in one splice, under B's name; words that select nothing leave the view as it
    // was, and say why.
    #[test]
    fn open_view_shows_another_run_in_place_of_the_one_shown() {
        let dir = tempfile::tempdir().unwrap();
        let (mut store, a) = seeded(dir.path());
        let record = tests_support::file(5);
        let b = begin(&mut store, &[PathBuf::from(&record.path)]);
        save(
            &mut store,
            b.id,
            &record,
            vec![finding(0, 5, TYPO, FIXED, 1_000)],
        );
        let state = dir.path().join("state");
        let open = move || opened(store, state, &[a], false);
        let s = Arc::new(Session::start_with(open, answering));
        assert_eq!(next_change(&s).0.unwrap().inserted.len(), 2);
        s.send(Action::OpenView(vec![b.name.clone()]));
        // Its answer, before the view is read: the view is opening.
        let (rows, summary) = next_change(&s);
        assert_eq!(rows, None);
        assert_eq!(summary.status, Some(Status::OpeningView));
        assert_eq!(summary.answered, 1);
        let (rows, summary) = next_change(&s);
        let rows = rows.unwrap();
        assert_eq!((rows.at, rows.removed, rows.inserted.len()), (0, 2, 1));
        assert_eq!(rows.inserted[0].note, None);
        assert_eq!(summary.title, format!("run {}", b.name));
        assert_eq!(summary.status, None);
        // Then its file's note, once the file is checked: E05 is not on disk.
        let (rows, _) = next_change(&s);
        assert_eq!(rows.unwrap().inserted[0].note, Some(FileNote::Missing));
        s.send(Action::OpenView(vec!["nope".into()]));
        // Its answer, then the failed read's.
        let (rows, summary) = next_change(&s);
        assert_eq!(rows, None);
        assert_eq!(summary.status, Some(Status::OpeningView));
        assert_eq!(summary.answered, 2);
        let (rows, summary) = next_change(&s);
        assert_eq!(rows, None);
        assert_eq!(
            summary.status,
            Some(Status::Failed {
                what: Failure::Switch,
                error: "no run named nope".into(),
            })
        );
    }

    // The store's show folders, as review opens and again in the change that shows a decision
    // written, its count read then; a folder's view, opened by its path though it is not on disk,
    // marks that folder open, and the store is read again for it: a decision another process
    // wrote meanwhile is in the count.
    #[test]
    fn the_folders_come_as_review_opens_and_again_once_a_decision_is_written() {
        let dir = tempfile::tempdir().unwrap();
        let s = session(dir.path(), |_| {});
        let k_on = |to_review, open| FolderView {
            path: "/m/K-On!".into(),
            name: "K-On!".into(),
            to_review,
            open,
        };
        let changed = |s: &Arc<Session>| match next(s) {
            Some(Event::Changed {
                summary, folders, ..
            }) => (summary, folders),
            other => panic!("expected a change: {other:?}"),
        };
        assert_eq!(changed(&s).1, Some(vec![k_on(4, false)]));
        s.send(Action::Accept);
        // Its answer, before the write, which the store's count is read after.
        let (summary, folders) = changed(&s);
        assert_eq!((summary.saving, summary.answered, folders), (true, 1, None));
        let (summary, folders) = changed(&s);
        assert_eq!(summary.accepted, 3);
        assert_eq!(folders, Some(vec![k_on(1, false)]));
        // The last pending finding, E02's, rejected through a connection of its own, as another
        // process would: nothing here reads the store for it until the view changes.
        let mut other = Store::open_at(&dir.path().join("subcheck.db")).unwrap();
        other
            .decide(&[Decision {
                finding: 3,
                state: State::Rejected,
                edited: None,
                layout: None,
                at: Timestamp::UNIX_EPOCH,
                retime_skipped: Vec::new(),
            }])
            .unwrap();
        // The accept's message gives way to the view opening, while the view is still to read: the
        // folders as they were.
        s.send(Action::OpenFolder("/m/K-On!".into()));
        let (summary, folders) = changed(&s);
        assert_eq!((summary.status, folders), (Some(Status::OpeningView), None));
        let (summary, folders) = changed(&s);
        assert_eq!(summary.title, "K-On!");
        assert_eq!(folders, Some(vec![k_on(0, true)]));
    }

    /// The changes `serve` tells of `seeded`'s run, up to the one `last` says is the last, when
    /// `actions` all wait as it starts: as a UI's inputs wait that came faster than review took
    /// them.
    fn served_behind(actions: Vec<Action>, last: impl Fn(&Event) -> bool) -> Vec<Event> {
        let dir = tempfile::tempdir().unwrap();
        let (store, name) = seeded(dir.path());
        let state = dir.path().join("state");
        let (tx, queue) = mpsc::channel();
        let (events, told) = mpsc::channel();
        for action in actions {
            tx.send(Msg::Input(Input::Action(action))).unwrap();
        }
        let stop = tx.clone();
        let core = std::thread::spawn(move || {
            let opened = opened(store, state, &[name], false).unwrap();
            let mut review = opened.review;
            let mut runner = answering(Runner::new(opened.store, opened.state, tx));
            let shared = Mutex::new(Shared::default());
            serve(&mut review, &mut runner, &queue, &events, &shared);
        });
        let mut changes = Vec::new();
        loop {
            match told.recv_timeout(LIMIT).expect("a change") {
                Item::Event(event @ Event::Changed { .. }) => {
                    let done = last(&event);
                    changes.push(event);
                    if done {
                        break;
                    }
                }
                Item::Event(Event::Answered { .. }) => {}
                _ => panic!("the session ended"),
            }
        }
        stop.send(Msg::Stop).unwrap();
        core.join().unwrap();
        changes
    }

    /// The count a change says is left to review in the sample's one folder, if it says the
    /// folders.
    fn left_to_review(change: &Event) -> Option<usize> {
        let Event::Changed { folders, .. } = change else {
            panic!("not a change: {change:?}");
        };
        folders.as_ref().map(|f| f[0].to_review)
    }

    // Decisions that come faster than review takes them read the store's folders once, when the
    // last is written, and not once each: the read is every run's files and a count per folder.
    #[test]
    fn decisions_that_wait_on_each_other_read_the_folders_once_and_say_the_count_they_end_at() {
        // The row of three, then E02's finding: the first write alone would leave one to review.
        let actions = vec![Action::Accept, Action::Move(1), Action::Accept];
        let changes = served_behind(actions, |change| {
            let Event::Changed { summary, .. } = change else {
                unreachable!()
            };
            summary.accepted == 4 && !summary.saving && left_to_review(change).is_some()
        });
        let told: Vec<usize> = changes.iter().filter_map(left_to_review).collect();
        // As review opens, and once.
        assert_eq!(told, [4, 0]);
    }

    // A decision written with another input behind it leaves the folders unread, and when that
    // input is no decision, nothing after it reads them: they are read once the queue is empty,
    // and said in a change of their own.
    #[test]
    fn folders_a_decision_left_unread_are_read_when_no_input_waits() {
        let actions = vec![Action::Accept, Action::ShowPane(Pane::Files)];
        let changes = served_behind(actions, |change| left_to_review(change) == Some(1));
        let (last, before) = changes.split_last().unwrap();
        // The write's change came before, without them.
        assert!(before.iter().any(|change| matches!(
            change,
            Event::Changed { summary, folders: None, .. } if summary.accepted == 3 && !summary.saving
        )));
        let Event::Changed {
            rows,
            files,
            detail,
            summary,
            ..
        } = last
        else {
            unreachable!()
        };
        assert_eq!((rows, files, detail), (&None, &None, &None));
        assert_eq!(summary.pane, Pane::Files);
    }

    // `close`'s locked part first, with the core thread between `Play`'s change and its check:
    // neither the check nor the player's command it would lead to runs. No job runs, so no group
    // ends in this process.
    #[test]
    fn nothing_the_core_thread_was_to_do_runs_after_close() {
        let dir = tempfile::tempdir().unwrap();
        // E01 on disk, under its own name, so that the check finds it and the open would go out.
        let e01 = dir.path().join("K-On! - E01 - Episode.mkv");
        std::fs::write(&e01, "1").unwrap();
        let on_disk = e01.to_string_lossy().into_owned();
        let change = move |m: &mut Review| {
            for f in &mut m.run.findings {
                if f.file == tests_support::path(1) {
                    f.file.clone_from(&on_disk);
                }
            }
        };
        // The view's check, of E02 and E03 (E01's findings are under the path on disk), held at
        // its first: once it has started, the core thread has handed it to its lane, and takes
        // the lock again only for a step, so the lock taken here holds `Play`'s.
        let (share, stat) = Share::new(as_scanned());
        share.hold(&tests_support::path(2));
        let s = session_with(dir.path(), change, move |runner| runner.with_stat(stat));
        next(&s);
        assert_eq!(share.next(), Seen::Started(tests_support::path(2)));
        let mut held = lock(&s.shared);
        s.send(Action::Play);
        assert_eq!(next_change(&s).1.status, Some(opening_e01()));
        assert!(matches!(held.close(), (true, false, _)));
        drop(held);
        let stopped = Arc::clone(&s);
        within(move || {
            while stopped.inputs.send(Msg::Stop).is_ok() {
                std::thread::sleep(Duration::from_millis(10));
            }
        });
        // With the core thread gone, all it sent is on the channel, and nothing else writes to it:
        // the `close` played here was the first, and a later one writes nothing.
        let stream = s.stream.lock().unwrap();
        let after: Vec<Option<Event>> = stream
            .items
            .try_iter()
            .map(|item| match item {
                Item::Event(event) => Some(event),
                Item::End => None,
            })
            .collect();
        assert_eq!(after, []);
        assert_eq!(share.since(), [], "a check ran after close");
    }

    // An action that changes nothing a UI shows is answered alone, with the count of actions taken,
    // so that a UI that counts what it sends knows which event answers which action. One that
    // changes something is answered with the change, whose summary carries the count.
    #[test]
    fn an_action_that_changes_nothing_else_is_answered_alone() {
        let dir = tempfile::tempdir().unwrap();
        let s = session(dir.path(), |_| {});
        let (rows, summary) = next_change(&s);
        assert_eq!(summary.answered, 0);
        let last = rows.unwrap().inserted.pop().unwrap().key;
        s.send(Action::Move(1));
        let (_, summary) = next_change(&s);
        assert_eq!((summary.selected, summary.answered), (Some(1), 1));
        // At the last row a move goes nowhere, and a select of the row selected selects it again.
        s.send(Action::Move(1));
        assert_eq!(next(&s), Some(Event::Answered { answered: 2 }));
        s.send(Action::Select(last));
        assert_eq!(next(&s), Some(Event::Answered { answered: 3 }));
        // The change after them has the count as it now is.
        s.send(Action::Move(-1));
        let (_, summary) = next_change(&s);
        assert_eq!((summary.selected, summary.answered), (Some(0), 4));
    }

    // A task's result and the player's report are review's inputs, not the UI's actions: the
    // changes they lead to carry the count as it was, and one that changes nothing is silent.
    #[test]
    fn inputs_that_are_not_actions_do_not_count() {
        let dir = tempfile::tempdir().unwrap();
        let s = session(dir.path(), |_| {});
        next(&s);
        // The accept's answer, which says its save follows, then its write's result.
        s.send(Action::Accept);
        let (_, summary) = next_change(&s);
        assert_eq!((summary.saving, summary.answered), (true, 1));
        let (rows, summary) = next_change(&s);
        assert!(rows.is_some());
        assert_eq!((summary.accepted, summary.answered), (3, 1));
        let not_open = || PlayerReport::Closed(Err(PlayerError::NotOpen));
        s.report(not_open());
        let (_, summary) = next_change(&s);
        assert_eq!(
            summary.status,
            Some(Status::NotOpen {
                asked: Asked::Close
            })
        );
        assert_eq!(summary.answered, 1);
        // Said again, it changes nothing: the next change is the dismiss's answer.
        s.report(not_open());
        s.send(Action::Dismiss);
        let (_, summary) = next_change(&s);
        assert_eq!((summary.status, summary.answered), (None, 2));
    }

    #[test]
    fn a_clean_quit_ends_with_nothing_to_say() {
        let dir = tempfile::tempdir().unwrap();
        let s = session(dir.path(), |_| {});
        next(&s);
        s.send(Action::Dismiss);
        s.send(Action::Quit);
        let events = to_the_end(&s);
        assert_eq!(
            events[..2],
            [
                Event::Answered { answered: 1 },
                Event::Answered { answered: 2 }
            ],
            "the two answers, then the end: {events:?}"
        );
        assert_eq!(events.len(), 3, "{events:?}");
        assert_eq!(end_of(&events), (None, &[][..]));
    }

    #[test]
    fn a_failed_open_is_the_one_event_and_says_why() {
        let dir = tempfile::tempdir().unwrap();
        let (store, _) = seeded(dir.path());
        let state = dir.path().join("state");
        let s = Arc::new(Session::start(move || {
            opened(store, state, &["nope".into()], false)
        }));
        assert_eq!(
            next(&s),
            Some(Event::Ended {
                fatal: Some("no run named nope".into()),
                outro: vec![],
            })
        );
        assert_eq!(next(&s), None);
    }

    #[test]
    fn a_panic_opening_is_a_fatal_end() {
        let s = Arc::new(Session::start(|| panic!("boom")));
        assert_eq!(
            next(&s),
            Some(Event::Ended {
                fatal: Some("review panicked: boom".into()),
                outro: vec![],
            })
        );
        assert_eq!(next(&s), None);
    }

    /// The outro of `events`, which end on a panic of the loop's: `review panicked: `, then the
    /// panic's own text, which is Rust's and not ours to pin past its start.
    fn panicked_end(events: &[Event]) -> &[String] {
        let (fatal, outro) = end_of(events);
        let fatal = fatal.unwrap();
        assert!(
            fatal.starts_with("review panicked: index out of bounds"),
            "{fatal}"
        );
        outro
    }

    #[test]
    fn a_panic_on_the_first_publish_is_a_fatal_end() {
        // A row naming a finding the run does not have: making its view panics.
        let dir = tempfile::tempdir().unwrap();
        let s = session(dir.path(), |review| {
            review.rows.push(Row { members: vec![99] });
        });
        let events = to_the_end(&s);
        assert_eq!(events.len(), 1, "{events:?}");
        assert_eq!(panicked_end(&events), Vec::<String>::new());
        assert_eq!(next(&s), None);
    }

    #[test]
    fn a_panic_in_update_is_a_fatal_end() {
        // An undo step with no findings, which `refresh` and `switch` never leave: `update` panics
        // on the write's result, in the loop, after the store has run it.
        let dir = tempfile::tempdir().unwrap();
        let s = session(dir.path(), |review| {
            review.undo = vec![UndoRecord::default()];
        });
        let (rows, _) = next_change(&s);
        assert_eq!(rows.unwrap().inserted.len(), 2);
        s.send(Action::Undo);
        let events = to_the_end(&s);
        assert_eq!(
            events.len(),
            2,
            "the undo's answer, then the end: {events:?}"
        );
        assert!(
            matches!(
                &events[0],
                Event::Changed { summary, .. } if summary.saving && summary.answered == 1
            ),
            "{events:?}"
        );
        assert_eq!(panicked_end(&events), Vec::<String>::new());
        assert_eq!(next(&s), None);
    }

    #[test]
    fn a_panic_in_the_outro_of_a_clean_end_is_a_fatal_end() {
        // A scan said to have added more files to the run than a count holds: the outro sums them,
        // which overflows and panics in a test build. The status line goes by the dry run that
        // ended after it, so the outro is the first to sum them. Nothing runs and `review.fatal`
        // is empty, so `group::end` stays out of the test process.
        let dir = tempfile::tempdir().unwrap();
        let s = session(dir.path(), |review| {
            let p = &mut review.progress;
            p.start_apply(apply::ApplyKind::DryRun, String::new(), None);
            p.apply_ended(JobEnd::Failed("stopped".into()));
            p.adding = true;
            p.scan = Scan::Ended(JobEnd::Done(scan::Summary {
                checked: usize::MAX,
                failed: 1,
                ..scan::Summary::default()
            }));
        });
        next_change(&s);
        // Each step makes the record's outro too: review goes on all the same.
        s.send(Action::Undo);
        assert_eq!(
            next_change(&s).1.status,
            Some(Status::Refused(Refusal::NothingToUndo))
        );
        s.send(Action::Dismiss);
        next_change(&s);
        s.send(Action::Quit);
        let events = to_the_end(&s);
        assert_eq!(
            events.len(),
            2,
            "the quit's answer, then the end: {events:?}"
        );
        assert_eq!(events[0], Event::Answered { answered: 3 });
        let (fatal, outro) = end_of(&events);
        let fatal = fatal.unwrap();
        assert!(
            fatal.starts_with("review panicked: attempt to add with overflow"),
            "{fatal}"
        );
        assert_eq!(outro, Vec::<String>::new());
        assert_eq!(next(&s), None);
    }

    #[test]
    fn the_stream_stays_over_after_the_end_and_nothing_sent_then_matters() {
        let dir = tempfile::tempdir().unwrap();
        let s = session(dir.path(), |_| {});
        next(&s);
        s.send(Action::Quit);
        to_the_end(&s);
        for _ in 0..3 {
            assert_eq!(next(&s), None);
        }
        s.send(Action::Accept);
        s.report(PlayerReport::Opened(Ok(player::Opened { paused: true })));
        s.close();
        s.close();
        assert_eq!(next(&s), None);
    }

    #[test]
    fn close_ends_the_stream_at_once_whatever_the_core_thread_is_doing() {
        // The core thread stuck opening, as on a stalled mount, so it reads nothing of the queue.
        let (let_go, stuck) = mpsc::channel::<()>();
        let s = Arc::new(Session::start(move || {
            let _ = stuck.recv();
            anyhow::bail!("let go")
        }));
        // A UI's pump, waiting on the stream with its lock held. Nothing is on the stream, so once
        // the pump holds the lock it waits in `recv` with it, and `close` comes after.
        let pump = Arc::clone(&s);
        let (said, waiting) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = said.send(pump.next_event());
        });
        let held = Arc::clone(&s);
        within(move || {
            while !matches!(held.stream.try_lock(), Err(TryLockError::WouldBlock)) {
                std::thread::yield_now();
            }
        });
        let closing = Arc::clone(&s);
        within(move || closing.close());
        // `close`'s own end: review had not opened, so it has nothing to say.
        assert_eq!(
            waiting.recv_timeout(LIMIT).unwrap(),
            Some(Event::Ended {
                fatal: None,
                outro: vec![],
            })
        );
        assert_eq!(next(&s), None);
        // Twice is harmless, and so is what comes after.
        s.close();
        s.send(Action::Quit);
        s.report(PlayerReport::Closed(Ok(())));
        assert_eq!(next(&s), None);
        drop(let_go);
    }

    // The rows show before any file is checked, as on a share that does not answer; the notes
    // come once the check does.
    #[test]
    fn a_view_opens_before_its_files_are_checked() {
        let dir = tempfile::tempdir().unwrap();
        let (mut share, stat) =
            Share::new(Arc::new(|_: &Path| -> Option<(u64, Timestamp)> { None }));
        for ep in 1..=3 {
            share.hold(&tests_support::path(ep));
        }
        let s = session_with(dir.path(), |_| {}, move |runner| runner.with_stat(stat));
        let (rows, _) = next_change(&s);
        let rows = rows.unwrap().inserted;
        assert_eq!(rows.len(), 2);
        assert!(rows.iter().all(|row| row.note.is_none()), "{rows:?}");
        assert_eq!(share.next(), Seen::Started(tests_support::path(1)));
        share.let_go();
        let (rows, _) = next_change(&s);
        let notes: Vec<Option<FileNote>> = rows.unwrap().inserted.iter().map(|v| v.note).collect();
        assert_eq!(notes, [Some(FileNote::Missing); 2]);
    }

    // `Play`'s check, stuck, holds no action after it: the move is taken at once, and the press
    // still waits.
    #[test]
    fn a_stalled_check_holds_no_later_action() {
        let dir = tempfile::tempdir().unwrap();
        let (share, stat) = Share::new(as_scanned());
        share.hold(&tests_support::path(1));
        let s = session_with(dir.path(), |_| {}, move |runner| runner.with_stat(stat));
        next(&s);
        s.send(Action::Play);
        let (_, summary) = next_change(&s);
        assert_eq!(
            (summary.status, summary.stamping),
            (Some(opening_e01()), true)
        );
        // The view's check of E01 and `Play`'s, both stuck.
        for _ in 0..2 {
            assert_eq!(share.next(), Seen::Started(tests_support::path(1)));
        }
        s.send(Action::Move(1));
        let (_, summary) = change_within(&s, SOON);
        assert_eq!((summary.selected, summary.stamping), (Some(1), true));
    }

    // Three presses while the first's file does not answer: the second's check waits behind it,
    // the third's in place of the second's. Once the first answers, the third's runs, alone, and
    // alone opens.
    #[test]
    fn only_the_newest_press_waits_behind_a_check_and_alone_opens() {
        let dir = tempfile::tempdir().unwrap();
        let (mut share, stat) = Share::new(as_scanned());
        // The first row open, so that its members, one in each file, can each be pressed.
        let s = session_with(
            dir.path(),
            |m| {
                m.expanded.insert(0);
            },
            move |runner| runner.with_stat(stat),
        );
        next(&s);
        // The view's check of its three files first, so that what the share sees from here is
        // the presses'.
        let mut ended = 0;
        while ended < 3 {
            if let Seen::Ended(_) = share.next() {
                ended += 1;
            }
        }
        share.hold(&tests_support::path(1));
        s.send(Action::Play);
        next_change(&s);
        for member in [2, 4] {
            s.send(Action::Select(EntryKey::Member(member)));
            next_change(&s);
            s.send(Action::Play);
            next_change(&s);
        }
        // Answered once the core thread has handed the last press's check to its lane.
        s.send(Action::Dismiss);
        next(&s);
        share.let_go();
        let open = loop {
            match next(&s) {
                Some(Event::Player(command)) => break command,
                Some(Event::Changed { .. }) => {}
                other => panic!("{other:?}"),
            }
        };
        let PlayerCommand::Open { moment, .. } = open else {
            panic!("{open:?}")
        };
        assert_eq!(moment.file, tests_support::path(3));
        // E01's answer came first, on the same lane, and opened nothing.
        let (e01, e03) = (tests_support::path(1), tests_support::path(3));
        let seen = [share.next(), share.next(), share.next(), share.next()];
        assert_eq!(
            seen,
            [
                Seen::Started(e01.clone()),
                Seen::Ended(e01),
                Seen::Started(e03.clone()),
                Seen::Ended(e03)
            ]
        );
        assert_eq!(share.since(), []);
    }

    // Close Video while `Play` waits: the wait ends, the player is told to close, and the check's
    // late answer opens nothing.
    #[test]
    fn close_video_during_the_check_opens_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let (mut share, stat) = Share::new(as_scanned());
        share.hold(&tests_support::path(1));
        let s = session_with(dir.path(), |_| {}, move |runner| runner.with_stat(stat));
        next(&s);
        s.send(Action::Play);
        assert!(next_change(&s).1.stamping);
        s.send(Action::ClosePlayer);
        let (_, summary) = next_change(&s);
        let stopped = Status::StoppedWaiting {
            label: "E01".into(),
        };
        assert_eq!((summary.status, summary.stamping), (Some(stopped), false));
        assert_eq!(next(&s), Some(Event::Player(PlayerCommand::Close)));
        share.let_go();
        // E02 pressed after: its check runs on the same lane, after E01's, so once E02's open has
        // come, E01's late answer has been taken.
        s.send(Action::Move(1));
        next_change(&s);
        s.send(Action::Play);
        let mut events = Vec::new();
        while !matches!(events.last(), Some(Event::Player(_))) {
            events.push(next(&s).expect("the stream ended"));
        }
        let opened: Vec<&str> = events
            .iter()
            .filter_map(|e| match e {
                Event::Player(PlayerCommand::Open { moment, .. }) => Some(moment.file.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(opened, [tests_support::path(2)], "{events:?}");
        let Some(Event::Changed { summary, .. }) = events.iter().rev().nth(1) else {
            panic!("{events:?}")
        };
        assert!(!summary.stamping);
    }

    #[test]
    fn the_slow_word_reaches_the_status() {
        let dir = tempfile::tempdir().unwrap();
        let (share, stat) = Share::new(as_scanned());
        share.hold(&tests_support::path(1));
        let s = session_with(
            dir.path(),
            |_| {},
            move |runner| {
                runner
                    .with_stat(stat)
                    .with_slow_after(Duration::from_millis(50))
            },
        );
        next(&s);
        s.send(Action::Play);
        assert_eq!(next_change(&s).1.status, Some(opening_e01()));
        let (_, summary) = change_within(&s, SOON);
        let slow = Status::NotAnswering {
            label: "E01".into(),
        };
        assert_eq!((summary.status, summary.stamping), (Some(slow), true));
    }

    // A view switch whose read is stuck holds no action after it; the view comes once it answers.
    #[test]
    fn a_stalled_switch_holds_no_later_action() {
        let dir = tempfile::tempdir().unwrap();
        let (mut store, a) = seeded(dir.path());
        let record = tests_support::file(5);
        let b = begin(&mut store, &[PathBuf::from(&record.path)]);
        save(
            &mut store,
            b.id,
            &record,
            vec![finding(0, 5, TYPO, FIXED, 1_000)],
        );
        let (view_of, let_go) = held_view(store.run_view(&b).unwrap());
        let state = dir.path().join("state");
        let open = move || opened(store, state, &[a], false);
        let s = Arc::new(Session::start_with(open, move |runner| {
            answering(runner).with_view_of(view_of)
        }));
        next(&s);
        s.send(Action::SwitchView);
        assert_eq!(next_change(&s).1.status, Some(Status::OpeningView));
        s.send(Action::Move(1));
        let (_, summary) = change_within(&s, SOON);
        assert_eq!(summary.selected, Some(1));
        drop(let_go);
        let (rows, summary) = next_change(&s);
        assert_eq!(summary.title, format!("run {}", b.name));
        assert_eq!(rows.unwrap().inserted.len(), 1);
    }

    // `close` with `Play`'s check, a view's and a switch's read all stuck: it returns at once,
    // and their late answers, once they come, go nowhere.
    #[test]
    fn closing_does_not_wait_for_a_stalled_check() {
        let dir = tempfile::tempdir().unwrap();
        let (mut share, stat) = Share::new(as_scanned());
        for ep in 1..=3 {
            share.hold(&tests_support::path(ep));
        }
        let (let_go, gone) = mpsc::channel::<()>();
        let gone = Mutex::new(gone);
        let (read, done) = mpsc::channel();
        let view_of: ViewOf = Arc::new(move |_: &update::Switch| -> anyhow::Result<Run> {
            let _ = gone.lock().unwrap().recv_timeout(LIMIT);
            let _ = read.send(());
            anyhow::bail!("let go")
        });
        let s = session_with(
            dir.path(),
            |_| {},
            move |runner| runner.with_stat(stat).with_view_of(view_of),
        );
        next(&s);
        s.send(Action::Play);
        next_change(&s);
        s.send(Action::SwitchView);
        next_change(&s);
        // Answered once the core thread has handed the switch to its lane.
        s.send(Action::Dismiss);
        next(&s);
        let closing = Arc::clone(&s);
        within_for(Duration::from_secs(1), move || closing.close());
        let events = to_the_end(&s);
        assert_eq!(end_of(&events), (None, &[][..]));
        share.let_go();
        drop(let_go);
        // The view's three files and `Play`'s, and the switch's read: each answers, to no one.
        let mut ended = 0;
        while ended < 4 {
            if let Seen::Ended(_) = share.next() {
                ended += 1;
            }
        }
        done.recv_timeout(LIMIT).unwrap();
        assert_eq!(next(&s), None);
    }

    #[test]
    fn the_summary_says_a_play_waits_for_its_check() {
        let dir = tempfile::tempdir().unwrap();
        let s = session(dir.path(), |_| {});
        assert!(!next_change(&s).1.stamping);
        s.send(Action::Play);
        assert!(next_change(&s).1.stamping);
        assert!(!next_change(&s).1.stamping);
        assert!(
            matches!(
                next(&s),
                Some(Event::Player(PlayerCommand::Open { how: How::Load, .. }))
            ),
            "the sample's E01, found as scanned, opens"
        );
    }

    // The change that ends `Play`'s wait for its file's check says that the player's Open follows
    // it; no other change does: not the view as it opens, the change as the check starts or the
    // change after the player's answer, nor the answer to a seek in the open file or a close.
    #[test]
    fn only_the_change_an_open_follows_says_so() {
        let dir = tempfile::tempdir().unwrap();
        let s = session(dir.path(), |_| {});
        let waits =
            |(_, summary): (Option<Splice>, Summary)| (summary.stamping, summary.open_follows);
        assert_eq!(waits(next_change(&s)), (false, false));
        s.send(Action::Play);
        assert_eq!(waits(next_change(&s)), (true, false));
        assert_eq!(waits(next_change(&s)), (false, true));
        assert!(matches!(
            next(&s),
            Some(Event::Player(PlayerCommand::Open { .. }))
        ));
        s.report(PlayerReport::Opened(Ok(player::Opened { paused: true })));
        assert_eq!(waits(next_change(&s)), (false, false));
        // Nothing else the UI shows changes: the action's answer alone.
        s.send(Action::Playback(Playback::Seek(5)));
        assert_eq!(next(&s), Some(Event::Answered { answered: 2 }));
        assert_eq!(
            next(&s),
            Some(Event::Player(PlayerCommand::Playback(Playback::Seek(5))))
        );
        s.send(Action::ClosePlayer);
        assert_eq!(waits(next_change(&s)), (false, false));
        assert_eq!(next(&s), Some(Event::Player(PlayerCommand::Close)));
    }

    // A decision's change says that its save follows, keeping the line as it was; the save's
    // answer is the next change, which says what the action did. Undo saves too.
    #[test]
    fn a_change_says_a_save_follows_while_a_write_is_still_to_run() {
        let dir = tempfile::tempdir().unwrap();
        let s = session(dir.path(), |_| {});
        assert!(!next_change(&s).1.saving);
        s.send(Action::Undo);
        let nothing_to_undo = Some(Status::Refused(Refusal::NothingToUndo));
        assert_eq!(next_change(&s).1.status, nothing_to_undo);
        s.send(Action::Accept);
        let (_, summary) = next_change(&s);
        assert_eq!((summary.saving, summary.status), (true, nothing_to_undo));
        let (_, summary) = next_change(&s);
        assert_eq!((summary.saving, summary.status), (false, Some(accepted(3))));
        s.send(Action::Move(1));
        assert!(!next_change(&s).1.saving);
        s.send(Action::Undo);
        assert!(next_change(&s).1.saving);
        let (_, summary) = next_change(&s);
        assert!(!summary.saving);
        assert!(matches!(summary.status, Some(Status::Undone { .. })));
    }

    // The row the video was opened for crosses while a video is open, wherever the selection goes.
    #[test]
    fn the_summary_says_the_row_the_video_was_opened_for() {
        let dir = tempfile::tempdir().unwrap();
        let s = session(dir.path(), |_| {});
        assert_eq!(next_change(&s).1.video_row, None);
        s.send(Action::Play);
        assert!(next_change(&s).1.stamping);
        assert!(next_change(&s).1.open_follows);
        assert!(matches!(
            next(&s),
            Some(Event::Player(PlayerCommand::Open { .. }))
        ));
        s.report(PlayerReport::Opened(Ok(player::Opened { paused: true })));
        assert_eq!(next_change(&s).1.video_row, Some(0));
        s.send(Action::Move(1));
        let (_, summary) = next_change(&s);
        assert_eq!((summary.video_row, summary.selected), (Some(0), Some(1)));
        s.send(Action::ClosePlayer);
        assert_eq!(next_change(&s).1.video_row, None);
    }

    #[test]
    fn the_summary_says_whether_a_video_is_open_and_a_press_is_held() {
        let dir = tempfile::tempdir().unwrap();
        let s = session(dir.path(), |_| {});
        let says = |(_, summary): (Option<Splice>, Summary)| (summary.video_open, summary.held);
        assert_eq!(says(next_change(&s)), (false, false));
        s.send(Action::Playback(Playback::Pause));
        assert_eq!(says(next_change(&s)), (true, true));
        assert_eq!(says(next_change(&s)), (true, false));
        assert!(matches!(
            next(&s),
            Some(Event::Player(PlayerCommand::Open { play: true, .. }))
        ));
        s.report(PlayerReport::Opened(Ok(player::Opened { paused: false })));
        assert_eq!(says(next_change(&s)), (true, false));
        s.send(Action::ClosePlayer);
        assert_eq!(says(next_change(&s)), (false, false));
    }

    // A move while the video follows asks the UI to wake review a settle later, on the clock review
    // reads its `now` from. A wake before then is answered alone, with nothing opened: the next
    // event is the later wake's change, which drops the wake and starts the check of the row the
    // move landed on.
    #[test]
    fn the_summary_says_when_review_wants_its_wake() {
        let dir = tempfile::tempdir().unwrap();
        let s = session(dir.path(), |_| {});
        next(&s);
        s.send(Action::SetFollowing(true));
        assert_eq!(next(&s), Some(Event::Answered { answered: 1 }));
        s.send(Action::Play);
        assert!(next_change(&s).1.stamping);
        assert!(next_change(&s).1.open_follows);
        assert!(matches!(
            next(&s),
            Some(Event::Player(PlayerCommand::Open { .. }))
        ));
        s.report(PlayerReport::Opened(Ok(player::Opened { paused: true })));
        next_change(&s);
        let before = Timestamp::now();
        s.send(Action::Move(1));
        let (_, summary) = next_change(&s);
        let after = Timestamp::now();
        let wake = summary.wake.expect("the move asks for a wake");
        assert!(
            before + update::FOLLOW_SETTLE <= wake && wake <= after + update::FOLLOW_SETTLE,
            "{before} {wake} {after}"
        );
        s.send(Action::Wake);
        let answer = next(&s);
        // Only an answer seen before `wake` was decided before it: a slow machine checks nothing
        // here.
        if Timestamp::now() < wake {
            assert_eq!(answer, Some(Event::Answered { answered: 4 }));
        }
        let summary = match answer {
            Some(Event::Answered { .. }) => {
                while Timestamp::now() <= wake {
                    std::thread::sleep(Duration::from_millis(5));
                }
                s.send(Action::Wake);
                next_change(&s).1
            }
            // A core thread that took the first Wake at `wake` or after followed with it.
            Some(Event::Changed { summary, .. }) => summary,
            other => panic!("expected the wake's answer: {other:?}"),
        };
        assert_eq!((summary.wake, summary.stamping), (None, true));
    }

    // Two presses on files whose checks answer, the second after the first's Open went out: the UI
    // is told twice that an Open follows. A press publishes a change of its own between the two, so
    // the reset itself is pinned by `an_open_follows_is_sent_again_after_an_open_went_out`, which
    // publishes no other change between the two.
    #[test]
    fn two_presses_through_a_session_each_say_an_open_follows() {
        let dir = tempfile::tempdir().unwrap();
        let s = session(dir.path(), |_| {});
        next(&s);
        let mut follows = Vec::new();
        for press in 0..2 {
            if press == 1 {
                s.send(Action::Move(1));
            }
            s.send(Action::Play);
            loop {
                match next(&s).expect("the stream ended") {
                    Event::Changed { summary, .. } if summary.open_follows => follows.push(press),
                    Event::Player(PlayerCommand::Open { .. }) => break,
                    _ => {}
                }
            }
            s.report(PlayerReport::Opened(Ok(player::Opened { paused: true })));
        }
        assert_eq!(follows, [0, 1]);
    }

    // A Space while `Play`'s check is stuck: the line says the video will play, and the Open the
    // answer sends carries it, after a change that says an Open follows. The check is held so
    // that the Space comes before the answer, as it does on a slow share.
    #[test]
    fn a_held_space_rides_in_the_open_and_the_change_before_says_so() {
        let dir = tempfile::tempdir().unwrap();
        let (mut share, stat) = Share::new(as_scanned());
        share.hold(&tests_support::path(1));
        let s = session_with(dir.path(), |_| {}, move |runner| runner.with_stat(stat));
        next(&s);
        s.send(Action::Play);
        assert_eq!(next_change(&s).1.status, Some(opening_e01()));
        s.send(Action::Playback(Playback::Pause));
        let will_play = Status::Opening {
            label: "E01".into(),
            at_ms: 165_060,
            play: true,
        };
        let (_, summary) = next_change(&s);
        assert_eq!(
            (summary.status, summary.stamping),
            (Some(will_play.clone()), true)
        );
        share.let_go();
        let mut before = None;
        let open = loop {
            match next(&s).expect("the stream ended") {
                Event::Changed { summary, .. } => before = Some(summary),
                Event::Player(command) => break command,
                _ => {}
            }
        };
        let before = before.expect("no change before the Open");
        assert!(before.open_follows);
        assert_eq!(before.status, Some(will_play));
        assert!(
            matches!(open, PlayerCommand::Open { play: true, .. }),
            "{open:?}"
        );
    }

    // The same view published before an Open, then before none: the second is sent all the same,
    // so that a UI does not go on reading that an Open follows. A seek or a close is no Open.
    #[test]
    fn a_change_in_whether_an_open_follows_alone_is_sent() {
        let m = sample();
        let mut sent = told(&m);
        let open = Effect::Player(PlayerCommand::Open {
            moment: Moment {
                file: tests_support::path(1),
                start_us: 0,
                sid: None,
                aid: None,
            },
            how: How::Seek,
            options: vec![],
            play: false,
            force_pause: false,
            existing_only: false,
        });
        let others = [
            Effect::Player(PlayerCommand::Playback(Playback::Seek(5))),
            Effect::Player(PlayerCommand::Close),
        ];
        let mut events = Vec::new();
        let mut emit = |event: Event| events.push(event);
        sent.publish(&m, &others, &mut emit);
        sent.publish(&m, [&others[0], &open], &mut emit);
        sent.publish(&m, &others, &mut emit);
        sent.publish(&m, &others, &mut emit);
        let follows: Vec<bool> = events
            .iter()
            .map(|event| match event {
                Event::Changed {
                    rows: None,
                    summary,
                    ..
                } => summary.open_follows,
                other => panic!("{other:?}"),
            })
            .collect();
        assert_eq!(follows, [true, false]);
    }

    // Two Opens with no change between them: the bridge counts the first as using up
    // `open_follows`, so the second's true is sent although the last summary sent said true too.
    // The reset covers any later true, whichever step's Open it is.
    #[test]
    fn an_open_follows_is_sent_again_after_an_open_went_out() {
        let m = sample();
        let mut sent = told(&m);
        let command = PlayerCommand::Open {
            moment: Moment {
                file: tests_support::path(1),
                start_us: 0,
                sid: None,
                aid: None,
            },
            how: How::Seek,
            options: vec![],
            play: false,
            force_pause: false,
            existing_only: false,
        };
        let open = Effect::Player(command.clone());
        let mut events = Vec::new();
        let mut emit = |event: Event| events.push(event);
        sent.publish(&m, [&open], &mut emit);
        sent.emitted(&command);
        sent.publish(&m, [&open], &mut emit);
        let follows: Vec<bool> = events
            .iter()
            .map(|event| match event {
                Event::Changed { summary, .. } => summary.open_follows,
                other => panic!("{other:?}"),
            })
            .collect();
        assert_eq!(follows, [true, true]);
    }

    /// What a UI holds of a session: each list, each splice applied to it as it comes, and the
    /// detail and the logs as last sent.
    #[derive(Debug, Default, PartialEq)]
    struct Held {
        rows: Vec<EntryView>,
        files: Vec<FileView>,
        detail: Option<Detail>,
        logs: Option<FileLogs>,
    }

    impl Held {
        /// What `m` shows now, as a UI that has applied every change would hold it.
        fn of(m: &Review) -> Held {
            Held {
                rows: entry_views(m),
                files: file_views(m),
                detail: m.detail(),
                logs: file_logs(m),
            }
        }

        /// `event` taken in, as a UI does, whatever its order.
        fn take(&mut self, event: Event) {
            let Event::Changed {
                rows,
                detail,
                files,
                logs,
                ..
            } = event
            else {
                return;
            };
            if let Some(s) = rows {
                self.rows.splice(s.at..s.at + s.removed, s.inserted);
            }
            if let Some(s) = files {
                self.files.splice(s.at..s.at + s.removed, s.inserted);
            }
            if let Some(detail) = detail {
                self.detail = detail;
            }
            if let Some(logs) = logs {
                self.logs = logs;
            }
        }
    }

    // Each kind of action but three (`Quit` and `Interrupt` end review, `Playback` is the
    // player's), and no yes to `Recheck` or `Apply`, which would start a real job: a scan's
    // inputs and a dry run's follow the actions, fed in as their jobs send them.
    #[test]
    #[allow(clippy::too_many_lines)] // the actions, a scan's and a dry run's inputs, a read-back
    fn every_change_applied_to_what_a_ui_holds_makes_both_lists_the_detail_and_the_logs() {
        let dir = tempfile::tempdir().unwrap();
        let (store, name) = seeded(dir.path());
        let db = store.path().to_path_buf();
        let run = name.clone();
        let Opened {
            store,
            state,
            mut review,
        } = opened(store, dir.path().join("state"), &[name], false).unwrap();
        let (tx, rx) = mpsc::channel();
        let mut runner = Runner::new(store, state, tx).with_slow_after(LIMIT);
        let mut sent = Sent::default();
        let open = Mutex::new(Shared::default());
        let mut held = Held::default();
        held.take(sent.change(&review).unwrap());
        assert_eq!(held, Held::of(&review));
        // Each input, then what the check lanes send while review waits for a switch or `Play`'s
        // check, in turn, as the core thread takes them from its queue. A view's notes come when
        // they come, and are taken with the next answer waited for, if any.
        let mut go = |review: &mut Review, sent: &mut Sent, input: Input, held: &mut Held| {
            let mut next = Some(input);
            while let Some(input) = next.take() {
                let what = format!("{input:?}");
                let mut heard = Vec::new();
                step(
                    review,
                    &mut runner,
                    sent,
                    input,
                    &mut |e| heard.push(e),
                    &open,
                );
                for event in heard {
                    held.take(event);
                }
                assert_eq!(*held, Held::of(review), "after {what}");
                if review.switching.is_some() || review.stamping.is_some() {
                    let Ok(Msg::Input(input)) = rx.recv_timeout(LIMIT) else {
                        panic!("no answer came from a check's lane, after {what}");
                    };
                    next = Some(input);
                }
            }
        };
        let only = |state| Action::SetFilter(Filter::Only(state));
        for action in [
            Action::Toggle,
            Action::Select(EntryKey::Member(2)),
            Action::Accept,
            Action::Reject,
            Action::Undo,
            only(State::Pending),
            Action::Accept,
            only(State::Accepted),
            Action::Select(EntryKey::Row(vec![3])),
            Action::SetFilter(Filter::All),
            Action::NextFile,
            Action::PreviousFile,
            Action::Clear,
            Action::Edit,
            Action::Reword("Fixed by hand.".into()),
            Action::Undo,
            Action::Undo,
            Action::Toggle,
            Action::Select(EntryKey::Row(vec![3])),
            Action::Reject,
            only(State::Rejected),
            Action::Accept,
            Action::SetFilter(Filter::All),
            Action::SwitchView,
            Action::Toggle,
            Action::SwitchView,
            Action::Play,
            Action::Wake,
            Action::ClosePlayer,
            Action::ShowPane(Pane::Files),
            Action::SelectFile(tests_support::path(3)),
            Action::SelectFile(tests_support::path(2)),
            Action::ShowFileFindings,
            Action::ShowPane(Pane::Findings),
            Action::Dismiss,
            Action::Move(1),
            Action::Edit,
            Action::CancelEdit,
            Action::ShowPane(Pane::Files),
        ] {
            go(&mut review, &mut sent, Input::Action(action), &mut held);
        }
        // Each question opens, and a no lets it go.
        for (action, asks) in [
            (Action::Recheck, true),
            (Action::Answer(false), false),
            (Action::ShowPane(Pane::Findings), false),
            (Action::Apply { dry_run: false }, true),
            (Action::Answer(false), false),
        ] {
            let what = format!("{action:?}");
            go(&mut review, &mut sent, Input::Action(action), &mut held);
            assert_eq!(review.question().is_some(), asks, "after {what}");
        }
        // The run's view opened again.
        for action in [Action::OpenView(vec![run.clone()]), Action::Move(-1)] {
            go(&mut review, &mut sent, Input::Action(action), &mut held);
        }
        // A scan of E02 and E03: the rows of their findings turn as it checks them, the lyric's
        // still for E03 once E02 is done, and none once the scan has failed with E03 left queued.
        let turning = |held: &Held| held.rows.iter().filter(|v| v.checking).count();
        let queued = scan::Event::Queued(vec![
            tests_support::path(2).into(),
            tests_support::path(3).into(),
        ]);
        go(&mut review, &mut sent, Input::Scan(queued), &mut held);
        let all = turning(&held);
        assert!(all > 1, "{held:?}");
        let reading = scan::Event::Reading(tests_support::path(2).into());
        go(&mut review, &mut sent, Input::Scan(reading), &mut held);
        let done = scan::Event::Finished {
            path: tests_support::path(2).into(),
            error: None,
            findings: 0,
            lines: vec!["E02: no findings".into()],
        };
        go(&mut review, &mut sent, Input::Scan(done), &mut held);
        assert!((1..all).contains(&turning(&held)), "{held:?}");
        let failed = Input::ScanEnded(JobEnd::Failed("the store is locked".into()));
        go(&mut review, &mut sent, failed, &mut held);
        assert_eq!(turning(&held), 0, "{held:?}");
        // A dry run of E02's fix: its file's stage and log, and its findings' marks.
        review.progress.start_apply(
            apply::ApplyKind::DryRun,
            format!("subcheck apply {run} --dry-run"),
            None,
        );
        let dry = [
            apply::Event::Queued(vec![tests_support::path(2)]),
            apply::Event::Stage(tests_support::path(2), apply::Stage::Plan),
            apply::Event::Done {
                path: tests_support::path(2),
                outcomes: vec![(2, apply::patch::Outcome::Patched)],
                remuxed: false,
                marked: vec![],
                restamped: None,
                text: "E02: would apply 1".into(),
                command: None,
            },
        ];
        for event in dry {
            go(&mut review, &mut sent, Input::Apply(event), &mut held);
        }
        let ended = Input::ApplyEnded(JobEnd::Done(apply::Summary {
            fixed: 1,
            ..apply::Summary::default()
        }));
        go(&mut review, &mut sent, ended, &mut held);
        assert_eq!(
            held.files[1].applying,
            Some(ApplyStage::Done {
                kind: apply::ApplyKind::DryRun,
                remuxed: false,
                counts: Counts {
                    applied: 1,
                    ..Counts::default()
                },
            })
        );
        assert_eq!(
            held.logs.as_ref().unwrap().apply_log,
            ["E02: would apply 1"]
        );
        // E02 checked again, on another connection as a scan's thread has: the lyric back, the
        // snacks line gone, a new line early on. The rows are made again from the store.
        let mut scans = Store::open_at(&db).unwrap();
        let scan = scans.scan_named(&run).unwrap().unwrap();
        let record = tests_support::file(2);
        let e02 = vec![
            tests_support::finding(0, 2, TYPO, FIXED, 165_060),
            tests_support::finding(0, 2, "An erly line.", "An early line.", 1_000),
        ];
        save(&mut scans, scan.id, &record, e02);
        let appended = scan::Event::Appended(vec![Record::File(record)]);
        go(&mut review, &mut sent, Input::Scan(appended), &mut held);
        assert!(held.rows.iter().any(|v| v.original == "An erly line."));
        // A check's end, then an apply's, as they come from the queue: each reads the folders
        // again before the change it leads to, which carries them, so that decisions another
        // process made meanwhile, here on a connection of their own, are in the counts. Every
        // finding to pending, then to rejected, so that each moves.
        let ids: Vec<u64> = review.run.findings.iter().map(|f| f.id).collect();
        let mut other = Store::open_at(&db).unwrap();
        for (state, input) in [
            (
                State::Pending,
                Input::ScanEnded(JobEnd::Done(scan::Summary::default())),
            ),
            (
                State::Rejected,
                Input::ApplyEnded(JobEnd::Done(apply::Summary::default())),
            ),
        ] {
            let before = sent.shelf.clone();
            let decisions: Vec<Decision> = ids
                .iter()
                .map(|&finding| Decision {
                    finding,
                    state,
                    edited: None,
                    layout: None,
                    at: Timestamp::UNIX_EPOCH,
                    retime_skipped: Vec::new(),
                })
                .collect();
            other.decide(&decisions).unwrap();
            let now = other.show_folders().unwrap();
            assert_ne!(before, now);
            go(&mut review, &mut sent, input, &mut held);
            assert_eq!(sent.shelf, now);
            let told: Vec<FolderView> =
                now.iter().map(|f| FolderView::of(f, &review.run)).collect();
            assert_eq!(sent.folders, told);
        }
    }

    #[test]
    fn repeated_find_misses_each_emit_changed_with_incremented_seq() {
        let dir = tempfile::tempdir().unwrap();
        let s = session(dir.path(), |_| {});
        assert!(matches!(next(&s), Some(Event::Changed { .. })));

        s.send(Action::Find {
            query: "nope".into(),
            back: false,
        });
        let (_, first) = next_change(&s);
        assert_eq!(
            first.last_find,
            Some(FindOutcome {
                seq: 1,
                matched: false,
            })
        );

        s.send(Action::Find {
            query: "nope".into(),
            back: false,
        });
        let (_, second) = next_change(&s);
        assert_eq!(
            second.last_find,
            Some(FindOutcome {
                seq: 2,
                matched: false,
            })
        );
    }

    const CHILD: &str = "review::session::tests::child_that_ends_a_session";

    /// A database in `dir` with one finding, accepted, on a FIFO no one writes to: a job that opens
    /// it waits there for good, as on a stalled mount, where a dry run on a real file could end
    /// before the test has acted on it.
    fn stalled(dir: &Path) -> (Store, String) {
        let fifo = dir.join("stalled.mkv");
        let made = Command::new("mkfifo").arg(&fifo).status().unwrap();
        assert!(made.success());
        let path = fifo.to_string_lossy().into_owned();
        let mut store = Store::open_at(&dir.join("subcheck.db")).unwrap();
        let scan = begin(&mut store, std::slice::from_ref(&fifo));
        let record = FileRecord {
            path: path.clone(),
            ..tests_support::file(1)
        };
        let finding = Finding {
            file: path,
            ..tests_support::finding(0, 1, TYPO, FIXED, 0)
        };
        save(&mut store, scan.id, &record, vec![finding]);
        let accepted = Decision {
            finding: 1,
            state: State::Accepted,
            edited: None,
            layout: None,
            at: Timestamp::UNIX_EPOCH,
            retime_skipped: Vec::new(),
        };
        store.decide(&[accepted]).unwrap();
        (store, scan.name)
    }

    /// A session with a dry run under way that never ends (see [`stalled`]), `change` done to its
    /// review as it opens; and the name of its run. Returns once the review says a job runs and
    /// its start is marked, so that a `close` after it sees the job: the change comes before the
    /// effect that starts it.
    fn during_a_job(
        dir: &Path,
        change: impl FnOnce(&mut Review) + Send + 'static,
    ) -> (Arc<Session>, String) {
        let (store, name) = stalled(dir);
        let state = dir.join("state");
        let selector = [name.clone()];
        let s = Arc::new(Session::start(move || {
            let mut opened = opened(store, state, &selector, false)?;
            change(&mut opened.review);
            Ok(opened)
        }));
        s.send(Action::Apply { dry_run: true });
        while !next_change(&s).1.busy {}
        let marked = Arc::clone(&s);
        within(move || {
            while !lock(&marked.shared).job {
                std::thread::yield_now();
            }
        });
        (s, name)
    }

    /// A process group of its own, as a job's mkvmerge or LLM call is. `group::end` kills it, and
    /// nothing else here shows `end` ran: a dry run only reads, so it starts no group. Started once
    /// the session is set up, so that its 20 s are the ending's alone, and a slow machine's setup
    /// cannot run them out, which would look like `end` not running. Its guard is never dropped:
    /// one dropped after `end` would wait forever.
    fn a_group() -> Child {
        let (child, registered) = group::spawn(
            Command::new("sleep")
                .arg("20")
                .stdout(Stdio::null())
                .stderr(Stdio::null()),
        )
        .unwrap();
        std::mem::forget(registered);
        child
    }

    /// That `group::end` ran: a group's `sleep` died of its SIGKILL, and did not run out.
    fn assert_ended(mut group: Child) {
        let status = within(move || group.wait().unwrap());
        assert_eq!(status.signal(), Some(libc::SIGKILL), "{status}");
    }

    /// Whether `group` dies of a SIGKILL within `limit`.
    fn killed_within(group: &mut Child, limit: Duration) -> bool {
        let deadline = Instant::now() + limit;
        while Instant::now() < deadline {
            if let Some(status) = group.try_wait().unwrap() {
                return status.signal() == Some(libc::SIGKILL);
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        false
    }

    /// The store in `dir` held by a write of another connection's, as another process can hold
    /// it: review's writes wait for it, up to the store's busy timeout.
    fn hold_the_store(dir: &Path) -> rusqlite::Connection {
        let held = rusqlite::Connection::open(dir.join("subcheck.db")).unwrap();
        held.execute_batch("BEGIN IMMEDIATE").unwrap();
        held
    }

    /// Whether something reads `fifo` within `limit`: the stalled dry run, had it started.
    fn read_within(fifo: &Path, limit: Duration) -> bool {
        let deadline = Instant::now() + limit;
        while Instant::now() < deadline {
            // With no reader, a writer's open that does not wait fails.
            let open = OpenOptions::new()
                .write(true)
                .custom_flags(libc::O_NONBLOCK)
                .open(fifo);
            if open.is_ok() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        false
    }

    /// A file in `dir` whose making waits until the returned sender sends or goes: `group::end`
    /// removes the files last, under the lock the making holds, so an `end` started after this
    /// waits in it, once the groups are dead, until then.
    fn holding_end(dir: &Path) -> Sender<()> {
        let (entered, inside) = mpsc::channel();
        let (let_go, held) = mpsc::channel::<()>();
        let file = dir.join("being-made");
        std::thread::spawn(move || {
            let made = group::create_removing(&file, |path| {
                let _ = entered.send(());
                let _ = held.recv();
                std::fs::write(path, "")
            });
            // Dropped after `end`, it would wait forever.
            std::mem::forget(made);
        });
        inside.recv_timeout(LIMIT).unwrap();
        let_go
    }

    /// That `outro`, of a job stopped on run `name`, ends on the command that finishes it.
    fn says_how_to_finish(outro: &[String], name: &str) {
        let finish = format!("Finish it with: subcheck apply {name} --dry-run");
        assert_eq!(outro.last(), Some(&finish), "{outro:?}");
    }

    /// Run by `in_a_child`. Each way of ending a session runs here, in a process of its own:
    /// `group::end` holds `group`'s registry for good, process-wide, and `cargo test` runs this
    /// binary's tests in one process, where every later test that starts a group would wait
    /// forever. (nextest gives each test a process, so the local gate alone would not show it.)
    /// The same goes for reading the environment: `Command::env` sets it for the child alone.
    #[test]
    #[ignore = "the child of the tests of how a session ends"]
    #[allow(clippy::too_many_lines)] // an arm for every way a session ends
    fn child_that_ends_a_session() {
        let Some(how) = std::env::var_os("SUBCHECK_TEST_HOW") else {
            return;
        };
        let dir = PathBuf::from(std::env::var_os("SUBCHECK_TEST_DIR").unwrap());
        let dir = dir.as_path();
        match how.to_str().unwrap() {
            "close" => {
                let (s, name) = during_a_job(dir, |_| {});
                // The core thread stuck in a write, on a store another process holds: Reject's
                // answer comes before its write runs, the change that says its save follows, or an
                // answer alone. The dry run's steps change what shows, and answer nothing.
                let held = hold_the_store(dir);
                s.send(Action::Reject);
                loop {
                    match next(&s) {
                        Some(Event::Answered { .. }) => break,
                        Some(Event::Changed { summary, .. }) if summary.saving => break,
                        Some(Event::Changed { .. }) => {}
                        other => panic!("expected Reject's answer: {other:?}"),
                    }
                }
                let mut group = a_group();
                let closing = Arc::clone(&s);
                within(move || closing.close());
                // Not when the core thread could next stop, the write's busy timeout away.
                assert!(killed_within(&mut group, Duration::from_secs(2)));
                // What was queued before, then `close`'s end, with how to finish the dry run.
                let events = to_the_end(&s);
                let (fatal, outro) = end_of(&events);
                assert_eq!(fatal, None);
                says_how_to_finish(outro, &name);
                assert_eq!(next(&s), None);
                drop(held);
            }
            "close-server" => {
                use std::sync::atomic::AtomicUsize;

                use crate::test_support::{FakeServer, Reply, chat_reply, models_reply};

                // A scan of four chunks, one call at a time, through a server: no process of the
                // job's for `group::end` to reach. The first call waits until it is let go.
                let (show, _) = copy_fixture_to(dir, "Show", "E01.mkv");
                let calls = Arc::new(AtomicUsize::new(0));
                let counted = Arc::clone(&calls);
                let (in_call_tx, in_call_rx) = mpsc::channel::<()>();
                let (let_go_tx, let_go_rx) = mpsc::channel::<()>();
                let in_call_tx = Mutex::new(in_call_tx);
                let let_go_rx = Mutex::new(let_go_rx);
                let server =
                    FakeServer::start(move |r| match (r.method.as_str(), r.path.as_str()) {
                        ("GET", "/v1/models") => models_reply(&["m"]),
                        ("POST", "/v1/chat/completions") => {
                            if counted.fetch_add(1, Ordering::SeqCst) == 0 {
                                let _ = in_call_tx.lock().unwrap().send(());
                                let _ = let_go_rx.lock().unwrap().recv_timeout(LIMIT);
                            }
                            chat_reply("NONE")
                        }
                        _ => Reply::status(404, "{}"),
                    });
                let config = dir.join("config.toml");
                std::fs::write(
                    &config,
                    format!(
                        "[llm.srv]\nurl = \"{}\"\njobs = 1\nchunk_lines = 1\n",
                        server.url
                    ),
                )
                .unwrap();
                let (s, _observe) = open_empty_session(dir, config);
                s.send(start_scan_req(show.clone(), "srv"));
                in_call_rx.recv_timeout(LIMIT).unwrap();
                let marked = Arc::clone(&s);
                within(move || {
                    while lock(&marked.shared).cancel.is_none() {
                        std::thread::yield_now();
                    }
                });
                let closing = Arc::clone(&s);
                within(move || closing.close());
                // The call under way is answered, and the scan asks for no other chunk: with the
                // job left running, the three calls left would follow at once.
                let_go_tx.send(()).unwrap();
                std::thread::sleep(Duration::from_secs(1));
                assert_eq!(calls.load(Ordering::SeqCst), 1);
                // The scan had recorded nothing, and stopped that way its run is deleted unless
                // the call under way still records its use: the outro, written before either, gives
                // the command that starts the scan over, which needs no run.
                let events = to_the_end(&s);
                let (fatal, outro) = end_of(&events);
                assert_eq!(fatal, None);
                assert_eq!(
                    outro,
                    [
                        "the scan: stopped at 0/1 files, 0 failed; 0 findings".to_string(),
                        format!(
                            "Start it again with: subcheck scan --llm 'srv' --lang 'eng' \
                             --no-asr '{}'",
                            show.display()
                        ),
                    ]
                );
            }
            "gate" => {
                let (store, name) = stalled(dir);
                let state = dir.join("state");
                // The view's check of the FIFO held: once it has started, the core thread has
                // handed it to its lane, and takes the lock again only for a step.
                let fifo = dir.join("stalled.mkv").to_string_lossy().into_owned();
                let (share, stat) = Share::new(checks::disk_stat());
                share.hold(&fifo);
                let open = move || opened(store, state, &[name], false);
                let s = Arc::new(Session::start_with(open, |runner| runner.with_stat(stat)));
                next(&s);
                assert_eq!(share.next(), Seen::Started(fifo));
                // The dry run's start waits on the lock, after the change that says it runs.
                let mut held = lock(&s.shared);
                s.send(Action::Apply { dry_run: true });
                assert!(next_change(&s).1.busy);
                // As `close` does, first: the record is the step before's, with no job.
                assert!(matches!(held.close(), (true, false, _)));
                drop(held);
                // The core thread ends with nothing started: its queue goes with it.
                let stopped = Arc::clone(&s);
                within(move || {
                    while stopped.inputs.send(Msg::Stop).is_ok() {
                        std::thread::sleep(Duration::from_millis(10));
                    }
                });
                // A later `close` goes by what the first read, no job, though review says the dry
                // run whose start the first stopped runs: it ends no group.
                s.close();
                assert!(!read_within(
                    &dir.join("stalled.mkv"),
                    Duration::from_secs(2)
                ));
                assert!(!group::ended());
            }
            "start" => {
                // A run of one file on disk, its LLM `false`, so that no real one is ever asked.
                let file = dir.join("E01.mkv");
                std::fs::write(&file, "1").unwrap();
                let path = file.to_string_lossy().into_owned();
                let mut store = Store::open_at(&dir.join("subcheck.db")).unwrap();
                let header = RunHeader {
                    backend: "cmd:false".into(),
                    ..header()
                };
                let scan = store
                    .begin_scan(&header, std::slice::from_ref(&file))
                    .unwrap();
                let record = FileRecord {
                    path: path.clone(),
                    ..tests_support::file(1)
                };
                let found = Finding {
                    file: path.clone(),
                    ..finding(0, 1, TYPO, FIXED, 0)
                };
                save(&mut store, scan.id, &record, vec![found]);
                let state = dir.join("state");
                let name = scan.name;
                let s = Arc::new(Session::start(move || opened(store, state, &[name], false)));
                next(&s);
                // `Recheck`'s start writes the store on the core thread before any group can start:
                // held, it waits there, its start marked.
                let held = hold_the_store(dir);
                s.send(Action::ShowPane(Pane::Files));
                s.send(Action::SelectFile(path));
                s.send(Action::Recheck);
                s.send(Action::Answer(true));
                let marked = Arc::clone(&s);
                within(move || {
                    while !lock(&marked.shared).job {
                        std::thread::yield_now();
                    }
                });
                let closing = Arc::clone(&s);
                within(move || closing.close());
                assert!(group::ended(), "close saw no job starting");
                drop(held);
            }
            "reopen" => {
                let (s, _) = during_a_job(dir, |_| {});
                s.close();
                let again = Arc::new(Session::start(|| panic!("opened after the groups ended")));
                assert_eq!(
                    next(&again),
                    Some(Event::Ended {
                        fatal: Some(GROUPS_ENDED.into()),
                        outro: vec![],
                    })
                );
                assert_eq!(next(&again), None);
            }
            "close-twice" => {
                let (s, name) = during_a_job(dir, |_| {});
                // The step that started the dry run finished too, so that the record's outro, as of
                // the last step finished, is the one that says how to finish it.
                let noted = Arc::clone(&s);
                within(move || {
                    while lock(&noted.shared).outro.is_empty() {
                        std::thread::yield_now();
                    }
                });
                let let_go = holding_end(dir);
                let mut group = a_group();
                let first = Arc::clone(&s);
                let closing = std::thread::spawn(move || first.close());
                assert!(killed_within(&mut group, LIMIT));
                // A second, on a thread of its own, while the first is still in `group::end`: it
                // waits for the groups the first is ending, as the first does.
                let (started, began) = mpsc::channel();
                let (returned, back) = mpsc::channel();
                let second = Arc::clone(&s);
                let again = std::thread::spawn(move || {
                    let _ = started.send(());
                    second.close();
                    let _ = returned.send(());
                });
                began.recv_timeout(LIMIT).unwrap();
                // Had it returned at once, it would be back well within this.
                assert!(matches!(
                    back.recv_timeout(Duration::from_secs(1)),
                    Err(mpsc::RecvTimeoutError::Timeout)
                ));
                let_go.send(()).unwrap();
                back.recv_timeout(LIMIT).unwrap();
                within(move || closing.join().unwrap());
                within(move || again.join().unwrap());
                // What was queued before, then the first's end, with how to finish the dry run:
                // the second wrote nothing.
                let events = to_the_end(&s);
                let (fatal, outro) = end_of(&events);
                assert_eq!(fatal, None);
                says_how_to_finish(outro, &name);
                assert_eq!(next(&s), None);
            }
            "drop-after-close" => {
                let (s, _) = during_a_job(dir, |_| {});
                // A `close` held in `group::end`, as `close-twice`'s first, played in its two
                // parts, as the session must be let go of while it is held: a real `close` holds a
                // reference to it.
                assert!(matches!(lock(&s.shared).close(), (true, true, _)));
                let let_go = holding_end(dir);
                let mut group = a_group();
                let ending = std::thread::spawn(group::end);
                assert!(killed_within(&mut group, LIMIT));
                // Letting go returns while the groups still end.
                let (dropped, gone) = mpsc::channel();
                std::thread::spawn(move || {
                    drop(s);
                    let _ = dropped.send(());
                });
                gone.recv_timeout(LIMIT).unwrap();
                let_go.send(()).unwrap();
                within(move || ending.join().unwrap());
            }
            "drop" => {
                let (s, _) = during_a_job(dir, |_| {});
                let group = a_group();
                drop(s);
                assert_ended(group);
            }
            "quit" => {
                let (s, name) = during_a_job(dir, |_| {});
                let group = a_group();
                s.send(Action::Quit);
                s.send(Action::Answer(true));
                let events = to_the_end(&s);
                let (fatal, outro) = end_of(&events);
                assert_eq!(fatal, None);
                says_how_to_finish(outro, &name);
                assert_ended(group);
            }
            "job-panic" => {
                let (s, name) = during_a_job(dir, |_| {});
                let group = a_group();
                let boom = Input::Fatal("the scan panicked: boom".into());
                s.inputs.send(boom.into()).unwrap();
                let events = to_the_end(&s);
                let (fatal, outro) = end_of(&events);
                assert_eq!(fatal, Some("the scan panicked: boom"));
                says_how_to_finish(outro, &name);
                assert_ended(group);
            }
            "job-panic-idle" => {
                let s = session(dir, |_| {});
                next(&s);
                let group = a_group();
                let boom = Input::Fatal("the scan panicked: boom".into());
                s.inputs.send(boom.into()).unwrap();
                assert_eq!(
                    next(&s),
                    Some(Event::Ended {
                        fatal: Some("the scan panicked: boom".into()),
                        outro: vec![],
                    })
                );
                assert_ended(group);
            }
            "loop-panic" => {
                let (s, name) =
                    during_a_job(dir, |review| review.undo = vec![UndoRecord::default()]);
                let group = a_group();
                s.send(Action::Undo);
                let events = to_the_end(&s);
                says_how_to_finish(panicked_end(&events), &name);
                assert_ended(group);
            }
            "idle" => {
                let s = session(dir, |_| {});
                next(&s);
                s.send(Action::Quit);
                to_the_end(&s);
                // After `group::end`, this would wait forever.
                within(|| group::output(&mut Command::new("true")).unwrap());
            }
            "open" => {
                let name = std::env::var("SUBCHECK_TEST_RUN").unwrap();
                let s = Arc::new(Session::open(vec![name.clone()], false));
                let (rows, summary) = next_change(&s);
                assert_eq!(rows.unwrap().inserted.len(), 2);
                assert_eq!(summary.title, format!("run {name}"));
            }
            "no-home" => {
                let s = Arc::new(Session::open(vec![], false));
                let events = to_the_end(&s);
                let (fatal, _) = end_of(&events);
                assert_eq!(fatal, Some("HOME is not set to an absolute path"));
            }
            // `open` cannot fail, even with no thread to open on. Read here and not through
            // `within`, which needs a thread too.
            "no-thread" => {
                let none = Rlimit {
                    current: Some(0),
                    maximum: Some(0),
                };
                setrlimit(Resource::Nproc, none).unwrap();
                let s = Session::start(|| anyhow::bail!("never run"));
                let event = s.next_event();
                let Some(Event::Ended {
                    fatal: Some(why), ..
                }) = &event
                else {
                    panic!("{event:?}");
                };
                assert!(why.starts_with("starting review's thread: "), "{why}");
                assert_eq!(s.next_event(), None);
            }
            other => panic!("no such way to end: {other}"),
        }
        // What `in_a_child` checks: a `CHILD` that names no test, or an arm that returns early,
        // would pass with nothing run.
        std::fs::write(dir.join("ran"), "").unwrap();
    }

    /// Run [`child_that_ends_a_session`] the `how` way, with `set` done to its command; it must
    /// pass, and say it ran. A deadline, so that one that hangs fails here.
    fn in_a_child(how: &str, dir: &Path, set: impl FnOnce(&mut Command)) {
        let log = dir.join("child.log");
        let out = std::fs::File::create(&log).unwrap();
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .args(["--exact", CHILD, "--ignored", "--nocapture"])
            .env("SUBCHECK_TEST_HOW", how)
            .env("SUBCHECK_TEST_DIR", dir)
            // A recheck reads the settings file; the developer's must not reach a test.
            .env("SUBCHECK_CONFIG", dir.join("config.toml"))
            .stdout(Stdio::from(out.try_clone().unwrap()))
            .stderr(Stdio::from(out));
        set(&mut command);
        let mut child = command.spawn().unwrap();
        let deadline = Instant::now() + 2 * LIMIT;
        let status = loop {
            if let Some(status) = child.try_wait().unwrap() {
                break Some(status);
            }
            if Instant::now() > deadline {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
            std::thread::sleep(Duration::from_millis(10));
        };
        let said = std::fs::read_to_string(&log).unwrap();
        assert!(status.is_some_and(|s| s.success()), "{status:?}\n{said}");
        assert!(dir.join("ran").exists(), "the child ran no arm: {said}");
    }

    /// `in_a_child` in a new temporary directory.
    fn ended(how: &str) {
        let dir = tempfile::tempdir().unwrap();
        in_a_child(how, dir.path(), |_| {});
    }

    #[test]
    fn close_during_a_job_ends_its_groups_before_it_returns_and_says_how_to_finish_it() {
        ended("close");
    }

    #[test]
    fn close_stops_a_scan_that_calls_an_llm_server() {
        ended("close-server");
    }

    #[test]
    fn close_tells_the_job_it_knows_of_to_stop_and_one_started_meanwhile_is_told_as_it_starts() {
        let set = |flag: &Arc<AtomicBool>| flag.load(Ordering::Acquire);
        // The job the core thread shared is told by `close`, from its own thread.
        let shared = Mutex::new(Shared::default());
        let first = Arc::new(AtomicBool::new(false));
        share_cancel(Some(Arc::clone(&first)), &shared);
        assert!(!set(&first));
        // The next job's flag takes its place: `close` tells that one, the first having ended.
        let second = Arc::new(AtomicBool::new(false));
        share_cancel(Some(Arc::clone(&second)), &shared);
        assert_eq!(lock(&shared).close(), (true, false, vec![]));
        assert!(set(&second) && !set(&first));
        // A job whose start `close` ran during is told once the core thread shares it.
        let late = Arc::new(AtomicBool::new(false));
        share_cancel(Some(Arc::clone(&late)), &shared);
        assert!(set(&late));
        // With no job, there is none to tell.
        let shared = Mutex::new(Shared::default());
        share_cancel(None, &shared);
        assert_eq!(lock(&shared).close(), (true, false, vec![]));
    }

    #[test]
    fn a_job_that_would_start_after_close_does_not() {
        ended("gate");
    }

    #[test]
    fn close_during_a_jobs_start_ends_its_groups() {
        ended("start");
    }

    #[test]
    fn a_session_opened_after_the_groups_ended_ends_at_once_and_says_why() {
        ended("reopen");
    }

    #[test]
    fn a_second_close_while_the_first_ends_the_groups_leaves_the_stream_to_the_first() {
        ended("close-twice");
    }

    #[test]
    fn a_drop_after_a_close_returns_at_once_while_the_groups_still_end() {
        ended("drop-after-close");
    }

    #[test]
    fn a_session_let_go_of_during_a_job_ends_its_groups() {
        ended("drop");
    }

    #[test]
    fn quitting_during_a_job_ends_its_groups_and_says_how_to_finish_it() {
        ended("quit");
    }

    #[test]
    fn a_jobs_panic_ends_the_session_and_its_groups_and_says_how_to_finish_a_job_it_stopped() {
        ended("job-panic");
    }

    #[test]
    fn a_fatal_input_with_nothing_running_still_ends_the_groups_and_has_no_outro() {
        ended("job-panic-idle");
    }

    #[test]
    fn a_panic_in_the_loop_during_a_job_ends_its_groups() {
        ended("loop-panic");
    }

    #[test]
    fn a_clean_quit_leaves_the_groups_alone() {
        ended("idle");
    }

    #[test]
    fn opening_takes_the_store_the_environment_names() {
        let dir = tempfile::tempdir().unwrap();
        let (_, name) = seeded(dir.path());
        in_a_child("open", dir.path(), |command| {
            command
                .env("SUBCHECK_DB", dir.path().join("subcheck.db"))
                .env("XDG_STATE_HOME", dir.path().join("state"))
                .env("SUBCHECK_TEST_RUN", &name);
        });
    }

    #[test]
    fn a_thread_that_cannot_start_is_a_fatal_end() {
        // Threads count towards RLIMIT_NPROC on Linux alone, and root is not held to it.
        if !cfg!(target_os = "linux") || rustix::process::getuid().is_root() {
            eprintln!("skipped: threads can still start here");
            return;
        }
        ended("no-thread");
    }

    #[test]
    fn opening_with_nowhere_to_keep_state_is_a_fatal_end() {
        let dir = tempfile::tempdir().unwrap();
        in_a_child("no-home", dir.path(), |command| {
            command
                .env_remove("HOME")
                .env_remove("SUBCHECK_DB")
                .env_remove("XDG_STATE_HOME");
        });
    }

    #[test]
    fn opening_empty_store_with_no_selector_stays_open_with_has_review_false() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open_at(&dir.path().join("subcheck.db")).unwrap();
        let state = dir.path().join("state");
        let s = Arc::new(Session::start(move || opened(store, state, &[], false)));
        let Some(Event::Changed {
            rows,
            summary,
            files,
            folders,
            ..
        }) = next(&s)
        else {
            panic!("expected initial Event::Changed");
        };
        assert!(!summary.has_review);
        assert_eq!(rows.unwrap().inserted, []);
        assert_eq!(files.unwrap().inserted, []);
        assert_eq!(folders.unwrap(), []);
        s.send(Action::Quit);
        let events = to_the_end(&s);
        assert_eq!(end_of(&events), (None, &[][..]));
        assert_eq!(next(&s), None);
    }

    #[test]
    fn summary_exposes_apply_files_and_apply_already_from_apply_counts() {
        let mut m = sample();
        decide_as(&mut m, &[1, 3], State::Accepted, None);
        m.run.applied.insert(3);
        assert_eq!(m.apply_counts(), (2, 2, 1));
        let (_, summary) = changed(&mut Sent::default(), &m);
        assert_eq!(
            (summary.accepted, summary.apply_files, summary.apply_already),
            (2, 2, 1)
        );
    }

    #[test]
    fn opening_with_no_selector_skips_legacy_zero_check_scan_row() {
        // DB with scan1 (has 1 checked file + finding) and newer scan2 (begin_scan only, 0 checks).
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::open_at(&dir.path().join("subcheck.db")).unwrap();
        let file1 = dir.path().join("ShowA/E01.mkv");
        let scan1 = begin(&mut store, std::slice::from_ref(&file1));
        let record1 = FileRecord {
            path: file1.to_str().unwrap().into(),
            ..tests_support::file(1)
        };
        let mut f1 = finding(1, 1, "teh", "the", 1000);
        f1.file = record1.path.clone();
        save(&mut store, scan1.id, &record1, vec![f1]);

        let file2 = dir.path().join("ShowB/E01.mkv");
        let _scan2 = begin(&mut store, std::slice::from_ref(&file2));

        let state = dir.path().join("state");
        let s = Arc::new(Session::start(move || opened(store, state, &[], false)));
        let Some(Event::Changed { rows, summary, .. }) = next(&s) else {
            panic!("expected initial Event::Changed");
        };
        assert!(summary.has_review);
        assert!(summary.of_paths);
        assert_eq!(rows.unwrap().inserted.len(), 1);
        s.send(Action::Quit);
        let events = to_the_end(&s);
        assert_eq!(end_of(&events), (None, &[][..]));

        // DB with ONLY scan2 (0 checks) -> opens Review::empty() (has_review == false).
        let dir_only_empty = tempfile::tempdir().unwrap();
        let mut store_only_empty =
            Store::open_at(&dir_only_empty.path().join("subcheck.db")).unwrap();
        let empty_file = dir_only_empty.path().join("ShowB/E01.mkv");
        let _empty_scan = begin(&mut store_only_empty, std::slice::from_ref(&empty_file));

        let state2 = dir_only_empty.path().join("state");
        let s2 = Arc::new(Session::start(move || {
            opened(store_only_empty, state2, &[], false)
        }));
        let Some(Event::Changed { rows, summary, .. }) = next(&s2) else {
            panic!("expected initial Event::Changed");
        };
        assert!(!summary.has_review);
        assert_eq!(rows.unwrap().inserted, []);
        s2.send(Action::Quit);
        let events2 = to_the_end(&s2);
        assert_eq!(end_of(&events2), (None, &[][..]));
        assert_eq!(next(&s2), None);
    }

    #[test]
    fn opening_explicit_missing_selector_still_ends_with_fatal_error() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open_at(&dir.path().join("subcheck.db")).unwrap();
        let state = dir.path().join("state");
        let s = Arc::new(Session::start(move || {
            opened(store, state, &["no-such-run".into()], false)
        }));
        assert_eq!(
            next(&s),
            Some(Event::Ended {
                fatal: Some("no run named no-such-run".into()),
                outro: vec![],
            })
        );
        assert_eq!(next(&s), None);
    }

    fn write_fake_llm_config(dir: &Path) -> PathBuf {
        let config = dir.join("config.toml");
        std::fs::write(
            &config,
            format!(
                "[llm.fake]\ncommand = \"'{}'\"\n",
                crate::test_support::fake_llm().display()
            ),
        )
        .unwrap();
        config
    }

    fn copy_fixture_to(dir: &Path, folder_name: &str, file_name: &str) -> (PathBuf, PathBuf) {
        let folder = dir.join(folder_name);
        std::fs::create_dir_all(&folder).unwrap();
        let file = folder.join(file_name);
        std::fs::copy(crate::test_support::fixture("typos.mkv"), &file).unwrap();
        (folder, file)
    }

    #[test]
    fn start_scan_from_empty_session_opens_folder_view_and_streams_findings() {
        let dir = tempfile::tempdir().unwrap();
        let (show, _) = copy_fixture_to(dir.path(), "Show", "Show - E01.mkv");
        let config = write_fake_llm_config(dir.path());
        let db = dir.path().join("subcheck.db");
        let store = Store::open_at(&db).unwrap();
        let state = dir.path().join("state");
        let s = Arc::new(Session::start_with(
            move || opened(store, state, &[], false),
            move |runner| runner.with_settings_at(config),
        ));

        let (_, initial) = next_change(&s);
        assert!(!initial.has_review);

        s.send(Action::StartScan(update::ScanRequest {
            paths: vec![show.clone()],
            llm: Some("fake".into()),
            langs: vec!["eng".into()],
            force: false,
            asr_enabled: false,
            asr_only: false,
        }));

        let mut saw_preparing = false;
        let mut saw_opened_folder = false;
        let mut streamed_rows: Vec<EntryView> = Vec::new();
        let mut final_folders = None;
        loop {
            let Some(event) = next(&s) else {
                panic!("stream ended unexpectedly before scan finished");
            };
            if let Event::Changed {
                rows,
                summary,
                folders,
                ..
            } = event
            {
                if matches!(summary.job, Some(Job::PreparingScan { .. })) {
                    saw_preparing = true;
                }
                if summary.has_review
                    && summary.of_paths
                    && let Some(folders) = folders.as_ref()
                {
                    if folders
                        .iter()
                        .any(|f| f.path == show.to_string_lossy() && f.open)
                    {
                        saw_opened_folder = true;
                    }
                    final_folders = Some(folders.clone());
                }
                if let Some(splice) = rows {
                    streamed_rows.splice(splice.at..splice.at + splice.removed, splice.inserted);
                }
                if let Some(Job::Scanned {
                    ended: JobEnd::Done(scan_summary),
                    ..
                }) = &summary.job
                {
                    assert!(!summary.busy);
                    assert_eq!(scan_summary.checked, 1);
                    assert_eq!(scan_summary.findings, 2);
                    break;
                }
            }
        }
        assert!(saw_preparing);
        assert!(saw_opened_folder);
        assert_eq!(streamed_rows.len(), 2);
        let folders = final_folders.unwrap();
        assert_eq!(folders.len(), 1);
        assert_eq!(folders[0].to_review, 2);
        assert!(folders[0].open);

        s.send(Action::Quit);
        let events = to_the_end(&s);
        assert_eq!(end_of(&events).0, None);
    }

    #[test]
    fn a_change_says_when_the_detail_shows_another_finding_and_not_as_it_is_checked_again() {
        let dir = tempfile::tempdir().unwrap();
        let (show, file) = copy_fixture_to(dir.path(), "Show", "E01.mkv");
        let config = write_fake_llm_config(dir.path());
        let mut store = Store::open_at(&dir.path().join("subcheck.db")).unwrap();
        pre_scan_show(&show, &config, &mut store);
        let state = dir.path().join("state");
        let s = Arc::new(Session::start_with(
            move || opened(store, state, &[], false),
            move |runner| runner.with_settings_at(config),
        ));
        let mut shown: Vec<EntryView> = Vec::new();
        let mut follow = || {
            loop {
                match next(&s) {
                    Some(Event::Changed { rows, summary, .. }) => {
                        if let Some(rows) = rows {
                            shown.splice(rows.at..rows.at + rows.removed, rows.inserted);
                        }
                        let keys: Vec<EntryKey> = shown.iter().map(|e| e.key.clone()).collect();
                        return (keys, summary);
                    }
                    Some(Event::Answered { .. }) => {}
                    other => panic!("expected a change: {other:?}"),
                }
            }
        };
        let (first, opened) = follow();
        s.send(Action::RecheckFile(file.to_string_lossy().into_owned()));
        while follow().1.question.is_none() {}
        s.send(Action::Answer(true));
        let below = loop {
            let (keys, summary) = follow();
            assert_eq!(
                (summary.selected, summary.finding),
                (Some(0), opened.finding)
            );
            if keys[0] != first[0] && !summary.busy {
                break keys[1].clone();
            }
        };
        s.send(Action::Select(below));
        let summary = loop {
            let (_, summary) = follow();
            if summary.selected == Some(1) {
                break summary;
            }
        };
        assert!(summary.finding > opened.finding);
        s.send(Action::Quit);
        to_the_end(&s);
    }

    #[test]
    fn start_scan_preset_succeeds_when_config_toml_is_broken_and_custom_fails() {
        let dir = tempfile::tempdir().unwrap();
        let empty = dir.path().join("Empty");
        std::fs::create_dir(&empty).unwrap();
        let config = dir.path().join("config.toml");
        std::fs::write(&config, "this = [not valid toml").unwrap();
        let (store, name) = seeded(dir.path());
        let state = dir.path().join("state");
        let s = Arc::new(Session::start_with(
            move || opened(store, state, &[name], false),
            move |runner| runner.with_settings_at(config),
        ));

        let (_, initial) = next_change(&s);
        assert!(initial.has_review);
        let initial_title = initial.title.clone();

        // Preset resolves without reading broken config.toml.
        s.send(Action::StartScan(update::ScanRequest {
            paths: vec![empty.clone()],
            llm: Some("claude".into()),
            langs: vec!["eng".into()],
            force: false,
            asr_enabled: false,
            asr_only: false,
        }));
        let preset_summary = loop {
            let (_, summary) = next_change(&s);
            if !summary.busy && summary.status.is_some() {
                break summary;
            }
        };
        assert_eq!(
            preset_summary.status,
            Some(Status::ScanNothing {
                files: 0,
                cached: 0
            })
        );
        assert_eq!(preset_summary.title, initial_title);

        // Default (None) and custom entries report Failure::Scan and keep current view intact.
        for llm in [None, Some("custom".to_string())] {
            s.send(Action::StartScan(update::ScanRequest {
                paths: vec![empty.clone()],
                llm,
                langs: vec!["eng".into()],
                force: false,
                asr_enabled: false,
                asr_only: false,
            }));
            let failed_summary = loop {
                let (_, summary) = next_change(&s);
                if !summary.busy
                    && matches!(
                        summary.status,
                        Some(Status::Failed {
                            what: Failure::Scan,
                            ..
                        })
                    )
                {
                    break summary;
                }
            };
            assert!(failed_summary.has_review);
            assert_eq!(failed_summary.title, initial_title);
        }
        s.send(Action::Quit);
        to_the_end(&s);
    }

    fn pre_scan_show(show: &Path, config: &Path, store: &mut Store) {
        let settings = crate::settings::Settings::read(config).unwrap();
        let backend = crate::llm::Backend::named("fake", &settings).unwrap();
        let opts = scan::Options {
            backend,
            chunk_lines: None,
            jobs: 1,
            langs: vec!["eng".into()],
            force: false,
            verbose: false,
            into: None,
            asr: None,
        };
        let scan::Planned::Scan(plan) = scan::plan(
            std::slice::from_ref(&show.to_path_buf()),
            &opts,
            store,
            &mut std::io::sink(),
        )
        .unwrap() else {
            panic!("expected scan plan for {}", show.display());
        };
        scan::execute(plan, &opts, store, &mut std::io::sink(), &|_| {}).unwrap();
    }

    fn wait_idle_status(s: &Arc<Session>) -> Summary {
        loop {
            let (_, summary) = next_change(s);
            if !summary.busy && summary.status.is_some() {
                return summary;
            }
        }
    }

    fn start_scan_req(path: PathBuf, llm: &str) -> Action {
        Action::StartScan(update::ScanRequest {
            paths: vec![path],
            llm: Some(llm.into()),
            langs: vec!["eng".into()],
            force: false,
            asr_enabled: false,
            asr_only: false,
        })
    }

    fn open_empty_session(dir: &Path, config: PathBuf) -> (Arc<Session>, Store) {
        let db = dir.join("subcheck.db");
        let store = Store::open_at(&db).unwrap();
        let observe = store.reopen().unwrap();
        let state = dir.join("state");
        let s = Arc::new(Session::start_with(
            move || opened(store, state, &[], false),
            move |runner| runner.with_settings_at(config),
        ));
        assert!(!next_change(&s).1.has_review);
        (s, observe)
    }

    #[test]
    fn start_scan_already_checked_opens_folder_view_and_empty_folder_keeps_current_view() {
        let dir = tempfile::tempdir().unwrap();
        let empty = dir.path().join("Empty");
        std::fs::create_dir(&empty).unwrap();
        let (show_new, _) = copy_fixture_to(dir.path(), "ShowNew", "ShowNew - E01.mkv");
        let (_show_old, file_old) = copy_fixture_to(dir.path(), "ShowOld", "ShowOld - E01.mkv");
        let config = write_fake_llm_config(dir.path());
        let mut store = Store::open_at(&dir.path().join("subcheck.db")).unwrap();

        pre_scan_show(&show_new, &config, &mut store);

        // Seed ShowOld and open the session on ShowOld so switching into ShowNew is observable.
        let (size_old, mtime_old) = scan::file_stamp(&file_old).unwrap();
        let scan_old = begin(&mut store, std::slice::from_ref(&file_old));
        let rec_old = FileRecord {
            path: file_old.to_string_lossy().into_owned(),
            size: size_old,
            mtime: mtime_old,
            ..tests_support::file(1)
        };
        let mut f_old = finding(2, 1, "trough", "through", 2000);
        f_old.file = rec_old.path.clone();
        save(&mut store, scan_old.id, &rec_old, vec![f_old]);

        // From empty DB: scanning an empty folder stays empty.
        let empty_dir = tempfile::tempdir().unwrap();
        let empty_config = write_fake_llm_config(empty_dir.path());
        let (s_empty, _) = open_empty_session(empty_dir.path(), empty_config);
        s_empty.send(start_scan_req(empty.clone(), "fake"));
        let empty_summary = wait_idle_status(&s_empty);
        assert!(!empty_summary.has_review);
        assert_eq!(
            empty_summary.status,
            Some(Status::ScanNothing {
                files: 0,
                cached: 0
            })
        );
        s_empty.send(Action::Quit);
        to_the_end(&s_empty);

        // From ShowOld: scanning empty keeps ShowOld; scanning ShowNew switches to ShowNew.
        let state = dir.path().join("state");
        let old_name = scan_old.name;
        let s = Arc::new(Session::start_with(
            move || opened(store, state, &[old_name], false),
            move |runner| runner.with_settings_at(config),
        ));
        let (_, open_old) = next_change(&s);
        assert!(open_old.has_review);
        let old_title = open_old.title.clone();

        s.send(start_scan_req(empty, "fake"));
        let after_empty = wait_idle_status(&s);
        assert_eq!(after_empty.title, old_title);
        assert_eq!(
            after_empty.status,
            Some(Status::ScanNothing {
                files: 0,
                cached: 0
            })
        );

        s.send(start_scan_req(show_new.clone(), "fake"));
        let mut switched_folders = None;
        let switched_summary = loop {
            let Some(Event::Changed {
                summary, folders, ..
            }) = next(&s)
            else {
                panic!("stream ended unexpectedly");
            };
            if folders.is_some() {
                switched_folders = folders;
            }
            if !summary.busy && summary.has_review && summary.of_paths {
                break summary;
            }
        };
        assert_eq!(
            switched_summary.status,
            Some(Status::ScanNothing {
                files: 1,
                cached: 1
            })
        );
        assert!(
            switched_folders
                .unwrap()
                .iter()
                .any(|f| f.path == show_new.to_string_lossy() && f.open)
        );
        s.send(Action::Quit);
        to_the_end(&s);
    }

    fn assert_scan_failure_leaves_no_row(dir: &Path, show: PathBuf, config: PathBuf, llm: &str) {
        let (s, observe) = open_empty_session(dir, config);
        s.send(start_scan_req(show, llm));
        let failed = loop {
            let (_, summary) = next_change(&s);
            if !summary.busy
                && matches!(
                    summary.status,
                    Some(Status::Failed {
                        what: Failure::Scan,
                        ..
                    })
                )
            {
                break summary;
            }
        };
        assert!(!failed.has_review);
        assert!(observe.newest_scan().unwrap().is_none());
        s.send(Action::Quit);
        to_the_end(&s);
    }

    fn assert_cancel_during_episode_zero_cleans_up() {
        let dir = tempfile::tempdir().unwrap();
        let (show, _) = copy_fixture_to(dir.path(), "Show", "E01.mkv");
        let started_flag = dir.path().join("llm-started");
        let release_flag = dir.path().join("llm-release");
        let slow_cmd = crate::test_support::script(
            dir.path(),
            "slow-llm.sh",
            &format!(
                "touch '{}'\nuntil [ -e '{}' ]; do sleep 0.02; done\nexit 1\n",
                started_flag.display(),
                release_flag.display(),
            ),
        );
        let config = dir.path().join("config.toml");
        std::fs::write(
            &config,
            format!("[llm.slow]\ncommand = \"'{}'\"\n", slow_cmd.display()),
        )
        .unwrap();
        let (s, observe) = open_empty_session(dir.path(), config);
        s.send(start_scan_req(show.clone(), "slow"));
        let deadline = Instant::now() + LIMIT;
        while !started_flag.exists() {
            assert!(
                Instant::now() < deadline,
                "timed out waiting for slow LLM script to start"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        s.send(Action::CancelJob);
        loop {
            if let Some(Event::Changed { summary, .. }) = next(&s)
                && matches!(
                    summary.job,
                    Some(Job::Scanning {
                        cancelling: true,
                        ..
                    })
                )
            {
                break;
            }
        }
        s.send(Action::Dismiss);
        while !matches!(next(&s), Some(Event::Answered { .. })) {}
        std::fs::write(&release_flag, "").unwrap();
        let mut last_folders = None;
        loop {
            let Some(Event::Changed {
                summary, folders, ..
            }) = next(&s)
            else {
                panic!("stream ended unexpectedly");
            };
            if folders.is_some() {
                last_folders = folders;
            }
            if matches!(
                summary.job,
                Some(Job::Scanned {
                    ended: JobEnd::Cancelled(_),
                    ..
                })
            ) {
                assert!(!summary.busy);
                break;
            }
        }
        assert!(observe.newest_scan().unwrap().is_none());
        assert_eq!(last_folders.unwrap(), []);
        // The run is gone, so what the terminal gets names none, and starts the scan over as the
        // window asked for it.
        s.send(Action::Quit);
        let events = to_the_end(&s);
        assert_eq!(
            end_of(&events).1,
            [
                "the scan: canceled at 0/1 files, 0 failed; 0 findings".to_string(),
                format!(
                    "Start it again with: subcheck scan --llm 'slow' --lang 'eng' --no-asr '{}'",
                    show.display()
                ),
            ]
        );
    }

    fn assert_cancel_during_sizing_cleans_up(generate_status: u16, generate_body: &'static str) {
        use crate::test_support::{FakeServer, Reply};
        let dir = tempfile::tempdir().unwrap();
        let (show, _) = copy_fixture_to(dir.path(), "Show", "E01.mkv");
        let (in_load_tx, in_load_rx) = mpsc::channel::<()>();
        let (release_load_tx, release_load_rx) = mpsc::channel::<()>();
        let in_load_tx = Mutex::new(Some(in_load_tx));
        let release_load_rx = Mutex::new(release_load_rx);
        let models_body = serde_json::json!({
            "object": "list",
            "data": [{"id": "m", "object": "model"}]
        })
        .to_string();
        let ps_body = serde_json::json!({"models": []}).to_string();
        let server_cancel =
            FakeServer::start(move |r| match (r.method.as_str(), r.path.as_str()) {
                ("GET", "/v1/models") => Reply::ok(models_body.clone()),
                ("GET", "/api/ps") => Reply::ok(ps_body.clone()),
                ("POST", "/api/generate") => {
                    if let Some(tx) = in_load_tx.lock().unwrap().take() {
                        let _ = tx.send(());
                    }
                    let _ = release_load_rx.lock().unwrap().recv_timeout(LIMIT);
                    Reply::status(generate_status, generate_body)
                }
                _ => Reply::status(404, "{}"),
            });
        let config = dir.path().join("config.toml");
        std::fs::write(
            &config,
            format!("[llm.ollama_slow]\nurl = \"{}\"\n", server_cancel.url),
        )
        .unwrap();
        let (s, observe) = open_empty_session(dir.path(), config);
        s.send(start_scan_req(show, "ollama_slow"));
        in_load_rx.recv_timeout(LIMIT).unwrap();
        s.send(Action::CancelJob);
        loop {
            if let Some(Event::Changed { summary, .. }) = next(&s)
                && matches!(
                    summary.job,
                    Some(Job::PreparingScan {
                        cancelling: true,
                        ..
                    })
                )
            {
                break;
            }
        }
        s.send(Action::Dismiss);
        while !matches!(next(&s), Some(Event::Answered { .. })) {}
        let _ = release_load_tx.send(());
        let cancelled = loop {
            let (_, summary) = next_change(&s);
            if !summary.busy {
                assert_eq!(summary.status, Some(Status::ScanCancelled));
                break summary;
            }
        };
        assert!(!cancelled.has_review);
        assert!(observe.newest_scan().unwrap().is_none());
        s.send(Action::Quit);
        to_the_end(&s);
    }

    fn assert_cancel_during_ready_error_is_cancelled() {
        use crate::test_support::{FakeServer, Reply};
        let dir = tempfile::tempdir().unwrap();
        let (show, _) = copy_fixture_to(dir.path(), "Show", "E01.mkv");
        let (in_ready_tx, in_ready_rx) = mpsc::channel::<()>();
        let (release_ready_tx, release_ready_rx) = mpsc::channel::<()>();
        let in_ready_tx = Mutex::new(Some(in_ready_tx));
        let release_ready_rx = Mutex::new(release_ready_rx);
        let server_cancel =
            FakeServer::start(move |r| match (r.method.as_str(), r.path.as_str()) {
                ("GET", "/v1/models") => {
                    if let Some(tx) = in_ready_tx.lock().unwrap().take() {
                        let _ = tx.send(());
                    }
                    let _ = release_ready_rx.lock().unwrap().recv_timeout(LIMIT);
                    Reply::status(500, "{\"error\":\"unavailable\"}")
                }
                _ => Reply::status(404, "{}"),
            });
        let config = dir.path().join("config.toml");
        std::fs::write(
            &config,
            format!("[llm.ready_slow]\nurl = \"{}\"\n", server_cancel.url),
        )
        .unwrap();
        let (s, observe) = open_empty_session(dir.path(), config);
        s.send(start_scan_req(show, "ready_slow"));
        in_ready_rx.recv_timeout(LIMIT).unwrap();
        s.send(Action::CancelJob);
        loop {
            if let Some(Event::Changed { summary, .. }) = next(&s)
                && matches!(
                    summary.job,
                    Some(Job::PreparingScan {
                        cancelling: true,
                        ..
                    })
                )
            {
                break;
            }
        }
        s.send(Action::Dismiss);
        while !matches!(next(&s), Some(Event::Answered { .. })) {}
        let _ = release_ready_tx.send(());
        let cancelled = loop {
            let (_, summary) = next_change(&s);
            if !summary.busy {
                assert_eq!(summary.status, Some(Status::ScanCancelled));
                break summary;
            }
        };
        assert!(!cancelled.has_review);
        assert!(observe.newest_scan().unwrap().is_none());
        s.send(Action::Quit);
        to_the_end(&s);
    }

    #[test]
    fn start_scan_cancel_or_sizing_failure_leaves_no_empty_scan_row() {
        use crate::test_support::{FakeServer, Reply, closed_port_url};

        // 1. Unreachable server -> Failure::Scan, 0 scan rows, previous view intact.
        let dir1 = tempfile::tempdir().unwrap();
        let (show1, _) = copy_fixture_to(dir1.path(), "Show", "E01.mkv");
        let config1 = dir1.path().join("config.toml");
        std::fs::write(
            &config1,
            format!("[llm.down]\nurl = \"{}\"\n", closed_port_url()),
        )
        .unwrap();
        assert_scan_failure_leaves_no_row(dir1.path(), show1, config1, "down");

        // 2. Sizing failure after begin_scan -> Failure::Scan and empty scan row deleted.
        let dir2 = tempfile::tempdir().unwrap();
        let (show2, _) = copy_fixture_to(dir2.path(), "Show", "E01.mkv");
        let models_body = serde_json::json!({
            "object": "list",
            "data": [{"id": "m", "object": "model"}]
        })
        .to_string();
        let ps_body = serde_json::json!({"models": []}).to_string();
        let server_fail = FakeServer::start(move |r| match (r.method.as_str(), r.path.as_str()) {
            ("GET", "/v1/models") => Reply::ok(models_body.clone()),
            ("GET", "/api/ps") => Reply::ok(ps_body.clone()),
            ("POST", "/api/generate") => Reply::status(500, "{\"error\":\"oom\"}"),
            _ => Reply::status(404, "{}"),
        });
        let config2 = dir2.path().join("config.toml");
        std::fs::write(
            &config2,
            format!("[llm.ollama_fail]\nurl = \"{}\"\n", server_fail.url),
        )
        .unwrap();
        assert_scan_failure_leaves_no_row(dir2.path(), show2, config2, "ollama_fail");

        // 3. Cancel during episode 0 -> ScanEnded(Cancelled), 0-check scan row deleted, folder gone.
        assert_cancel_during_episode_zero_cleans_up();

        // 4. Cancel during prepare (during sized ok & error, and during ready error) ->
        // Status::ScanCancelled and empty scan deleted.
        assert_cancel_during_sizing_cleans_up(200, "{\"done\":true}");
        assert_cancel_during_sizing_cleans_up(500, "{\"error\":\"oom\"}");
        assert_cancel_during_ready_error_is_cancelled();
    }

    #[test]
    fn session_empty_store_run_apply_folder_populates_view_and_emits_tracks_only_commands() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("subcheck.db");
        let store = Store::open_at(&db).unwrap();
        let state = dir.path().join("state");
        let s = Arc::new(Session::start(move || opened(store, state, &[], false)));

        let (_, initial) = next_change(&s);
        assert!(!initial.has_review);
        assert_eq!((initial.apply_files, initial.apply_already), (0, 0));

        // Populate a scanned show + 1 accepted fix into that same DB via a separate Store connection.
        let (show, _) = copy_fixture_to(dir.path(), "Show", "E01.mkv");
        let config = write_fake_llm_config(dir.path());
        let mut separate = Store::open_at(&db).unwrap();
        pre_scan_show(&show, &config, &mut separate);
        let folder_run = separate.folder_view(&show).unwrap();
        assert_eq!(folder_run.findings.len(), 2);
        separate
            .decide(&[Decision {
                finding: folder_run.findings[0].id,
                state: State::Accepted,
                edited: None,
                layout: None,
                at: Timestamp::UNIX_EPOCH,
                retime_skipped: Vec::new(),
            }])
            .unwrap();

        let show_dir = show.to_string_lossy().into_owned();
        let out_dir = dir.path().join("exported");
        s.send(Action::RunApply(update::ApplyRequest {
            target: update::ApplyTarget::Folder(show_dir.clone()),
            mode: apply::Mode::TracksOnly(out_dir.clone()),
            karaoke: false,
        }));

        let mut saw_preparing = false;
        let mut saw_populated = false;
        let mut final_folders = None;
        let final_summary = loop {
            let Some(event) = next(&s) else {
                panic!("stream ended unexpectedly before apply finished");
            };
            if let Event::Changed {
                rows,
                summary,
                files,
                folders,
                ..
            } = event
            {
                if matches!(summary.job, Some(Job::PreparingApply { .. })) {
                    saw_preparing = true;
                }
                if summary.has_review {
                    assert!(summary.of_paths);
                    assert_eq!(summary.accepted, 1);
                    assert_eq!(summary.pending, 1);
                    assert_eq!((summary.apply_files, summary.apply_already), (1, 0));
                    if rows.is_some_and(|sp| !sp.inserted.is_empty())
                        && files.is_some_and(|sp| !sp.inserted.is_empty())
                    {
                        saw_populated = true;
                    }
                }
                if folders.is_some() {
                    final_folders = folders;
                }
                if matches!(summary.job, Some(Job::Applied { .. })) {
                    assert!(!summary.busy);
                    break summary;
                }
            }
        };
        assert!(saw_preparing);
        assert!(saw_populated);
        assert!(final_summary.has_review);
        assert_eq!(
            (final_summary.apply_files, final_summary.apply_already),
            (1, 0)
        );
        let folders = final_folders.unwrap();
        assert_eq!(folders.len(), 1);
        assert_eq!(folders[0].path, show_dir);
        assert!(folders[0].open);

        let Some(Job::Applied {
            kind: apply::ApplyKind::TracksOnly,
            ended: JobEnd::Done(applied),
            commands,
            check_hint,
        }) = final_summary.job
        else {
            panic!("expected Job::Applied(TracksOnly): {:?}", final_summary.job);
        };
        assert_eq!(applied.fixed, 1);
        assert_eq!(commands.len(), 1);
        assert!(commands[0].starts_with("mkvmerge "), "{commands:?}");
        assert_eq!(check_hint, Some(apply::check_hint(&folder_run.name, false)));
        assert!(out_dir.exists());

        s.send(Action::Quit);
        let events = to_the_end(&s);
        assert_eq!(end_of(&events).0, None);
    }

    #[test]
    fn summary_view_paths_reflects_folder_file_run_and_empty_views() {
        // Empty-store launch has empty view_paths.
        let empty_dir = tempfile::tempdir().unwrap();
        let empty_store = Store::open_at(&empty_dir.path().join("subcheck.db")).unwrap();
        let empty_state = empty_dir.path().join("state");
        let empty_session = Arc::new(Session::start(move || {
            opened(empty_store, empty_state, &[], false)
        }));
        let (_, empty_summary) = next_change(&empty_session);
        assert!(!empty_summary.has_review);
        assert_eq!(empty_summary.view_paths, Vec::<String>::new());
        empty_session.send(Action::Quit);
        to_the_end(&empty_session);

        // Seeded store with two files on disk under `Show/`.
        let dir = tempfile::tempdir().unwrap();
        let (show, file1) = copy_fixture_to(dir.path(), "Show", "Show - E01.mkv");
        let (_, file2) = copy_fixture_to(dir.path(), "Show", "Show - E02.mkv");
        let show_str = show.to_string_lossy().into_owned();
        let file1_str = file1.to_string_lossy().into_owned();
        let file2_str = file2.to_string_lossy().into_owned();

        let mut store = Store::open_at(&dir.path().join("subcheck.db")).unwrap();
        let scan = begin(&mut store, &[file1, file2]);
        for (idx, id, at_ms, path) in [
            (1_u32, 1_u64, 1_000_i64, &file1_str),
            (2_u32, 2_u64, 2_000_i64, &file2_str),
        ] {
            let record = FileRecord {
                path: path.clone(),
                ..tests_support::file(idx)
            };
            let mut f = finding(id, idx, "teh", "the", at_ms);
            f.file = path.clone();
            save(&mut store, scan.id, &record, vec![f]);
        }

        // Opening folder view via empty selector (`NewestFolders`) sets view_paths to `[Show]`.
        let state = dir.path().join("state");
        let s = Arc::new(Session::start(move || opened(store, state, &[], false)));
        let (_, folder_summary) = next_change(&s);
        assert!(folder_summary.has_review);
        assert!(folder_summary.of_paths);
        assert_eq!(folder_summary.view_paths, vec![show_str.clone()]);

        // Switching to single-run view (`V`) clears view_paths.
        s.send(Action::SwitchView);
        let run_summary = loop {
            let (_, summary) = next_change(&s);
            if !summary.of_paths {
                break summary;
            }
        };
        assert_eq!(run_summary.view_paths, Vec::<String>::new());

        // Opening single-file view sets view_paths to that 1 file path.
        s.send(Action::OpenView(vec![file1_str.clone()]));
        let file_summary = loop {
            let (_, summary) = next_change(&s);
            if summary.of_paths && summary.title != show_str {
                break summary;
            }
        };
        assert_eq!(file_summary.view_paths, vec![file1_str]);

        // Opening folder view explicitly restores `[Show]`.
        s.send(Action::OpenFolder(show_str.clone()));
        let back_to_folder = loop {
            let (_, summary) = next_change(&s);
            if summary.view_paths == vec![show_str.clone()] {
                break summary;
            }
        };
        assert!(back_to_folder.of_paths);

        s.send(Action::Quit);
        to_the_end(&s);
    }

    fn inherit_file(ep: u32) -> FileRecord {
        FileRecord {
            lines: 1,
            ..tests_support::file(ep)
        }
    }

    fn snacks_on_e2() -> Finding {
        finding(
            0,
            2,
            "Let's have snacks together everyday.",
            "Let's have snacks together every day.",
            894_190,
        )
    }

    fn k_on_folder(to_review: usize) -> Vec<FolderView> {
        vec![FolderView {
            path: "/m/K-On!".into(),
            name: "K-On!".into(),
            to_review,
            open: false,
        }]
    }

    fn start_inherit_session(
        dir: &Path,
        extra_files: Vec<(u32, Vec<Finding>)>,
        busy_timeout: Option<Duration>,
    ) -> (Arc<Session>, Store, ScanRow, Event) {
        let mut store = Store::open_at(&dir.join("subcheck.db")).unwrap();
        let e1 = inherit_file(1);
        let mut paths = vec![PathBuf::from(&e1.path)];
        let extra: Vec<(FileRecord, Vec<Finding>)> = extra_files
            .into_iter()
            .map(|(ep, findings)| {
                let record = inherit_file(ep);
                paths.push(PathBuf::from(&record.path));
                (record, findings)
            })
            .collect();
        let scan = begin(&mut store, &paths);
        save(
            &mut store,
            scan.id,
            &e1,
            vec![finding(0, 1, TYPO, FIXED, 165_060)],
        );
        store.decide(&[accepted_as_written(1)]).unwrap();
        for (record, findings) in &extra {
            save(&mut store, scan.id, record, findings.clone());
        }
        let peer = store.reopen().unwrap();
        if let Some(timeout) = busy_timeout {
            store.set_busy_timeout(timeout).unwrap();
        }
        let state = dir.join("state");
        let name = scan.name.clone();
        let s = Arc::new(Session::start_with(
            move || opened(store, state, &[name], false),
            answering,
        ));
        let initial = next(&s).expect("initial changed event");
        (s, peer, scan, initial)
    }

    fn collect_changes_until_wake(s: &Arc<Session>) -> Vec<Event> {
        s.send(Action::Wake);
        let mut changed = Vec::new();
        loop {
            match next(s) {
                Some(Event::Answered { .. }) => return changed,
                Some(event @ Event::Changed { .. }) => changed.push(event),
                other => panic!("unexpected event while collecting changes: {other:?}"),
            }
        }
    }

    #[test]
    fn read_back_with_inherit_publishes_once_after_inherit_write() {
        let dir = tempfile::tempdir().unwrap();
        let (s, mut peer, scan, initial) =
            start_inherit_session(dir.path(), vec![(2, vec![snacks_on_e2()])], None);
        let Event::Changed {
            summary: init_summary,
            folders: init_folders,
            ..
        } = initial
        else {
            panic!("expected initial Event::Changed: {initial:?}");
        };
        assert_eq!((init_summary.accepted, init_summary.pending), (1, 1));
        assert_eq!(init_folders, Some(k_on_folder(1)));

        let e2 = inherit_file(2);
        save(
            &mut peer,
            scan.id,
            &e2,
            vec![finding(0, 2, TYPO, FIXED, 165_060)],
        );
        s.inputs
            .send(Msg::Input(Input::Scan(scan::Event::Appended(vec![
                Record::File(e2),
            ]))))
            .unwrap();

        let changed = collect_changes_until_wake(&s);
        s.send(Action::Quit);
        to_the_end(&s);

        assert_eq!(
            changed.len(),
            1,
            "expected one Event::Changed for read-back + inherit: {changed:?}"
        );
        for event in &changed {
            let Event::Changed { rows, summary, .. } = event else {
                unreachable!();
            };
            assert!(!summary.saving, "intermediate saving: true: {event:?}");
            assert_eq!(summary.pending, 0, "intermediate pending > 0: {event:?}");
            if let Some(splice) = rows {
                assert!(
                    splice
                        .inserted
                        .iter()
                        .all(|r| r.state != Some(State::Pending)),
                    "intermediate Pending row emitted: {splice:?}"
                );
            }
        }
        let Event::Changed {
            rows,
            summary,
            folders,
            ..
        } = &changed[0]
        else {
            unreachable!();
        };
        assert_eq!(summary.accepted, 2);
        assert_eq!(summary.pending, 0);
        assert!(!summary.saving);
        assert_eq!(
            summary.status,
            Some(Status::Inherited {
                label: "E02".into(),
                findings: 1,
                state: State::Accepted,
            })
        );
        let rows = rows.as_ref().expect("rows splice");
        assert_eq!((rows.at, rows.removed, rows.inserted.len()), (0, 2, 1));
        assert_eq!(rows.inserted[0].key, EntryKey::Row(vec![1, 3]));
        assert_eq!(rows.inserted[0].state, Some(State::Accepted));
        assert_eq!(rows.inserted[0].total, 2);
        assert_eq!(*folders, Some(k_on_folder(0)));
    }

    #[test]
    fn read_back_with_inherit_failure_publishes_once_with_error() {
        let dir = tempfile::tempdir().unwrap();
        let (s, mut peer, scan, _initial) = start_inherit_session(
            dir.path(),
            vec![(2, vec![snacks_on_e2()])],
            Some(Duration::from_millis(50)),
        );

        let e2 = inherit_file(2);
        save(
            &mut peer,
            scan.id,
            &e2,
            vec![finding(0, 2, TYPO, FIXED, 165_060)],
        );
        drop(peer);
        let held = hold_the_store(dir.path());

        s.inputs
            .send(Msg::Input(Input::Scan(scan::Event::Appended(vec![
                Record::File(e2),
            ]))))
            .unwrap();

        let changed = collect_changes_until_wake(&s);
        drop(held);
        s.send(Action::Quit);
        to_the_end(&s);

        assert_eq!(
            changed.len(),
            1,
            "expected one Event::Changed on inherit failure: {changed:?}"
        );
        let Event::Changed { rows, summary, .. } = &changed[0] else {
            unreachable!();
        };
        assert!(!summary.saving);
        assert_eq!(summary.accepted, 1);
        assert_eq!(summary.pending, 1);
        assert!(
            matches!(
                &summary.status,
                Some(Status::Failed {
                    what: Failure::Save,
                    error,
                }) if !error.is_empty()
            ),
            "expected Failure::Save status, got {:?}",
            summary.status
        );
        let rows = rows.as_ref().expect("rows splice");
        assert_eq!((rows.at, rows.removed, rows.inserted.len()), (0, 2, 1));
        assert_eq!(rows.inserted[0].key, EntryKey::Row(vec![1, 3]));
        assert_eq!(rows.inserted[0].state, Some(State::Pending));
        assert_eq!(rows.inserted[0].total, 2);
        assert!(rows.inserted[0].mixed);
    }

    #[test]
    fn batched_read_backs_hold_publish_until_queued_inherit_finishes() {
        let dir = tempfile::tempdir().unwrap();
        let (s, mut peer, scan, initial) =
            start_inherit_session(dir.path(), vec![(2, vec![]), (3, vec![])], None);
        let Event::Changed {
            summary: init_summary,
            ..
        } = initial
        else {
            panic!("expected initial Event::Changed: {initial:?}");
        };
        assert_eq!((init_summary.accepted, init_summary.pending), (1, 0));

        let e2 = inherit_file(2);
        let e3 = inherit_file(3);
        save(
            &mut peer,
            scan.id,
            &e2,
            vec![finding(0, 2, TYPO, FIXED, 165_060)],
        );
        save(
            &mut peer,
            scan.id,
            &e3,
            vec![finding(0, 3, "An erly line.", "An early line.", 1_000)],
        );

        s.inputs
            .send(Msg::Input(Input::Scan(scan::Event::Appended(vec![
                Record::File(e2),
                Record::File(e3),
            ]))))
            .unwrap();

        let changed = collect_changes_until_wake(&s);
        s.send(Action::Quit);
        to_the_end(&s);

        assert_eq!(
            changed.len(),
            1,
            "expected one Event::Changed for batched read-backs: {changed:?}"
        );
        let Event::Changed {
            rows,
            summary,
            folders,
            ..
        } = &changed[0]
        else {
            unreachable!();
        };
        assert!(!summary.saving);
        assert_eq!(summary.accepted, 2);
        assert_eq!(summary.pending, 1);
        assert_eq!(
            summary.status,
            Some(Status::Inherited {
                label: "E02".into(),
                findings: 1,
                state: State::Accepted,
            })
        );
        let rows = rows.as_ref().expect("rows splice");
        assert_eq!((rows.at, rows.removed, rows.inserted.len()), (0, 1, 2));
        assert_eq!(rows.inserted[0].key, EntryKey::Row(vec![1, 2]));
        assert_eq!(rows.inserted[0].state, Some(State::Accepted));
        assert_eq!(rows.inserted[0].total, 2);
        assert_eq!(rows.inserted[1].key, EntryKey::Row(vec![3]));
        assert_eq!(rows.inserted[1].state, Some(State::Pending));
        assert_eq!(rows.inserted[1].label, "E03");
        assert_eq!(*folders, Some(k_on_folder(1)));
    }

    /// A page whose jobs are polled when [`FakePage::pump`] says, and whose server corrects the
    /// typos the fixtures plant, one poll after it is asked.
    #[derive(Default)]
    struct FakePage {
        jobs: std::cell::RefCell<Vec<jobs::Later<()>>>,
        asked: std::cell::RefCell<Vec<String>>,
        /// It never answers a chat.
        silent: std::cell::Cell<bool>,
        /// It answers each chat this many polls later than the one before it.
        slower: std::cell::Cell<usize>,
        /// What it says to its first chats, before it answers as a model.
        first: std::cell::RefCell<std::collections::VecDeque<Reply>>,
        /// It says this to every chat after those.
        always: std::cell::RefCell<Option<Reply>>,
        /// The lines its settings put in a chunk, when they say.
        chunk_lines: std::cell::Cell<Option<usize>>,
        /// The waits a job asked for.
        waited: std::cell::RefCell<Vec<Duration>>,
        /// Those waits of at least this long never end by themselves.
        stalled: std::cell::Cell<Option<Duration>>,
        /// How many times a scan has rested, as it does before it reads a file.
        rests: std::cell::Cell<usize>,
    }

    type Reply = Result<Response, NoAnswer>;

    fn status(status: u16, text: &str) -> Response {
        let text = text.into();
        Response {
            status,
            text,
            retry_after: None,
        }
    }

    impl FakePage {
        /// Polls each job once.
        fn pump(&self) {
            let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
            let jobs = std::mem::take(&mut *self.jobs.borrow_mut());
            for mut job in jobs {
                if job.as_mut().poll(&mut cx).is_pending() {
                    self.jobs.borrow_mut().push(job);
                }
            }
        }

        fn chats(&self) -> usize {
            let asked = self.asked.borrow();
            asked.iter().filter(|p| *p == "chat/completions").count()
        }
    }

    /// Ready the second time it is polled.
    fn soon() -> impl Future<Output = ()> {
        let mut polled = false;
        std::future::poll_fn(move |_| {
            if std::mem::replace(&mut polled, true) {
                std::task::Poll::Ready(())
            } else {
                std::task::Poll::Pending
            }
        })
    }

    fn corrected(prompt: &str) -> String {
        let fixes: Vec<String> = prompt
            .lines()
            .filter_map(|line| {
                let (id, rest) = line.strip_prefix('L')?.split_once(" [")?;
                let (_, text) = rest.split_once(") ")?;
                let fixed = text
                    .replace("befor ", "before ")
                    .replace("trough", "through");
                (fixed != text).then(|| format!("L{id}\t{fixed}\tplanted typo"))
            })
            .collect();
        if fixes.is_empty() {
            "NONE".into()
        } else {
            fixes.join("\n")
        }
    }

    impl Page for FakePage {
        fn run(&self, job: jobs::Later<()>) {
            self.jobs.borrow_mut().push(job);
        }

        fn send(&self, request: Request) -> jobs::Later<Reply> {
            let later = self.slower.get() * self.chats();
            self.asked.borrow_mut().push(request.path.clone());
            let silent = self.silent.get();
            let instead = request.body.is_some().then(|| {
                let first = self.first.borrow_mut().pop_front();
                first.or_else(|| self.always.borrow().clone())
            });
            Box::pin(async move {
                let Some((_, body)) = &request.body else {
                    return Ok(status(200, r#"{"data": [{"id": "m"}]}"#));
                };
                if silent {
                    std::future::pending::<()>().await;
                }
                soon().await;
                for _ in 0..later {
                    soon().await;
                }
                if let Some(instead) = instead.flatten() {
                    return instead;
                }
                let body: serde_json::Value = serde_json::from_slice(body).unwrap();
                let prompt = body["messages"][1]["content"].as_str().unwrap();
                let answer = serde_json::json!({
                    "choices": [{
                        "message": {"content": corrected(prompt)},
                        "finish_reason": "stop",
                    }],
                    "usage": {"prompt_tokens": 7, "completion_tokens": 3},
                });
                Ok(status(200, &answer.to_string()))
            })
        }

        fn pause(&self, wait: Duration) -> jobs::Later<()> {
            self.waited.borrow_mut().push(wait);
            if self.stalled.get().is_some_and(|least| wait >= least) {
                return Box::pin(std::future::pending());
            }
            Box::pin(soon())
        }

        fn rest(&self) -> jobs::Later<()> {
            self.rests.set(self.rests.get() + 1);
            Box::pin(soon())
        }

        fn settings(&self) -> crate::settings::Settings {
            let own = self.chunk_lines.get();
            let own = own.map_or_else(String::new, |lines| format!("chunk_lines = {lines}\n"));
            let text = format!("[llm.srv]\nurl = \"http://127.0.0.1:1/v1\"\nmodel = \"m\"\n{own}");
            crate::settings::Settings::parse(Path::new("page"), &text).unwrap()
        }
    }

    /// Everything said over the pumps it takes `page`'s jobs to end, or `most` of them.
    fn pumped(turns: &mut Turns, page: &FakePage, most: usize) -> Vec<Event> {
        let mut events = Vec::new();
        for _ in 0..most {
            page.pump();
            events.extend(turns.take(None));
            if page.jobs.borrow().is_empty() {
                break;
            }
        }
        events
    }

    fn last_summary(events: &[Event]) -> &Summary {
        let last = events.iter().rev().find_map(|e| match e {
            Event::Changed { summary, .. } => Some(summary),
            _ => None,
        });
        last.expect("a change")
    }

    /// Two files, one with a planted typo, a database beside them, and an empty review of it in `page`.
    fn on_page(page: &Rc<FakePage>) -> (tempfile::TempDir, Turns) {
        let dir = tempfile::tempdir().unwrap();
        let show = dir.path().join("show");
        std::fs::create_dir(&show).unwrap();
        for (from, name) in [("typos.mkv", "E1.mkv"), ("srt.mkv", "E2.mkv")] {
            std::fs::copy(crate::test_support::fixture(from), show.join(name)).unwrap();
        }
        let store = Store::open_at(&dir.path().join("subcheck.db")).unwrap();
        let state = dir.path().to_path_buf();
        let theirs: Rc<dyn Page> = Rc::<FakePage>::clone(page);
        let (turns, events) = Turns::open(store, state, &[], false, theirs).unwrap();
        assert!(!last_summary(&events).has_review);
        (dir, turns)
    }

    /// What the review of [`on_page`] in `dir` has recorded.
    fn records(dir: &Path) -> rusqlite::Connection {
        rusqlite::Connection::open(dir.join("subcheck.db")).unwrap()
    }

    fn scan_of(dir: &Path) -> Action {
        Action::StartScan(crate::review::update::ScanRequest {
            paths: vec![dir.join("show")],
            llm: Some("srv".into()),
            langs: Vec::new(),
            force: false,
            asr_enabled: false,
            asr_only: false,
        })
    }

    #[test]
    fn turns_scan_review_and_apply_on_one_thread() {
        let page = Rc::new(FakePage::default());
        let (dir, mut turns) = on_page(&page);
        let events = turns.take(Some(scan_of(dir.path())));
        assert_eq!(last_summary(&events).answered, 1);
        assert_eq!(page.jobs.borrow().len(), 1);

        let events = pumped(&mut turns, &page, 200);
        assert!(page.jobs.borrow().is_empty(), "the scan never ended");
        let summary = last_summary(&events);
        assert!(summary.has_review && !summary.busy);
        assert!(summary.pending > 0);
        assert!(page.chats() > 0);
        assert!(
            events
                .iter()
                .any(|e| matches!(e, Event::Changed { summary, .. } if summary.busy)),
            "the scan was never seen under way"
        );

        let pending = summary.pending;
        let events = turns.take(Some(Action::Accept));
        let summary = last_summary(&events);
        assert!(summary.accepted > 0 && summary.pending < pending);

        let out = dir.path().join("out");
        std::fs::create_dir(&out).unwrap();
        turns.take(Some(Action::RunApply(
            crate::review::update::ApplyRequest {
                target: crate::review::update::ApplyTarget::Current,
                mode: apply::Mode::TracksOnly(out.clone()),
                karaoke: false,
            },
        )));
        // Natively apply has a thread; a browser's runs before `take` returns.
        let mut busy = true;
        crate::test_support::tries(|| {
            for event in turns.take(None) {
                if let Event::Changed { summary, .. } = event {
                    busy = summary.busy;
                }
            }
            !busy
        });
        assert!(std::fs::read_dir(&out).unwrap().count() > 0);

        // Every file is checked already, by the page's settings.
        let chats = page.chats();
        turns.take(Some(scan_of(dir.path())));
        pumped(&mut turns, &page, 50);
        assert_eq!(page.chats(), chats);
        assert_eq!(turns.store().show_folders().unwrap().len(), 1);
        assert!(matches!(
            turns.take(Some(Action::Quit)).last(),
            Some(Event::Ended { fatal: None, .. })
        ));
        assert_eq!(turns.take(Some(Action::Accept)), []);
    }

    /// A scan of [`on_page`]'s files whose calls are never answered, with them out.
    fn calls_out(page: &Rc<FakePage>) -> (tempfile::TempDir, Turns) {
        page.silent.set(true);
        let (dir, mut turns) = on_page(page);
        turns.take(Some(scan_of(dir.path())));
        pumped(&mut turns, page, 20);
        assert_eq!((page.jobs.borrow().len(), page.chats()), (1, 2));
        (dir, turns)
    }

    #[test]
    fn quitting_stops_the_scan_a_page_runs() {
        let page = Rc::new(FakePage::default());
        let (_dir, mut turns) = calls_out(&page);
        turns.take(Some(Action::Quit));
        let events = turns.take(Some(Action::Answer(true)));
        assert!(matches!(events.last(), Some(Event::Ended { .. })));
        page.pump();
        assert!(page.jobs.borrow().is_empty(), "the scan goes on");
    }

    #[test]
    fn letting_go_of_a_review_stops_the_scan_a_page_runs() {
        let page = Rc::new(FakePage::default());
        let (_dir, turns) = calls_out(&page);
        drop(turns);
        page.pump();
        assert!(page.jobs.borrow().is_empty(), "the scan goes on");
    }

    #[test]
    fn a_page_scan_cancelled_before_a_file_leaves_it_unread() {
        let page = Rc::new(FakePage::default());
        let (dir, mut turns) = on_page(&page);
        turns.take(Some(scan_of(dir.path())));
        for _ in 0..50 {
            if page.rests.get() > 0 {
                break;
            }
            page.pump();
            turns.take(None);
        }
        assert_eq!(page.rests.get(), 1);
        turns.take(Some(Action::CancelJob));
        std::fs::remove_file(dir.path().join("show/E1.mkv")).unwrap();
        pumped(&mut turns, &page, 5);
        assert!(page.jobs.borrow().is_empty());
        let checks: i64 = records(dir.path())
            .query_row("SELECT COUNT(*) FROM checks", [], |r| r.get(0))
            .unwrap();
        assert_eq!(checks, 0, "a file nobody could read is no failed check");
    }

    #[test]
    fn a_cancel_ends_a_page_scans_wait_for_a_busy_server() {
        let page = Rc::new(FakePage::default());
        page.stalled.set(Some(Duration::ZERO));
        *page.always.borrow_mut() = Some(Ok(status(429, "{}")));
        let (dir, mut turns) = on_page(&page);
        turns.take(Some(scan_of(dir.path())));
        pumped(&mut turns, &page, 20);
        assert_eq!(page.waited.borrow().len(), 2);
        assert_eq!(page.jobs.borrow().len(), 1);
        turns.take(Some(Action::CancelJob));
        pumped(&mut turns, &page, 1);
        assert!(page.jobs.borrow().is_empty(), "the wait goes on");
        // The wait's own end, not the scan letting go of it, or what was asked before it is lost.
        let calls: i64 = records(dir.path())
            .query_row("SELECT COUNT(*) FROM usage", [], |r| r.get(0))
            .unwrap();
        assert_eq!(calls, 2);
    }

    #[test]
    fn a_page_scans_wait_ends_once_the_llm_is_down() {
        let page = Rc::new(FakePage::default());
        page.stalled.set(Some(Duration::ZERO));
        page.first.borrow_mut().push_back(Ok(status(429, "{}")));
        *page.always.borrow_mut() = Some(Ok(status(400, "{}")));
        let (dir, mut turns) = on_page(&page);
        let show = dir.path().join("show");
        // Three files refused are what it takes, beside the one whose chunk waits.
        for (from, name) in [
            ("ssa.mkv", "E3.mkv"),
            ("timed.mkv", "E4.mkv"),
            ("multi.mkv", "E5.mkv"),
        ] {
            std::fs::copy(crate::test_support::fixture(from), show.join(name)).unwrap();
        }
        turns.take(Some(scan_of(dir.path())));
        pumped(&mut turns, &page, 200);
        assert_eq!(page.waited.borrow().len(), 1);
        assert!(page.jobs.borrow().is_empty(), "the wait goes on");
        let said: String = records(dir.path())
            .query_row(
                "SELECT error FROM checks WHERE path LIKE '%E1.mkv' AND error IS NOT NULL",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert!(said.contains("the LLM looks to be down"), "{said}");
    }

    #[test]
    fn a_page_scan_ends_on_cancel_with_calls_still_out() {
        let page = Rc::new(FakePage::default());
        page.silent.set(true);
        // One file alone then has more chunks than calls go out at once.
        page.chunk_lines.set(Some(1));
        let (dir, mut turns) = on_page(&page);
        turns.take(Some(scan_of(dir.path())));
        pumped(&mut turns, &page, 20);
        assert_eq!(page.jobs.borrow().len(), 1);
        assert_eq!(page.chats(), 2, "two calls at once, as `-j` has it");
        turns.take(Some(Action::CancelJob));
        let events = pumped(&mut turns, &page, 1);
        assert!(page.jobs.borrow().is_empty());
        assert!(!last_summary(&events).busy);
        // Given up, and paid for all the same: each is counted, its tokens not known.
        let calls: i64 = records(dir.path())
            .query_row(
                "SELECT COUNT(*) FROM usage WHERE input_tokens IS NULL",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(calls, 2);
    }

    #[test]
    fn a_page_scan_waits_for_a_busy_server_and_asks_it_again() {
        let page = Rc::new(FakePage::default());
        let limited = Response {
            status: 429,
            text: "{}".into(),
            retry_after: Some(Duration::from_secs(7)),
        };
        page.first
            .borrow_mut()
            .extend([Ok(limited), Ok(status(503, "{}"))]);
        let (dir, mut turns) = on_page(&page);
        turns.take(Some(scan_of(dir.path())));
        let events = pumped(&mut turns, &page, 200);
        assert_eq!(page.chats(), 4, "two turned away, and both sent again");
        let waited = page.waited.borrow();
        assert_eq!(waited.len(), 2);
        // The time the server asked for, and no less.
        assert!(waited.iter().any(|w| *w >= Duration::from_secs(7)));
        // Said while it lasted, though nothing else of the scan changed.
        let said = events.iter().any(|e| match e {
            Event::Changed { summary, .. } => summary
                .waiting
                .as_ref()
                .is_some_and(|w| w.line().contains("HTTP 429, waiting 7s to ask again")),
            _ => false,
        });
        assert!(said);
        let summary = last_summary(&events);
        assert!(!summary.busy && summary.pending > 0 && summary.waiting.is_none());
    }

    #[test]
    fn a_page_scan_still_names_a_wait_once_another_calls_has_ended() {
        let page = Rc::new(FakePage::default());
        let asked = Duration::from_secs(7);
        page.stalled.set(Some(asked));
        let limited = Response {
            status: 429,
            text: "{}".into(),
            retry_after: Some(asked),
        };
        page.first
            .borrow_mut()
            .extend([Ok(limited), Ok(status(503, "{}"))]);
        let (dir, mut turns) = on_page(&page);
        turns.take(Some(scan_of(dir.path())));
        let events = pumped(&mut turns, &page, 200);
        assert_eq!(page.waited.borrow().len(), 2);
        assert_eq!(page.chats(), 3, "the shorter wait's call was sent again");
        let waiting = last_summary(&events).waiting.as_ref();
        assert!(
            waiting.is_some_and(|w| w.line().contains("HTTP 429, waiting 7s to ask again")),
            "{waiting:?}"
        );
    }

    #[test]
    fn a_page_scan_stops_once_the_llm_is_down_and_leaves_the_rest_unread() {
        let page = Rc::new(FakePage::default());
        *page.always.borrow_mut() = Some(Err(NoAnswer {
            why: "nothing answering".into(),
            untracked: true,
            fault: Some(crate::llm::Fault::NoAnswer),
        }));
        let (dir, mut turns) = on_page(&page);
        let show = dir.path().join("show");
        for (from, name) in [
            ("ssa.mkv", "E3.mkv"),
            ("ass-plain.mkv", "E4.mkv"),
            ("timed.mkv", "E5.mkv"),
            ("multi.mkv", "E6.mkv"),
            ("typos.mkv", "E7.mkv"),
            ("typos.mkv", "E8.mkv"),
        ] {
            std::fs::copy(crate::test_support::fixture(from), show.join(name)).unwrap();
        }
        turns.take(Some(scan_of(dir.path())));
        let events = pumped(&mut turns, &page, 400);
        assert!(page.jobs.borrow().is_empty(), "the scan never ended");
        let summary = last_summary(&events);
        assert!(!summary.busy);
        let said = format!("{:?}", summary.job);
        assert!(said.contains("the LLM looks to be down"), "{said}");
        // A file not read has no check, not even a failed one, so the next scan reads it.
        let checked: i64 = records(dir.path())
            .query_row("SELECT COUNT(DISTINCT path) FROM checks", [], |r| r.get(0))
            .unwrap();
        assert!(checked < 8, "{checked}");
    }

    #[test]
    fn a_page_scan_sends_a_failed_chunks_lines_again_for_the_next_file_with_them() {
        let page = Rc::new(FakePage::default());
        page.first.borrow_mut().push_back(Ok(status(400, "{}")));
        let (dir, mut turns) = on_page(&page);
        let show = dir.path().join("show");
        // Read next after E1, so it already waits on E1's chunk when that is refused.
        std::fs::copy(show.join("E1.mkv"), show.join("E1b.mkv")).unwrap();
        turns.take(Some(scan_of(dir.path())));
        let events = pumped(&mut turns, &page, 200);
        assert!(page.jobs.borrow().is_empty(), "the scan never ended");
        assert_eq!(page.chats(), 3, "E1's refused, its lines for E1b, and E2's");
        assert!(last_summary(&events).pending > 0);
        let failed: Vec<String> = records(dir.path())
            .prepare("SELECT DISTINCT path FROM checks WHERE error IS NOT NULL")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(failed, [show.join("E1.mkv").to_string_lossy()]);
    }

    #[test]
    fn a_page_scan_waits_for_its_last_call() {
        let page = Rc::new(FakePage::default());
        page.slower.set(5);
        let (dir, mut turns) = on_page(&page);
        turns.take(Some(scan_of(dir.path())));
        pumped(&mut turns, &page, 200);
        assert!(page.jobs.borrow().is_empty(), "the scan never ended");
        assert_eq!(page.chats(), 2);
        let (failed, answered): (i64, i64) = records(dir.path())
            .query_row(
                "SELECT (SELECT COUNT(*) FROM checks WHERE error IS NOT NULL),
                        (SELECT COUNT(*) FROM usage WHERE input_tokens IS NOT NULL)",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!((failed, answered), (0, 2));
    }

    #[test]
    fn a_page_checks_a_file_again() {
        let page = Rc::new(FakePage::default());
        let (dir, mut turns) = on_page(&page);
        turns.take(Some(scan_of(dir.path())));
        pumped(&mut turns, &page, 200);
        let chats = page.chats();
        let file = dir.path().join("show/E1.mkv");
        turns.take(Some(Action::RecheckFile(
            file.to_string_lossy().into_owned(),
        )));
        let events = turns.take(Some(Action::Answer(true)));
        assert!(
            !page.jobs.borrow().is_empty(),
            "{:?}",
            last_summary(&events).status
        );
        let events = pumped(&mut turns, &page, 200);
        assert!(page.chats() > chats);
        assert!(!last_summary(&events).busy);
    }
}
