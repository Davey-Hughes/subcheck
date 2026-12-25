//! What a UI shows of the selected finding beside the list ([`Review::detail`]), as data: each UI
//! words it, the terminal in its detail pane, so that no UI shows a thing of it the others cannot.

use std::cmp::Reverse;
use std::collections::BTreeSet;
use std::ops::Range;

use super::model::{Entry, FileNote, Fix, Marked, Review, changed};
use super::progress::Checking;
use crate::asr::pair::UNFITTED;
use crate::asr::place::{self, PlacementClass};
use crate::asr::run::{format_cue_flags, placement_class_label};
use crate::list::{self, TimingMoment};
use crate::mkv::{self, Truncated};
use crate::store::{Finding, ResolvedRetime, RetimeFix, Run, State, TrackRecord};

/// The finding a UI shows beside the list: the one the list has selected, or the first its
/// selected row shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Detail {
    /// Its file, as the store names it.
    pub file: String,
    /// The name the list gives that file.
    pub label: String,
    /// What the row is when the list has a row of several selected.
    pub group: Option<Group>,
    /// Where its line starts, on the occurrence the list goes by; none for a timing finding, whose
    /// fix is a whole track's.
    pub at_ms: Option<i64>,
    /// The track that occurrence is on, or a timing finding's track, when the record of its file
    /// names that track.
    pub track: Option<Track>,
    /// Its line's other occurrences; none are counted for a timing finding.
    pub more: usize,
    pub note: Option<FileNote>,
    /// Where the scan checking its file again is with that file.
    pub checking: Option<Checking>,
    /// The scan read a copy of its file that was cut short.
    pub truncated: Option<Truncated>,
    pub state: State,
    /// The wording is the user's, not the suggestion.
    pub edited: bool,
    pub mark: Option<Marked>,
    pub original: String,
    pub wording: String,
    /// The part of `original` that differs from `wording`, in characters; for a timing finding,
    /// all of it, as its two sides are descriptions, not lines of the file.
    pub original_changed: Range<usize>,
    /// The part of `wording` that differs from `original`, in characters; for a timing finding,
    /// all of it, as for `original_changed`.
    pub wording_changed: Range<usize>,
    /// Why it was found; empty when nothing says.
    pub reason: String,
    pub kind: Kind,
}

/// A row of several: the members the filter shows, in the row's order, and how many it hides.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Group {
    /// Never empty: a row whose members the filter all hides is not in the list
    /// ([`Review::entries`]), so it is never selected and has no detail ([`Review::focus`]).
    pub members: Vec<Member>,
    pub hidden: usize,
}

/// A member of a row: the name its file goes by in the list, and a timing finding's fix.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Member {
    pub label: String,
    pub fix: Option<Fix>,
}

/// A track of a finding's file, as its record has it: mkvmerge's ID, mpv's `sid`, its own name if
/// it has one, and its language (the BCP 47 tag, when it has one).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Track {
    pub id: usize,
    pub sid: usize,
    pub name: Option<String>,
    pub language: String,
}

impl Track {
    fn of(t: &TrackRecord) -> Track {
        Track {
            id: t.id,
            sid: t.sid,
            name: mkv::own_name(t.name.as_deref()).map(str::to_string),
            language: mkv::shown_language(&t.language, t.language_bcp47.as_deref()).to_string(),
        }
    }
}

/// What differs by kind of finding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kind {
    /// A line: the lines around it, in time order.
    Line {
        before: Vec<String>,
        after: Vec<String>,
    },
    /// A track's timing: each stretch of it, the lines its fix leaves where they are, and where
    /// `Play` opens it.
    Timing {
        stretches: Vec<Stretch>,
        unshifted: Vec<Times>,
        opens: Option<TimingMoment>,
    },
    /// An ASR per-line retime plan: summary stats, confidence counts, flagged cues, and default
    /// jump moment.
    Retime(Box<RetimeDetail>),
}

/// Summary and flagged-cue inspection state for an ASR per-line retime finding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RetimeDetail {
    pub track_name: String,
    /// Each paired track's name, with why its times stay as they are when they do.
    pub paired_tracks: Vec<String>,
    pub audio_track: usize,
    pub audio_name: String,
    pub audio_language: String,
    pub total_cues: usize,
    pub word_match_pct: u8,
    pub has_vad: bool,
    pub median_move_ms: i64,
    pub p90_move_ms: i64,
    pub max_move_ms: i64,
    pub vad_confirmed: usize,
    pub word_only: usize,
    pub gap_filled: usize,
    pub shifted: usize,
    pub sound: usize,
    pub skipped_count: usize,
    pub untouched_blocks: usize,
    pub locked: bool,
    pub flagged: Vec<FlaggedCue>,
    pub opens: Option<RetimeMoment>,
}

/// Default or explicit cue playback point on an ASR retime finding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RetimeMoment {
    pub cue_index: usize,
    pub at_ms: i64,
    pub sid: Option<usize>,
}

/// One flagged cue surfaced for manual spot-checking and optional skip toggling.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FlaggedCue {
    pub cue_index: usize,
    pub old_start_ms: i64,
    pub new_start_ms: i64,
    pub move_ms: i64,
    pub duration_ms: i64,
    pub class: PlacementClass,
    pub reason: String,
    pub text: String,
    pub skipped: bool,
    pub skip_conflict: Option<String>,
}

/// Default mpv jump moment for an ASR retime finding: first unskipped flagged cue, else the
/// unskipped cue with the largest absolute move (falling back to any cue if all are skipped).
pub(super) fn retime_default_moment(run: &Run, f: &Finding) -> Option<RetimeMoment> {
    let r = f.retime.as_deref()?;
    if r.cues.is_empty() {
        return None;
    }
    let sid = list::track_of(run, f, r.track).map(|t| t.sid);
    let skipped = run
        .decisions
        .get(&f.id)
        .map_or(&[][..], |d| d.retime_skipped.as_slice());
    let cue_index = r
        .flagged_order
        .iter()
        .copied()
        .find(|&ci| ci < r.cues.len() && !skipped.contains(&ci))
        .or_else(|| {
            r.cues
                .iter()
                .enumerate()
                .filter(|(ci, _)| !skipped.contains(ci))
                .min_by_key(|(ci, c)| (Reverse(c.move_ms.abs()), *ci))
                .map(|(ci, _)| ci)
        })
        .or_else(|| {
            r.cues
                .iter()
                .enumerate()
                .min_by_key(|(ci, c)| (Reverse(c.move_ms.abs()), *ci))
                .map(|(ci, _)| ci)
        })?;
    let cue = &r.cues[cue_index];
    let at_ms = if skipped.contains(&cue_index) {
        cue.old_start_ms
    } else {
        cue.new_start_ms
    };
    Some(RetimeMoment {
        cue_index,
        at_ms,
        sid,
    })
}

/// Part of a track at one offset: how many frames late (early when negative; 0 in sync), from its
/// first line's start to its last line's end; none from the track's start, or to its end.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stretch {
    pub frames: i64,
    pub from_ms: Option<i64>,
    pub to_ms: Option<i64>,
}

/// When a line starts and ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Times {
    pub start_ms: i64,
    pub end_ms: i64,
}

impl Review {
    /// The selected entry's finding as a UI shows it beside the list ([`Review::focus`]); none
    /// with nothing selected. The findings list's selection, whichever list a UI shows.
    pub fn detail(&self) -> Option<Detail> {
        let i = self.focus()?;
        let entry = self.selected_entry()?;
        let f = self.finding(i);
        // Timing and ASR retime findings are whole-track findings, not single lines.
        let (occurrence, track) = match (&f.timing, &f.retime) {
            (Some(t), _) => (None, list::track_of(&self.run, f, t.track)),
            (_, Some(r)) => (None, list::track_of(&self.run, f, r.track)),
            (None, None) => list::shown_at(&self.run, f),
        };
        let wording = self.wording(i);
        let (original_changed, wording_changed) = self.changes(i);
        let kind = match (&f.timing, &f.retime) {
            (Some(t), _) => Kind::Timing {
                stretches: t
                    .stretches
                    .iter()
                    .map(|s| Stretch {
                        frames: s.frames,
                        from_ms: s.from_ms.or(s.first.as_ref().map(|l| l.start_ms)),
                        to_ms: s.to_ms.or(s.last.as_ref().map(|l| l.end_ms)),
                    })
                    .collect(),
                unshifted: t
                    .unshifted
                    .iter()
                    .map(|l| Times {
                        start_ms: l.start_ms,
                        end_ms: l.end_ms,
                    })
                    .collect(),
                opens: list::timing_moment(&self.run, f),
            },
            (None, Some(r)) => Kind::Retime(Box::new(self.retime_detail(f, r, track))),
            (None, None) => Kind::Line {
                before: f.before.clone(),
                after: f.after.clone(),
            },
        };
        Some(Detail {
            file: f.file.clone(),
            label: self.label(&f.file),
            group: self.group(entry),
            at_ms: occurrence.map(|o| o.start_ms),
            track: track.map(Track::of),
            more: if f.timing.is_some() || f.retime.is_some() {
                0
            } else {
                f.occurrences.len().saturating_sub(1)
            },
            note: self.notes.get(&f.file).copied(),
            checking: self.progress.checking(&f.file),
            // The newest record, as `list::shown_at` reads the tracks.
            truncated: self
                .run
                .files
                .iter()
                .rev()
                .find(|r| r.path == f.file)
                .and_then(|r| r.truncated),
            state: self.state(i),
            edited: self
                .run
                .decisions
                .get(&f.id)
                .is_some_and(|d| d.edited.is_some()),
            mark: self.marked(i),
            original: f.original.clone(),
            wording: wording.to_string(),
            original_changed,
            wording_changed,
            reason: f.reason.clone(),
            kind,
        })
    }

    /// The names of a retime's paired tracks, each with why its times stay as they are when
    /// `resolved` has none for it.
    fn paired_names(
        &self,
        f: &Finding,
        r: &RetimeFix,
        resolved: Option<&ResolvedRetime>,
    ) -> Vec<String> {
        r.paired
            .iter()
            .enumerate()
            .map(|(i, p)| {
                let name = if p.name.is_empty() {
                    list::track_of(&self.run, f, p.track)
                        .map_or_else(|| format!("track {}", p.track), TrackRecord::shown_name)
                } else {
                    p.name.clone()
                };
                if resolved.is_some_and(|t| t.paired[i].1.is_none()) {
                    format!("{name} ({UNFITTED})")
                } else {
                    name
                }
            })
            .collect()
    }

    /// Build track-level inspection detail and flagged-cue skip conflicts for an ASR retime finding.
    fn retime_detail(
        &self,
        f: &Finding,
        r: &RetimeFix,
        track: Option<&TrackRecord>,
    ) -> RetimeDetail {
        let track_name =
            track.map_or_else(|| format!("track {}", r.track), TrackRecord::shown_name);
        let skipped = self
            .run
            .decisions
            .get(&f.id)
            .map_or(&[][..], |d| d.retime_skipped.as_slice());
        let skip_set: BTreeSet<usize> = skipped
            .iter()
            .copied()
            .filter(|&ci| ci < r.cues.len())
            .collect();
        let locked = self.run.applied.contains(&f.id);
        let placed = r.placed_cues();
        let resolved = r.resolve(skipped).ok();
        let paired_tracks = self.paired_names(f, r, resolved.as_ref());
        let flagged = r
            .flagged_order
            .iter()
            .copied()
            .filter_map(|ci| {
                let cue = r.cues.get(ci)?;
                let is_skipped = skip_set.contains(&ci);
                let duration_ms = resolved
                    .as_ref()
                    .and_then(|t| t.primary.get(ci))
                    .map_or_else(
                        || {
                            if is_skipped {
                                (cue.old_end_ms - cue.old_start_ms).max(0)
                            } else {
                                (cue.new_end_ms - cue.new_start_ms).max(0)
                            }
                        },
                        |&(start, end)| (end - start).max(0),
                    );
                let reason = if cue.flags.is_empty() {
                    placement_class_label(cue.class).to_owned()
                } else {
                    format_cue_flags(&cue.flags, duration_ms)
                };
                let text = if cue.text_preview.is_empty() {
                    cue.raw.clone()
                } else {
                    cue.text_preview.clone()
                };
                let skip_conflict = if locked {
                    None
                } else {
                    place::skip_conflict_on_grid(&placed, skipped, ci, r.grid()).map(|c| c.reason)
                };
                Some(FlaggedCue {
                    cue_index: ci,
                    old_start_ms: cue.old_start_ms,
                    new_start_ms: cue.new_start_ms,
                    move_ms: cue.move_ms,
                    duration_ms,
                    class: cue.class,
                    reason,
                    text,
                    skipped: is_skipped,
                    skip_conflict,
                })
            })
            .collect();
        let s = &r.summary;
        RetimeDetail {
            track_name,
            paired_tracks,
            audio_track: r.audio_track,
            audio_name: r.audio_name.clone(),
            audio_language: r.audio_language.clone(),
            total_cues: s.total_cues,
            word_match_pct: s.word_match_pct,
            has_vad: s.has_vad,
            median_move_ms: s.median_move_ms,
            p90_move_ms: s.p90_move_ms,
            max_move_ms: s.max_move_ms,
            vad_confirmed: s.vad_confirmed,
            word_only: s.word_only,
            gap_filled: s.gap_filled,
            shifted: s.shifted,
            sound: s.sound,
            skipped_count: skip_set.len(),
            untouched_blocks: r.untouched_blocks,
            locked,
            flagged,
            opens: retime_default_moment(&self.run, f),
        }
    }

    /// `entry`'s members when it is a row of several.
    fn group(&self, entry: Entry) -> Option<Group> {
        let Entry::Row(r) = entry else {
            return None;
        };
        let all = self.rows[r].members.len();
        if all < 2 {
            return None;
        }
        let shown = self.shown_members(r);
        debug_assert!(
            !shown.is_empty(),
            "a row the filter wholly hides is not in the list, so it has no detail"
        );
        Some(Group {
            hidden: all - shown.len(),
            members: shown
                .into_iter()
                .map(|j| {
                    let f = self.finding(j);
                    Member {
                        label: self.label(&f.file),
                        fix: Fix::of(f),
                    }
                })
                .collect(),
        })
    }

    /// The part of finding `i`'s original that differs from its wording, and the part of its
    /// wording that differs from its original, in characters ([`changed`]); for a timing finding,
    /// all of each, as its two sides are descriptions, not lines of the file. What a UI marks, in
    /// the detail and on each row alike.
    pub fn changes(&self, i: usize) -> (Range<usize>, Range<usize>) {
        let f = self.finding(i);
        let wording = self.wording(i);
        if f.timing.is_some() || f.retime.is_some() {
            (0..f.original.chars().count(), 0..wording.chars().count())
        } else {
            let (a, b) = changed(&f.original, wording);
            (chars(&f.original, &a), chars(wording, &b))
        }
    }
}

/// `bytes` of `s`, which start and end on its characters, as characters (Rust's `char`s).
fn chars(s: &str, bytes: &Range<usize>) -> Range<usize> {
    s[..bytes.start].chars().count()..s[..bytes.end].chars().count()
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::list::Filter;
    use crate::review::model::Mark;
    use crate::review::model::tests_support::{file, path, sample, with_timing};
    use crate::review::update::tests_support::decide_as;
    use crate::scan;
    use crate::store::FileRecord;
    use crate::text::Occurrence;

    #[test]
    fn nothing_selected_has_no_detail() {
        let mut m = sample();
        m.filter = Filter::Only(State::Rejected);
        assert_eq!(m.detail(), None);
    }

    #[test]
    fn a_line_findings_detail_is_its_line_where_it_is_shown_and_the_lines_around_it() {
        let mut m = sample();
        // The snacks line, alone in its row, on two occurrences: the default track's first.
        m.selected = 1;
        m.run.findings[2].occurrences.insert(
            0,
            Occurrence {
                track: 6,
                start_ms: 3_000,
                end_ms: 5_000,
            },
        );
        let d = m.detail().unwrap();
        assert_eq!(d.file, path(2));
        assert_eq!(d.label, "E02");
        assert_eq!(d.group, None, "a row of one");
        assert_eq!(d.at_ms, Some(894_190));
        assert_eq!(
            d.track,
            Some(Track {
                id: 5,
                sid: 1,
                name: Some("English Full".into()),
                language: "eng".into(),
            })
        );
        assert_eq!(d.more, 1);
        // A name of blanks names nothing: the track goes by its language.
        m.run.files[1].tracks[0].name = Some(" \t".into());
        assert_eq!(m.detail().unwrap().track.unwrap().name, None);
        assert_eq!((d.note, d.checking, d.truncated), (None, None, None));
        assert_eq!((d.state, d.edited, d.mark), (State::Pending, false, None));
        assert_eq!(d.original, "Let's have snacks together everyday.");
        assert_eq!(d.wording, "Let's have snacks together every day.");
        // `everyday.` and `every day.`, after the words both start with.
        assert_eq!((d.original_changed, d.wording_changed), (27..36, 27..37));
        assert_eq!(d.reason, "\"everyday\" should be \"every day\"");
        assert_eq!(
            d.kind,
            Kind::Line {
                before: vec!["The line before.".into()],
                after: vec!["The line after.".into()],
            }
        );
    }

    #[test]
    fn a_rows_detail_names_the_members_the_filter_shows_and_counts_those_it_hides() {
        let mut m = sample();
        decide_as(&mut m, &[2], State::Accepted, None);
        m.filter = Filter::Only(State::Pending);
        let d = m.detail().unwrap();
        let member = |label: &str| Member {
            label: label.into(),
            fix: None,
        };
        assert_eq!(
            d.group,
            Some(Group {
                members: vec![member("E01"), member("E03")],
                hidden: 1,
            })
        );
        // A member of it has no group of its own.
        m.expanded.insert(0);
        m.selected = 1;
        assert_eq!(m.detail().unwrap().group, None);
    }

    #[test]
    fn a_timing_findings_detail_is_its_track_its_stretches_and_where_play_opens_it() {
        let mut m = with_timing();
        m.selected = 1;
        let d = m.detail().unwrap();
        assert_eq!(
            d.group.unwrap().members,
            [
                Member {
                    label: "E01".into(),
                    fix: Some(Fix::Shift(1)),
                },
                Member {
                    label: "E02".into(),
                    fix: Some(Fix::Partial),
                },
                Member {
                    label: "E03".into(),
                    fix: Some(Fix::Shift(1)),
                },
            ]
        );
        assert_eq!(d.at_ms, None, "the whole track");
        assert_eq!(d.track.map(|t| (t.id, t.sid)), Some((5, 1)));
        assert_eq!((d.original_changed, d.wording_changed), (0..12, 0..21));
        // The partial one: its stretches from their lines where they name no time, the line it
        // leaves where it is, and the frame that shows the first stretch's error.
        m.expanded.insert(1);
        m.selected = 3;
        let d = m.detail().unwrap();
        // Each side whole, in characters: the wording's dashes take more than a byte each.
        assert_eq!((d.original_changed, d.wording_changed), (0..44, 0..59));
        assert_eq!(d.more, 0, "its two occurrences are its evidence");
        let Kind::Timing {
            stretches,
            unshifted,
            opens,
        } = d.kind
        else {
            panic!("not a timing finding");
        };
        let stretch = |frames, from_ms, to_ms| Stretch {
            frames,
            from_ms,
            to_ms,
        };
        assert_eq!(
            stretches,
            [
                stretch(1, Some(1000), Some(475_780)),
                stretch(0, Some(483_510), Some(939_000)),
                stretch(1, Some(940_470), Some(1_402_000)),
            ]
        );
        assert_eq!(
            unshifted,
            [Times {
                start_ms: 1_300_000,
                end_ms: 1_302_000,
            }]
        );
        assert_eq!(
            opens,
            Some(TimingMoment {
                at_ms: 246_788,
                sid: Some(1),
                on_frame: true,
            })
        );
    }

    #[test]
    fn a_detail_says_what_is_under_way_with_its_file_and_what_was_decided() {
        let mut m = sample();
        m.notes.insert(path(1), FileNote::Missing);
        m.progress.start("r", "subcheck scan --run r".into(), false);
        m.progress
            .scan_event(&scan::Event::Queued(vec![path(1).into()]));
        m.progress.scan_event(&scan::Event::Asking {
            path: path(1).into(),
            answered: 1,
            chunks: 3,
        });
        let cut = Truncated {
            declared_end: 2000,
            file_size: 1000,
        };
        // Its file's newest record cut short: the one before, read whole, is not what it is now.
        m.run.files.push(FileRecord {
            truncated: Some(cut),
            ..file(1)
        });
        decide_as(&mut m, &[1], State::Accepted, Some("My own."));
        m.marks.insert(1, Mark::ByHand("a karaoke row".into()));
        let d = m.detail().unwrap();
        assert_eq!(d.note, Some(FileNote::Missing));
        assert_eq!(
            d.checking,
            Some(Checking::Asking {
                answered: 1,
                chunks: 3,
            })
        );
        assert_eq!(d.truncated, Some(cut));
        assert_eq!((d.state, d.edited), (State::Accepted, true));
        assert_eq!(d.wording, "My own.");
        assert_eq!(
            d.mark,
            Some(Marked::Said(Mark::ByHand("a karaoke row".into())))
        );
        // Its fix in its file, and nothing apply said since: applied.
        m.marks.clear();
        m.run.applied.insert(1);
        assert_eq!(m.detail().unwrap().mark, Some(Marked::Applied));
    }

    // `detail` reaches a row's group only through the list's selection, which never holds a row
    // the filter wholly hides.
    #[test]
    #[cfg(debug_assertions)]
    #[should_panic(expected = "a row the filter wholly hides is not in the list")]
    fn a_rows_group_is_never_made_with_no_member_shown() {
        let mut m = sample();
        m.filter = Filter::Only(State::Rejected);
        let _ = m.group(Entry::Row(0));
    }

    #[test]
    fn what_changed_is_counted_in_characters_of_each_wording() {
        let mut m = sample();
        let f = &mut m.run.findings[0];
        f.original = "Ça va trés bien, 字幕.".into();
        f.suggestion = "Ça va très bien, 字幕.".into();
        let d = m.detail().unwrap();
        // `trés` and `très`, after six characters, of which `Ç` is two bytes.
        assert_eq!((d.original_changed, d.wording_changed), (6..10, 6..10));
    }

    fn make_retime_cue(
        block: usize,
        old: (i64, i64),
        new: (i64, i64),
        class: PlacementClass,
        flags: Vec<crate::asr::place::CueFlag>,
        text: &str,
    ) -> crate::store::RetimeCue {
        crate::store::RetimeCue {
            block,
            style: String::new(),
            raw: text.into(),
            before_ns: (old.0 * 1_000_000, old.1 * 1_000_000),
            after_ns: (new.0 * 1_000_000, new.1 * 1_000_000),
            old_start_ms: old.0,
            old_end_ms: old.1,
            new_start_ms: new.0,
            new_end_ms: new.1,
            class,
            move_ms: new.0 - old.0,
            text_preview: if flags.is_empty() {
                String::new()
            } else {
                text.into()
            },
            flags,
        }
    }

    fn sample_retime_review() -> Review {
        use std::collections::HashMap;

        use crate::asr::place::{CueFlag, PlaceSummary};
        use crate::store::{
            Finding, PairedCue, PairedRetimeTrack, RetimeFix, RetimeTrackKind, Run,
        };

        let fix = RetimeFix {
            track: 5,
            kind: RetimeTrackKind::Srt,
            block_count: 3,
            phase_ms: 0,
            untouched_blocks: 0,
            audio_track: 1,
            audio_name: "English Dub".into(),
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
                make_retime_cue(
                    0,
                    (1_000, 2_000),
                    (1_400, 2_400),
                    PlacementClass::VadConfirmed,
                    vec![],
                    "First line.",
                ),
                make_retime_cue(
                    1,
                    (3_000, 4_000),
                    (4_500, 5_500),
                    PlacementClass::WordOnly,
                    vec![CueFlag::LowConfWordOnly],
                    "Quiet whisper.",
                ),
                make_retime_cue(
                    2,
                    (4_200, 5_000),
                    (6_000, 6_380),
                    PlacementClass::Shifted,
                    vec![CueFlag::ShortDuration],
                    "Wait!",
                ),
            ],
            flagged_order: vec![1, 2],
            paired: vec![PairedRetimeTrack {
                track: 6,
                name: "English Plain".into(),
                block_count: 1,
                untouched_blocks: 0,
                cues: vec![PairedCue {
                    block: 0,
                    style: String::new(),
                    raw: "First line.".into(),
                    before_ns: (1_000_000_000, 2_000_000_000),
                    old_start_ms: 1_000,
                    old_end_ms: 2_000,
                    superset_index: 0,
                    exact_time: true,
                }],
            }],
        };
        let finding = Finding {
            id: 1,
            file: path(1),
            style: String::new(),
            original: "ASR retime: median 1500 ms".into(),
            suggestion: "retime 3 cues (+ 1 paired track)".into(),
            reason: "90% word match".into(),
            source: "asr".into(),
            occurrences: vec![],
            before: vec![],
            after: vec![],
            timing: None,
            retime: Some(Box::new(fix)),
        };
        let run = Run {
            files: vec![file(1)],
            findings: vec![finding],
            ..Run::default()
        };
        Review::new(run, HashMap::new())
    }

    #[test]
    fn a_retime_findings_detail_says_which_paired_track_stays_at_its_original_times() {
        let mut m = sample_retime_review();
        // The paired track's first line moves to 0.1 s, which leaves no room for a cue before it.
        let fix = m.run.findings[0].retime.as_deref_mut().unwrap();
        (fix.cues[0].new_start_ms, fix.cues[0].new_end_ms) = (100, 1_100);
        let mut aside = fix.paired[0].cues[0].clone();
        (aside.old_start_ms, aside.old_end_ms) = (500, 900);
        aside.exact_time = false;
        fix.paired[0].cues.insert(0, aside);
        let paired = |m: &Review| match m.detail().unwrap().kind {
            Kind::Retime(r) => r.paired_tracks,
            other => panic!("expected Kind::Retime, got {other:?}"),
        };
        assert_eq!(
            paired(&m),
            ["English Plain (left at its original times because its cues would not fit)"]
        );

        // With that line skipped nothing pushes the cue before it, and the track fits.
        m.run.decisions.insert(
            1,
            crate::store::Decision {
                finding: 1,
                state: State::Pending,
                edited: None,
                layout: None,
                retime_skipped: vec![0],
                at: jiff::Timestamp::UNIX_EPOCH,
            },
        );
        assert_eq!(paired(&m), ["English Plain"]);
    }

    #[test]
    fn a_retime_findings_detail_reports_summary_flagged_cues_conflicts_and_lock_state() {
        use crate::store::Decision;

        let mut m = sample_retime_review();
        let d = m.detail().unwrap();
        let Kind::Retime(r) = d.kind else {
            panic!("expected Kind::Retime, got {:?}", d.kind);
        };
        assert_eq!(r.track_name, "English Full");
        assert_eq!(r.paired_tracks, vec!["English Plain"]);
        assert_eq!(
            (
                r.audio_track,
                r.audio_name.as_str(),
                r.audio_language.as_str()
            ),
            (1, "English Dub", "eng")
        );
        assert_eq!((r.total_cues, r.word_match_pct, r.has_vad), (3, 90, true));
        assert_eq!(
            (r.median_move_ms, r.p90_move_ms, r.max_move_ms),
            (1_500, 1_800, 1_800)
        );
        assert_eq!(
            (
                r.vad_confirmed,
                r.word_only,
                r.gap_filled,
                r.shifted,
                r.sound
            ),
            (1, 1, 0, 1, 0)
        );
        assert_eq!(
            (r.skipped_count, r.untouched_blocks, r.locked),
            (0, 0, false)
        );
        assert_eq!(
            r.opens,
            Some(RetimeMoment {
                cue_index: 1,
                at_ms: 4_500,
                sid: Some(1),
            })
        );
        assert_eq!(r.flagged.len(), 2);
        assert_eq!(
            (r.flagged[0].cue_index, r.flagged[0].duration_ms),
            (1, 1_000)
        );
        assert!(!r.flagged[0].skipped);
        assert_eq!(r.flagged[0].skip_conflict, None);
        assert_eq!((r.flagged[1].cue_index, r.flagged[1].duration_ms), (2, 380));
        assert_eq!(r.flagged[1].reason, "short (380 ms)");
        assert!(!r.flagged[1].skipped);
        assert!(r.flagged[1].skip_conflict.is_some());

        // Applied retime finding locks skips and suppresses skip_conflict hints.
        m.run.applied.insert(1);
        let Kind::Retime(locked) = m.detail().unwrap().kind else {
            panic!("expected Kind::Retime");
        };
        assert!(locked.locked);
        assert_eq!(locked.flagged[0].skip_conflict, None);
        assert_eq!(locked.flagged[1].skip_conflict, None);

        // Skipping cue 1 updates skipped_count, marks flagged[0], and advances `opens` to cue 2.
        m.run.applied.remove(&1);
        m.run.decisions.insert(
            1,
            Decision {
                finding: 1,
                state: State::Pending,
                edited: None,
                layout: None,
                retime_skipped: vec![1],
                at: jiff::Timestamp::UNIX_EPOCH,
            },
        );
        let Kind::Retime(after_skip) = m.detail().unwrap().kind else {
            panic!("expected Kind::Retime");
        };
        assert_eq!(after_skip.skipped_count, 1);
        assert!(after_skip.flagged[0].skipped);
        assert!(!after_skip.flagged[1].skipped);
        assert_eq!(
            after_skip.opens,
            Some(RetimeMoment {
                cue_index: 2,
                at_ms: 6_000,
                sid: Some(1),
            })
        );
    }

    #[test]
    fn ass_retime_detail_propagates_untouched_blocks_and_uses_ass_grid_for_skip_conflict() {
        use std::collections::HashMap;

        use crate::asr::place::{CueFlag, PlaceSummary};
        use crate::store::{Finding, RetimeFix, RetimeTrackKind, Run};

        let mut cue0 = make_retime_cue(
            0,
            (1_000, 3_000),
            (1_100, 3_100),
            PlacementClass::VadConfirmed,
            vec![],
            "Speaker A",
        );
        cue0.style = "Default".into();
        let mut cue1 = make_retime_cue(
            1,
            (1_100, 3_100),
            (1_200, 3_200),
            PlacementClass::WordOnly,
            vec![CueFlag::LowConfWordOnly],
            "Speaker B",
        );
        cue1.style = "Default".into();
        let mut cue2 = make_retime_cue(
            2,
            (5_000, 7_000),
            (5_200, 7_200),
            PlacementClass::VadConfirmed,
            vec![],
            "Speaker C",
        );
        cue2.style = "Default".into();
        let mut cue3 = make_retime_cue(
            3,
            (5_100, 7_100),
            (5_300, 7_300),
            PlacementClass::WordOnly,
            vec![CueFlag::LowConfWordOnly],
            "Speaker D",
        );
        cue3.style = "Default".into();

        let fix = RetimeFix {
            track: 5,
            kind: RetimeTrackKind::Ass,
            block_count: 18,
            phase_ms: 0,
            untouched_blocks: 14,
            audio_track: 1,
            audio_name: "English Dub".into(),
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
            cues: vec![cue0, cue1, cue2, cue3],
            flagged_order: vec![1, 3],
            paired: vec![],
        };
        let finding = Finding {
            id: 1,
            file: path(1),
            style: String::new(),
            original: "ASR retime: median 150 ms".into(),
            suggestion: "retime 4 cues".into(),
            reason: "100% word match".into(),
            source: "asr".into(),
            occurrences: vec![],
            before: vec![],
            after: vec![],
            timing: None,
            retime: Some(Box::new(fix)),
        };
        let m = Review::new(
            Run {
                files: vec![file(1)],
                findings: vec![finding],
                ..Run::default()
            },
            HashMap::new(),
        );
        let Kind::Retime(r) = m.detail().unwrap().kind else {
            panic!("expected Kind::Retime");
        };
        assert_eq!(r.untouched_blocks, 14);
        assert_eq!(r.flagged.len(), 2);
        // Originally overlapping ASS cue skipped onto same start (1100 == 1100) has no conflict.
        assert_eq!(r.flagged[0].cue_index, 1);
        assert_eq!(r.flagged[0].skip_conflict, None);
        // Originally overlapping ASS cue whose skip inverts start order (5100 < 5200) still conflicts.
        assert_eq!(r.flagged[1].cue_index, 3);
        assert!(r.flagged[1].skip_conflict.is_some());
    }
}
