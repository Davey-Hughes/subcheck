//! Which action each key asks for, as the screen stands. The core takes actions, not keys, so that
//! every UI drives it with its own; this is the terminal's map. Pure, so each key is tested without
//! a terminal.

use crossterm::event::KeyCode;

use super::screen::Screen;
use subcheck_core::list::Filter;
use subcheck_core::player::Playback;
use subcheck_core::review::model::{Pane, Review};
use subcheck_core::review::update::Action;
use subcheck_core::store::State;

/// Rows a PgUp or PgDn moves.
const PAGE: u16 = 10;

/// What a key press does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Press {
    /// An action, for `update`.
    Act(Action),
    /// `?`: the box of keys opens, and the status message goes ([`Action::Dismiss`]), as on any
    /// key in a pane.
    OpenHelp,
    /// The box of keys closes, and then this action, if any.
    CloseHelp(Option<Action>),
    /// A key for the editor's text, which the screen applies to it (`screen`'s `edit_text`).
    Type(KeyCode),
    /// `{` or `}`: step the focused flagged cue on an ASR retime finding.
    RetimeCue(i32),
}

/// What `key` does as `m` and its screen `s` stand: an open question takes it first, then the
/// editor, then the box of keys; else the selected pane's map, where a key with no action only
/// lets the message go.
pub fn press(m: &Review, s: &Screen, key: KeyCode) -> Press {
    // The question takes the next key: `y` answers it, any other lets it go.
    if m.confirm.is_some() {
        return Press::Act(Action::Answer(key == KeyCode::Char('y')));
    }
    if let Some(ed) = &s.editor {
        return match key {
            KeyCode::Enter => Press::Act(Action::Reword(ed.text.clone())),
            KeyCode::Esc => Press::Act(Action::CancelEdit),
            _ => Press::Type(key),
        };
    }
    // Any key closes the box of keys and does nothing else; but `q` quits, as the box says.
    // With `Interrupt`, which leaves the status message as the other keys here do: no question is
    // open (it takes keys first), and with none `Interrupt` asks just as `Quit` does.
    if s.help {
        return Press::CloseHelp((key == KeyCode::Char('q')).then_some(Action::Interrupt));
    }
    if key == KeyCode::Char('?') {
        return Press::OpenHelp;
    }
    if key == KeyCode::Char('F') {
        return Press::Act(Action::ToggleFollowing);
    }
    match m.pane {
        Pane::Findings => findings_key(m, s, key),
        Pane::Files => Press::Act(files_key(m, key).unwrap_or(Action::Dismiss)),
    }
}

/// Valid flagged cue indices on the focused ASR retime finding, in inspection order.
pub(super) fn focused_retime_flagged(m: &Review) -> Vec<usize> {
    let Some(i) = m.focus() else {
        return Vec::new();
    };
    let Some(r) = m.finding(i).retime.as_deref() else {
        return Vec::new();
    };
    r.flagged_order
        .iter()
        .copied()
        .filter(|&ci| ci < r.cues.len())
        .collect()
}

/// The filter `f` moves on to from `filter`: all, then pending, accepted and rejected in turn.
fn next_filter(filter: Filter) -> Filter {
    match filter {
        Filter::All => Filter::Only(State::Pending),
        Filter::Only(State::Pending) => Filter::Only(State::Accepted),
        Filter::Only(State::Accepted) => Filter::Only(State::Rejected),
        Filter::Only(State::Rejected) => Filter::All,
    }
}

/// A key in the findings. How far a page goes is the screen's to say; where a move from the
/// selection lands is review's (`Action::Move`), which works it out from its own selection. The
/// first and last entries are worked out here.
fn findings_key(m: &Review, s: &Screen, key: KeyCode) -> Press {
    let flagged = focused_retime_flagged(m);
    if !flagged.is_empty() {
        let cue_index = flagged[s.retime_cue.min(flagged.len() - 1)];
        match key {
            KeyCode::Char('{') => return Press::RetimeCue(-1),
            KeyCode::Char('}') => return Press::RetimeCue(1),
            KeyCode::Char('s') => return Press::Act(Action::ToggleRetimeSkip { cue_index }),
            KeyCode::Char('o') => return Press::Act(Action::PlayRetimeCue { cue_index }),
            _ => {}
        }
    }
    // The entry a key lands on, the first or the last, by its key. An empty list has none to land
    // on: the key only lets the message go. The list is put together for these keys alone: at
    // some thousands of findings that is work no other key should pay for.
    let to = |last: bool| {
        let entries = m.entries();
        let landed = if last {
            entries.last()
        } else {
            entries.first()
        };
        landed.map_or(Action::Dismiss, |&e| Action::Select(m.entry_key(e)))
    };
    let action = match key {
        KeyCode::Char('q') => Action::Quit,
        KeyCode::Tab => Action::ShowPane(Pane::Files),
        KeyCode::Char('v') => Action::SwitchView,
        KeyCode::Char('A') => Action::Apply { dry_run: false },
        KeyCode::Char('D') => Action::Apply { dry_run: true },
        KeyCode::Down | KeyCode::Char('j') => Action::Move(1),
        KeyCode::Up | KeyCode::Char('k') => Action::Move(-1),
        KeyCode::PageDown => Action::Move(i32::from(PAGE)),
        KeyCode::PageUp => Action::Move(-i32::from(PAGE)),
        KeyCode::Home | KeyCode::Char('g') => to(false),
        KeyCode::End | KeyCode::Char('G') => to(true),
        KeyCode::Char('f') => Action::SetFilter(next_filter(m.filter)),
        KeyCode::Enter => Action::Toggle,
        KeyCode::Char('n') => Action::NextFile,
        KeyCode::Char('p') => Action::PreviousFile,
        KeyCode::Char('a') => Action::Accept,
        KeyCode::Char('r') => Action::Reject,
        KeyCode::Char('e') => Action::Edit,
        KeyCode::Char('l') => Action::PreviewLineBreak,
        KeyCode::Char('x') => Action::Clear,
        KeyCode::Char('u') => Action::Undo,
        KeyCode::Char('o') => Action::Play,
        KeyCode::Char('O') => Action::ClosePlayer,
        KeyCode::Char(' ') => Action::Playback(Playback::Pause),
        KeyCode::Left => Action::Playback(Playback::Seek(-5)),
        KeyCode::Right => Action::Playback(Playback::Seek(5)),
        KeyCode::Char(',') => Action::Playback(Playback::Seek(-1)),
        KeyCode::Char('.') => Action::Playback(Playback::Seek(1)),
        KeyCode::Char('[') => Action::Playback(Playback::PreviousFrame),
        KeyCode::Char(']') => Action::Playback(Playback::NextFrame),
        _ => Action::Dismiss,
    };
    Press::Act(action)
}

/// A key in the files view: moving over the files, `⏎` to a file's findings, `Tab` back. The
/// status line of a late join says "u undoes" wherever the user is, so it undoes here too.
/// `c` checks the selected file again. `A` and `D` apply, as in the findings.
fn files_key(m: &Review, key: KeyCode) -> Option<Action> {
    let files = &m.progress.files;
    let selected = m.file_selected;
    let last = files.len().saturating_sub(1);
    // The file a moving key lands on, by its path; with no files, none.
    let to = |i: usize| {
        files
            .get(i)
            .map_or(Action::Dismiss, |f| Action::SelectFile(f.path.clone()))
    };
    Some(match key {
        KeyCode::Char('u') => Action::Undo,
        KeyCode::Char('q') => Action::Quit,
        KeyCode::Tab => Action::ShowPane(Pane::Findings),
        KeyCode::Char('v') => Action::SwitchView,
        KeyCode::Char('A') => Action::Apply { dry_run: false },
        KeyCode::Char('D') => Action::Apply { dry_run: true },
        KeyCode::Down | KeyCode::Char('j') => to((selected + 1).min(last)),
        KeyCode::Up | KeyCode::Char('k') => to(selected.saturating_sub(1)),
        KeyCode::PageDown => to((selected + usize::from(PAGE)).min(last)),
        KeyCode::PageUp => to(selected.saturating_sub(usize::from(PAGE))),
        KeyCode::Home | KeyCode::Char('g') => to(0),
        KeyCode::End | KeyCode::Char('G') => to(last),
        KeyCode::Enter => Action::ShowFileFindings,
        KeyCode::Char('c') => Action::Recheck,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::screen::Editor;
    use subcheck_core::review::model::tests_support::{many, path, sample};
    use subcheck_core::review::model::{Confirm, EntryKey};
    use subcheck_core::review::status::Status;
    use subcheck_core::review::update::tests_support::now;
    use subcheck_core::review::update::{Input, update};

    /// 30 rows, one per episode, the 16th selected: each move lands on an entry of its own.
    fn mid_list() -> Review {
        let mut m = many(30);
        m.selected = 15;
        m
    }

    /// Selecting `many`'s row of episode `ep`, whose one finding has that ID.
    fn row(ep: u64) -> Action {
        Action::Select(EntryKey::Row(vec![ep]))
    }

    /// Selecting `many`'s file of episode `ep`.
    fn file(ep: u32) -> Action {
        Action::SelectFile(path(ep))
    }

    #[test]
    fn each_findings_key_gives_its_action() {
        let m = mid_list();
        let s = Screen::default();
        let keys = [
            (KeyCode::Char('q'), Action::Quit),
            (KeyCode::Tab, Action::ShowPane(Pane::Files)),
            (KeyCode::Char('v'), Action::SwitchView),
            (KeyCode::Char('A'), Action::Apply { dry_run: false }),
            (KeyCode::Char('D'), Action::Apply { dry_run: true }),
            (KeyCode::Down, Action::Move(1)),
            (KeyCode::Char('j'), Action::Move(1)),
            (KeyCode::Up, Action::Move(-1)),
            (KeyCode::Char('k'), Action::Move(-1)),
            (KeyCode::PageDown, Action::Move(10)),
            (KeyCode::PageUp, Action::Move(-10)),
            (KeyCode::Home, row(1)),
            (KeyCode::Char('g'), row(1)),
            (KeyCode::End, row(30)),
            (KeyCode::Char('G'), row(30)),
            (
                KeyCode::Char('f'),
                Action::SetFilter(Filter::Only(State::Pending)),
            ),
            (KeyCode::Enter, Action::Toggle),
            (KeyCode::Char('n'), Action::NextFile),
            (KeyCode::Char('p'), Action::PreviousFile),
            (KeyCode::Char('a'), Action::Accept),
            (KeyCode::Char('r'), Action::Reject),
            (KeyCode::Char('e'), Action::Edit),
            (KeyCode::Char('l'), Action::PreviewLineBreak),
            (KeyCode::Char('x'), Action::Clear),
            (KeyCode::Char('u'), Action::Undo),
            (KeyCode::Char('o'), Action::Play),
            (KeyCode::Char('O'), Action::ClosePlayer),
            (KeyCode::Char(' '), Action::Playback(Playback::Pause)),
            (KeyCode::Left, Action::Playback(Playback::Seek(-5))),
            (KeyCode::Right, Action::Playback(Playback::Seek(5))),
            (KeyCode::Char(','), Action::Playback(Playback::Seek(-1))),
            (KeyCode::Char('.'), Action::Playback(Playback::Seek(1))),
            (
                KeyCode::Char('['),
                Action::Playback(Playback::PreviousFrame),
            ),
            (KeyCode::Char(']'), Action::Playback(Playback::NextFrame)),
            // The files view's keys, and keys with no action: the message goes, nothing else.
            (KeyCode::Char('c'), Action::Dismiss),
            (KeyCode::Char('y'), Action::Dismiss),
            (KeyCode::Char('z'), Action::Dismiss),
            (KeyCode::Esc, Action::Dismiss),
            (KeyCode::Backspace, Action::Dismiss),
            (KeyCode::F(5), Action::Dismiss),
        ];
        for (key, action) in keys {
            assert_eq!(press(&m, &s, key), Press::Act(action), "{key:?}");
        }
        assert_eq!(press(&m, &s, KeyCode::Char('?')), Press::OpenHelp);
    }

    #[test]
    fn moving_keys_stop_at_the_lists_ends() {
        // The findings' moves stop in review (`Action::Move`), as the next test shows; `g` and
        // `G` on an empty list, and the files' moves, stop here. Nothing in the sample is
        // rejected: under that filter the list is empty.
        let mut m = sample();
        let s = Screen::default();
        m.filter = Filter::Only(State::Rejected);
        for key in [KeyCode::Char('g'), KeyCode::Char('G')] {
            assert_eq!(press(&m, &s, key), Press::Act(Action::Dismiss), "{key:?}");
        }
        let mut m = many(30);
        let s = Screen::default();
        m.pane = Pane::Files;
        m.file_selected = 29;
        assert_eq!(press(&m, &s, KeyCode::Char('j')), Press::Act(file(30)));
        m.file_selected = 0;
        assert_eq!(press(&m, &s, KeyCode::Char('k')), Press::Act(file(1)));
    }

    /// The entry a moving key lands on by selecting the neighbour, clamped to the list, or
    /// `Dismiss` with none: the rule a `Move` must agree with.
    fn selecting_the_clamped_neighbour(m: &Review, key: KeyCode) -> Action {
        let entries = m.entries();
        let last = entries.len().saturating_sub(1);
        let to = |i: usize| {
            entries
                .get(i)
                .map_or(Action::Dismiss, |&e| Action::Select(m.entry_key(e)))
        };
        match key {
            KeyCode::Down | KeyCode::Char('j') => to((m.selected + 1).min(last)),
            KeyCode::Up | KeyCode::Char('k') => to(m.selected.saturating_sub(1)),
            KeyCode::PageDown => to((m.selected + 10).min(last)),
            KeyCode::PageUp => to(m.selected.saturating_sub(10)),
            other => panic!("not a moving key: {other:?}"),
        }
    }

    #[test]
    fn a_moving_key_lands_where_selecting_its_clamped_neighbour_does() {
        // A long list, one with an expanded row and its members, and an empty one; from every
        // entry, a message showing, which each move lets go.
        let lists: [fn() -> Review; 3] = [
            || many(30),
            || {
                let mut m = sample();
                update(&mut m, Input::Action(Action::Toggle), now());
                m
            },
            || {
                let mut m = sample();
                m.filter = Filter::Only(State::Rejected);
                m
            },
        ];
        let keys = [
            KeyCode::Down,
            KeyCode::Char('j'),
            KeyCode::Up,
            KeyCode::Char('k'),
            KeyCode::PageDown,
            KeyCode::PageUp,
        ];
        for list in lists {
            for at in 0..list().entries().len().max(1) {
                for key in keys {
                    let (mut moved, mut selected) = (list(), list());
                    for m in [&mut moved, &mut selected] {
                        m.selected = at;
                        m.status = Some(Status::Closed);
                    }
                    let Press::Act(action) = press(&moved, &Screen::default(), key) else {
                        panic!("{key:?} is not an action");
                    };
                    update(&mut moved, Input::Action(action), now());
                    let action = selecting_the_clamped_neighbour(&selected, key);
                    update(&mut selected, Input::Action(action), now());
                    assert_eq!(
                        (moved.selected, &moved.status),
                        (selected.selected, &selected.status),
                        "{key:?} from {at}"
                    );
                    assert_eq!(moved.status, None, "{key:?} from {at}");
                }
            }
        }
    }

    #[test]
    fn each_files_key_gives_its_action() {
        let mut m = many(30);
        let s = Screen::default();
        m.pane = Pane::Files;
        m.file_selected = 15;
        let keys = [
            (KeyCode::Char('u'), Action::Undo),
            (KeyCode::Char('q'), Action::Quit),
            (KeyCode::Tab, Action::ShowPane(Pane::Findings)),
            (KeyCode::Char('v'), Action::SwitchView),
            (KeyCode::Char('A'), Action::Apply { dry_run: false }),
            (KeyCode::Char('D'), Action::Apply { dry_run: true }),
            (KeyCode::Down, file(17)),
            (KeyCode::Char('j'), file(17)),
            (KeyCode::Up, file(15)),
            (KeyCode::Char('k'), file(15)),
            (KeyCode::PageDown, file(26)),
            (KeyCode::PageUp, file(6)),
            (KeyCode::Home, file(1)),
            (KeyCode::Char('g'), file(1)),
            (KeyCode::End, file(30)),
            (KeyCode::Char('G'), file(30)),
            (KeyCode::Enter, Action::ShowFileFindings),
            (KeyCode::Char('c'), Action::Recheck),
            // The decision and mpv keys belong to the findings.
            (KeyCode::Char('a'), Action::Dismiss),
            (KeyCode::Char('r'), Action::Dismiss),
            (KeyCode::Char('e'), Action::Dismiss),
            (KeyCode::Char('l'), Action::Dismiss),
            (KeyCode::Char('x'), Action::Dismiss),
            (KeyCode::Char('o'), Action::Dismiss),
            (KeyCode::Char('O'), Action::Dismiss),
            (KeyCode::Char(' '), Action::Dismiss),
            (KeyCode::Left, Action::Dismiss),
            (KeyCode::Right, Action::Dismiss),
            (KeyCode::Char(','), Action::Dismiss),
            (KeyCode::Char('.'), Action::Dismiss),
            (KeyCode::Char('['), Action::Dismiss),
            (KeyCode::Char(']'), Action::Dismiss),
            (KeyCode::Char('n'), Action::Dismiss),
            (KeyCode::Char('p'), Action::Dismiss),
            (KeyCode::Char('f'), Action::Dismiss),
        ];
        for (key, action) in keys {
            assert_eq!(press(&m, &s, key), Press::Act(action), "{key:?}");
        }
        assert_eq!(press(&m, &s, KeyCode::Char('?')), Press::OpenHelp);
    }

    #[test]
    fn with_a_question_open_y_answers_and_any_other_key_lets_it_go() {
        let mut m = sample();
        let mut s = Screen::default();
        m.confirm = Some(Confirm::Quit);
        assert_eq!(
            press(&m, &s, KeyCode::Char('y')),
            Press::Act(Action::Answer(true))
        );
        let others = [
            KeyCode::Char('n'),
            KeyCode::Char('Y'),
            KeyCode::Char('l'),
            KeyCode::Char('q'),
            KeyCode::Char('?'),
            KeyCode::Enter,
            KeyCode::Esc,
            KeyCode::Down,
        ];
        for key in others {
            assert_eq!(
                press(&m, &s, key),
                Press::Act(Action::Answer(false)),
                "{key:?}"
            );
        }
        // The question takes the key before the editor does, and before the box of keys.
        s.editor = Some(Editor {
            text: "Snacks!".into(),
            cursor: 7,
        });
        assert_eq!(
            press(&m, &s, KeyCode::Enter),
            Press::Act(Action::Answer(false))
        );
        s.editor = None;
        s.help = true;
        assert_eq!(
            press(&m, &s, KeyCode::Char('y')),
            Press::Act(Action::Answer(true))
        );
    }

    #[test]
    fn in_the_editor_enter_rewords_esc_cancels_and_other_keys_type() {
        let m = sample();
        let s = Screen {
            editor: Some(Editor {
                text: "Snacks!".into(),
                cursor: 3,
            }),
            ..Screen::default()
        };
        assert_eq!(
            press(&m, &s, KeyCode::Enter),
            Press::Act(Action::Reword("Snacks!".into()))
        );
        assert_eq!(press(&m, &s, KeyCode::Esc), Press::Act(Action::CancelEdit));
        // The panes' keys and `?` are text here.
        let typed = [
            KeyCode::Char('q'),
            KeyCode::Char('a'),
            KeyCode::Char('l'),
            KeyCode::Char('?'),
            KeyCode::Char(' '),
            KeyCode::Left,
            KeyCode::Right,
            KeyCode::Home,
            KeyCode::End,
            KeyCode::Backspace,
            KeyCode::Delete,
            KeyCode::Tab,
        ];
        for key in typed {
            assert_eq!(press(&m, &s, key), Press::Type(key), "{key:?}");
        }
    }

    #[test]
    fn with_the_box_of_keys_open_a_key_closes_it_and_q_quits() {
        let m = sample();
        let s = Screen {
            help: true,
            ..Screen::default()
        };
        assert_eq!(
            press(&m, &s, KeyCode::Char('q')),
            Press::CloseHelp(Some(Action::Interrupt))
        );
        let others = [
            KeyCode::Char('a'),
            KeyCode::Char('?'),
            KeyCode::Esc,
            KeyCode::Enter,
            KeyCode::Down,
        ];
        for key in others {
            assert_eq!(press(&m, &s, key), Press::CloseHelp(None), "{key:?}");
        }
    }

    #[test]
    fn f_cycles_all_pending_accepted_rejected() {
        let mut filter = Filter::All;
        let mut seen = Vec::new();
        for _ in 0..4 {
            filter = next_filter(filter);
            seen.push(filter);
        }
        assert_eq!(
            seen,
            [
                Filter::Only(State::Pending),
                Filter::Only(State::Accepted),
                Filter::Only(State::Rejected),
                Filter::All
            ]
        );
    }

    fn retime_review(flagged_order: Vec<usize>) -> Review {
        use std::collections::HashMap;
        use subcheck_core::asr::place::{CueFlag, PlaceSummary, PlacementClass};
        use subcheck_core::review::model::tests_support::{file, path};
        use subcheck_core::store::{Finding, RetimeCue, RetimeFix, RetimeTrackKind, Run};

        let cues: Vec<RetimeCue> = (0..8)
            .map(|i| {
                let start = i64::try_from(i).unwrap() * 2_000 + 1_000;
                RetimeCue {
                    block: i,
                    style: String::new(),
                    raw: format!("Line {i}"),
                    before_ns: (start * 1_000_000, (start + 1_000) * 1_000_000),
                    after_ns: ((start + 500) * 1_000_000, (start + 1_500) * 1_000_000),
                    old_start_ms: start,
                    old_end_ms: start + 1_000,
                    new_start_ms: start + 500,
                    new_end_ms: start + 1_500,
                    class: PlacementClass::WordOnly,
                    move_ms: 500,
                    text_preview: format!("Line {i}"),
                    flags: if flagged_order.contains(&i) {
                        vec![CueFlag::LowConfWordOnly]
                    } else {
                        vec![]
                    },
                }
            })
            .collect();
        let fix = RetimeFix {
            track: 5,
            kind: RetimeTrackKind::Srt,
            block_count: cues.len(),
            phase_ms: 0,
            untouched_blocks: 0,
            audio_track: 1,
            audio_name: "English Dub".into(),
            audio_language: "eng".into(),
            lead_ms: 150,
            summary: PlaceSummary {
                total_cues: cues.len(),
                total_words: 16,
                matched_words: 15,
                word_match_pct: 94,
                has_vad: true,
                median_move_ms: 500,
                p90_move_ms: 500,
                max_move_ms: 500,
                vad_confirmed: 0,
                word_only: cues.len(),
                gap_filled: 0,
                shifted: 0,
                sound: 0,
                flagged: flagged_order.len(),
            },
            cues,
            flagged_order,
            paired: vec![],
        };
        let finding = Finding {
            id: 1,
            file: path(1),
            style: String::new(),
            original: "ASR retime: median 500 ms".into(),
            suggestion: "retime 8 cues".into(),
            reason: "94% word match".into(),
            source: "asr".into(),
            occurrences: vec![],
            before: vec![],
            after: vec![],
            timing: None,
            retime: Some(Box::new(fix)),
        };
        Review::new(
            Run {
                files: vec![file(1)],
                findings: vec![finding],
                ..Run::default()
            },
            HashMap::new(),
        )
    }

    #[test]
    fn retime_finding_keys_step_play_and_toggle_flagged_cues_without_clobbering_mpv_keys() {
        let m = retime_review(vec![3, 7]);
        let mut s = Screen::default();
        assert_eq!(press(&m, &s, KeyCode::Char('{')), Press::RetimeCue(-1));
        assert_eq!(press(&m, &s, KeyCode::Char('}')), Press::RetimeCue(1));
        assert_eq!(
            press(&m, &s, KeyCode::Char('o')),
            Press::Act(Action::PlayRetimeCue { cue_index: 3 })
        );
        assert_eq!(
            press(&m, &s, KeyCode::Char('s')),
            Press::Act(Action::ToggleRetimeSkip { cue_index: 3 })
        );
        s.retime_cue = 1;
        assert_eq!(
            press(&m, &s, KeyCode::Char('o')),
            Press::Act(Action::PlayRetimeCue { cue_index: 7 })
        );
        assert_eq!(
            press(&m, &s, KeyCode::Char('s')),
            Press::Act(Action::ToggleRetimeSkip { cue_index: 7 })
        );
        // Existing mpv frame keys and review decision keys stay intact.
        for (key, action) in [
            (
                KeyCode::Char('['),
                Action::Playback(Playback::PreviousFrame),
            ),
            (KeyCode::Char(']'), Action::Playback(Playback::NextFrame)),
            (KeyCode::Char('a'), Action::Accept),
            (KeyCode::Char('r'), Action::Reject),
            (KeyCode::Char('x'), Action::Clear),
            (KeyCode::Char('u'), Action::Undo),
        ] {
            assert_eq!(press(&m, &s, key), Press::Act(action), "{key:?}");
        }
        // A Retime finding with 0 flagged cues keeps plain Play on `o` and dismisses `{`/`}`/`s`.
        let empty = retime_review(vec![]);
        let s = Screen::default();
        assert_eq!(
            press(&empty, &s, KeyCode::Char('o')),
            Press::Act(Action::Play)
        );
        for key in [KeyCode::Char('{'), KeyCode::Char('}'), KeyCode::Char('s')] {
            assert_eq!(
                press(&empty, &s, key),
                Press::Act(Action::Dismiss),
                "{key:?}"
            );
        }
    }
}
