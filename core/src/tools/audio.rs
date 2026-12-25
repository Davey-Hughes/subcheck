//! Audio track sync analysis and structured report generation shared by CLI and GUI.

use std::ffi::OsStr;
use std::path::Path;

use anyhow::Context;

use crate::audio::{self, Advice, Lineup, Said, correlate, decode};
use crate::{group, mkv};

/// Raw audio sync analysis of one MKV file.
#[derive(Debug, Clone, PartialEq)]
pub struct AnalyzedAudioFile {
    pub tracks: Vec<audio::Track>,
    pub windows: Vec<u64>,
    pub pairs: Vec<audio::Pair>,
    pub truncated: Option<mkv::Truncated>,
}

/// Analyze every audio track pair in `file` using `ffmpeg`.
pub fn analyze_file(file: &Path, ffmpeg: &OsStr) -> anyhow::Result<AnalyzedAudioFile> {
    let scope = group::CancelScope::new();
    analyze_file_until(file, ffmpeg, &scope).map(|opt| opt.expect("uncancelled analyze_file"))
}

/// Analyze every audio track pair in `file` using `ffmpeg`, returning `Ok(None)` if `scope`
/// cancels before or during any window decode.
pub fn analyze_file_until(
    file: &Path,
    ffmpeg: &OsStr,
    scope: &group::CancelScope,
) -> anyhow::Result<Option<AnalyzedAudioFile>> {
    if scope.is_cancelled() {
        return Ok(None);
    }
    let (_, layout) = mkv::open(file)?;
    if scope.is_cancelled() {
        return Ok(None);
    }
    let truncated = layout.truncated;
    let tracks: Vec<audio::Track> = layout
        .tracks
        .iter()
        .filter(|t| t.kind == mkv::TRACK_TYPE_AUDIO)
        .map(audio::Track::of)
        .collect();
    if tracks.len() < 2 {
        return Ok(Some(AnalyzedAudioFile {
            tracks,
            windows: Vec::new(),
            pairs: Vec::new(),
            truncated,
        }));
    }
    let duration = layout
        .duration_ns
        .context("the file's Info has no Duration")?;
    let windows = audio::windows(duration);
    let mut pairs: Vec<audio::Pair> = Vec::new();
    for (i, a) in tracks.iter().enumerate() {
        for b in &tracks[i + 1..] {
            pairs.push(audio::Pair {
                a: a.id,
                b: b.id,
                lags: Vec::new(),
            });
        }
    }
    // One set of FFT plans: every window is as long as the first (ten seconds, or a short file's
    // only one).
    let Some(&(_, first_len)) = windows.first() else {
        return Ok(Some(AnalyzedAudioFile {
            tracks,
            windows: Vec::new(),
            pairs,
            truncated,
        }));
    };
    debug_assert!(windows.iter().all(|w| w.1 == first_len), "{windows:?}");
    let samples =
        usize::try_from(u128::from(first_len) * u128::from(correlate::RATE) / 1_000_000_000)
            .unwrap_or(usize::MAX);
    let c = correlate::Correlator::new(samples);
    for &(start, len) in &windows {
        if scope.is_cancelled() {
            return Ok(None);
        }
        // Every track at once: each its own ffmpeg, reading the same clusters.
        let decoded: Vec<Result<Option<Vec<f32>>, String>> = std::thread::scope(|s| {
            let running: Vec<_> = (0..tracks.len())
                .map(|index| {
                    s.spawn(move || decode::window_in(ffmpeg, file, index, start, len, Some(scope)))
                })
                .collect();
            running
                .into_iter()
                .map(|r| r.join().expect("decoding does not panic"))
                .collect()
        });
        if scope.is_cancelled() {
            return Ok(None);
        }
        let mut decoded_samples = Vec::with_capacity(decoded.len());
        for res in decoded {
            match res {
                Ok(Some(s)) => decoded_samples.push(s),
                Ok(None) => return Ok(None),
                Err(e) => {
                    return Err(anyhow::Error::msg(e)).with_context(|| {
                        format!("decoding the window at {} s", start / 1_000_000_000)
                    });
                }
            }
        }
        let prepared: Vec<correlate::Prepared> =
            decoded_samples.iter().map(|d| c.prepare(d)).collect();
        let at = |id: usize| {
            tracks
                .iter()
                .position(|t| t.id == id)
                .expect("a pair of its tracks")
        };
        for p in &mut pairs {
            p.lags.push(c.lag(&prepared[at(p.a)], &prepared[at(p.b)]));
        }
    }
    Ok(Some(AnalyzedAudioFile {
        tracks,
        windows: windows.iter().map(|w| w.0).collect(),
        pairs,
        truncated,
    }))
}

/// Effective audio sync verdict category for UI badges, filtering, and summary counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioVerdictKind {
    Reference,
    InSync,
    FollowsOff,
    Off,
    Drifts,
    Matched,
    Alone,
    TooQuiet,
}

/// One decoded window's lag and correlation score inside an [`AudioPairWindows`] table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioWindowLag {
    pub time: String,
    pub start_ms: i64,
    pub lag_ms: Option<String>,
    pub score: Option<String>,
    pub status: String,
}

/// Per-window correlation lags between `track_a` and `track_b` with directional heading.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioPairWindows {
    pub track_a: usize,
    pub track_b: usize,
    pub aid_a: usize,
    pub aid_b: usize,
    pub label_a: String,
    pub label_b: String,
    pub heading: String,
    pub windows: Vec<AudioWindowLag>,
}

/// Structured audio sync report for one audio track.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrackAudioItem {
    pub track_id: usize,
    pub aid: usize,
    pub track_name: String,
    pub verdict_kind: AudioVerdictKind,
    pub verdict_label: String,
    pub is_issue: bool,
    pub reference_track_id: Option<usize>,
    pub sync_command: Option<String>,
    pub alt_sync_command: Option<String>,
    pub advice_note: Option<String>,
    pub unclear_windows: Vec<String>,
    pub language_note: Option<String>,
    pub pair_windows: Vec<AudioPairWindows>,
}

/// Structured audio sync report for one MKV file, including CLI-equivalent text renderings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileAudioReport {
    pub path: String,
    pub label: String,
    pub truncated_warning: Option<String>,
    pub error: Option<String>,
    pub empty_reason: Option<String>,
    pub tracks: Vec<TrackAudioItem>,
    pub rendered_text: String,
    pub rendered_verbose_text: String,
}

/// Convert an analyzed file into a structured [`FileAudioReport`].
pub fn report_from_analyzed(
    path: &Path,
    label: &str,
    analyzed: &AnalyzedAudioFile,
) -> FileAudioReport {
    let empty_reason = match analyzed.tracks.len() {
        0 => Some("no audio tracks".to_string()),
        1 => Some("one audio track, nothing to compare".to_string()),
        _ => None,
    };
    let tracks = if analyzed.tracks.len() < 2 {
        Vec::new()
    } else {
        let said = audio::report(&analyzed.tracks, &analyzed.pairs);
        analyzed
            .tracks
            .iter()
            .zip(&said)
            .map(|(t, (_, s))| {
                track_audio_item(t, s, &analyzed.tracks, &analyzed.windows, &analyzed.pairs)
            })
            .collect()
    };
    FileAudioReport {
        path: path.to_string_lossy().into_owned(),
        label: label.to_string(),
        truncated_warning: analyzed.truncated.map(|t| t.warning(path)),
        error: None,
        empty_reason,
        tracks,
        rendered_text: audio::render(
            label,
            &analyzed.tracks,
            &analyzed.windows,
            &analyzed.pairs,
            false,
        ),
        rendered_verbose_text: audio::render(
            label,
            &analyzed.tracks,
            &analyzed.windows,
            &analyzed.pairs,
            true,
        ),
    }
}

/// Build a [`FileAudioReport`] representing a file-level read/open/decode error.
pub fn report_from_error(path: &Path, label: &str, error: String) -> FileAudioReport {
    let rendered = format!("{label}\n  error: {error}\n");
    FileAudioReport {
        path: path.to_string_lossy().into_owned(),
        label: label.to_string(),
        truncated_warning: None,
        error: Some(error),
        empty_reason: None,
        tracks: Vec::new(),
        rendered_text: rendered.clone(),
        rendered_verbose_text: rendered,
    }
}

/// Format all `mkvmerge --sync` fixes across `files`, grouped by `# <label>`.
pub fn format_all_sync_commands(files: &[FileAudioReport]) -> String {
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

fn aid_of(tracks: &[audio::Track], track_id: usize) -> usize {
    tracks
        .iter()
        .position(|t| t.id == track_id)
        .map_or(0, |idx| idx + 1)
}

fn track_label(tracks: &[audio::Track], track_id: usize) -> String {
    let name = tracks
        .iter()
        .find(|tr| tr.id == track_id)
        .map_or("", |tr| tr.name.as_str());
    format!("Track {track_id} ({name})")
}

fn track_audio_item(
    t: &audio::Track,
    said: &Said,
    tracks: &[audio::Track],
    windows: &[u64],
    pairs: &[audio::Pair],
) -> TrackAudioItem {
    let aid = aid_of(tracks, t.id);
    let verdict_label = audio::verdict(said);
    let non_against = match said {
        Said::Reference => Some((AudioVerdictKind::Reference, false)),
        Said::Matched { .. } => Some((AudioVerdictKind::Matched, false)),
        Said::Alone => Some((AudioVerdictKind::Alone, false)),
        Said::TooQuiet => Some((AudioVerdictKind::TooQuiet, true)),
        Said::Against { .. } => None,
    };
    if let Some((verdict_kind, is_issue)) = non_against {
        return TrackAudioItem {
            track_id: t.id,
            aid,
            track_name: t.name.clone(),
            verdict_kind,
            verdict_label,
            is_issue,
            reference_track_id: None,
            sync_command: None,
            alt_sync_command: None,
            advice_note: None,
            unclear_windows: Vec::new(),
            language_note: None,
            pair_windows: pair_windows_for_track(t, None, tracks, windows, pairs),
        };
    }

    let Said::Against {
        reference,
        lineup,
        advice,
        languages,
    } = said
    else {
        unreachable!("handled non-Against verdicts above");
    };
    let (verdict_kind, is_issue) = match (lineup, advice) {
        (Lineup::InSync, Advice::Nothing) => (AudioVerdictKind::InSync, false),
        (Lineup::InSync, Advice::With { .. } | Advice::After { .. }) => {
            (AudioVerdictKind::FollowsOff, true)
        }
        (Lineup::InSync, Advice::Fix { .. }) | (Lineup::Off { .. }, _) => {
            (AudioVerdictKind::Off, true)
        }
        (Lineup::Drifts, _) => (AudioVerdictKind::Drifts, true),
    };
    let (sync_command, alt_sync_command, advice_note) =
        against_advice_fields(t.id, *reference, *lineup, *advice);
    let unclear_windows = unclear_windows_for_pair(*reference, t.id, *lineup, windows, pairs);
    let language_note = languages
        .as_ref()
        .map(|(mine, theirs)| format!("tagged {mine}, track {reference} {theirs}"));
    TrackAudioItem {
        track_id: t.id,
        aid,
        track_name: t.name.clone(),
        verdict_kind,
        verdict_label,
        is_issue,
        reference_track_id: Some(*reference),
        sync_command,
        alt_sync_command,
        advice_note,
        unclear_windows,
        language_note,
        pair_windows: pair_windows_for_track(t, Some(*reference), tracks, windows, pairs),
    }
}

fn against_advice_fields(
    track_id: usize,
    reference: usize,
    lineup: Lineup,
    advice: Advice,
) -> (Option<String>, Option<String>, Option<String>) {
    match advice {
        Advice::Nothing => (
            None,
            None,
            matches!(lineup, Lineup::Drifts).then(|| "no one --sync fixes a drift".to_string()),
        ),
        Advice::Fix {
            ms,
            or_reference: false,
        } => (Some(format!("mkvmerge --sync {track_id}:{ms}")), None, None),
        Advice::Fix {
            ms,
            or_reference: true,
        } => (
            Some(format!("mkvmerge --sync {track_id}:{ms}")),
            Some(format!("mkvmerge --sync {reference}:{}", -ms)),
            Some(format!(
                "or --sync {reference}:{} if track {reference} is the one off",
                -ms
            )),
        ),
        Advice::With { ms, of } => (
            Some(format!("mkvmerge --sync {track_id}:{ms}")),
            None,
            Some(format!("the same move as track {of}'s")),
        ),
        Advice::After { of } => (
            None,
            None,
            Some(format!(
                "no fix until track {of} is fixed: check again then"
            )),
        ),
    }
}

fn unclear_windows_for_pair(
    reference: usize,
    track_id: usize,
    lineup: Lineup,
    windows: &[u64],
    pairs: &[audio::Pair],
) -> Vec<String> {
    if matches!(lineup, Lineup::Drifts) {
        return Vec::new();
    }
    pairs
        .iter()
        .find(|p| p.a == reference && p.b == track_id)
        .map_or_else(Vec::new, |p| {
            windows
                .iter()
                .zip(&p.lags)
                .filter_map(|(&at, lag)| {
                    lag.filter(|l| !l.is_clear())
                        .map(|l| format!("{} (score {:.2})", audio::clock(at), l.score))
                })
                .collect()
        })
}

fn pair_windows_for_track(
    t: &audio::Track,
    reference: Option<usize>,
    tracks: &[audio::Track],
    windows: &[u64],
    pairs: &[audio::Pair],
) -> Vec<AudioPairWindows> {
    let matching_pairs: Vec<&audio::Pair> = pairs
        .iter()
        .filter(|p| p.a == t.id || p.b == t.id)
        .collect();
    let mut ordered = Vec::with_capacity(matching_pairs.len());
    if let Some(ref_id) = reference {
        let is_reported =
            |p: &&audio::Pair| (p.a == ref_id && p.b == t.id) || (p.a == t.id && p.b == ref_id);
        if let Some(&primary) = matching_pairs.iter().find(|p| is_reported(p)) {
            ordered.push(primary);
        }
        for &p in &matching_pairs {
            if !is_reported(&p) {
                ordered.push(p);
            }
        }
    } else {
        ordered.extend(matching_pairs);
    }
    ordered
        .into_iter()
        .map(|p| build_pair_windows(t, p, tracks, windows))
        .collect()
}

fn build_pair_windows(
    t: &audio::Track,
    p: &audio::Pair,
    tracks: &[audio::Track],
    windows: &[u64],
) -> AudioPairWindows {
    let label_a = track_label(tracks, p.a);
    let label_b = track_label(tracks, p.b);
    let heading = if t.id == p.b {
        format!("Against {label_a}")
    } else {
        format!("{label_b} against this track")
    };
    let rows = windows
        .iter()
        .zip(&p.lags)
        .map(|(&at, lag)| {
            let start_ms = i64::try_from(at / 1_000_000).unwrap_or(i64::MAX);
            match lag {
                None => AudioWindowLag {
                    time: audio::clock(at),
                    start_ms,
                    lag_ms: None,
                    score: None,
                    status: "quiet".to_string(),
                },
                Some(l) => AudioWindowLag {
                    time: audio::clock(at),
                    start_ms,
                    lag_ms: Some(format!("{} ms", audio::signed(l.ms, 2))),
                    score: Some(format!("{:.2}", l.score)),
                    status: if l.is_clear() { "match" } else { "unclear" }.to_string(),
                },
            }
        })
        .collect();
    AudioPairWindows {
        track_a: p.a,
        track_b: p.b,
        aid_a: aid_of(tracks, p.a),
        aid_b: aid_of(tracks, p.b),
        label_a,
        label_b,
        heading,
        windows: rows,
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;
    use std::path::Path;
    use std::time::{Duration, Instant};

    use super::*;
    use crate::audio::correlate::Lag;
    use crate::audio::{self, Pair, Track};
    use crate::group;
    use crate::test_support::{fixture, script};
    use crate::tools::{ToolEvent, ToolRun};

    const S: u64 = 1_000_000_000;

    #[allow(clippy::unnecessary_wraps)]
    fn lag(ms: f64, score: f64) -> Option<Lag> {
        Some(Lag { ms, score })
    }

    fn track(id: usize, name: &str, language: &str) -> Track {
        Track {
            id,
            name: name.into(),
            language: Some(language.into()),
            language_bcp47: None,
        }
    }

    fn pair(a: usize, b: usize, lags: &[Option<Lag>]) -> Pair {
        Pair {
            a,
            b,
            lags: lags.to_vec(),
        }
    }

    fn sample_two_track_analyzed(windows: &[u64]) -> AnalyzedAudioFile {
        AnalyzedAudioFile {
            tracks: vec![track(1, "TrueHD", "eng"), track(2, "AC-3", "eng")],
            windows: windows.to_vec(),
            pairs: vec![pair(
                1,
                2,
                &[
                    lag(26.7, 0.96),
                    lag(26.7, 0.97),
                    lag(26.7, 0.98),
                    lag(26.7, 0.95),
                ],
            )],
            truncated: None,
        }
    }

    fn sample_complex_analyzed(windows: &[u64]) -> AnalyzedAudioFile {
        let tracks = vec![
            track(1, "Main", "eng"),
            track(2, "InSync", "jpn"),
            track(3, "OffCopy", "eng"),
            track(4, "FollowsWith", "eng"),
            track(5, "OffAfter", "eng"),
            track(6, "FollowsAfter", "eng"),
            track(7, "Drifts", "eng"),
            track(8, "Alone", "eng"),
            track(9, "TooQuiet", "eng"),
        ];
        let diff = [
            lag(300.0, 0.05),
            lag(-200.0, 0.04),
            lag(500.0, 0.03),
            lag(0.0, 0.02),
        ];
        let quiet = [None, None, lag(0.0, 0.10), None];
        let sync = [
            lag(0.0, 0.96),
            lag(0.1, 0.97),
            lag(-0.1, 0.98),
            lag(0.0, 0.95),
        ];
        let same0 = [
            lag(0.0, 0.99),
            lag(0.0, 0.99),
            lag(0.0, 0.99),
            lag(0.0, 0.99),
        ];
        let mut pairs = Vec::new();
        for a in 1..=8 {
            for b in (a + 1)..=9 {
                let lags: &[Option<Lag>] = match (a, b) {
                    (1, 2) => &sync,
                    (1, 3) => &[
                        lag(27.0, 0.90),
                        lag(27.0, 0.91),
                        lag(27.0, 0.92),
                        lag(27.0, 0.90),
                    ],
                    (1, 4) => &[
                        lag(27.0, 0.85),
                        lag(27.0, 0.85),
                        lag(27.0, 0.85),
                        lag(27.0, 0.85),
                    ],
                    (1, 5) => &[
                        lag(37.0, 0.85),
                        lag(37.0, 0.85),
                        lag(37.0, 0.85),
                        lag(37.0, 0.85),
                    ],
                    (1, 6) => &[
                        lag(37.0, 0.80),
                        lag(37.0, 0.80),
                        lag(37.0, 0.80),
                        lag(37.0, 0.80),
                    ],
                    (1, 7) => &[lag(0.0, 0.95), lag(15.0, 0.95), None, lag(20.0, 0.95)],
                    (3, 4) | (5, 6) => &same0,
                    (3, 5) => &[
                        lag(10.0, 0.99),
                        lag(10.0, 0.99),
                        lag(10.0, 0.20),
                        lag(10.0, 0.99),
                    ],
                    (3, 6) => &[
                        lag(10.0, 0.85),
                        lag(10.0, 0.85),
                        lag(10.0, 0.85),
                        lag(10.0, 0.85),
                    ],
                    (1..=7, 9) => &quiet,
                    _ => &diff,
                };
                pairs.push(pair(a, b, lags));
            }
        }
        AnalyzedAudioFile {
            tracks,
            windows: windows.to_vec(),
            pairs,
            truncated: None,
        }
    }

    fn assert_complex_verdicts(complex: &FileAudioReport) {
        assert_eq!(complex.tracks.len(), 9);
        assert_eq!(complex.tracks[0].verdict_kind, AudioVerdictKind::Reference);
        assert!(!complex.tracks[0].is_issue);

        assert_eq!(complex.tracks[1].verdict_kind, AudioVerdictKind::InSync);
        assert!(!complex.tracks[1].is_issue);
        assert_eq!(complex.tracks[1].sync_command, None);
        assert_eq!(
            complex.tracks[1].language_note.as_deref(),
            Some("tagged jpn, track 1 eng")
        );

        let off_no_alt = &complex.tracks[2];
        assert_eq!(off_no_alt.verdict_kind, AudioVerdictKind::Off);
        assert!(off_no_alt.is_issue);
        assert_eq!(
            off_no_alt.sync_command.as_deref(),
            Some("mkvmerge --sync 3:-27")
        );
        assert_eq!(off_no_alt.alt_sync_command, None);
        assert_eq!(off_no_alt.language_note, None);

        let follows_with = &complex.tracks[3];
        assert_eq!(follows_with.verdict_kind, AudioVerdictKind::FollowsOff);
        assert!(follows_with.is_issue);
        assert_eq!(
            follows_with.sync_command.as_deref(),
            Some("mkvmerge --sync 4:-27")
        );
        assert_eq!(
            follows_with.advice_note.as_deref(),
            Some("the same move as track 3's")
        );

        let off_after = &complex.tracks[4];
        assert_eq!(off_after.verdict_kind, AudioVerdictKind::Off);
        assert!(off_after.is_issue);
        assert_eq!(off_after.sync_command, None);
        assert_eq!(
            off_after.advice_note.as_deref(),
            Some("no fix until track 3 is fixed: check again then")
        );
        assert_eq!(off_after.unclear_windows, vec!["0:50 (score 0.20)"]);
        assert_eq!(off_after.pair_windows[0].track_a, 3);
        assert_eq!(off_after.pair_windows[0].track_b, 5);
        assert_eq!(off_after.pair_windows[0].windows[2].status, "unclear");

        let follows_after = &complex.tracks[5];
        assert_eq!(follows_after.verdict_kind, AudioVerdictKind::FollowsOff);
        assert!(follows_after.is_issue);
        assert_eq!(follows_after.sync_command, None);
        assert_eq!(
            follows_after.advice_note.as_deref(),
            Some("no fix until track 5 is fixed: check again then")
        );

        let drifts = &complex.tracks[6];
        assert_eq!(drifts.verdict_kind, AudioVerdictKind::Drifts);
        assert!(drifts.is_issue);
        assert_eq!(
            drifts.advice_note.as_deref(),
            Some("no one --sync fixes a drift")
        );
        assert_eq!(drifts.pair_windows[0].windows[2].status, "quiet");
        assert_eq!(drifts.pair_windows[0].windows[2].lag_ms, None);

        assert_eq!(complex.tracks[7].verdict_kind, AudioVerdictKind::Alone);
        assert!(!complex.tracks[7].is_issue);
        assert_eq!(complex.tracks[8].verdict_kind, AudioVerdictKind::TooQuiet);
        assert!(complex.tracks[8].is_issue);
    }

    fn assert_two_track_report(windows: &[u64]) -> FileAudioReport {
        let two_analyzed = sample_two_track_analyzed(windows);
        let two_report = report_from_analyzed(Path::new("/m/two.mkv"), "two.mkv", &two_analyzed);
        assert_eq!(two_report.empty_reason, None);
        assert_eq!(two_report.tracks.len(), 2);

        let ref_t = &two_report.tracks[0];
        assert_eq!(ref_t.verdict_kind, AudioVerdictKind::Reference);
        assert!(!ref_t.is_issue);
        assert_eq!(
            ref_t.pair_windows[0].heading,
            "Track 2 (AC-3) against this track"
        );
        assert_eq!(
            ref_t.pair_windows[0].windows[0],
            AudioWindowLag {
                time: "0:30".into(),
                start_ms: 30_000,
                lag_ms: Some("+26.70 ms".into()),
                score: Some("0.96".into()),
                status: "match".into(),
            }
        );

        let off_ref = &two_report.tracks[1];
        assert_eq!(off_ref.verdict_kind, AudioVerdictKind::Off);
        assert!(off_ref.is_issue);
        assert_eq!(off_ref.reference_track_id, Some(1));
        assert_eq!(
            off_ref.sync_command.as_deref(),
            Some("mkvmerge --sync 2:-27")
        );
        assert_eq!(
            off_ref.alt_sync_command.as_deref(),
            Some("mkvmerge --sync 1:27")
        );
        assert_eq!(
            off_ref.advice_note.as_deref(),
            Some("or --sync 1:27 if track 1 is the one off")
        );
        assert_eq!(off_ref.pair_windows[0].heading, "Against Track 1 (TrueHD)");
        assert_eq!(
            off_ref.pair_windows[0].windows[0].lag_ms.as_deref(),
            Some("+26.70 ms")
        );
        assert_eq!(
            two_report.rendered_text,
            audio::render(
                "two.mkv",
                &two_analyzed.tracks,
                windows,
                &two_analyzed.pairs,
                false
            )
        );
        assert_eq!(
            two_report.rendered_verbose_text,
            audio::render(
                "two.mkv",
                &two_analyzed.tracks,
                windows,
                &two_analyzed.pairs,
                true
            )
        );
        assert!(two_report.rendered_verbose_text.contains("+26.70 ms"));
        two_report
    }

    #[test]
    fn report_from_analyzed_maps_all_verdicts_and_pair_headings() {
        let windows = vec![30 * S, 40 * S, 50 * S, 60 * S];
        let two_report = assert_two_track_report(&windows);

        let complex_analyzed = sample_complex_analyzed(&windows);
        let complex = report_from_analyzed(
            Path::new("/m/complex.mkv"),
            "complex.mkv",
            &complex_analyzed,
        );
        assert_complex_verdicts(&complex);
        assert_eq!(
            complex.rendered_text,
            audio::render(
                "complex.mkv",
                &complex_analyzed.tracks,
                &windows,
                &complex_analyzed.pairs,
                false
            )
        );
        assert_eq!(
            complex.rendered_verbose_text,
            audio::render(
                "complex.mkv",
                &complex_analyzed.tracks,
                &windows,
                &complex_analyzed.pairs,
                true
            )
        );

        let at = |ms: f64, score| [lag(ms, score), lag(ms, score), lag(ms, score)];
        let matched_analyzed = AnalyzedAudioFile {
            tracks: vec![
                track(0, "English TrueHD", "eng"),
                track(1, "Japanese FLAC", "jpn"),
                track(2, "English AC-3", "eng"),
            ],
            windows: windows[..3].to_vec(),
            pairs: vec![
                pair(0, 1, &at(300.0, 0.05)),
                pair(0, 2, &at(0.0, 0.90)),
                pair(1, 2, &at(0.0, 0.60)),
            ],
            truncated: None,
        };
        let matched_report = report_from_analyzed(
            Path::new("/m/matched.mkv"),
            "matched.mkv",
            &matched_analyzed,
        );
        assert_eq!(
            matched_report.tracks[1].verdict_kind,
            AudioVerdictKind::Matched
        );
        assert!(!matched_report.tracks[1].is_issue);

        assert_eq!(format_all_sync_commands(&[matched_report]), "");
        assert_eq!(
            format_all_sync_commands(&[two_report, complex]),
            "# two.mkv\nmkvmerge --sync 2:-27\n\n# complex.mkv\nmkvmerge --sync 3:-27\nmkvmerge --sync 4:-27"
        );

        let err_report =
            report_from_error(Path::new("/m/bad.mkv"), "bad.mkv", "read failed".into());
        assert_eq!(err_report.error.as_deref(), Some("read failed"));
        assert_eq!(err_report.tracks, [] as [TrackAudioItem; 0]);
        assert_eq!(err_report.rendered_text, "bad.mkv\n  error: read failed\n");
        assert_eq!(err_report.rendered_verbose_text, err_report.rendered_text);
    }

    #[test]
    fn a_window_whose_score_is_no_number_is_reported_unclear() {
        let windows = [30 * S, 40 * S, 50 * S, 60 * S];
        let mut analyzed = sample_two_track_analyzed(&windows);
        analyzed.pairs[0].lags[2] = lag(500.0, f64::NAN);
        let report = report_from_analyzed(Path::new("/m/nan.mkv"), "nan.mkv", &analyzed);
        let late = &report.tracks[1];
        assert_eq!(late.verdict_kind, AudioVerdictKind::Off);
        assert_eq!(late.unclear_windows, ["0:50 (score NaN)"]);
        assert_eq!(late.pair_windows[0].windows[2].status, "unclear");
    }

    #[test]
    fn empty_and_single_audio_track_reports() {
        let zero = AnalyzedAudioFile {
            tracks: Vec::new(),
            windows: Vec::new(),
            pairs: Vec::new(),
            truncated: None,
        };
        let zero_report = report_from_analyzed(Path::new("/m/zero.mkv"), "zero.mkv", &zero);
        assert_eq!(zero_report.empty_reason.as_deref(), Some("no audio tracks"));
        assert_eq!(zero_report.tracks, [] as [TrackAudioItem; 0]);
        assert_eq!(
            zero_report.rendered_text,
            audio::render("zero.mkv", &[], &[], &[], false)
        );

        let one_tracks = vec![track(1, "Main", "eng")];
        let one = AnalyzedAudioFile {
            tracks: one_tracks.clone(),
            windows: Vec::new(),
            pairs: Vec::new(),
            truncated: None,
        };
        let one_report = report_from_analyzed(Path::new("/m/one.mkv"), "one.mkv", &one);
        assert_eq!(
            one_report.empty_reason.as_deref(),
            Some("one audio track, nothing to compare")
        );
        assert_eq!(one_report.tracks, [] as [TrackAudioItem; 0]);
        assert_eq!(
            one_report.rendered_text,
            audio::render("one.mkv", &one_tracks, &[], &[], false)
        );
    }

    #[test]
    fn tool_run_audio_streams_missing_ffmpeg_and_mid_window_cancel() {
        let missing_run = ToolRun::start_audio_with_ffmpeg(
            vec![fixture("audio.mkv")],
            OsString::from("/nonexistent/ffmpeg"),
        );
        let started = missing_run.next_event().expect("Started");
        match started {
            ToolEvent::Started {
                total,
                warnings,
                errors,
            } => {
                assert_eq!(total, 0);
                assert_eq!(warnings, [] as [String; 0]);
                assert_eq!(errors.len(), 1);
                assert!(errors[0].contains("--ffmpeg"), "{errors:?}");
            }
            other => panic!("expected Started, got {other:?}"),
        }
        assert_eq!(
            missing_run.next_event(),
            Some(ToolEvent::Finished {
                cancelled: false,
                failed: 1,
            })
        );
        assert_eq!(missing_run.next_event(), None);

        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("ffmpeg.started");
        let fake_ffmpeg = script(
            dir.path(),
            "ffmpeg",
            &format!(
                "[ \"$1\" = -version ] && exit 0\nprintf ok > '{}'\nexec sleep 30\n",
                marker.display()
            ),
        );
        let run = ToolRun::start_audio_with_ffmpeg(
            vec![fixture("audio.mkv")],
            fake_ffmpeg.into_os_string(),
        );
        let started = run.next_event().expect("Started");
        assert!(matches!(started, ToolEvent::Started { total: 1, .. }));

        let deadline = Instant::now() + Duration::from_secs(5);
        while !marker.exists() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(marker.exists(), "fake ffmpeg never started");

        let cancel_at = Instant::now();
        run.cancel();
        let mut events = Vec::new();
        while let Some(ev) = run.next_event() {
            events.push(ev);
        }
        assert!(
            cancel_at.elapsed() <= Duration::from_millis(500),
            "cancel took {:?}",
            cancel_at.elapsed()
        );
        assert_eq!(
            events,
            vec![ToolEvent::Finished {
                cancelled: true,
                failed: 0,
            }]
        );
        assert!(!group::ended(), "ToolRun cancel must not end global groups");
    }

    #[test]
    fn tool_run_audio_streams_empty_single_error_and_real_fixture() {
        let dir = tempfile::tempdir().unwrap();
        let ok_ffmpeg = script(
            dir.path(),
            "ffmpeg",
            "[ \"$1\" = -version ] && exit 0\nexit 1\n",
        );
        let junk = dir.path().join("junk.mkv");
        std::fs::write(&junk, "not an mkv").unwrap();

        let run = ToolRun::start_audio_with_ffmpeg(
            vec![fixture("srt.mkv"), fixture("apply.mkv"), junk],
            ok_ffmpeg.into_os_string(),
        );
        let started = run.next_event().expect("Started");
        assert_eq!(
            started,
            ToolEvent::Started {
                total: 3,
                warnings: Vec::new(),
                errors: Vec::new(),
            }
        );

        let mut reports = Vec::new();
        let mut finished = None;
        while let Some(ev) = run.next_event() {
            match ev {
                ToolEvent::AudioFile { report, .. } => reports.push(report),
                ToolEvent::Finished { cancelled, failed } => finished = Some((cancelled, failed)),
                other => panic!("unexpected event {other:?}"),
            }
        }
        assert_eq!(finished, Some((false, 1)));
        assert_eq!(reports.len(), 3);
        let by_label = |label: &str| reports.iter().find(|r| r.label == label).unwrap();
        assert_eq!(
            by_label("srt.mkv").empty_reason.as_deref(),
            Some("no audio tracks")
        );
        assert_eq!(
            by_label("apply.mkv").empty_reason.as_deref(),
            Some("one audio track, nothing to compare")
        );
        assert!(by_label("junk.mkv").error.is_some());

        // Pre-cancelled scope returns Ok(None) without reading.
        let cancelled = group::CancelScope::new();
        cancelled.cancel();
        assert_eq!(
            analyze_file_until(&fixture("audio.mkv"), OsStr::new("ffmpeg"), &cancelled).unwrap(),
            None
        );

        if crate::test_support::have_ffmpeg() {
            let analyzed = analyze_file(&fixture("audio.mkv"), OsStr::new("ffmpeg")).unwrap();
            assert!(analyzed.tracks.len() >= 2);
            let report = report_from_analyzed(&fixture("audio.mkv"), "audio.mkv", &analyzed);
            assert_eq!(report.empty_reason, None);
            assert_eq!(report.tracks.len(), analyzed.tracks.len());
        }
    }

    #[test]
    fn audio_report_populates_aids_pair_labels_and_window_start_ms() {
        let windows = vec![30 * S, 120 * S];
        let analyzed = AnalyzedAudioFile {
            tracks: vec![track(2, "TrueHD", "eng"), track(5, "AC-3", "jpn")],
            windows,
            pairs: vec![pair(2, 5, &[lag(26.7, 0.96), lag(26.7, 0.97)])],
            truncated: None,
        };
        let report = report_from_analyzed(Path::new("/m/aids.mkv"), "aids.mkv", &analyzed);
        assert_eq!(report.tracks.len(), 2);

        let t0 = &report.tracks[0];
        assert_eq!(t0.aid, 1);
        assert_eq!(t0.pair_windows.len(), 1);
        let p0 = &t0.pair_windows[0];
        assert_eq!(p0.aid_a, 1);
        assert_eq!(p0.aid_b, 2);
        assert_eq!(p0.label_a, "Track 2 (TrueHD)");
        assert_eq!(p0.label_b, "Track 5 (AC-3)");
        assert_eq!(p0.windows[0].start_ms, 30_000);
        assert_eq!(p0.windows[1].start_ms, 120_000);

        let t1 = &report.tracks[1];
        assert_eq!(t1.aid, 2);
        assert_eq!(t1.pair_windows[0].aid_a, 1);
        assert_eq!(t1.pair_windows[0].aid_b, 2);
        assert_eq!(t1.pair_windows[0].label_a, "Track 2 (TrueHD)");
        assert_eq!(t1.pair_windows[0].label_b, "Track 5 (AC-3)");
    }
}
