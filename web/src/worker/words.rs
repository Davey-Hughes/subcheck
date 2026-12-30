//! Review as the page shows it, in the Qt app's words, which are [`look`]'s.

use std::ops::Range;

use subcheck_core::list::Filter;
use subcheck_core::review::detail::{self, Kind};
use subcheck_core::review::jobs::JobEnd;
use subcheck_core::review::model::{EntryKey, FileNote, Question, Review};
use subcheck_core::review::progress::{FileProgress, Job, Scan, Stage};
use subcheck_core::review::session::{self, EntryView, Event};
use subcheck_core::store;

use crate::look;
use crate::msg::{
    Changed, Detail, FileRow, Folder, Key, Row, RowLine, Shown, Sort, Splice, State, Summary, View,
};

/// What `event`, a change of `review`'s, is to the page; `None` for any other event.
pub fn view(review: &Review, event: Event) -> Option<View> {
    let Event::Changed {
        rows,
        summary,
        detail,
        files,
        logs,
        folders,
    } = event
    else {
        return None;
    };
    Some(View {
        rows: rows.map(|s| splice(s, row)),
        files: files.map(|s| splice(s, |file| file_row(review, &file))),
        detail: detail.map(|d| d.map(|d| shown_detail(review, d))),
        logs: logs.map(|logs| {
            logs.map_or_else(Vec::new, |mut logs| {
                logs.log.append(&mut logs.apply_log);
                // They are written for the person to save, not to a folder.
                let fixed = format!("{}/", super::FIXED);
                logs.log.iter().map(|l| l.replace(&fixed, "")).collect()
            })
        }),
        folders: folders.map(|folders| {
            let folder = |f: session::FolderView| Folder {
                path: f.path,
                name: f.name,
                to_review: f.to_review,
                open: f.open,
            };
            folders.into_iter().map(folder).collect()
        }),
        summary: shown_summary(review, summary),
    })
}

fn splice<A, B>(from: session::Splice<A>, item: impl Fn(A) -> B) -> Splice<B> {
    Splice {
        at: from.at,
        removed: from.removed,
        inserted: from.inserted.into_iter().map(item).collect(),
    }
}

fn editable(review: &Review) -> bool {
    review
        .selected_entry()
        .is_some_and(|entry| review.rewordable(entry))
}

fn shown_summary(review: &Review, s: session::Summary) -> Summary {
    let done = match &s.job {
        Some(Job::Scanning { done, queued, .. } | Job::Applying { done, queued, .. }) => {
            Some((*done, *queued))
        }
        _ => None,
    };
    Summary {
        any: s.has_review,
        title: s.title,
        selected: s.selected,
        file_selected: s.file_selected,
        pending: s.pending,
        accepted: s.accepted,
        rejected: s.rejected,
        shown: match s.filter {
            Filter::All => Shown::All,
            Filter::Only(only) => Shown::Only(state(only)),
        },
        busy: s.busy,
        cut_short: matches!(
            review.progress.scan,
            Scan::Ended(JobEnd::Cancelled(_) | JobEnd::Failed(_))
        ),
        job: s
            .job
            .as_ref()
            .and_then(|job| look::job(job, s.waiting.as_ref())),
        done,
        spent: s.spent.calls_part().map(|calls| {
            [Some(calls), s.spent.tokens_part(), s.spent.price_part()]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join(" · ")
        }),
        status: s.status.as_ref().map(look::status),
        question: s.question.as_ref().map(asked),
        edit: s.edit.map(|e| (key(e.entry), e.wording)),
        finding: s.finding,
    }
}

/// The page asks for no quit and no apply in place, so only a check again is asked about.
fn asked(question: &Question) -> String {
    match question {
        Question::Recheck { label, backend } => format!("Check {label} again with {backend}?"),
        Question::Quit(_) => "Stop what is under way?".into(),
        Question::Apply { .. } => "Apply the accepted fixes?".into(),
    }
}

fn state(state: store::State) -> State {
    match state {
        store::State::Pending => State::Pending,
        store::State::Accepted => State::Accepted,
        store::State::Rejected => State::Rejected,
    }
}

pub fn filter_of(shown: Shown) -> Filter {
    match shown {
        Shown::All => Filter::All,
        Shown::Only(State::Pending) => Filter::Only(store::State::Pending),
        Shown::Only(State::Accepted) => Filter::Only(store::State::Accepted),
        Shown::Only(State::Rejected) => Filter::Only(store::State::Rejected),
    }
}

fn key(key: EntryKey) -> Key {
    match key {
        EntryKey::Row(ids) => Key::Row(ids),
        EntryKey::Member(id) => Key::Member(id),
    }
}

pub fn key_of(key: Key) -> EntryKey {
    match key {
        Key::Row(ids) => EntryKey::Row(ids),
        Key::Member(id) => EntryKey::Member(id),
    }
}

fn changed(text: String, part: Range<usize>) -> Changed {
    Changed { text, part }
}

fn row(e: EntryView) -> Row {
    let note = if e.checking {
        Some("Checking…")
    } else {
        e.note.map(|note| match note {
            FileNote::Changed => "File changed",
            FileNote::Missing => "Not open",
        })
    };
    // A fix of a whole track is in no one place of it.
    let at = e
        .track
        .as_ref()
        .map_or_else(|| look::clock(e.at_ms), look::track);
    let sort = match e.check {
        store::Check::Llm => Sort::Typo,
        store::Check::Timing => Sort::Timing,
        store::Check::Asr => Sort::Retime,
    };
    let original = changed(e.original, e.original_changed);
    let (line, heard) = if e.fixes.len() > 1 {
        let fixes = look::fixes_line(&e.fixes);
        (RowLine::Fixes(fixes.clone()), fixes)
    } else {
        let wording = changed(e.wording, e.wording_changed);
        (
            look::row_line(&original, &wording),
            look::heard(sort, &original, &wording),
        )
    };
    Row {
        key: key(e.key),
        sort,
        state: e.state.map(state),
        mixed: e.mixed,
        member: e.is_member,
        folds: !e.is_member && e.total > 1,
        expanded: e.expanded,
        several: look::several(e.is_member, e.shown, e.total),
        place: format!("{} · {at}", e.label),
        short_place: format!("{} {at}", e.label),
        line,
        original,
        reason: e.reason,
        heard,
        mark: look::marks(&e.marks, e.shown),
        note: note.map(Into::into),
    }
}

fn file_row(review: &Review, file: &session::FileView) -> FileRow {
    FileRow {
        path: file.path.clone(),
        label: file.label.clone(),
        stage: look::stage(&file.stage).into(),
        quiet: quiet(&file.stage),
        log_only: log_only(review, &file.path, &file.stage),
    }
}

fn quiet(stage: &Stage) -> bool {
    matches!(stage, Stage::Done { findings: 0 })
}

/// Whether the view has a finding of the file at `path`. A check that fails leaves those of the one
/// before it.
fn found(review: &Review, path: &str) -> bool {
    review.run.findings.iter().any(|f| f.file == path)
}

fn log_only(review: &Review, path: &str, stage: &Stage) -> bool {
    quiet(stage) || (matches!(stage, Stage::Failed(_)) && !found(review, path))
}

/// The file review has selected, when that is the one at `path`.
fn selected<'a>(review: &'a Review, path: &str) -> Option<&'a FileProgress> {
    let file = review.progress.files.get(review.file_selected)?;
    (file.path == path).then_some(file)
}

/// Whether review has the episode at `path` selected.
pub fn is_selected(review: &Review, path: &str) -> bool {
    selected(review, path).is_some()
}

/// Whether there is a log alone to go to at `path`, of review's selected episode.
pub fn has_log_alone(review: &Review, path: &str) -> bool {
    selected(review, path).is_some_and(|file| log_only(review, path, &file.stage))
}

/// Whether the log of the episode at `path` can go on standing in place of a finding: through a new
/// check, until that finds something. Not over a wording being written, whose field it would hide.
pub fn log_stands(review: &Review, path: &str) -> bool {
    review.editing.is_none()
        && is_selected(review, path)
        && (has_log_alone(review, path) || !found(review, path))
}

fn shown_detail(review: &Review, d: detail::Detail) -> Detail {
    // By their paths, as the name of one with findings can be that of one with none. The first member
    // of a row is the finding that is shown.
    let members = review.selected_entry().map(|entry| review.targets(entry));
    let others = members.iter().flatten().skip(1);
    let others = others.map(|&i| review.finding(i).file.clone()).collect();
    let (places, technical) = (d.group.as_ref().map(look::episodes), look::technical(&d));
    let (sort, before, after, lines) = kind(d.kind);
    Detail {
        sort,
        path: d.file,
        others,
        place: match d.at_ms {
            Some(at) => format!("{} · {}", d.label, look::clock(at)),
            None => d.label,
        },
        state: state(d.state),
        edited: d.edited,
        original: changed(d.original, d.original_changed),
        wording: changed(d.wording, d.wording_changed),
        banners: look::banners(d.note, d.checking, d.truncated),
        mark: d.mark.as_ref().map(look::mark_words),
        reason: d.reason,
        before,
        after,
        places,
        lines,
        technical,
        editable: editable(review),
    }
}

/// What a finding is of, the lines around a line, and what there is to say of a track.
fn kind(kind: Kind) -> (Sort, Vec<String>, Vec<String>, Vec<String>) {
    match kind {
        Kind::Line { before, after } => (Sort::Typo, before, after, Vec::new()),
        Kind::Timing {
            stretches,
            unshifted,
            ..
        } => {
            let lines = look::timing(&stretches, unshifted.len());
            (Sort::Timing, Vec::new(), Vec::new(), lines)
        }
        Kind::Retime(r) => {
            let mut lines = look::retime_summary(&r);
            lines.extend(look::flagged(&r));
            (Sort::Retime, Vec::new(), Vec::new(), lines)
        }
    }
}
