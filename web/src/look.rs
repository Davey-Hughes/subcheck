//! How the page words what it shows, and marks it: as the Qt app does, whose words these are, function
//! by function, from `gui/qt/src/`.

mod job;
mod status;

use subcheck_core::mkv::Truncated;
use subcheck_core::review::detail::{Detail, Group, Kind, Member, RetimeDetail, Stretch};
use subcheck_core::review::model::{FileNote, Fix, ListTrack, Mark, MarkKind, Marked};
use subcheck_core::review::progress::{Checking, Stage};
use subcheck_core::text::timestamp_ms;

use crate::msg::{Changed, Row, RowLine, Shown, Sort, State, Summary};
pub use job::job;
pub use status::status;

/// How many characters of a line a row keeps before its change.
const ROW_CONTEXT: usize = 24;

/// How the list draws its rows: the Qt app's three styles, in the order its menu has them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum RowStyle {
    Compact,
    #[default]
    TwoLines,
    Rich,
}

impl RowStyle {
    pub const ALL: [RowStyle; 3] = [RowStyle::Compact, RowStyle::TwoLines, RowStyle::Rich];

    /// Its name where the browser keeps it, which never changes.
    pub fn key(self) -> &'static str {
        match self {
            RowStyle::Compact => "compact",
            RowStyle::TwoLines => "two-lines",
            RowStyle::Rich => "rich",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            RowStyle::Compact => "Compact",
            RowStyle::TwoLines => "Two Lines",
            RowStyle::Rich => "Rich",
        }
    }

    /// The style that goes by `key`, or the default for one that none has, as a later version's.
    pub fn of_key(key: &str) -> RowStyle {
        let named = RowStyle::ALL.into_iter().find(|style| style.key() == key);
        named.unwrap_or_default()
    }
}

/// What a Compact row says of its finding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Change {
    /// The fixes its members differ by, each with how many have it.
    Fixes(String),
    /// The line itself, in which nothing is marked.
    Whole(String),
    /// The words taken out and those put in. One of them can be empty.
    Words { out: String, new: String },
}

/// `kindWord`: what a row's badge says.
pub fn sort_word(sort: Sort) -> &'static str {
    match sort {
        Sort::Typo => "Typo",
        Sort::Timing => "Timing",
        Sort::Retime => "Retime",
    }
}

/// `stateLook`: a state's mark and its word. A row whose members differ has the mark for that
/// whatever its state is, and is `None` once all are decided.
pub fn state_look(state: Option<State>, mixed: bool) -> (&'static str, &'static str) {
    let (mark, word) = match state {
        Some(State::Pending) => ("●", "To review"),
        Some(State::Accepted) => ("✓", "Accepted"),
        Some(State::Rejected) => ("✕", "Rejected"),
        None => ("◐", "Mixed"),
    };
    (if mixed { "◐" } else { mark }, word)
}

/// `EpisodesModel::stage`, of the check alone: the page puts no fix in a file.
pub fn stage(stage: &Stage) -> &'static str {
    match stage {
        Stage::Queued => "Waiting",
        Stage::QueuedAgain => "Waiting to check again",
        Stage::Reading | Stage::Asking { .. } => "Checking",
        Stage::Done { findings: 0 } => "No findings",
        Stage::Done { .. } => "Checked",
        Stage::Failed(_) => "Failed",
    }
}

/// What the sidebar calls the findings `shown`, as `FiltersModel` does.
pub fn filter_word(shown: Shown) -> &'static str {
    match shown {
        Shown::All => "All",
        Shown::Only(State::Pending) => "To Review",
        Shown::Only(State::Accepted) => "Accepted",
        Shown::Only(State::Rejected) => "Rejected",
    }
}

/// `FiltersModel::heading`: the list's, which says what it shows and how many.
pub fn heading(s: &Summary) -> String {
    let words = match s.shown {
        Shown::All => "All Findings",
        shown @ Shown::Only(_) => filter_word(shown),
    };
    format!("{words} · {}", s.count(s.shown))
}

/// `counts`, where `toolbarSubtitle` has them: once a view is open, and not beside a job that runs.
pub fn counts(s: &Summary) -> Option<String> {
    let runs = s.busy && s.job.is_some();
    (s.any && !runs).then(|| {
        format!(
            "{} to review · {} accepted · {} rejected",
            s.pending, s.accepted, s.rejected
        )
    })
}

/// `emptyWords`: what a list with no row says. A run that found nothing for want of a whole check,
/// of whose `files` `failed` could not be checked, says that as well, which the Qt app does not:
/// it would read as one with nothing wrong.
pub fn empty(s: &Summary, failed: usize, files: usize) -> String {
    if s.count(Shown::All) > 0 {
        return "No findings under this filter".into();
    }
    if s.busy {
        return "No findings yet".into();
    }
    // It says nothing of the files it did not come to, whatever became of the others.
    if s.cut_short {
        return "No findings: the scan did not get to the end".into();
    }
    match (failed, files) {
        (0, _) => "No findings in this run".into(),
        (1, 1) => "No findings: the file could not be checked".into(),
        (some, all) if some == all => {
            format!("No findings: none of the {all} files could be checked")
        }
        (some, all) => format!("No findings, but {some} of {all} files could not be checked"),
    }
}

/// `clock`: a time to the second, its hours only when it has some.
pub fn clock(ms: i64) -> String {
    let s = ms.max(0) / 1000;
    if s >= 3600 {
        return format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60);
    }
    format!("{}:{:02}", s / 60, s % 60)
}

/// `exactClock`: a time to the millisecond.
pub fn exact_clock(ms: i64) -> String {
    timestamp_ms(ms)
}

/// `counted`: `1 frame`, `2 frames`.
pub fn counted(n: u64, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// `framesOff`: how far off a track is, late when `frames` is positive.
pub fn frames_off(frames: i64) -> String {
    if frames == 0 {
        return "in sync".into();
    }
    let off = counted(frames.unsigned_abs(), "frame", "frames");
    format!("{off} {}", if frames > 0 { "late" } else { "early" })
}

/// `fixWords`: what a timing fix puts right.
pub fn fix_words(fix: Fix) -> String {
    match fix {
        Fix::Shift(frames) => frames_off(frames),
        Fix::Partial => "partly off".into(),
    }
}

/// `rowLine`, the form for a row too narrow for the whole line: the line as it is with its change
/// marked, less the words far before the change, which would hide it.
pub fn row_line(original: &Changed, wording: &Changed) -> RowLine {
    let (before, out, after) = original.cut();
    let (_, new, _) = wording.cut();
    let far = before.chars().count().checked_sub(ROW_CONTEXT);
    let kept = match far {
        None | Some(0) => before,
        Some(far) => {
            let near = before
                .char_indices()
                .nth(far)
                .map_or("", |(i, _)| &before[i..]);
            // With no space to cut at, the line starts at its change.
            near.split_once(' ').map_or("", |(_, words)| words)
        }
    };
    RowLine::Words {
        cut: kept.len() < before.len(),
        before: kept.into(),
        out: out.into(),
        new: new.into(),
        after: after.into(),
    }
}

/// `changeOf`: a Compact row's change. A line with nothing marked in it is itself: an arrow between nothing
/// and nothing would say nothing.
pub fn change(row: &Row) -> Change {
    match &row.line {
        RowLine::Fixes(fixes) => Change::Fixes(fixes.clone()),
        RowLine::Words { out, new, .. } if out.is_empty() && new.is_empty() => {
            Change::Whole(row.original.text.clone())
        }
        RowLine::Words { out, new, .. } => Change::Words {
            out: out.clone(),
            new: new.clone(),
        },
    }
}

/// `tileLineOf`: what a Rich row's tile says, which is the whole line as it is now.
pub fn tile(row: &Row) -> RowLine {
    if let RowLine::Fixes(_) = row.line {
        return row.line.clone();
    }
    let (before, out, after) = row.original.cut();
    RowLine::Words {
        cut: false,
        before: before.into(),
        out: out.into(),
        new: String::new(),
        after: after.into(),
    }
}

/// `track`: the track that a timing or retime finding is of, by its name when no other of its file has
/// it.
pub fn track(track: &ListTrack) -> String {
    let id = track.id;
    match (&track.name, &track.language) {
        (Some(name), _) if track.apart => name.clone(),
        (Some(name), _) => format!("Track {id}: {name}"),
        (None, Some(language)) => format!("Track {id} ({language})"),
        (None, None) => format!("Track {id}"),
    }
}

/// `several`: how many places a row of several is in, and how many of them the filter shows when not
/// all.
pub fn several(member: bool, shown: usize, total: usize) -> Option<String> {
    if member || total < 2 {
        None
    } else if shown == total {
        Some(format!("In {total} places"))
    } else {
        Some(format!("In {total} places, {shown} shown"))
    }
}

/// `fixesLine`: the fixes a row's shown members differ by, each with how many have it.
pub fn fixes_line(fixes: &[(Fix, usize)]) -> String {
    let each = fixes
        .iter()
        .map(|(fix, n)| format!("{} × {n}", fix_words(*fix)));
    each.collect::<Vec<_>>().join(" · ")
}

/// `entryMarksText`: what apply did or would do with the `shown` findings of a row.
pub fn marks(marks: &[(MarkKind, usize)], shown: usize) -> Option<String> {
    match marks {
        [] => None,
        [(kind, n)] if *n == shown => Some(mark_word(*kind).into()),
        _ => {
            let each = marks
                .iter()
                .map(|(kind, n)| format!("{} {n}", mark_word(*kind)));
            Some(each.collect::<Vec<_>>().join(" · "))
        }
    }
}

/// `markKindWord`.
fn mark_word(kind: MarkKind) -> &'static str {
    match kind {
        MarkKind::ByHand => "By hand",
        MarkKind::NotFound => "Not found",
        MarkKind::WouldApply => "Would apply",
        MarkKind::AlreadyApplied => "Already applied",
        MarkKind::WouldBeByHand => "Would be by hand",
        MarkKind::WouldNotBeFound => "Would not be found",
        MarkKind::Failed => "Failed",
        MarkKind::WouldFail => "Would fail",
        MarkKind::Applied => "Applied",
    }
}

/// `stretch`: part of a track, and how far off it is.
pub fn stretch(s: &Stretch) -> String {
    let from = s.from_ms.map_or_else(|| "the start".into(), exact_clock);
    let to = s.to_ms.map_or_else(|| "the end".into(), exact_clock);
    let off = if s.frames == 0 {
        "In sync".into()
    } else {
        frames_off(s.frames)
    };
    format!("{off}, from {from} to {to}")
}

/// `member`: a place of a row of several, with its fix when the row's differ by that.
pub fn member(m: &Member) -> String {
    match m.fix {
        None => m.label.clone(),
        Some(fix) => format!("{} ({})", m.label, fix_words(fix)),
    }
}

/// `markWords`: what apply did or would do with a finding.
pub fn mark_words(mark: &Marked) -> String {
    let mark = match mark {
        Marked::Said(mark) => mark,
        Marked::Applied => return "Applied: the fix is in the file".into(),
    };
    match mark {
        Mark::ByHand(why) => format!("Left for a fix by hand: {why}"),
        Mark::NotFound => "Not found in the file".into(),
        Mark::WouldApply => "The preview would apply it".into(),
        Mark::AlreadyApplied => "The preview found it in the file already".into(),
        Mark::WouldBeByHand(why) => {
            format!("The preview would leave it for a fix by hand: {why}")
        }
        Mark::WouldNotBeFound => "The preview would not find it in the file".into(),
        Mark::Failed(why) => format!("Applying it failed: {why}"),
        Mark::WouldFail(why) => format!("The preview failed: {why}"),
    }
}

/// `episodes`: where the findings of a row of several are. Those the filter hides count too, so that
/// the panel and the row say one number.
pub fn episodes(group: &Group) -> String {
    let all = group.members.len() + group.hidden;
    let places = counted(all as u64, "place", "places");
    let each: Vec<String> = group.members.iter().map(member).collect();
    let hidden = match group.hidden {
        0 => String::new(),
        n => format!("; {n} more the filter hides"),
    };
    format!("In {places}: {}{hidden}", each.join(", "))
}

/// `timing`: what a timing fix moves, and how many lines it leaves.
pub fn timing(stretches: &[Stretch], unshifted: usize) -> Vec<String> {
    let stay = match unshifted {
        0 => None,
        1 => Some("1 line stays where it is".into()),
        n => Some(format!("{n} lines stay where they are")),
    };
    stretches.iter().map(stretch).chain(stay).collect()
}

/// The other tracks a retime moves too.
fn paired(r: &RetimeDetail) -> Option<String> {
    (!r.paired_tracks.is_empty()).then(|| format!("Paired tracks: {}", r.paired_tracks.join(", ")))
}

/// `retimeSummary`: how well a retime matched what is spoken, and what it moves.
pub fn retime_summary(r: &RetimeDetail) -> Vec<String> {
    let mut cues = format!(
        "Cues: {} VAD-confirmed, {} word-only, {} gap-filled, {} shifted, {} sound",
        r.vad_confirmed, r.word_only, r.gap_filled, r.shifted, r.sound
    );
    if r.skipped_count > 0 {
        cues = format!("{cues} · {} skipped", r.skipped_count);
    }
    if r.untouched_blocks > 0 {
        cues = format!("{cues} · {} non-dialogue untouched", r.untouched_blocks);
    }
    let matched = format!(
        "{}% word match · {} · {}",
        r.word_match_pct,
        if r.has_vad { "VAD" } else { "no VAD" },
        counted(r.total_cues as u64, "cue", "cues")
    );
    let moves = format!(
        "Moves: median {} ms · p90 {} ms · max {} ms",
        r.median_move_ms, r.p90_move_ms, r.max_move_ms
    );
    let locked = r
        .locked
        .then(|| "Already applied; restore .orig or recheck to change skips".into());
    paired(r)
        .into_iter()
        .chain([matched, moves, cues])
        .chain(locked)
        .collect()
}

/// `retimeFlagged`, under the panel's heading for them: each cue to be looked at, as when it moves,
/// why it is one and its words, a line for each. The page has no Skip box to tick, so a cue that
/// was skipped says so.
pub fn flagged(r: &RetimeDetail) -> Vec<String> {
    if r.flagged.is_empty() {
        return Vec::new();
    }
    let heading = if r.locked {
        "Flagged cues (locked — already applied)"
    } else {
        "Flagged cues"
    };
    let cues = r.flagged.iter().map(|cue| {
        let (from, to) = (exact_clock(cue.old_start_ms), exact_clock(cue.new_start_ms));
        let skipped = if cue.skipped { " · skipped" } else { "" };
        let time = format!(
            "#{} · {from} → {to} ({:+} ms){skipped}",
            cue.cue_index + 1,
            cue.move_ms
        );
        let mut said = vec![time, cue.reason.clone(), cue.text.clone()];
        said.retain(|line| !line.is_empty());
        said.join("\n")
    });
    std::iter::once(heading.into()).chain(cues).collect()
}

/// `banners`: what sets a finding's file apart now. A file is missing here when it is not open.
pub fn banners(
    note: Option<FileNote>,
    checking: Option<Checking>,
    truncated: Option<Truncated>,
) -> Vec<String> {
    let note = note.map(|note| match note {
        FileNote::Changed => "This episode changed since it was checked".into(),
        FileNote::Missing => "This episode's file is not open".into(),
    });
    let checking = checking.map(|checking| match checking {
        Checking::Queued => "Waiting to be checked again".into(),
        Checking::Reading | Checking::Asking { .. } => "Being checked again".into(),
    });
    let truncated = truncated.map(|t| {
        let (there, whole) = (data_size(t.file_size), data_size(t.declared_end));
        format!("Checked from a copy cut short: {there} of {whole}")
    });
    [note, checking, truncated].into_iter().flatten().collect()
}

/// A size as Qt's `QLocale::formattedDataSize` has it, to one decimal.
#[allow(clippy::cast_precision_loss)] // one decimal is shown
fn data_size(bytes: u64) -> String {
    let Some(power @ 1..) = bytes.checked_ilog2().map(|bits| bits / 10) else {
        return format!("{bytes} bytes");
    };
    let unit = ["KiB", "MiB", "GiB", "TiB", "PiB", "EiB"][power as usize - 1];
    format!(
        "{:.1} {unit}",
        bytes as f64 / (1_u64 << (10 * power)) as f64
    )
}

/// `technical`: a finding's file, its track and where in it.
pub fn technical(d: &Detail) -> Vec<String> {
    let named = |mut said: String, name: &str, language: &str| {
        if !name.is_empty() {
            said = format!("{said}: {name}");
        }
        if !language.is_empty() {
            said = format!("{said} ({language})");
        }
        said
    };
    let mut out = vec![format!("File: {}", d.file)];
    if let Some(t) = &d.track {
        let track = format!("Track {}, sid {}", t.id, t.sid);
        out.push(named(
            track,
            t.name.as_deref().unwrap_or_default(),
            &t.language,
        ));
    }
    if let Kind::Retime(r) = &d.kind {
        let audio = format!("Audio track {}", r.audio_track);
        out.push(named(audio, &r.audio_name, &r.audio_language));
        out.extend(paired(r));
    }
    out.extend(d.at_ms.map(|at| format!("Starts at {}", exact_clock(at))));
    if d.more > 0 {
        let more = counted(d.more as u64, "other place", "other places");
        out.push(format!("Also in {more}"));
    }
    out
}

/// A row's whole line for who hears it, where a struck word and a bold one sound alike.
pub fn heard(sort: Sort, original: &Changed, wording: &Changed) -> String {
    if sort != Sort::Typo {
        // What is wrong with a track and what puts it right, not two wordings of one line.
        return format!("{}, {}", original.text, wording.text);
    }
    let (before, out, after) = original.cut();
    let (_, new, _) = wording.cut();
    let change = match (out.trim(), new.trim()) {
        ("", "") => return original.text.clone(),
        (out, "") => format!("{out}, taken out"),
        ("", new) => format!("{new}, put in"),
        _ => return format!("{before}{out}, now {new}{after}"),
    };
    // The space beside the one word is in the change, or was beside it.
    let (before, after) = (before.trim_end(), after.trim_start());
    let before = if before.is_empty() {
        ""
    } else {
        &format!("{before} ")
    };
    let after = if after.is_empty() {
        ""
    } else {
        &format!(", {after}")
    };
    format!("{before}{change}{after}")
}

/// A row for who hears it, with what the list shows of it as `style`: why it was found is in Rich alone.
pub fn spoken(row: &Row, style: RowStyle) -> String {
    let several = row.several.as_deref();
    let reason = (style == RowStyle::Rich && !row.reason.is_empty()).then_some(&*row.reason);
    let note = row.note.as_deref().or(row.mark.as_deref());
    let (_, state) = state_look(row.state, row.mixed);
    [
        Some(sort_word(row.sort)),
        several,
        Some(&row.place),
        Some(&row.heard),
        reason,
        note,
        Some(state),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join(", ")
}

#[cfg(test)]
mod tests {
    use subcheck_core::asr::place::PlacementClass;
    use subcheck_core::review::detail::{FlaggedCue, Track};

    use super::*;
    use crate::msg::Key;

    /// `text` with `part` of it changed.
    fn changed(text: &str, part: &str) -> Changed {
        let at = text.find(part).expect("a part of the text");
        let start = text[..at].chars().count();
        Changed {
            text: text.into(),
            part: start..start + part.chars().count(),
        }
    }

    /// The row's line for `befor` after `before`, as whether it was cut and what stays before it.
    fn cut(before: &str) -> (bool, String) {
        let original = changed(&format!("{before}befor it"), "befor");
        let wording = changed(&format!("{before}before it"), "before");
        match row_line(&original, &wording) {
            RowLine::Words {
                cut,
                before,
                out,
                new,
                after,
            } => {
                assert_eq!((&*out, &*new, &*after), ("befor", "before", " it"));
                (cut, before)
            }
            RowLine::Fixes(fixes) => panic!("{fixes}"),
        }
    }

    fn list_track(name: Option<&str>, language: Option<&str>, apart: bool) -> ListTrack {
        ListTrack {
            id: 3,
            name: name.map(Into::into),
            language: language.map(Into::into),
            apart,
        }
    }

    #[test]
    fn a_time_has_hours_only_when_there_are_some() {
        assert_eq!(clock(754_000), "12:34");
        assert_eq!(clock(3_725_000), "1:02:05");
        assert_eq!(clock(-5), "0:00");
        assert_eq!(exact_clock(754_321), "0:12:34.321");
        assert_eq!(exact_clock(-5), "0:00:00.000");
    }

    #[test]
    fn a_track_is_off_by_frames_late_or_early() {
        assert_eq!(frames_off(0), "in sync");
        assert_eq!(frames_off(1), "1 frame late");
        assert_eq!(frames_off(-2), "2 frames early");
        let fixes = [(Fix::Shift(2), 3), (Fix::Shift(0), 1), (Fix::Partial, 1)];
        assert_eq!(
            fixes_line(&fixes),
            "2 frames late × 3 · in sync × 1 · partly off × 1"
        );
    }

    #[test]
    fn a_row_of_several_says_how_many_and_how_many_show() {
        assert_eq!(several(false, 1, 1), None);
        assert_eq!(several(true, 1, 3), None);
        assert_eq!(several(false, 3, 3).as_deref(), Some("In 3 places"));
        assert_eq!(
            several(false, 2, 3).as_deref(),
            Some("In 3 places, 2 shown")
        );
    }

    #[test]
    fn a_track_is_named_as_far_as_its_name_tells_it_apart() {
        let named = |apart| track(&list_track(Some("Signs"), Some("eng"), apart));
        assert_eq!(named(true), "Signs");
        assert_eq!(named(false), "Track 3: Signs");
        assert_eq!(
            track(&list_track(None, Some("eng"), false)),
            "Track 3 (eng)"
        );
        assert_eq!(track(&list_track(None, None, false)), "Track 3");
    }

    #[test]
    fn a_state_has_its_mark_and_its_word() {
        assert_eq!(state_look(Some(State::Pending), false), ("●", "To review"));
        assert_eq!(state_look(Some(State::Accepted), false), ("✓", "Accepted"));
        assert_eq!(state_look(Some(State::Rejected), false), ("✕", "Rejected"));
        assert_eq!(state_look(None, true), ("◐", "Mixed"));
        // One of its members is still to do.
        assert_eq!(state_look(Some(State::Pending), true), ("◐", "To review"));
    }

    /// A view of `pending`, `accepted` and `rejected` findings.
    fn view([pending, accepted, rejected]: [usize; 3]) -> Summary {
        Summary {
            any: true,
            pending,
            accepted,
            rejected,
            ..Summary::default()
        }
    }

    #[test]
    fn the_list_is_headed_by_what_it_shows_and_how_many() {
        let mut s = view([12, 8, 1]);
        assert_eq!(heading(&s), "All Findings · 21");
        for (only, words) in [
            (State::Pending, "To Review · 12"),
            (State::Accepted, "Accepted · 8"),
            (State::Rejected, "Rejected · 1"),
        ] {
            s.shown = Shown::Only(only);
            assert_eq!(heading(&s), words);
        }
    }

    #[test]
    fn the_counts_wait_for_a_view_and_for_the_job() {
        let mut s = view([12, 8, 0]);
        let words = Some("12 to review · 8 accepted · 0 rejected".to_string());
        assert_eq!(counts(&s), words);
        s.job = Some("Checked 1 episode".into());
        assert_eq!(counts(&s), words);
        s.busy = true;
        assert_eq!(counts(&s), None);
        assert_eq!(counts(&Summary::default()), None);
    }

    #[test]
    fn an_empty_list_says_why() {
        assert_eq!(
            empty(&view([0, 2, 0]), 0, 3),
            "No findings under this filter"
        );
        let mut s = view([0; 3]);
        assert_eq!(empty(&s, 0, 3), "No findings in this run");
        assert_eq!(
            empty(&s, 1, 1),
            "No findings: the file could not be checked"
        );
        assert_eq!(
            empty(&s, 3, 3),
            "No findings: none of the 3 files could be checked"
        );
        assert_eq!(
            empty(&s, 1, 3),
            "No findings, but 1 of 3 files could not be checked"
        );
        s.cut_short = true;
        assert_eq!(
            empty(&s, 1, 3),
            "No findings: the scan did not get to the end"
        );
        s.busy = true;
        assert_eq!(empty(&s, 1, 3), "No findings yet");
    }

    #[test]
    fn an_episode_says_where_its_check_is() {
        let asking = Stage::Asking {
            answered: 1,
            chunks: 3,
        };
        for (at, word) in [
            (Stage::Queued, "Waiting"),
            (Stage::QueuedAgain, "Waiting to check again"),
            (Stage::Reading, "Checking"),
            (asking, "Checking"),
            (Stage::Done { findings: 2 }, "Checked"),
            (Stage::Done { findings: 0 }, "No findings"),
            (Stage::Failed("no such model".into()), "Failed"),
        ] {
            assert_eq!(stage(&at), word);
        }
    }

    #[test]
    fn marks_are_counted_when_not_all_findings_have_the_one() {
        assert_eq!(marks(&[], 2), None);
        let all = marks(&[(MarkKind::Applied, 2)], 2);
        assert_eq!(all.as_deref(), Some("Applied"));
        let some = marks(&[(MarkKind::Applied, 1)], 2);
        assert_eq!(some.as_deref(), Some("Applied 1"));
        let two = marks(&[(MarkKind::Applied, 5), (MarkKind::ByHand, 1)], 6);
        assert_eq!(two.as_deref(), Some("Applied 5 · By hand 1"));
    }

    #[test]
    fn a_change_24_characters_in_keeps_its_whole_line() {
        let before = format!("{} ", "x".repeat(23));
        assert_eq!(cut(&before), (false, before));
        let accented = format!("{}é😀 ", "x".repeat(21));
        assert_eq!(cut(&accented), (false, accented));
    }

    #[test]
    fn a_change_further_in_starts_after_a_space_near_it() {
        let four = "four five six seven ";
        let far = |start: &str| cut(&format!("{start} one two three {four}"));
        assert_eq!(far("A"), (true, four.into()));
        assert_eq!(far("É😀"), (true, four.into()));
        // The space 24 characters before the change is near enough, and one 25 before it is not.
        let kept = format!("{}é😀 ", "c".repeat(20));
        assert_eq!(cut(&format!("ab {kept}")), (true, kept));
        assert_eq!(
            cut(&format!("ab {}é😀 ", "c".repeat(21))),
            (true, String::new())
        );
    }

    #[test]
    fn a_change_with_no_space_before_it_starts_the_line() {
        assert_eq!(cut(&"x".repeat(25)), (true, String::new()));
        assert_eq!(cut(&"é😀".repeat(20)), (true, String::new()));
    }

    #[test]
    fn a_line_with_nothing_marked_is_itself() {
        let same = Changed {
            text: "word ".repeat(30),
            part: 0..0,
        };
        let whole = RowLine::Words {
            cut: false,
            before: String::new(),
            out: String::new(),
            new: String::new(),
            after: same.text.clone(),
        };
        assert_eq!(row_line(&same, &same), whole);
    }

    /// A row of a finding whose `original` is to be `wording`.
    fn row_of(original: Changed, wording: &Changed) -> Row {
        Row {
            key: Key::Row(vec![1]),
            sort: Sort::Typo,
            state: Some(State::Pending),
            mixed: false,
            member: false,
            folds: false,
            expanded: false,
            several: None,
            place: "E03 · 12:34".into(),
            short_place: "E03 12:34".into(),
            line: row_line(&original, wording),
            original,
            reason: String::new(),
            heard: String::new(),
            mark: None,
            note: None,
        }
    }

    #[test]
    fn a_change_is_the_words_it_takes_out_and_puts_in() {
        let of =
            |a: &str, x: &str, b: &str, y: &str| change(&row_of(changed(a, x), &changed(b, y)));
        let words = |out: &str, new: &str| Change::Words {
            out: out.into(),
            new: new.into(),
        };
        let both = of("Go befor it", "befor", "Go before it", "before");
        assert_eq!(both, words("befor", "before"));
        let out = of("Go befor it", "befor ", "Go it", "");
        assert_eq!(out, words("befor ", ""));
        let new = of("Go it", "", "Go before it", "before ");
        assert_eq!(new, words("", "before "));
    }

    #[test]
    fn a_change_with_no_words_is_the_whole_line() {
        let long = format!("{} it", "word ".repeat(30));
        let none = change(&row_of(changed(&long, ""), &changed(&long, "")));
        assert_eq!(none, Change::Whole(long));
    }

    #[test]
    fn a_change_of_unlike_fixes_counts_them() {
        let (wrong, fix) = ("1 frame late", "shift 1 frame earlier");
        let mut row = row_of(changed(wrong, wrong), &changed(fix, fix));
        let fixes = "1 frame late × 2 · 2 frames late × 1";
        row.line = RowLine::Fixes(fixes.into());
        assert_eq!(change(&row), Change::Fixes(fixes.into()));
    }

    #[test]
    fn a_tile_has_the_whole_line_as_it_is() {
        let start = "One two three four five six seven ";
        let befor = changed(&format!("{start}befor it"), "befor");
        let before = changed(&format!("{start}before it"), "before");
        // Its start too, which the row beside it leaves off.
        let whole = RowLine::Words {
            cut: false,
            before: start.into(),
            out: "befor".into(),
            new: String::new(),
            after: " it".into(),
        };
        let mut row = row_of(befor, &before);
        assert_eq!(tile(&row), whole);
        row.line = RowLine::Fixes("1 frame late × 2 · 2 frames late × 1".into());
        assert_eq!(tile(&row), row.line);
    }

    #[test]
    fn a_row_style_is_found_by_its_key_and_else_is_two_lines() {
        let keys = RowStyle::ALL.map(RowStyle::key);
        assert_eq!(keys, ["compact", "two-lines", "rich"]);
        assert_eq!(keys.map(RowStyle::of_key), RowStyle::ALL);
        assert_eq!(RowStyle::of_key("sepia"), RowStyle::TwoLines);
    }

    #[test]
    fn a_line_is_heard_whole_with_its_change_in_words() {
        let typo =
            |a: &str, x: &str, b: &str, y: &str| heard(Sort::Typo, &changed(a, x), &changed(b, y));
        // Far enough in for the row to leave off its start.
        let start = "One two three four five six seven ";
        assert_eq!(
            typo(
                &format!("{start}befor it"),
                "befor",
                &format!("{start}before it"),
                "before"
            ),
            format!("{start}befor, now before it")
        );
        assert_eq!(typo("Go now", " now", "Go", ""), "Go now, taken out");
        assert_eq!(
            typo("Go now to it", "now ", "Go to it", ""),
            "Go now, taken out, to it"
        );
        assert_eq!(typo("it", "", "Go to it", "Go to "), "Go to, put in, it");
        assert_eq!(typo("Go", "", "Go", ""), "Go");
    }

    #[test]
    fn a_tracks_fix_is_heard_after_what_is_wrong() {
        let (wrong, fix) = ("1 frame late", "shift 1 frame earlier");
        for sort in [Sort::Timing, Sort::Retime] {
            assert_eq!(
                heard(sort, &changed(wrong, wrong), &changed(fix, fix)),
                "1 frame late, shift 1 frame earlier"
            );
        }
    }

    #[test]
    fn a_row_is_heard_with_its_place_its_line_and_its_state() {
        let mut row = Row {
            key: Key::Row(vec![1, 2]),
            sort: Sort::Typo,
            state: Some(State::Pending),
            mixed: true,
            member: false,
            folds: true,
            expanded: false,
            several: Some("In 2 places".into()),
            place: "E03 · 12:34".into(),
            short_place: "E03 12:34".into(),
            original: Changed::default(),
            reason: "before for befor".into(),
            line: RowLine::Fixes(String::new()),
            heard: "Go befor, now before it".into(),
            mark: Some("Applied 1".into()),
            note: None,
        };
        assert_eq!(
            spoken(&row, RowStyle::TwoLines),
            "Typo, In 2 places, E03 · 12:34, Go befor, now before it, Applied 1, To review"
        );
        row.several = None;
        row.note = Some("Not open".into());
        assert_eq!(
            spoken(&row, RowStyle::Compact),
            "Typo, E03 · 12:34, Go befor, now before it, Not open, To review"
        );
        assert_eq!(
            spoken(&row, RowStyle::Rich),
            "Typo, E03 · 12:34, Go befor, now before it, before for befor, Not open, To review"
        );
        // One with no reason has no gap where it would be.
        row.reason = String::new();
        assert_eq!(
            spoken(&row, RowStyle::Rich),
            "Typo, E03 · 12:34, Go befor, now before it, Not open, To review"
        );
    }

    /// A line finding in E03. Its values are unlike each other, so that one from the wrong field
    /// shows.
    fn detail(kind: Kind) -> Detail {
        Detail {
            file: "/m/S1/E03.mkv".into(),
            label: "E03".into(),
            group: None,
            at_ms: Some(754_450),
            track: Some(Track {
                id: 3,
                sid: 2,
                name: Some("Full".into()),
                language: "en".into(),
            }),
            more: 2,
            note: None,
            checking: None,
            truncated: None,
            state: subcheck_core::store::State::Pending,
            edited: false,
            mark: None,
            original: "Your going".into(),
            wording: "You're going".into(),
            original_changed: 0..4,
            wording_changed: 0..6,
            reason: "your for you're".into(),
            kind,
        }
    }

    fn retime() -> RetimeDetail {
        RetimeDetail {
            track_name: "English Full".into(),
            paired_tracks: vec!["English Plain".into()],
            audio_track: 1,
            audio_name: "English Dub".into(),
            audio_language: "eng".into(),
            total_cues: 12,
            word_match_pct: 92,
            has_vad: true,
            median_move_ms: 140,
            p90_move_ms: 620,
            max_move_ms: 1850,
            vad_confirmed: 7,
            word_only: 2,
            gap_filled: 3,
            shifted: 4,
            sound: 5,
            skipped_count: 1,
            untouched_blocks: 0,
            locked: false,
            flagged: vec![
                FlaggedCue {
                    cue_index: 1,
                    old_start_ms: 4_000,
                    new_start_ms: 5_250,
                    move_ms: 1_250,
                    duration_ms: 1_500,
                    class: PlacementClass::WordOnly,
                    reason: "large move (+1250 ms)".into(),
                    text: "Wait for me!".into(),
                    skipped: true,
                    skip_conflict: None,
                },
                FlaggedCue {
                    cue_index: 4,
                    old_start_ms: 12_000,
                    new_start_ms: 11_300,
                    move_ms: -700,
                    duration_ms: 380,
                    class: PlacementClass::GapFilled,
                    reason: "gap-filled, short (380 ms)".into(),
                    text: "Go!".into(),
                    skipped: false,
                    skip_conflict: None,
                },
            ],
            opens: None,
        }
    }

    #[test]
    fn a_stretch_says_how_far_off_it_is_and_from_where_to_where() {
        let said = |frames, from_ms, to_ms| {
            stretch(&Stretch {
                frames,
                from_ms,
                to_ms,
            })
        };
        assert_eq!(
            said(2, None, Some(754_000)),
            "2 frames late, from the start to 0:12:34.000"
        );
        assert_eq!(
            said(0, Some(60_000), Some(120_500)),
            "In sync, from 0:01:00.000 to 0:02:00.500"
        );
        assert_eq!(
            said(-1, Some(120_500), None),
            "1 frame early, from 0:02:00.500 to the end"
        );
    }

    #[test]
    fn a_timing_fix_says_how_many_lines_it_leaves() {
        let whole = [Stretch {
            frames: 1,
            from_ms: None,
            to_ms: None,
        }];
        let moved = "1 frame late, from the start to the end";
        assert_eq!(timing(&whole, 0), [moved]);
        assert_eq!(timing(&whole, 1), [moved, "1 line stays where it is"]);
        assert_eq!(timing(&whole, 2), [moved, "2 lines stay where they are"]);
    }

    #[test]
    fn a_row_of_several_names_its_places_and_how_many_the_filter_hides() {
        let of = |label: &str, fix| Member {
            label: label.into(),
            fix,
        };
        let said = |members, hidden| episodes(&Group { members, hidden });
        assert_eq!(
            said(vec![of("E01", None), of("E02", None)], 1),
            "In 3 places: E01, E02; 1 more the filter hides"
        );
        assert_eq!(
            said(
                vec![
                    of("E01", None),
                    of("E02", Some(Fix::Shift(-3))),
                    of("E04", Some(Fix::Partial))
                ],
                5
            ),
            "In 8 places: E01, E02 (3 frames early), E04 (partly off); 5 more the filter hides"
        );
        assert_eq!(
            said(vec![of("E01", Some(Fix::Shift(1)))], 0),
            "In 1 place: E01 (1 frame late)"
        );
        // One typo twice in an episode is two places of one episode.
        assert_eq!(
            said(vec![of("E01", None), of("E01", None)], 0),
            "In 2 places: E01, E01"
        );
    }

    #[test]
    fn each_mark_of_applys_has_its_words() {
        let why = || "styled line".to_string();
        let said = [
            (Mark::ByHand(why()), "Left for a fix by hand: styled line"),
            (Mark::NotFound, "Not found in the file"),
            (Mark::WouldApply, "The preview would apply it"),
            (
                Mark::AlreadyApplied,
                "The preview found it in the file already",
            ),
            (
                Mark::WouldBeByHand(why()),
                "The preview would leave it for a fix by hand: styled line",
            ),
            (
                Mark::WouldNotBeFound,
                "The preview would not find it in the file",
            ),
            (Mark::Failed(why()), "Applying it failed: styled line"),
            (Mark::WouldFail(why()), "The preview failed: styled line"),
        ];
        for (mark, words) in said {
            assert_eq!(mark_words(&Marked::Said(mark)), words);
        }
        assert_eq!(
            mark_words(&Marked::Applied),
            "Applied: the fix is in the file"
        );
    }

    #[test]
    fn what_sets_its_file_apart_is_a_banner() {
        let cut = |file_size, declared_end| {
            Some(Truncated {
                declared_end,
                file_size,
            })
        };
        assert_eq!(banners(None, None, None), [""; 0]);
        assert_eq!(
            banners(
                Some(FileNote::Changed),
                Some(Checking::Asking {
                    answered: 1,
                    chunks: 4
                }),
                cut(1_000_000, 2_000_000)
            ),
            [
                "This episode changed since it was checked",
                "Being checked again",
                "Checked from a copy cut short: 976.6 KiB of 1.9 MiB"
            ]
        );
        assert_eq!(
            banners(
                Some(FileNote::Missing),
                Some(Checking::Queued),
                cut(1023, 3 << 30)
            ),
            [
                "This episode's file is not open",
                "Waiting to be checked again",
                "Checked from a copy cut short: 1023 bytes of 3.0 GiB"
            ]
        );
        assert_eq!(
            banners(None, Some(Checking::Reading), cut(0, 1024)),
            [
                "Being checked again",
                "Checked from a copy cut short: 0 bytes of 1.0 KiB"
            ]
        );
    }

    #[test]
    fn a_retime_says_how_it_was_matched_and_what_it_moves() {
        let mut r = retime();
        let moves = "Moves: median 140 ms · p90 620 ms · max 1850 ms";
        let cues = "Cues: 7 VAD-confirmed, 2 word-only, 3 gap-filled, 4 shifted, 5 sound";
        assert_eq!(
            retime_summary(&r),
            [
                "Paired tracks: English Plain",
                "92% word match · VAD · 12 cues",
                moves,
                &format!("{cues} · 1 skipped"),
            ]
        );
        r.paired_tracks = Vec::new();
        r.word_match_pct = 91;
        r.total_cues = 3;
        r.skipped_count = 0;
        assert_eq!(
            retime_summary(&r),
            ["91% word match · VAD · 3 cues", moves, cues]
        );
        r.has_vad = false;
        r.untouched_blocks = 14;
        r.locked = true;
        assert_eq!(
            retime_summary(&r),
            [
                "91% word match · no VAD · 3 cues",
                moves,
                &format!("{cues} · 14 non-dialogue untouched"),
                "Already applied; restore .orig or recheck to change skips",
            ]
        );
    }

    #[test]
    fn a_flagged_cue_says_when_it_moves_why_and_its_words() {
        let mut r = retime();
        let cues = [
            "#2 · 0:00:04.000 → 0:00:05.250 (+1250 ms) · skipped\nlarge move (+1250 ms)\n\
             Wait for me!",
            "#5 · 0:00:12.000 → 0:00:11.300 (-700 ms)\ngap-filled, short (380 ms)\nGo!",
        ];
        assert_eq!(flagged(&r), ["Flagged cues", cues[0], cues[1]]);
        r.locked = true;
        assert_eq!(flagged(&r)[0], "Flagged cues (locked — already applied)");
        r.flagged = Vec::new();
        assert_eq!(flagged(&r), [""; 0]);
    }

    #[test]
    fn technical_details_are_the_file_the_track_and_the_time() {
        let mut d = detail(Kind::Line {
            before: Vec::new(),
            after: Vec::new(),
        });
        assert_eq!(
            technical(&d),
            [
                "File: /m/S1/E03.mkv",
                "Track 3, sid 2: Full (en)",
                "Starts at 0:12:34.450",
                "Also in 2 other places"
            ]
        );
        d.more = 1;
        assert_eq!(technical(&d)[3], "Also in 1 other place");
        d.more = 0;
        d.at_ms = None;
        d.track = Some(Track {
            id: 4,
            sid: 3,
            name: None,
            language: String::new(),
        });
        assert_eq!(technical(&d), ["File: /m/S1/E03.mkv", "Track 4, sid 3"]);
    }

    #[test]
    fn a_retimes_technical_details_name_what_was_listened_to() {
        let mut r = retime();
        let of = |r: &RetimeDetail| {
            let mut d = detail(Kind::Retime(Box::new(r.clone())));
            (d.at_ms, d.more) = (None, 0);
            d.track = Some(Track {
                id: 2,
                sid: 1,
                name: Some("English".into()),
                language: "en".into(),
            });
            technical(&d)
        };
        assert_eq!(
            of(&r),
            [
                "File: /m/S1/E03.mkv",
                "Track 2, sid 1: English (en)",
                "Audio track 1: English Dub (eng)",
                "Paired tracks: English Plain"
            ]
        );
        r.paired_tracks = Vec::new();
        r.audio_name = String::new();
        r.audio_language = String::new();
        assert_eq!(of(&r)[2..], ["Audio track 1"]);
    }
}
