//! Review as the page shows it: the library's own words where it has them, so that the page says
//! what the terminal says.

use std::ops::Range;

use subcheck_core::list::{Filter, label};
use subcheck_core::mkv;
use subcheck_core::review::detail::{self, Kind};
use subcheck_core::review::jobs::JobEnd;
use subcheck_core::review::model::{
    EntryKey, FileNote, ListTrack, Marked, Question, Review, fixes_text, marks_text,
};
use subcheck_core::review::progress::{Checking, Job, Scan, Stage};
use subcheck_core::review::session::{self, EntryView, Event};
use subcheck_core::review::words::words;
use subcheck_core::store;
use subcheck_core::text::{timestamp, timestamp_ms};
use subcheck_core::timing::shift_label;

use crate::msg::{Changed, Detail, FileRow, Folder, Key, Row, Shown, Splice, State, Summary, View};

/// Beside what is under way. The page turns its own.
const SPINNER: char = '…';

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
        detail: detail.map(|d| d.map(|d| shown_detail(d, editable(review)))),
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
        files: s.pane == subcheck_core::review::model::Pane::Files,
        busy: s.busy,
        cut_short: matches!(
            review.progress.scan,
            Scan::Ended(JobEnd::Cancelled(_) | JobEnd::Failed(_))
        ),
        job: review.progress.line(),
        done,
        spent: s.spent.calls_part().map(|calls| {
            [Some(calls), s.spent.tokens_part(), s.spent.price_part()]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join(" · ")
        }),
        status: s.status.as_ref().map(words),
        question: s.question.as_ref().map(asked),
        edit: s.edit.map(|e| (key(e.entry), e.wording)),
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
    let track = match e.check {
        store::Check::Llm => None,
        store::Check::Timing | store::Check::Asr => {
            let name = e.track.as_ref().map(ListTrack::label).unwrap_or_default();
            let fix = if e.fixes.is_empty() {
                e.wording.clone()
            } else {
                fixes_text(&e.fixes)
            };
            Some(format!("{name} {fix}"))
        }
    };
    let note = if e.checking {
        Some("checking again")
    } else {
        e.note.map(|note| match note {
            FileNote::Changed => "file changed",
            FileNote::Missing => "not open",
        })
    };
    Row {
        key: key(e.key),
        state: e.state.map(state),
        member: e.is_member,
        expanded: e.expanded,
        count: (e.shown, e.total),
        label: e.label,
        at: timestamp(e.at_ms),
        original: changed(e.original, e.original_changed),
        wording: changed(e.wording, e.wording_changed),
        track,
        mark: marks_text(&e.marks, e.shown),
        note: note.map(Into::into),
    }
}

fn file_row(review: &Review, file: &session::FileView) -> FileRow {
    let files = &review.progress.files;
    let stage = files
        .iter()
        .find(|f| f.path == file.path)
        .map_or_else(String::new, |f| f.list_label(SPINNER, &file.label));
    FileRow {
        path: file.path.clone(),
        label: file.label.clone(),
        stage,
        failed: matches!(file.stage, Stage::Failed(_)),
    }
}

fn shown_detail(d: detail::Detail, editable: bool) -> Detail {
    let mut place = d.at_ms.map_or_else(String::new, timestamp);
    if let Some(t) = &d.track {
        let name = mkv::shown_name(t.name.as_deref(), &t.language);
        place = format!("{place}  {name}, track {}", t.id);
    }
    if d.more > 0 {
        place = format!("{place}, and {} more", d.more);
    }
    let mut warnings = Vec::new();
    match d.note {
        Some(FileNote::Changed) => {
            warnings.push(
                "The file open here is not as it was when it was scanned: it was changed, or it is \
                 another with the same name."
                    .into(),
            );
        }
        Some(FileNote::Missing) => {
            warnings.push("The file is not open: open its folder to check or fix it.".into());
        }
        None => {}
    }
    if let Some(stage) = d.checking {
        warnings.push(match stage {
            Checking::Queued => "Checking again: queued.".into(),
            Checking::Reading => "Checking again: reading.".into(),
            Checking::Asking { answered, chunks } => {
                format!("Checking again: {answered} of {chunks} answers.")
            }
        });
    }
    if let Some(t) = d.truncated {
        warnings.push(format!(
            "Only part of the file was there: {}.",
            t.shortfall()
        ));
    }
    let mut state_words = label(d.state).to_string();
    if d.edited {
        state_words.push_str(", your wording");
    }
    if let Some(mark) = &d.mark {
        state_words = format!("{state_words}, {}", mark.text());
    }
    if let Some(Marked::Said(mark)) = &d.mark {
        warnings.extend(mark.reason());
    }
    let (before, after, lines) = kind(d.kind);
    Detail {
        label: d.label,
        file: d.file,
        group: d.group.as_ref().map(group),
        place: place.trim().to_string(),
        warnings,
        state: state(d.state),
        state_words,
        original: changed(d.original, d.original_changed),
        wording: changed(d.wording, d.wording_changed),
        reason: d.reason,
        before,
        after,
        lines,
        editable,
    }
}

/// The lines around a line, and what there is to say of a track.
fn kind(kind: Kind) -> (Vec<String>, Vec<String>, Vec<String>) {
    let lines = match kind {
        Kind::Line { before, after } => return (before, after, Vec::new()),
        Kind::Timing {
            stretches,
            unshifted,
            ..
        } => {
            let at = |ms: Option<i64>, none: &str| ms.map_or_else(|| none.to_string(), timestamp);
            let moved = stretches.iter().map(|s| {
                let (from, to) = (at(s.from_ms, "start"), at(s.to_ms, "end"));
                format!("{from} – {to}: {}", shift_label(s.frames))
            });
            let left = unshifted.iter().map(|l| {
                let (from, to) = (timestamp(l.start_ms), timestamp(l.end_ms));
                format!("{from} – {to}: not shifted, its times point both ways")
            });
            moved.chain(left).collect()
        }
        Kind::Retime(r) => {
            let mut lines = vec![
                format!(
                    "{}: {} of {} cues move, {} ms in the middle, {} ms at most",
                    r.track_name, r.shifted, r.total_cues, r.median_move_ms, r.max_move_ms
                ),
                format!(
                    "{} confirmed by speech, {} by words alone, {} filled in",
                    r.vad_confirmed, r.word_only, r.gap_filled
                ),
            ];
            lines.extend(r.flagged.iter().map(|cue| {
                let skipped = if cue.skipped { ", skipped" } else { "" };
                format!(
                    "{} → {}: {} ({}{skipped})",
                    timestamp_ms(cue.old_start_ms),
                    timestamp_ms(cue.new_start_ms),
                    cue.text,
                    cue.reason
                )
            }));
            lines
        }
    };
    (Vec::new(), Vec::new(), lines)
}

fn group(g: &detail::Group) -> String {
    let members: Vec<String> = g
        .members
        .iter()
        .map(|m| match m.fix {
            Some(fix) => format!("{} {}", m.label, fix.label()),
            None => m.label.clone(),
        })
        .collect();
    let hidden = match g.hidden {
        0 => String::new(),
        n => format!(" (and {n} the filter hides)"),
    };
    format!("{} alike: {}{hidden}", members.len(), members.join(", "))
}
