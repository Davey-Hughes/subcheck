//! Timing analysis and structured report generation shared by CLI and GUI.

use std::path::Path;

use crate::subs::Kind;
use crate::timing::record::MixedDecision;
use crate::timing::shared::Lines;
use crate::timing::{self, Analysis, Stretch, TrackReport, Verdict, Video};
use crate::{blocks, ebml, mkv, scan, text};

/// Raw timing analysis of one MKV file.
#[derive(Debug, Clone, PartialEq)]
pub struct AnalyzedTimingFile {
    pub tracks: Vec<TrackReport>,
    pub unread: bool,
    pub video: Option<Video>,
    pub truncated: Option<mkv::Truncated>,
}

type Analysed<'a> = (&'a mkv::Track, Result<(Vec<text::Event>, Analysis), String>);

/// Analyze every selected text subtitle track of `file` against its video track.
pub fn analyze_file(file: &Path, langs: &[String]) -> anyhow::Result<AnalyzedTimingFile> {
    let (r, layout) = mkv::open(file)?;
    let truncated = layout.truncated;
    let chosen: Vec<(&mkv::Track, Kind)> = layout
        .tracks
        .iter()
        .filter(|t| t.is_text_subtitle())
        .filter_map(|t| Some((t, Kind::of(t)?)))
        .filter(|(t, _)| langs.is_empty() || scan::wanted_language(t, langs))
        .collect();
    let video = match timing::video(&layout) {
        Ok(v) => v,
        Err(reason) => {
            let tracks = chosen
                .iter()
                .map(|(t, _)| TrackReport {
                    id: t.id,
                    name: t.shown_name(),
                    result: Err(format!("unsupported: {reason}")),
                    lines: None,
                    mixed: None,
                })
                .collect();
            return Ok(AnalyzedTimingFile {
                tracks,
                unread: false,
                video: None,
                truncated,
            });
        }
    };
    let numbers: Vec<u64> = chosen.iter().map(|(t, _)| t.number).collect();
    let reads = blocks::read_each(&r, &layout, &numbers);
    let mut unread = false;
    let read: Vec<Analysed<'_>> = chosen
        .into_iter()
        .zip(reads)
        .map(|((t, kind), read)| {
            let result = match read {
                Ok(b) => {
                    let events = text::events(
                        t.id,
                        kind,
                        &b.blocks,
                        layout.timestamp_scale,
                        t.default_duration,
                    );
                    let a = timing::analyse(&video, &events);
                    Ok((events, a))
                }
                // Already reads `unsupported: …`.
                Err(e @ ebml::Error::Unsupported(_)) => Err(e.to_string()),
                Err(e) => {
                    unread = true;
                    Err(format!("cannot read: {e}"))
                }
            };
            (t, result)
        })
        .collect();
    let analysed: Vec<(usize, &[text::Event], &Analysis)> = read
        .iter()
        .filter_map(|(t, r)| r.as_ref().ok().map(|(e, a)| (t.id, e.as_slice(), a)))
        .collect();
    let tracks = build_track_reports(&r, &layout, &video, file, &read, &analysed);
    Ok(AnalyzedTimingFile {
        tracks,
        unread,
        video: Some(video),
        truncated,
    })
}

fn build_track_reports(
    r: &ebml::Reader,
    layout: &mkv::Layout,
    video: &Video,
    file: &Path,
    read: &[Analysed<'_>],
    analysed: &[(usize, &[text::Event], &Analysis)],
) -> Vec<TrackReport> {
    let said = timing::shared::lines_of(video, analysed);
    let views: Vec<_> = analysed
        .iter()
        .zip(&said)
        .map(|(&(id, events, analysis), lines)| timing::record::Track {
            id,
            events,
            analysis,
            lines: lines.as_ref(),
        })
        .collect();
    let mixed = timing::record::mixed(r, layout, video, &file.to_string_lossy(), &views);
    let mut decisions = said.into_iter().zip(mixed);
    read.iter()
        .map(|(t, result)| {
            let (lines, mixed) = if result.is_ok() {
                decisions.next().expect("one decision per successful track")
            } else {
                (None, None)
            };
            TrackReport {
                id: t.id,
                name: t.shown_name(),
                result: result
                    .as_ref()
                    .map(|(_, a)| a.clone())
                    .map_err(Clone::clone),
                lines,
                mixed,
            }
        })
        .collect()
}

/// Effective timing verdict category for UI badges, filtering, and summary counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimingVerdictKind {
    InSync,
    Shifted,
    Partial,
    Conflict,
    TooFew,
    Unclear,
    Unsupported,
    ReadError,
}

/// One time range row under a partial or masked shifted track.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimingRangeRow {
    pub label: String,
    pub from: String,
    pub to: String,
}

/// One style row in the per-offset table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimingStyleRow {
    pub style: String,
    pub counts: Vec<u64>,
    pub used: bool,
}

/// Structured timing report for one subtitle track after shared-line resolution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrackTimingItem {
    pub track_id: usize,
    pub track_name: String,
    pub verdict_kind: TimingVerdictKind,
    pub verdict_label: String,
    pub own_verdict_label: Option<String>,
    pub is_issue: bool,
    pub detail: Option<String>,
    pub sync_command: Option<String>,
    pub stretches: Vec<TimingRangeRow>,
    pub rival_note: Option<String>,
    pub shared_note: Option<String>,
    pub mixed_note: Option<String>,
    pub offset_headers: Vec<String>,
    pub style_rows: Vec<TimingStyleRow>,
    pub wide_peaks: Vec<String>,
}

/// Structured timing report for one MKV file, including CLI-equivalent text renderings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileTimingReport {
    pub path: String,
    pub label: String,
    pub truncated_warning: Option<String>,
    pub video_fps: Option<String>,
    pub cuts_summary: Option<String>,
    pub error: Option<String>,
    pub tracks: Vec<TrackTimingItem>,
    pub rendered_text: String,
    pub rendered_verbose_text: String,
}

/// Convert an analyzed file into a structured [`FileTimingReport`].
pub fn report_from_analyzed(
    path: &Path,
    label: &str,
    analyzed: &AnalyzedTimingFile,
) -> FileTimingReport {
    let video_fps = analyzed
        .video
        .as_ref()
        .and_then(|v| format_fps(v.frame_ns()));
    let cuts_summary = analyzed.video.as_ref().map(timing::cuts_line);
    let tracks = analyzed.tracks.iter().map(track_timing_item).collect();
    FileTimingReport {
        path: path.to_string_lossy().into_owned(),
        label: label.to_string(),
        truncated_warning: analyzed.truncated.map(|t| t.warning(path)),
        video_fps,
        cuts_summary,
        error: None,
        tracks,
        rendered_text: timing::render(label, analyzed.video.as_ref(), &analyzed.tracks, false),
        rendered_verbose_text: timing::render(
            label,
            analyzed.video.as_ref(),
            &analyzed.tracks,
            true,
        ),
    }
}

/// Build a [`FileTimingReport`] representing a file-level read/open error.
pub fn report_from_error(path: &Path, label: &str, error: String) -> FileTimingReport {
    let rendered = format!("{label}\n  error: {error}\n");
    FileTimingReport {
        path: path.to_string_lossy().into_owned(),
        label: label.to_string(),
        truncated_warning: None,
        video_fps: None,
        cuts_summary: None,
        error: Some(error),
        tracks: Vec::new(),
        rendered_text: rendered.clone(),
        rendered_verbose_text: rendered,
    }
}

/// Split a comma/whitespace-separated language filter string into ISO 639-2 codes.
pub fn parse_langs(input: &str) -> Vec<String> {
    input
        .split(|c: char| c == ',' || c.is_ascii_whitespace())
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect()
}

/// Format all whole-track `mkvmerge --sync` fixes grouped by `# <label>`.
pub fn format_all_sync_commands(files: &[FileTimingReport]) -> String {
    let mut blocks = Vec::new();
    for file in files {
        let cmds: Vec<&str> = file
            .tracks
            .iter()
            .filter_map(|t| t.sync_command.as_deref())
            .collect();
        if cmds.is_empty() {
            continue;
        }
        blocks.push(format!("# {}\n{}", file.label, cmds.join("\n")));
    }
    blocks.join("\n\n")
}

fn format_fps(frame_ns: u64) -> Option<String> {
    if frame_ns == 0 {
        return None;
    }
    #[allow(clippy::cast_precision_loss)]
    let fps = 1_000_000_000.0 / frame_ns as f64;
    let formatted = format!("{fps:.3}");
    let trimmed = formatted.trim_end_matches('0').trim_end_matches('.');
    Some(format!("{trimmed} fps"))
}

struct EffectiveVerdict {
    kind: TimingVerdictKind,
    label: String,
    own_label: Option<String>,
    is_issue: bool,
    sync_command: Option<String>,
    stretches: Vec<TimingRangeRow>,
    shared_note: Option<String>,
    mixed_note: Option<String>,
}

fn track_timing_item(t: &TrackReport) -> TrackTimingItem {
    let a = match &t.result {
        Ok(a) => a,
        Err(err) => {
            let verdict_kind = if err.starts_with("cannot read:") {
                TimingVerdictKind::ReadError
            } else {
                TimingVerdictKind::Unsupported
            };
            return TrackTimingItem {
                track_id: t.id,
                track_name: t.name.clone(),
                verdict_kind,
                verdict_label: err.clone(),
                own_verdict_label: None,
                is_issue: true,
                detail: None,
                sync_command: None,
                stretches: Vec::new(),
                rival_note: None,
                shared_note: None,
                mixed_note: None,
                offset_headers: Vec::new(),
                style_rows: Vec::new(),
                wide_peaks: Vec::new(),
            };
        }
    };

    let effective = resolve_effective(t, a);
    let offset_headers = (0..timing::OFFSETS)
        .map(|slot| timing::signed(a.centre + timing::offset_at(slot)))
        .collect();
    let style_rows = a
        .styles
        .iter()
        .map(|s| TimingStyleRow {
            style: timing::style_name(s),
            counts: s
                .counts
                .iter()
                .map(|&n| u64::try_from(n).unwrap_or(u64::MAX))
                .collect(),
            used: s.timed,
        })
        .collect();
    let wide_peaks = a
        .peaks
        .iter()
        .map(|&(shift, hits)| format!("{} ({hits})", timing::signed(shift)))
        .collect();

    TrackTimingItem {
        track_id: t.id,
        track_name: t.name.clone(),
        verdict_kind: effective.kind,
        verdict_label: effective.label,
        own_verdict_label: effective.own_label,
        is_issue: effective.is_issue,
        detail: timing::detail(a),
        sync_command: effective.sync_command,
        stretches: effective.stretches,
        rival_note: (!a.rivals.is_empty()).then(|| {
            a.rivals
                .iter()
                .map(timing::rival_words)
                .collect::<Vec<_>>()
                .join("\n")
        }),
        shared_note: effective.shared_note,
        mixed_note: effective.mixed_note,
        offset_headers,
        style_rows,
        wide_peaks,
    }
}

fn resolve_effective(t: &TrackReport, a: &Analysis) -> EffectiveVerdict {
    match &t.lines {
        Some(Lines::Follows(f)) => {
            let (kind, is_issue) = verdict_meta(&f.verdict);
            let (sync_command, stretches) = fix_fields(t.id, &f.verdict, a.frame_ns, &f.unshifted);
            let shared_note = format!(
                "timed {} ({} of {} shared times): {}",
                timing::relation(f.gap, f.source),
                f.shared.at(f.gap),
                f.shared.times,
                timing::verdict_label(&f.verdict)
            );
            EffectiveVerdict {
                kind,
                label: timing::verdict_label(&f.verdict),
                own_label: Some(timing::verdict_label(&a.verdict)),
                is_issue,
                sync_command,
                stretches,
                shared_note: Some(shared_note),
                mixed_note: None,
            }
        }
        Some(Lines::Disagrees { source, says }) => {
            let shared_note = format!(
                "but its lines shared with track {source} say {}",
                timing::verdict_label(says)
            );
            let mixed_note = t.mixed.as_ref().map(|m| match m {
                MixedDecision::Fix(f) => f.suggestion.clone(),
                MixedDecision::Note(note) => note.clone(),
            });
            EffectiveVerdict {
                kind: TimingVerdictKind::Conflict,
                label: "conflict".to_string(),
                own_label: Some(timing::verdict_label(&a.verdict)),
                is_issue: true,
                sync_command: None,
                stretches: Vec::new(),
                shared_note: Some(shared_note),
                mixed_note,
            }
        }
        None => {
            let (kind, is_issue) = verdict_meta(&a.verdict);
            let (sync_command, stretches) = fix_fields(t.id, &a.verdict, a.frame_ns, &a.unshifted);
            EffectiveVerdict {
                kind,
                label: timing::verdict_label(&a.verdict),
                own_label: None,
                is_issue,
                sync_command,
                stretches,
                shared_note: None,
                mixed_note: None,
            }
        }
    }
}

fn verdict_meta(v: &Verdict) -> (TimingVerdictKind, bool) {
    match v {
        Verdict::InSync => (TimingVerdictKind::InSync, false),
        Verdict::Shifted(_) => (TimingVerdictKind::Shifted, true),
        Verdict::Partial(_) => (TimingVerdictKind::Partial, true),
        Verdict::TooFew => (TimingVerdictKind::TooFew, false),
        Verdict::Unclear => (TimingVerdictKind::Unclear, true),
    }
}

fn fix_fields(
    id: usize,
    verdict: &Verdict,
    frame_ns: u64,
    unshifted: &[(i64, i64)],
) -> (Option<String>, Vec<TimingRangeRow>) {
    match verdict {
        Verdict::Shifted(frames) if !unshifted.is_empty() => {
            let whole = Stretch {
                from_ms: None,
                to_ms: None,
                frames: *frames,
            };
            (None, to_range_rows(&[whole], unshifted))
        }
        Verdict::Shifted(frames) => (
            Some(format!(
                "mkvmerge --sync {id}:{}",
                timing::sync_ms(*frames, frame_ns)
            )),
            Vec::new(),
        ),
        Verdict::Partial(stretches) => (None, to_range_rows(stretches, unshifted)),
        _ => (None, Vec::new()),
    }
}

fn to_range_rows(stretches: &[Stretch], unshifted: &[(i64, i64)]) -> Vec<TimingRangeRow> {
    timing::range_rows(stretches, unshifted)
        .into_iter()
        .map(|(label, from, to)| TimingRangeRow { label, from, to })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::Finding;
    use crate::test_support::{copied, cut, fixture};
    use crate::timing::record::MixedDecision;
    use crate::timing::shared::{Follow, Lines, Shared};
    use crate::timing::wide::{Hits, Rival};
    use crate::timing::{Analysis, Stretch, StyleCounts, Verdict};

    const FRAME_NS: u64 = 41_708_333;

    fn sample_analysis(verdict: Verdict) -> Analysis {
        Analysis {
            verdict,
            times: 100,
            pool: [0, 0, 0, 100, 0, 0, 0],
            windows: 5,
            agreeing: 5,
            styles: vec![
                StyleCounts {
                    style: "Default".into(),
                    counts: [0, 0, 0, 100, 0, 0, 0],
                    timed: true,
                },
                StyleCounts {
                    style: String::new(),
                    counts: [1, 2, 3, 4, 3, 2, 1],
                    timed: false,
                },
            ],
            frame_ns: FRAME_NS,
            each: Vec::new(),
            unshifted: Vec::new(),
            far: Vec::new(),
            centre: 0,
            rivals: Vec::new(),
            peaks: vec![(0, 100), (24, 5)],
        }
    }

    fn sample_track(
        id: usize,
        name: &str,
        result: Result<Analysis, String>,
        lines: Option<Lines>,
        mixed: Option<MixedDecision>,
    ) -> TrackReport {
        TrackReport {
            id,
            name: name.into(),
            result,
            lines,
            mixed,
        }
    }

    fn analyzed_with(tracks: Vec<TrackReport>, frame_ns: u64) -> AnalyzedTimingFile {
        AnalyzedTimingFile {
            tracks,
            unread: false,
            video: Some(Video::new(frame_ns, vec![0, 1_000_000_000])),
            truncated: None,
        }
    }

    #[test]
    fn report_maps_in_sync_and_shifted_verdicts() {
        let mut shifted_masked = sample_analysis(Verdict::Shifted(24));
        shifted_masked.unshifted = vec![(540_000, 560_000)];

        let tracks = vec![
            sample_track(
                1,
                "InSync",
                Ok(sample_analysis(Verdict::InSync)),
                None,
                None,
            ),
            sample_track(
                2,
                "Shifted",
                Ok(sample_analysis(Verdict::Shifted(1))),
                None,
                None,
            ),
            sample_track(3, "ShiftedMasked", Ok(shifted_masked), None, None),
        ];

        let report = report_from_analyzed(
            Path::new("/media/ep.mkv"),
            "ep.mkv",
            &analyzed_with(tracks, FRAME_NS),
        );
        assert_eq!(report.video_fps.as_deref(), Some("23.976 fps"));
        assert!(report.cuts_summary.is_some());

        let t1 = &report.tracks[0];
        assert_eq!(t1.verdict_kind, TimingVerdictKind::InSync);
        assert_eq!(t1.verdict_label, "in sync");
        assert!(!t1.is_issue);
        assert_eq!(t1.sync_command, None);
        assert_eq!(t1.own_verdict_label, None);
        assert_eq!(t1.offset_headers, ["-3", "-2", "-1", "0", "+1", "+2", "+3"]);
        assert_eq!(t1.style_rows.len(), 2);
        assert_eq!(t1.style_rows[0].style, "Default");
        assert!(t1.style_rows[0].used);
        assert_eq!(t1.style_rows[1].style, "(none)");
        assert!(!t1.style_rows[1].used);
        assert_eq!(t1.wide_peaks, ["0 (100)", "+24 (5)"]);

        let t2 = &report.tracks[1];
        assert_eq!(t2.verdict_kind, TimingVerdictKind::Shifted);
        assert!(t2.is_issue);
        assert_eq!(t2.sync_command.as_deref(), Some("mkvmerge --sync 2:-42"));
        assert_eq!(t2.stretches, [] as [TimingRangeRow; 0]);

        let t3 = &report.tracks[2];
        assert_eq!(t3.verdict_kind, TimingVerdictKind::Shifted);
        assert!(t3.is_issue);
        assert_eq!(t3.sync_command, None);
        assert_eq!(
            t3.stretches,
            vec![
                TimingRangeRow {
                    label: "24 frames late".into(),
                    from: "start".into(),
                    to: "end".into(),
                },
                TimingRangeRow {
                    label: "not shifted".into(),
                    from: "0:09:00.00".into(),
                    to: "0:09:20.00".into(),
                },
            ]
        );
    }

    #[test]
    fn report_maps_partial_too_few_unclear_and_errors() {
        let partial_stretches = vec![
            Stretch {
                from_ms: None,
                to_ms: Some(475_780),
                frames: 1,
            },
            Stretch {
                from_ms: Some(483_510),
                to_ms: None,
                frames: 0,
            },
        ];
        let mut unclear_plain = sample_analysis(Verdict::Unclear);
        unclear_plain.agreeing = 0;
        let mut unclear_rival = sample_analysis(Verdict::Unclear);
        unclear_rival.agreeing = 0;
        unclear_rival.rivals = vec![Rival {
            ours: (0, 20),
            theirs: (24, 19),
            span: None,
        }];

        let tracks = vec![
            sample_track(
                4,
                "Partial",
                Ok(sample_analysis(Verdict::Partial(partial_stretches))),
                None,
                None,
            ),
            sample_track(
                5,
                "TooFew",
                Ok(sample_analysis(Verdict::TooFew)),
                None,
                None,
            ),
            sample_track(6, "UnclearPlain", Ok(unclear_plain), None, None),
            sample_track(7, "UnclearRival", Ok(unclear_rival), None, None),
            sample_track(
                8,
                "Unsupported",
                Err("unsupported: no video track".into()),
                None,
                None,
            ),
            sample_track(
                9,
                "ReadError",
                Err("cannot read: parse error".into()),
                None,
                None,
            ),
        ];

        let report = report_from_analyzed(
            Path::new("/media/ep.mkv"),
            "ep.mkv",
            &analyzed_with(tracks, FRAME_NS),
        );

        let partial = &report.tracks[0];
        assert_eq!(partial.verdict_kind, TimingVerdictKind::Partial);
        assert!(partial.is_issue);
        assert_eq!(partial.sync_command, None);
        assert_eq!(partial.stretches.len(), 2);

        let too_few = &report.tracks[1];
        assert_eq!(too_few.verdict_kind, TimingVerdictKind::TooFew);
        assert!(!too_few.is_issue);

        let unclear_p = &report.tracks[2];
        assert_eq!(unclear_p.verdict_kind, TimingVerdictKind::Unclear);
        assert!(unclear_p.is_issue);
        assert_eq!(unclear_p.rival_note, None);

        let unclear_r = &report.tracks[3];
        assert_eq!(unclear_r.verdict_kind, TimingVerdictKind::Unclear);
        assert!(unclear_r.is_issue);
        assert!(unclear_r.rival_note.is_some());

        let unsupported = &report.tracks[4];
        assert_eq!(unsupported.verdict_kind, TimingVerdictKind::Unsupported);
        assert!(unsupported.is_issue);
        assert_eq!(unsupported.verdict_label, "unsupported: no video track");

        let read_err = &report.tracks[5];
        assert_eq!(read_err.verdict_kind, TimingVerdictKind::ReadError);
        assert!(read_err.is_issue);
        assert_eq!(read_err.verdict_label, "cannot read: parse error");
    }

    #[test]
    fn report_maps_follows_verdicts() {
        let follow = |source, verdict, times| {
            Lines::Follows(Follow {
                source,
                gap: 0,
                shared: Shared {
                    times,
                    counts: Hits::from([(0, times)]),
                },
                verdict,
                each: Vec::new(),
                unshifted: Vec::new(),
            })
        };
        let tracks = vec![
            sample_track(
                10,
                "FollowsInSync",
                Ok(sample_analysis(Verdict::TooFew)),
                Some(follow(1, Verdict::InSync, 20)),
                None,
            ),
            sample_track(
                11,
                "FollowsShifted",
                Ok(sample_analysis(Verdict::Unclear)),
                Some(follow(2, Verdict::Shifted(1), 34)),
                None,
            ),
        ];

        let report = report_from_analyzed(
            Path::new("/media/ep.mkv"),
            "ep.mkv",
            &analyzed_with(tracks, FRAME_NS),
        );

        let follows_sync = &report.tracks[0];
        assert_eq!(follows_sync.verdict_kind, TimingVerdictKind::InSync);
        assert!(!follows_sync.is_issue);
        assert_eq!(
            follows_sync.own_verdict_label.as_deref(),
            Some("too few lines")
        );
        assert!(follows_sync.shared_note.is_some());
        assert_eq!(follows_sync.sync_command, None);

        let follows_shift = &report.tracks[1];
        assert_eq!(follows_shift.verdict_kind, TimingVerdictKind::Shifted);
        assert!(follows_shift.is_issue);
        assert_eq!(follows_shift.own_verdict_label.as_deref(), Some("unclear"));
        assert!(follows_shift.shared_note.is_some());
        assert_eq!(
            follows_shift.sync_command.as_deref(),
            Some("mkvmerge --sync 11:-42")
        );
    }

    #[test]
    fn report_maps_disagrees_conflict_with_fix_and_note() {
        let conflict_fix = Finding {
            id: 0,
            file: "ep.mkv".into(),
            style: String::new(),
            original: "in sync".into(),
            suggestion: "move dialogue 0:01:00.00 – 0:20:00.00 1 frame later; keep the shared opening and ending in place".into(),
            reason: "dialogue: 100 independent cuts, opening and ending shared".into(),
            source: "timing".into(),
            occurrences: Vec::new(),
            before: Vec::new(),
            after: Vec::new(),
            timing: None,
            retime: None,
        };
        let disagrees = Lines::Disagrees {
            source: 2,
            says: Verdict::Shifted(1),
        };
        let tracks = vec![
            sample_track(12, "ConflictFix", Ok(sample_analysis(Verdict::InSync)), Some(disagrees.clone()), Some(MixedDecision::Fix(conflict_fix.clone()))),
            sample_track(13, "ConflictNote", Ok(sample_analysis(Verdict::InSync)), Some(disagrees), Some(MixedDecision::Note("track 13: shared opening 0:00:00.00 – 0:01:30.00 is 1 frame late; dialogue in sync: no fix".into()))),
        ];

        let report = report_from_analyzed(
            Path::new("/media/ep.mkv"),
            "ep.mkv",
            &analyzed_with(tracks, FRAME_NS),
        );

        let with_fix = &report.tracks[0];
        assert_eq!(with_fix.verdict_kind, TimingVerdictKind::Conflict);
        assert_eq!(with_fix.verdict_label, "conflict");
        assert_eq!(with_fix.own_verdict_label.as_deref(), Some("in sync"));
        assert!(with_fix.is_issue);
        assert_eq!(with_fix.sync_command, None);
        assert!(with_fix.shared_note.is_some());
        assert_eq!(
            with_fix.mixed_note.as_deref(),
            Some(conflict_fix.suggestion.as_str())
        );

        let with_note = &report.tracks[1];
        assert_eq!(with_note.verdict_kind, TimingVerdictKind::Conflict);
        assert!(with_note.is_issue);
        assert_eq!(with_note.sync_command, None);
        assert!(
            with_note
                .mixed_note
                .as_deref()
                .is_some_and(|n| n.contains("no fix"))
        );
    }

    #[test]
    fn report_formats_integer_fps_and_truncated_warning() {
        let (_dir, path) = copied("timing.mkv");
        let full = std::fs::metadata(&path).unwrap().len();
        cut(&path, full - 1);
        let analyzed = analyze_file(&path, &[]).unwrap();
        assert!(analyzed.truncated.is_some());

        let report = report_from_analyzed(&path, "timing.mkv", &analyzed);
        assert!(
            report
                .truncated_warning
                .as_deref()
                .is_some_and(|w| w.contains("truncated"))
        );

        let fps24 = report_from_analyzed(
            Path::new("a.mkv"),
            "a.mkv",
            &analyzed_with(Vec::new(), 41_666_667),
        );
        assert_eq!(fps24.video_fps.as_deref(), Some("24 fps"));
    }

    #[test]
    fn report_from_error_captures_error() {
        let report =
            report_from_error(Path::new("/bad/file.mkv"), "file.mkv", "parse error".into());
        assert_eq!(report.path, "/bad/file.mkv");
        assert_eq!(report.label, "file.mkv");
        assert_eq!(report.error.as_deref(), Some("parse error"));
        assert_eq!(report.tracks, [] as [TrackTimingItem; 0]);
        assert_eq!(report.video_fps, None);
        assert_eq!(report.cuts_summary, None);
        assert!(report.rendered_text.contains("parse error"));
    }

    #[test]
    fn parse_langs_splits_and_trims() {
        assert_eq!(parse_langs(" eng, jpn  und , "), vec!["eng", "jpn", "und"]);
        assert_eq!(parse_langs("  "), Vec::<String>::new());
    }

    #[test]
    fn format_all_sync_commands_filters_empty_and_groups_by_file() {
        let no_fix = report_from_analyzed(
            Path::new("/a.mkv"),
            "a.mkv",
            &analyzed_with(
                vec![sample_track(
                    1,
                    "Full",
                    Ok(sample_analysis(Verdict::InSync)),
                    None,
                    None,
                )],
                FRAME_NS,
            ),
        );
        assert_eq!(format_all_sync_commands(std::slice::from_ref(&no_fix)), "");

        let with_fix = report_from_analyzed(
            Path::new("/b.mkv"),
            "b.mkv",
            &analyzed_with(
                vec![sample_track(
                    2,
                    "Full",
                    Ok(sample_analysis(Verdict::Shifted(1))),
                    None,
                    None,
                )],
                FRAME_NS,
            ),
        );
        let mut shifted_early = sample_analysis(Verdict::Shifted(-2));
        shifted_early.frame_ns = 500_000_000;
        let mut shifted_late = sample_analysis(Verdict::Shifted(1));
        shifted_late.frame_ns = 500_000_000;
        let with_two = report_from_analyzed(
            Path::new("/c.mkv"),
            "c.mkv",
            &analyzed_with(
                vec![
                    sample_track(1, "Full", Ok(shifted_early), None, None),
                    sample_track(3, "Signs", Ok(shifted_late), None, None),
                ],
                500_000_000,
            ),
        );
        assert_eq!(
            format_all_sync_commands(&[no_fix, with_fix, with_two]),
            "# b.mkv\nmkvmerge --sync 2:-42\n\n# c.mkv\nmkvmerge --sync 1:1000\nmkvmerge --sync 3:-500"
        );
    }

    #[test]
    fn analyze_file_reads_timing_fixture() {
        let analyzed = analyze_file(&fixture("timing.mkv"), &[]).unwrap();
        assert!(!analyzed.unread);
        assert_eq!(analyzed.tracks.len(), 4);
        assert!(analyzed.video.is_some());
    }

    #[test]
    fn report_from_analyzed_joins_multiple_rivals_with_newline() {
        let r1 = Rival {
            ours: (0, 2),
            theirs: (120, 50),
            span: Some((180_000, 540_000)),
        };
        let r2 = Rival {
            ours: (0, 1),
            theirs: (-80, 42),
            span: Some((900_000, 1_260_000)),
        };
        let mut single = sample_analysis(Verdict::Unclear);
        single.agreeing = 0;
        single.rivals = vec![r1];

        let mut multi = sample_analysis(Verdict::Unclear);
        multi.agreeing = 0;
        multi.rivals = vec![r1, r2];

        let tracks = vec![
            sample_track(1, "SingleRival", Ok(single), None, None),
            sample_track(2, "MultiRival", Ok(multi), None, None),
        ];
        let report = report_from_analyzed(
            Path::new("/media/ep.mkv"),
            "ep.mkv",
            &analyzed_with(tracks, FRAME_NS),
        );

        assert_eq!(report.tracks[0].rival_note, Some(timing::rival_words(&r1)));
        assert_eq!(
            report.tracks[1].rival_note,
            Some(format!(
                "{}\n{}",
                timing::rival_words(&r1),
                timing::rival_words(&r2)
            ))
        );
    }
}
