//! Timing analysis and structured report generation shared by CLI and GUI.

use std::collections::BTreeMap;
use std::path::Path;

use crate::subs::Kind;
use crate::timing::record::MixedDecision;
use crate::timing::shared::Lines;
use crate::timing::{self, Analysis, Stretch, TrackReport, Verdict, Video};
use crate::{blocks, ebml, mkv, scan, text};

/// Precomputed jump targets for one subtitle track, derived while `video` and `events` are in memory.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TrackTimingJump {
    pub sid: Option<usize>,
    pub first_event_ms: Option<i64>,
    pub whole_sample_frame_ms: Option<i64>,
    pub stretch_sample_frames: Vec<Option<i64>>,
    pub stretch_first_events_ms: Vec<Option<i64>>,
}

/// Raw timing analysis of one MKV file.
#[derive(Debug, Clone, PartialEq)]
pub struct AnalyzedTimingFile {
    pub tracks: Vec<TrackReport>,
    pub unread: bool,
    pub video: Option<Video>,
    pub truncated: Option<mkv::Truncated>,
    pub track_jumps: BTreeMap<usize, TrackTimingJump>,
}

type Analysed<'a> = (&'a mkv::Track, Result<(Vec<text::Event>, Analysis), String>);

/// Analyze every selected text subtitle track of `file` against its video track.
pub fn analyze_file(file: &Path, langs: &[String]) -> anyhow::Result<AnalyzedTimingFile> {
    let (r, layout) = mkv::open(file)?;
    let truncated = layout.truncated;
    let sid_map = mkv::mpv_sid_map(&layout.tracks);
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
            let track_jumps = chosen
                .iter()
                .map(|(t, _)| {
                    (
                        t.id,
                        TrackTimingJump {
                            sid: sid_map.get(&t.id).copied(),
                            ..TrackTimingJump::default()
                        },
                    )
                })
                .collect();
            return Ok(AnalyzedTimingFile {
                tracks,
                unread: false,
                video: None,
                truncated,
                track_jumps,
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
    let track_jumps = read
        .iter()
        .zip(&tracks)
        .map(|((t, res), report)| {
            let sid = sid_map.get(&t.id).copied();
            let jump = match res {
                Ok((events, a)) => build_track_jump(&video, events, a, report, sid),
                Err(_) => TrackTimingJump {
                    sid,
                    ..TrackTimingJump::default()
                },
            };
            (t.id, jump)
        })
        .collect();
    Ok(AnalyzedTimingFile {
        tracks,
        unread,
        video: Some(video),
        truncated,
        track_jumps,
    })
}

fn first_event_in_stretch(events: &[text::Event], s: &Stretch) -> Option<i64> {
    events
        .iter()
        .filter(|e| s.from_ms.is_none_or(|from| e.start_ms >= from))
        .filter(|e| s.to_ms.is_none_or(|to| e.end_ms <= to))
        .map(|e| e.start_ms)
        .min()
        .or(s.from_ms)
}

fn build_track_jump(
    video: &Video,
    events: &[text::Event],
    a: &Analysis,
    report: &TrackReport,
    sid: Option<usize>,
) -> TrackTimingJump {
    let first_event_ms = events.iter().map(|e| e.start_ms).min();
    let (verdict, by_lines) = match &report.lines {
        Some(Lines::Follows(f)) => (&f.verdict, true),
        Some(Lines::Disagrees { .. }) => {
            return TrackTimingJump {
                sid,
                first_event_ms,
                ..TrackTimingJump::default()
            };
        }
        None => (&a.verdict, false),
    };
    let mut whole_sample_frame_ms = None;
    let mut stretch_sample_frames = Vec::new();
    let mut stretch_first_events_ms = Vec::new();
    match verdict {
        Verdict::Shifted(frames) => {
            let whole = Stretch {
                from_ms: None,
                to_ms: None,
                frames: *frames,
            };
            // Followed tracks derive their shift from another track's cuts, so centre on that shift.
            let centre = if by_lines { *frames } else { a.centre };
            whole_sample_frame_ms =
                timing::record::stretch_sample_frame(video, events, &whole, centre);
        }
        Verdict::Partial(stretches) => {
            for s in stretches {
                let centre = if by_lines { s.frames } else { a.centre };
                stretch_sample_frames.push(timing::record::stretch_sample_frame(
                    video, events, s, centre,
                ));
                stretch_first_events_ms.push(first_event_in_stretch(events, s));
            }
        }
        Verdict::InSync | Verdict::TooFew | Verdict::Unclear => {}
    }
    TrackTimingJump {
        sid,
        first_event_ms,
        whole_sample_frame_ms,
        stretch_sample_frames,
        stretch_first_events_ms,
    }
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
    pub start_ms: Option<i64>,
    pub sample_ms: Option<i64>,
    pub sample_exact_frame: bool,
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
    pub sid: Option<usize>,
    pub verdict_kind: TimingVerdictKind,
    pub verdict_label: String,
    pub own_verdict_label: Option<String>,
    pub is_issue: bool,
    pub detail: Option<String>,
    pub sync_command: Option<String>,
    pub stretches: Vec<TimingRangeRow>,
    pub sample_ms: Option<i64>,
    pub sample_exact_frame: bool,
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
    let tracks = analyzed
        .tracks
        .iter()
        .map(|t| track_timing_item(t, analyzed.track_jumps.get(&t.id)))
        .collect();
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
    sample_ms: Option<i64>,
    sample_exact_frame: bool,
    shared_note: Option<String>,
    mixed_note: Option<String>,
}

fn track_timing_item(t: &TrackReport, jump: Option<&TrackTimingJump>) -> TrackTimingItem {
    let sid = jump.and_then(|j| j.sid);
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
                sid,
                verdict_kind,
                verdict_label: err.clone(),
                own_verdict_label: None,
                is_issue: true,
                detail: None,
                sync_command: None,
                stretches: Vec::new(),
                sample_ms: None,
                sample_exact_frame: false,
                rival_note: None,
                shared_note: None,
                mixed_note: None,
                offset_headers: Vec::new(),
                style_rows: Vec::new(),
                wide_peaks: Vec::new(),
            };
        }
    };

    let effective = resolve_effective(t, a, jump);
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
        sid,
        verdict_kind: effective.kind,
        verdict_label: effective.label,
        own_verdict_label: effective.own_label,
        is_issue: effective.is_issue,
        detail: timing::detail(a),
        sync_command: effective.sync_command,
        stretches: effective.stretches,
        sample_ms: effective.sample_ms,
        sample_exact_frame: effective.sample_exact_frame,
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

fn resolve_effective(
    t: &TrackReport,
    a: &Analysis,
    jump: Option<&TrackTimingJump>,
) -> EffectiveVerdict {
    match &t.lines {
        Some(Lines::Follows(f)) => {
            let (kind, is_issue) = verdict_meta(&f.verdict);
            let (sync_command, stretches, sample_ms, sample_exact_frame) =
                fix_fields(t.id, &f.verdict, a.frame_ns, &f.unshifted, jump);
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
                sample_ms,
                sample_exact_frame,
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
                sample_ms: jump.and_then(|j| j.first_event_ms),
                sample_exact_frame: false,
                shared_note: Some(shared_note),
                mixed_note,
            }
        }
        None => {
            let (kind, is_issue) = verdict_meta(&a.verdict);
            let (sync_command, stretches, sample_ms, sample_exact_frame) =
                fix_fields(t.id, &a.verdict, a.frame_ns, &a.unshifted, jump);
            EffectiveVerdict {
                kind,
                label: timing::verdict_label(&a.verdict),
                own_label: None,
                is_issue,
                sync_command,
                stretches,
                sample_ms,
                sample_exact_frame,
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

fn whole_track_sample(jump: Option<&TrackTimingJump>) -> (Option<i64>, bool) {
    match jump.and_then(|j| j.whole_sample_frame_ms) {
        Some(ms) => (Some(ms), true),
        None => (jump.and_then(|j| j.first_event_ms), false),
    }
}

fn unshifted_range_rows(unshifted: &[(i64, i64)]) -> impl Iterator<Item = TimingRangeRow> + '_ {
    unshifted.iter().map(|&(from, to)| TimingRangeRow {
        label: "not shifted".to_string(),
        from: text::timestamp(from),
        to: text::timestamp(to),
        start_ms: Some(from),
        sample_ms: Some(from),
        sample_exact_frame: false,
    })
}

fn fix_fields(
    id: usize,
    verdict: &Verdict,
    frame_ns: u64,
    unshifted: &[(i64, i64)],
    jump: Option<&TrackTimingJump>,
) -> (Option<String>, Vec<TimingRangeRow>, Option<i64>, bool) {
    match verdict {
        Verdict::Shifted(frames) if !unshifted.is_empty() => {
            let (sample_ms, sample_exact_frame) = whole_track_sample(jump);
            let mut rows = vec![TimingRangeRow {
                label: timing::shift_label(*frames),
                from: "start".into(),
                to: "end".into(),
                start_ms: None,
                sample_ms,
                sample_exact_frame,
            }];
            rows.extend(unshifted_range_rows(unshifted));
            (None, rows, sample_ms, sample_exact_frame)
        }
        Verdict::Shifted(frames) => {
            let (sample_ms, sample_exact_frame) = whole_track_sample(jump);
            (
                Some(format!(
                    "mkvmerge --sync {id}:{}",
                    timing::sync_ms(*frames, frame_ns)
                )),
                Vec::new(),
                sample_ms,
                sample_exact_frame,
            )
        }
        Verdict::Partial(stretches) => {
            let rows = partial_range_rows(stretches, unshifted, jump);
            let (sample_ms, sample_exact_frame) = stretches
                .iter()
                .enumerate()
                .find_map(|(i, s)| {
                    (s.frames != 0)
                        .then(|| rows.get(i))
                        .flatten()
                        .and_then(|r| r.sample_ms.map(|ms| (Some(ms), r.sample_exact_frame)))
                })
                .unwrap_or_else(|| (jump.and_then(|j| j.first_event_ms), false));
            (None, rows, sample_ms, sample_exact_frame)
        }
        _ => (None, Vec::new(), jump.and_then(|j| j.first_event_ms), false),
    }
}

fn partial_range_rows(
    stretches: &[Stretch],
    unshifted: &[(i64, i64)],
    jump: Option<&TrackTimingJump>,
) -> Vec<TimingRangeRow> {
    let mut rows: Vec<TimingRangeRow> = stretches
        .iter()
        .enumerate()
        .map(|(i, s)| {
            let frame_ms = (s.frames != 0)
                .then(|| jump.and_then(|j| j.stretch_sample_frames.get(i).copied().flatten()))
                .flatten();
            let (sample_ms, sample_exact_frame) = match frame_ms {
                Some(ms) => (Some(ms), true),
                None => (
                    s.from_ms.or_else(|| {
                        jump.and_then(|j| j.stretch_first_events_ms.get(i).copied().flatten())
                    }),
                    false,
                ),
            };
            TimingRangeRow {
                label: timing::shift_label(s.frames),
                from: s.from_ms.map_or_else(|| "start".into(), text::timestamp),
                to: s.to_ms.map_or_else(|| "end".into(), text::timestamp),
                start_ms: s.from_ms,
                sample_ms,
                sample_exact_frame,
            }
        })
        .collect();
    rows.extend(unshifted_range_rows(unshifted));
    rows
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
            track_jumps: BTreeMap::new(),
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
                    start_ms: None,
                    sample_ms: None,
                    sample_exact_frame: false,
                },
                TimingRangeRow {
                    label: "not shifted".into(),
                    from: "0:09:00.00".into(),
                    to: "0:09:20.00".into(),
                    start_ms: Some(540_000),
                    sample_ms: Some(540_000),
                    sample_exact_frame: false,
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

    fn ebml_el(id: u32, body: &[u8]) -> Vec<u8> {
        let id = id.to_be_bytes();
        let size = (0x1000_0000 | u32::try_from(body.len()).unwrap()).to_be_bytes();
        [&id[id.iter().position(|&b| b != 0).unwrap()..], &size, body].concat()
    }

    fn build_timing_clusters(
        sub_nums: &[u64],
        sub_tracks: &[(&str, &[text::Event], bool, bool)],
    ) -> Vec<u8> {
        use crate::mkv::*;
        let uint = |id, n: u64| ebml_el(id, &n.to_be_bytes());
        let mut clusters = Vec::new();
        let mut read_order = 0usize;
        for (i, &(_name, events, unsupported_enc, zlib_corrupt)) in sub_tracks.iter().enumerate() {
            let track_num = u8::try_from(sub_nums[i]).unwrap();
            if unsupported_enc || zlib_corrupt {
                let time = uint(TIMESTAMP, 1_000);
                let payload = format!("{read_order},0,D,,0,0,0,,bad");
                read_order += 1;
                let block = ebml_el(
                    BLOCK,
                    &[&[0x80 | track_num, 0, 0, 0], payload.as_bytes()].concat(),
                );
                let group = ebml_el(BLOCK_GROUP, &[block, uint(BLOCK_DURATION, 500)].concat());
                clusters.extend_from_slice(&ebml_el(CLUSTER, &[time, group].concat()));
                continue;
            }
            for e in events {
                let start = u64::try_from(e.start_ms).unwrap();
                let dur = u64::try_from((e.end_ms - e.start_ms).max(1)).unwrap();
                let time = uint(TIMESTAMP, start);
                let payload = format!("{read_order},{}", e.raw);
                read_order += 1;
                let block = ebml_el(
                    BLOCK,
                    &[&[0x80 | track_num, 0, 0, 0], payload.as_bytes()].concat(),
                );
                let group = ebml_el(BLOCK_GROUP, &[block, uint(BLOCK_DURATION, dur)].concat());
                clusters.extend_from_slice(&ebml_el(CLUSTER, &[time, group].concat()));
            }
        }
        clusters
    }

    fn build_timing_mkv(
        path: &Path,
        cuts: &[i64],
        pgs_before: bool,
        sub_tracks: &[(&str, &[text::Event], bool, bool)],
    ) {
        use crate::mkv::*;
        let uint = |id, n: u64| ebml_el(id, &n.to_be_bytes());
        let info = ebml_el(INFO, &uint(TIMESTAMP_SCALE, 1_000_000));

        let mut track_entries = Vec::new();
        let mut next_num = 1u64;
        let video_num = next_num;
        next_num += 1;
        track_entries.push(ebml_el(
            TRACK_ENTRY,
            &[
                uint(TRACK_NUMBER, video_num),
                uint(TRACK_UID, video_num),
                uint(TRACK_TYPE, TRACK_TYPE_VIDEO),
                ebml_el(CODEC_ID, b"V_MPEG4/ISO/AVC"),
                uint(DEFAULT_DURATION, crate::timing::synthetic::FRAME_NS),
            ]
            .concat(),
        ));
        if pgs_before {
            let pgs_num = next_num;
            next_num += 1;
            track_entries.push(ebml_el(
                TRACK_ENTRY,
                &[
                    uint(TRACK_NUMBER, pgs_num),
                    uint(TRACK_UID, pgs_num),
                    uint(TRACK_TYPE, TRACK_TYPE_SUBTITLE),
                    ebml_el(CODEC_ID, b"S_HDMV/PGS"),
                    ebml_el(LANGUAGE, b"eng"),
                    ebml_el(NAME, b"English PGS"),
                ]
                .concat(),
            ));
        }
        let mut sub_nums = Vec::new();
        for &(name, _events, unsupported_enc, zlib_corrupt) in sub_tracks {
            let n = next_num;
            next_num += 1;
            sub_nums.push(n);
            let mut body = vec![
                uint(TRACK_NUMBER, n),
                uint(TRACK_UID, n),
                uint(TRACK_TYPE, TRACK_TYPE_SUBTITLE),
                ebml_el(CODEC_ID, b"S_TEXT/ASS"),
                ebml_el(LANGUAGE, b"eng"),
                ebml_el(NAME, name.as_bytes()),
            ];
            if unsupported_enc {
                body.push(ebml_el(
                    CONTENT_ENCODINGS,
                    &ebml_el(
                        CONTENT_ENCODING,
                        &ebml_el(CONTENT_COMPRESSION, &uint(CONTENT_COMP_ALGO, 2)),
                    ),
                ));
            } else if zlib_corrupt {
                body.push(ebml_el(
                    CONTENT_ENCODINGS,
                    &ebml_el(CONTENT_ENCODING, &ebml_el(CONTENT_COMPRESSION, &[])),
                ));
            }
            track_entries.push(ebml_el(TRACK_ENTRY, &body.concat()));
        }
        let tracks = ebml_el(TRACKS, &track_entries.concat());

        let mut cue_points = Vec::new();
        for &cut in cuts {
            let ms = u64::try_from(crate::timing::synthetic::ms(cut)).unwrap();
            let pos = ebml_el(
                CUE_TRACK_POSITIONS,
                &[uint(CUE_TRACK, video_num), uint(CUE_CLUSTER_POSITION, 0)].concat(),
            );
            cue_points.push(ebml_el(CUE_POINT, &[uint(CUE_TIME, ms), pos].concat()));
        }
        let cues_el = ebml_el(CUES, &cue_points.concat());
        let clusters = build_timing_clusters(&sub_nums, sub_tracks);
        let seg = ebml_el(SEGMENT, &[info, tracks, cues_el, clusters].concat());
        std::fs::write(path, [ebml_el(EBML, b""), seg].concat()).unwrap();
    }

    #[test]
    fn timing_report_populates_sid_with_preceding_pgs_and_cut_frame_sample() {
        use crate::timing::synthetic;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("timing_pgs.mkv");
        let cuts = synthetic::cuts(24);
        let shifted_events = synthetic::track(&cuts, 1);
        let insync_events = synthetic::track(&cuts, 0);
        // Alternating +1 and -1 frames on cuts produces an Unclear verdict.
        let unclear_events: Vec<text::Event> = shifted_events
            .iter()
            .zip(&synthetic::track(&cuts, -1))
            .enumerate()
            .map(|(i, (late, early))| {
                if i % 2 == 0 {
                    late.clone()
                } else {
                    early.clone()
                }
            })
            .collect();
        build_timing_mkv(
            &path,
            &cuts,
            true,
            &[
                ("Shifted", &shifted_events, false, false),
                ("InSync", &insync_events, false, false),
                ("Unclear", &unclear_events, false, false),
                ("UnsupportedEnc", &[], true, false),
                ("CorruptZlib", &[], false, true),
            ],
        );

        let analyzed = analyze_file(&path, &[]).unwrap();
        let report = report_from_analyzed(&path, "timing_pgs.mkv", &analyzed);
        assert_eq!(report.tracks.len(), 5);

        let video = analyzed.video.as_ref().unwrap();
        let expected_shifted = crate::timing::record::stretch_sample_frame(
            video,
            &shifted_events,
            &Stretch {
                from_ms: None,
                to_ms: None,
                frames: 1,
            },
            0,
        );
        assert!(expected_shifted.is_some());

        let t_shifted = &report.tracks[0];
        assert_eq!(t_shifted.verdict_kind, TimingVerdictKind::Shifted);
        assert_eq!(t_shifted.sid, Some(2));
        assert_eq!(t_shifted.sample_ms, expected_shifted);
        assert!(t_shifted.sample_exact_frame);

        let t_insync = &report.tracks[1];
        assert_eq!(t_insync.verdict_kind, TimingVerdictKind::InSync);
        assert_eq!(t_insync.sid, Some(3));
        assert_eq!(t_insync.sample_ms, Some(insync_events[0].start_ms));
        assert!(!t_insync.sample_exact_frame);

        let t_unclear = &report.tracks[2];
        assert_eq!(t_unclear.verdict_kind, TimingVerdictKind::Unclear);
        assert_eq!(t_unclear.sid, Some(4));
        assert_eq!(t_unclear.sample_ms, Some(unclear_events[0].start_ms));
        assert!(!t_unclear.sample_exact_frame);

        let t_unsupported = &report.tracks[3];
        assert_eq!(t_unsupported.verdict_kind, TimingVerdictKind::Unsupported);
        assert_eq!(t_unsupported.sid, Some(5));
        assert_eq!(t_unsupported.sample_ms, None);
        assert!(!t_unsupported.sample_exact_frame);

        let t_read_err = &report.tracks[4];
        assert_eq!(t_read_err.verdict_kind, TimingVerdictKind::ReadError);
        assert_eq!(t_read_err.sid, Some(6));
        assert_eq!(t_read_err.sample_ms, None);
        assert!(!t_read_err.sample_exact_frame);
    }

    #[test]
    fn timing_report_populates_per_stretch_start_ms_and_sample_ms() {
        use crate::timing::synthetic;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("timing_partial.mkv");
        // Build enough cuts spanning past 3 minutes so two 180s windows produce two stretches.
        let cuts = synthetic::cuts(140);
        let split_ms = 180_000;
        let partial_events =
            synthetic::track_by(&cuts, |cut| i64::from(synthetic::ms(cut) >= split_ms));
        build_timing_mkv(
            &path,
            &cuts,
            false,
            &[("Partial", &partial_events, false, false)],
        );

        let analyzed = analyze_file(&path, &[]).unwrap();
        let report = report_from_analyzed(&path, "timing_partial.mkv", &analyzed);
        assert_eq!(report.tracks.len(), 1);
        let t = &report.tracks[0];
        assert_eq!(t.verdict_kind, TimingVerdictKind::Partial);
        assert_eq!(t.sid, Some(1));
        assert_eq!(t.stretches.len(), 2);

        let s0 = &t.stretches[0];
        assert_eq!(s0.start_ms, None);
        assert_eq!(s0.sample_ms, Some(partial_events[0].start_ms));
        assert!(!s0.sample_exact_frame);

        let s1 = &t.stretches[1];
        assert!(s1.start_ms.is_some());
        assert!(s1.sample_ms.is_some());
        assert!(s1.sample_exact_frame);

        assert_eq!(t.sample_ms, s1.sample_ms);
        assert!(t.sample_exact_frame);
    }

    #[test]
    fn timing_report_populates_follows_and_conflict_sample_ms() {
        use crate::timing::synthetic;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("timing_follows_conflict.mkv");
        let cuts = synthetic::cuts(24);
        let full_shifted = synthetic::track(&cuts, 1);
        // 6 lines = 12 times (< MANY_TIMES = 16 -> TooFew), exactly +1 frame after Full on the frame grid.
        let signs_follows: Vec<text::Event> =
            synthetic::track(&cuts, 2).into_iter().take(6).collect();
        // 18 lines in sync with unique text (36 times at 0) + 6 shared lines at Full's timing
        // (+1, 12 times at 0 gap) => own verdict InSync (36 >= 2*12), shared Shifted(1) => Conflict.
        let conflict_events: Vec<text::Event> = synthetic::track(&cuts, 0)
            .into_iter()
            .enumerate()
            .map(|(i, mut e)| {
                if i < 6 {
                    full_shifted[i].clone()
                } else {
                    e.raw = format!("0,D,,0,0,0,,Other {i}");
                    e
                }
            })
            .collect();
        // Unrelated TooFew track (2 lines, no shared twins).
        let too_few_events: Vec<text::Event> = synthetic::track(&cuts, 0)
            .into_iter()
            .take(2)
            .enumerate()
            .map(|(i, mut e)| {
                e.raw = format!("0,D,,0,0,0,,Few {i}");
                e
            })
            .collect();

        build_timing_mkv(
            &path,
            &cuts,
            false,
            &[
                ("Full", &full_shifted, false, false),
                ("Signs", &signs_follows, false, false),
                ("Conflict", &conflict_events, false, false),
                ("TooFew", &too_few_events, false, false),
            ],
        );

        let analyzed = analyze_file(&path, &[]).unwrap();
        let report = report_from_analyzed(&path, "timing_follows_conflict.mkv", &analyzed);
        assert_eq!(report.tracks.len(), 4);

        let signs = &report.tracks[1];
        assert_eq!(signs.verdict_kind, TimingVerdictKind::Shifted);
        assert_eq!(signs.own_verdict_label.as_deref(), Some("too few lines"));
        assert_eq!(signs.sid, Some(2));
        assert!(signs.sample_ms.is_some());
        assert!(signs.sample_exact_frame);

        let conflict = &report.tracks[2];
        assert_eq!(conflict.verdict_kind, TimingVerdictKind::Conflict);
        assert_eq!(conflict.sid, Some(3));
        assert_eq!(conflict.sample_ms, Some(conflict_events[0].start_ms));
        assert!(!conflict.sample_exact_frame);

        let too_few = &report.tracks[3];
        assert_eq!(too_few.verdict_kind, TimingVerdictKind::TooFew);
        assert_eq!(too_few.sid, Some(4));
        assert_eq!(too_few.sample_ms, Some(too_few_events[0].start_ms));
        assert!(!too_few.sample_exact_frame);

        // MKV with too few video cues (unsupported) still records sid while keeping sample_ms None.
        let no_video_path = dir.path().join("no_video.mkv");
        build_timing_mkv(
            &no_video_path,
            &cuts[..2],
            true,
            &[("Ass", &too_few_events, false, false)],
        );
        let no_video_report = report_from_analyzed(
            &no_video_path,
            "no_video.mkv",
            &analyze_file(&no_video_path, &[]).unwrap(),
        );
        assert_eq!(no_video_report.tracks.len(), 1);
        assert_eq!(
            no_video_report.tracks[0].verdict_kind,
            TimingVerdictKind::Unsupported
        );
        assert_eq!(no_video_report.tracks[0].sid, Some(2));
        assert_eq!(no_video_report.tracks[0].sample_ms, None);
        assert!(!no_video_report.tracks[0].sample_exact_frame);
    }
}
