//! File-level ASR retime orchestration, audio caching across SRT tracks, and report formatting.

use std::collections::hash_map::Entry;
use std::collections::{BTreeMap, HashMap};
use std::ffi::OsStr;
use std::fmt::Write;
use std::path::Path;

use crate::asr::place::{CueFlag, PlaceOutcome, PlacementClass};
use crate::asr::provider::AsrProvider;
use crate::asr::{AsrOutput, CueInput, PlaceConfig, audio, pair, place};
use crate::blocks;
use crate::mkv::{self, TRACK_TYPE_SUBTITLE, Track};
use crate::scan::wanted_language;
use crate::subs::Kind;
use crate::text;

/// Per-track retiming result produced for a qualifying SRT track (and any paired subset tracks).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrackRetimeReport {
    pub track_id: usize,
    pub track_name: String,
    pub paired_tracks: Vec<(usize, String)>,
    pub audio_track_id: usize,
    pub audio_name: String,
    pub outcome: PlaceOutcome,
}

/// Informational or failure note for a subtitle track skipped before placement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrackNote {
    NonSrt {
        track_id: usize,
        track_name: String,
    },
    NoMatchingAudio {
        track_id: usize,
        track_name: String,
        language: String,
    },
    ReadFailed {
        track_id: usize,
        track_name: String,
        error: String,
    },
}

impl TrackNote {
    const fn track_id(&self) -> usize {
        match self {
            Self::NonSrt { track_id, .. }
            | Self::NoMatchingAudio { track_id, .. }
            | Self::ReadFailed { track_id, .. } => *track_id,
        }
    }

    fn track_name(&self) -> &str {
        match self {
            Self::NonSrt { track_name, .. }
            | Self::NoMatchingAudio { track_name, .. }
            | Self::ReadFailed { track_name, .. } => track_name,
        }
    }
}

/// Complete ASR retime inspection report for a single MKV file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileRetimeReport {
    pub truncated: Option<crate::mkv::Truncated>,
    pub tracks: Vec<TrackRetimeReport>,
    pub notes: Vec<TrackNote>,
}

struct SrtTrackData<'a> {
    track: &'a Track,
    name: String,
    lang_key: String,
    sdh: bool,
    cues: Vec<CueInput>,
}

fn is_sdh_track(track: &Track) -> bool {
    track.flags.hearing_impaired == Some(true)
        || track.name.as_deref().is_some_and(|name| {
            let lower = name.to_ascii_lowercase();
            lower
                .split(|c: char| !c.is_ascii_alphanumeric())
                .any(|w| w == "sdh")
                || lower.contains("hearing impaired")
                || lower.contains("hearing-impaired")
        })
}

fn normalized_lang_key(track: &Track) -> String {
    audio::track_iso639_1(track).unwrap_or_else(|| track.shown_language().to_ascii_lowercase())
}

fn read_srt_tracks<'a>(
    r: &crate::ebml::Reader,
    layout: &mkv::Layout,
    srt_tracks: Vec<&'a Track>,
    notes: &mut Vec<TrackNote>,
) -> Vec<SrtTrackData<'a>> {
    if srt_tracks.is_empty() {
        return Vec::new();
    }
    let numbers: Vec<u64> = srt_tracks.iter().map(|t| t.number).collect();
    let reads = blocks::read_each(r, layout, &numbers);
    let mut data = Vec::with_capacity(srt_tracks.len());

    for (track, read) in srt_tracks.into_iter().zip(reads) {
        match read {
            Ok(tb) => {
                let cues = text::events(
                    track.id,
                    Kind::Srt,
                    &tb.blocks,
                    layout.timestamp_scale,
                    track.default_duration,
                )
                .into_iter()
                .enumerate()
                .map(|(index, ev)| CueInput {
                    index,
                    start_ms: ev.start_ms,
                    end_ms: ev.end_ms,
                    // Preserve raw line breaks and HTML tags so multi-line SDH speaker labels strip cleanly.
                    text: ev.raw,
                })
                .collect();
                data.push(SrtTrackData {
                    track,
                    name: track.shown_name(),
                    lang_key: normalized_lang_key(track),
                    sdh: is_sdh_track(track),
                    cues,
                });
            }
            Err(err) => notes.push(TrackNote::ReadFailed {
                track_id: track.id,
                track_name: track.shown_name(),
                error: err.to_string(),
            }),
        }
    }
    data
}

#[cfg(debug_assertions)]
fn validate_paired_subsets(
    primary: &SrtTrackData<'_>,
    paired_indices: &[usize],
    srt_data: &[SrtTrackData<'_>],
    outcome: &PlaceOutcome,
) {
    let PlaceOutcome::Retimed(plan) = outcome else {
        return;
    };
    let superset_times: Vec<(i64, i64)> = plan
        .cues
        .iter()
        .map(|c| (c.new_start_ms, c.new_end_ms))
        .collect();
    for &sub_idx in paired_indices {
        let sub = &srt_data[sub_idx];
        let twins = pair::map_subset_twins(&primary.cues, &sub.cues);
        let derived = pair::derive_subset_times(&superset_times, &primary.cues, &sub.cues, &twins);
        debug_assert_eq!(derived.len(), sub.cues.len());
    }
}

/// Analyze eligible SRT subtitle tracks in `path` against matching-language audio via `provider`.
pub fn analyze_file(
    path: &Path,
    langs: &[String],
    ffmpeg: &OsStr,
    provider: &dyn AsrProvider,
    cfg: &PlaceConfig,
) -> Result<FileRetimeReport, String> {
    let (r, layout) = mkv::open(path).map_err(|e| e.to_string())?;
    let mut notes = Vec::new();
    let mut srt_tracks = Vec::new();

    for track in &layout.tracks {
        if track.kind != TRACK_TYPE_SUBTITLE {
            continue;
        }
        if !langs.is_empty() && !wanted_language(track, langs) {
            continue;
        }
        if Kind::of(track) == Some(Kind::Srt) {
            srt_tracks.push(track);
        } else {
            notes.push(TrackNote::NonSrt {
                track_id: track.id,
                track_name: track.shown_name(),
            });
        }
    }

    let srt_data = read_srt_tracks(&r, &layout, srt_tracks, &mut notes);
    let mut by_lang: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    for (idx, item) in srt_data.iter().enumerate() {
        by_lang.entry(&item.lang_key).or_default().push(idx);
    }

    let mut audio_cache: HashMap<usize, AsrOutput> = HashMap::new();
    let mut tracks = Vec::new();

    for indices in by_lang.values() {
        // `srt_data` is already ordered by `track.id`, so `idx` preserves track-ID tie-breaking.
        let summaries: Vec<pair::TrackSummary<'_>> = indices
            .iter()
            .map(|&idx| {
                let item = &srt_data[idx];
                pair::TrackSummary {
                    id: idx,
                    language: &item.lang_key,
                    sdh: item.sdh,
                    cues: &item.cues,
                }
            })
            .collect();

        for group in pair::detect_pairs(&summaries) {
            let primary = &srt_data[group.primary];
            let Some(selected) = audio::select_audio_track(&layout.tracks, primary.track) else {
                for &idx in std::iter::once(&group.primary).chain(&group.paired) {
                    let item = &srt_data[idx];
                    notes.push(TrackNote::NoMatchingAudio {
                        track_id: item.track.id,
                        track_name: item.name.clone(),
                        language: item.track.shown_language().to_owned(),
                    });
                }
                continue;
            };

            let asr_output = match audio_cache.entry(selected.audio_index) {
                Entry::Occupied(entry) => entry.into_mut(),
                Entry::Vacant(entry) => {
                    let origin_ms =
                        audio::first_audio_origin_ms(&r, &layout, selected.track_number);
                    let decoded =
                        audio::decode_16k_mono(ffmpeg, path, selected.audio_index, origin_ms)?;
                    let output = provider.transcribe(&decoded, selected.iso639_1.as_deref())?;
                    entry.insert(output)
                }
            };

            let outcome = place::place_track(&primary.cues, asr_output, cfg);
            #[cfg(debug_assertions)]
            validate_paired_subsets(primary, &group.paired, &srt_data, &outcome);

            let mut paired_tracks: Vec<(usize, String)> = group
                .paired
                .iter()
                .map(|&sub_idx| {
                    let sub = &srt_data[sub_idx];
                    (sub.track.id, sub.name.clone())
                })
                .collect();
            paired_tracks.sort_by_key(|(id, _)| *id);

            tracks.push(TrackRetimeReport {
                track_id: primary.track.id,
                track_name: primary.name.clone(),
                paired_tracks,
                audio_track_id: selected.track_id,
                audio_name: selected.name.clone(),
                outcome,
            });
        }
    }

    tracks.sort_by_key(|t| t.track_id);
    notes.sort_by_key(TrackNote::track_id);
    Ok(FileRetimeReport {
        truncated: layout.truncated,
        tracks,
        notes,
    })
}

enum RenderRow<'a> {
    Track(&'a TrackRetimeReport),
    Note(&'a TrackNote),
}

impl RenderRow<'_> {
    const fn track_id(&self) -> usize {
        match self {
            Self::Track(t) => t.track_id,
            Self::Note(n) => n.track_id(),
        }
    }

    fn track_name(&self) -> &str {
        match self {
            Self::Track(t) => &t.track_name,
            Self::Note(n) => n.track_name(),
        }
    }
}

fn push_trimmed_line(out: &mut String, line: &str) {
    out.push_str(line.trim_end());
    out.push('\n');
}

const fn vad_label(has_vad: bool) -> &'static str {
    if has_vad { "VAD" } else { "no VAD" }
}

const fn cue_flag_label(flag: CueFlag) -> &'static str {
    match flag {
        CueFlag::LowConfWordOnly => "low-conf word-only",
        CueFlag::StretchedWordOnly => "stretched word-only",
        CueFlag::UnanchoredDialogue => "unanchored dialogue",
        CueFlag::OutlierDemoted => "outlier demoted",
        CueFlag::WeakDemoted => "weak demoted",
        CueFlag::GapFilled => "gap-filled",
        CueFlag::LargeMove => "large move",
        CueFlag::ShortDuration => "short duration",
    }
}

const fn placement_class_label(class: PlacementClass) -> &'static str {
    match class {
        PlacementClass::VadConfirmed => "VAD-confirmed",
        PlacementClass::WordOnly => "word-only",
        PlacementClass::GapFilled => "gap-filled",
        PlacementClass::Shifted => "shifted",
        PlacementClass::Sound => "sound",
    }
}

fn render_paired(out: &mut String, indent: &str, paired_tracks: &[(usize, String)]) {
    for (pid, pname) in paired_tracks {
        let _ = writeln!(out, "{indent}+ paired track {pid} {pname}");
    }
}

fn render_track(
    out: &mut String,
    t: &TrackRetimeReport,
    id_width: usize,
    name_width: usize,
    indent: &str,
    verbose: bool,
) {
    match &t.outcome {
        PlaceOutcome::Retimed(plan) => {
            let s = &plan.summary;
            let vad = vad_label(s.has_vad);
            let line = format!(
                "  track {:<id_width$}  {:<name_width$}  {:<16} ({}% word match, {vad}, audio track {} {})",
                t.track_id,
                t.track_name,
                "retimed",
                s.word_match_pct,
                t.audio_track_id,
                t.audio_name
            );
            push_trimmed_line(out, &line);
            render_paired(out, indent, &t.paired_tracks);
            let _ = writeln!(
                out,
                "{indent}moves: median {} ms / p90 {} ms / max {} ms ({} cues: {} VAD-confirmed, {} word-only, {} gap-filled, {} shifted, {} sound; {} flagged)",
                s.median_move_ms,
                s.p90_move_ms,
                s.max_move_ms,
                s.total_cues,
                s.vad_confirmed,
                s.word_only,
                s.gap_filled,
                s.shifted,
                s.sound,
                s.flagged,
            );
            if verbose {
                for &ci in &plan.flagged_order {
                    let Some(cue) = plan.cues.get(ci) else {
                        continue;
                    };
                    let reason = if cue.flags.is_empty() {
                        placement_class_label(cue.class).to_owned()
                    } else {
                        cue.flags
                            .iter()
                            .map(|&f| cue_flag_label(f))
                            .collect::<Vec<_>>()
                            .join(", ")
                    };
                    let _ = writeln!(
                        out,
                        "{indent}cue {}  {}–{} → {}–{} ({:+} ms) [{reason}]: {}",
                        cue.index,
                        text::timestamp_ms(cue.old_start_ms),
                        text::timestamp_ms(cue.old_end_ms),
                        text::timestamp_ms(cue.new_start_ms),
                        text::timestamp_ms(cue.new_end_ms),
                        cue.move_ms,
                        cue.text_preview,
                    );
                }
            }
        }
        PlaceOutcome::AlreadyAligned(s) => {
            let vad = vad_label(s.has_vad);
            let line = format!(
                "  track {:<id_width$}  {:<name_width$}  {:<16} ({}% word match, {vad}, audio track {} {})",
                t.track_id,
                t.track_name,
                "already aligned",
                s.word_match_pct,
                t.audio_track_id,
                t.audio_name
            );
            push_trimmed_line(out, &line);
            render_paired(out, indent, &t.paired_tracks);
            let _ = writeln!(
                out,
                "{indent}moves: median {} ms / p90 {} ms / max {} ms ({} cues)",
                s.median_move_ms, s.p90_move_ms, s.max_move_ms, s.total_cues,
            );
        }
        PlaceOutcome::Skipped {
            word_match_pct,
            matched_words,
            reason,
        } => {
            let detail = if reason.contains("word match") {
                format!(
                    "{reason}; {matched_words} matched; audio track {} {}",
                    t.audio_track_id, t.audio_name
                )
            } else {
                format!(
                    "{word_match_pct}% word match, {matched_words} matched: {reason}; audio track {} {}",
                    t.audio_track_id, t.audio_name
                )
            };
            let line = format!(
                "  track {:<id_width$}  {:<name_width$}  {:<16} ({detail})",
                t.track_id, t.track_name, "skipped"
            );
            push_trimmed_line(out, &line);
            render_paired(out, indent, &t.paired_tracks);
        }
    }
}

fn render_note(out: &mut String, note: &TrackNote, id_width: usize, name_width: usize) {
    let line = match note {
        TrackNote::NonSrt {
            track_id,
            track_name,
        } => format!(
            "  track {track_id:<id_width$}  {track_name:<name_width$}  {:<16} (non-SRT track)",
            "skipped"
        ),
        TrackNote::NoMatchingAudio {
            track_id,
            track_name,
            language,
        } => format!(
            "  track {track_id:<id_width$}  {track_name:<name_width$}  {:<16} (no matching audio track for {language})",
            "skipped"
        ),
        TrackNote::ReadFailed {
            track_id,
            track_name,
            error,
        } => format!(
            "  track {track_id:<id_width$}  {track_name:<name_width$}  cannot read: {error}"
        ),
    };
    push_trimmed_line(out, &line);
}

/// Render a file's ASR retime inspection report in the concise multi-track layout of `timing` and `audio`.
pub fn render(label: &str, report: &FileRetimeReport, verbose: bool) -> String {
    let mut out = format!("{label}\n");
    if report.tracks.is_empty() && report.notes.is_empty() {
        out.push_str("  no subtitle tracks to check\n");
        return out;
    }

    let mut rows: Vec<RenderRow<'_>> = report
        .tracks
        .iter()
        .map(RenderRow::Track)
        .chain(report.notes.iter().map(RenderRow::Note))
        .collect();
    rows.sort_by_key(RenderRow::track_id);

    let id_width = rows
        .iter()
        .map(|r| r.track_id().to_string().len())
        .max()
        .unwrap_or(1);
    let name_width = rows
        .iter()
        .map(|r| r.track_name().chars().count())
        .max()
        .unwrap_or(0);
    let indent = " ".repeat("  track ".len() + id_width + 2);

    for row in rows {
        match row {
            RenderRow::Track(t) => {
                render_track(&mut out, t, id_width, name_width, &indent, verbose);
            }
            RenderRow::Note(n) => render_note(&mut out, n, id_width, name_width),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;
    use crate::asr::audio::DecodedAudio;
    use crate::asr::place::{CueFlag, PlacePlan, PlaceSummary, PlacedCue, PlacementClass};
    use crate::asr::{AsrOutput, AsrWord, SpeechSegment};
    use crate::test_support::script;

    struct CountingProvider {
        calls: AtomicUsize,
        languages: std::sync::Mutex<Vec<Option<String>>>,
        output: AsrOutput,
    }

    impl CountingProvider {
        fn new(output: AsrOutput) -> Self {
            Self {
                calls: AtomicUsize::new(0),
                languages: std::sync::Mutex::new(Vec::new()),
                output,
            }
        }

        fn call_count(&self) -> usize {
            self.calls.load(Ordering::SeqCst)
        }

        fn recorded_languages(&self) -> Vec<Option<String>> {
            self.languages.lock().unwrap().clone()
        }
    }

    impl AsrProvider for CountingProvider {
        fn label(&self) -> String {
            "mock:counting".to_owned()
        }

        fn ready(&self) -> Result<(), String> {
            Ok(())
        }

        fn transcribe(
            &self,
            _audio: &DecodedAudio,
            language: Option<&str>,
        ) -> Result<AsrOutput, String> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.languages
                .lock()
                .unwrap()
                .push(language.map(str::to_owned));
            Ok(self.output.clone())
        }
    }

    /// Encode one EBML element with a 1-byte, 2-byte, or 4-byte vint size.
    fn el(id: &[u8], data: &[u8]) -> Vec<u8> {
        let mut out = id.to_vec();
        let len = data.len();
        if len < 0x7F {
            out.push(0x80 | u8::try_from(len).unwrap());
        } else if len < 0x3FFF {
            let v = 0x4000 | u16::try_from(len).unwrap();
            out.extend_from_slice(&v.to_be_bytes());
        } else {
            let v = 0x1000_0000 | u32::try_from(len).unwrap();
            out.extend_from_slice(&v.to_be_bytes());
        }
        out.extend_from_slice(data);
        out
    }

    fn vint_u64(n: u64) -> Vec<u8> {
        assert!(n < 0x7F, "test helper only encodes 1-byte track numbers");
        vec![0x80 | u8::try_from(n).unwrap()]
    }

    #[derive(Clone, Copy)]
    struct TrackDef<'a> {
        number: u64,
        kind: u64,
        codec: &'a str,
        language: &'a str,
        name: Option<&'a str>,
        default: bool,
        hearing_impaired: bool,
    }

    struct CueDef<'a> {
        track_number: u64,
        start_ms: i64,
        duration_ms: u64,
        payload: &'a str,
        laced: bool,
    }

    fn build_synthetic_mkv(tracks: &[TrackDef<'_>], cues: &[CueDef<'_>]) -> Vec<u8> {
        let ebml = el(&[0x1A, 0x45, 0xDF, 0xA3], &[]);
        let info = el(
            &[0x15, 0x49, 0xA9, 0x66],
            &el(&[0x2A, 0xD7, 0xB1], &1_000_000u32.to_be_bytes()),
        );

        let mut tracks_body = Vec::new();
        for t in tracks {
            let mut entry = Vec::new();
            entry.extend_from_slice(&el(&[0xD7], &[u8::try_from(t.number).unwrap()]));
            entry.extend_from_slice(&el(&[0x73, 0xC5], &(t.number * 100).to_be_bytes()));
            entry.extend_from_slice(&el(&[0x83], &[u8::try_from(t.kind).unwrap()]));
            entry.extend_from_slice(&el(&[0x86], t.codec.as_bytes()));
            entry.extend_from_slice(&el(&[0x22, 0xB5, 0x9C], t.language.as_bytes()));
            entry.extend_from_slice(&el(&[0x88], &[u8::from(t.default)]));
            if t.hearing_impaired {
                entry.extend_from_slice(&el(&[0x55, 0xAB], &[1]));
            }
            if let Some(name) = t.name {
                entry.extend_from_slice(&el(&[0x53, 0x6E], name.as_bytes()));
            }
            tracks_body.extend_from_slice(&el(&[0xAE], &entry));
        }
        let tracks_el = el(&[0x16, 0x54, 0xAE, 0x6B], &tracks_body);

        let mut clusters = Vec::new();
        for c in cues {
            let mut cluster_body = el(&[0xE7], &c.start_ms.to_be_bytes());
            let mut block_body = vint_u64(c.track_number);
            block_body.extend_from_slice(&0i16.to_be_bytes());
            block_body.push(if c.laced { 0x02 } else { 0x00 });
            block_body.extend_from_slice(c.payload.as_bytes());
            let block = el(&[0xA1], &block_body);
            let dur = el(&[0x9B], &c.duration_ms.to_be_bytes());
            let group = el(&[0xA0], &[block, dur].concat());
            cluster_body.extend_from_slice(&group);
            clusters.extend_from_slice(&el(&[0x1F, 0x43, 0xB6, 0x75], &cluster_body));
        }

        let seg = el(
            &[0x18, 0x53, 0x80, 0x67],
            &[info, tracks_el, clusters].concat(),
        );
        [ebml, seg].concat()
    }

    fn stub_ffmpeg(dir: &Path) -> std::path::PathBuf {
        script(dir, "ffmpeg", "printf '\\000\\000\\000\\000'\n")
    }

    fn make_asr_shift(cues: &[(i64, i64, &str)], shift_ms: i64) -> AsrOutput {
        let mut words = Vec::new();
        let mut speech = Vec::new();
        for &(start_ms, _end_ms, text) in cues {
            let onset = start_ms + shift_ms + 150;
            speech.push(SpeechSegment {
                start_ms: onset,
                end_ms: onset + 1_000,
            });
            for (wi, w) in text.split_whitespace().enumerate() {
                let ws = onset + i64::try_from(wi).unwrap() * 220;
                words.push(AsrWord {
                    start_ms: ws,
                    end_ms: ws + 190,
                    text: w.to_owned(),
                    prob: 0.95,
                });
            }
        }
        AsrOutput { words, speech }
    }

    #[test]
    fn analyze_file_transcribes_shared_audio_once_for_paired_srt_tracks() {
        let dir = tempfile::tempdir().unwrap();
        let dialogue = [
            (1_000, 2_500, "alpha bravo charlie delta"),
            (4_000, 5_500, "echo foxtrot golf hotel"),
            (7_000, 8_500, "india juliet kilo lima"),
            (10_000, 11_500, "mike november oscar papa"),
            (13_000, 14_500, "quebec romeo sierra tango"),
            (16_000, 17_500, "uniform victor whiskey xray"),
        ];

        let tracks = [
            TrackDef {
                number: 1,
                kind: crate::mkv::TRACK_TYPE_AUDIO,
                codec: "A_FLAC",
                language: "eng",
                name: Some("English"),
                default: true,
                hearing_impaired: false,
            },
            TrackDef {
                number: 2,
                kind: crate::mkv::TRACK_TYPE_SUBTITLE,
                codec: "S_TEXT/UTF8",
                language: "eng",
                name: Some("English Plain"),
                default: true,
                hearing_impaired: false,
            },
            TrackDef {
                number: 3,
                kind: crate::mkv::TRACK_TYPE_SUBTITLE,
                codec: "S_TEXT/UTF8",
                language: "eng",
                name: Some("English SDH"),
                default: false,
                hearing_impaired: true,
            },
        ];

        let mut cues = Vec::new();
        for &(s, e, text) in &dialogue {
            let dur = u64::try_from(e - s).unwrap();
            cues.push(CueDef {
                track_number: 2,
                start_ms: s,
                duration_ms: dur,
                payload: text,
                laced: false,
            });
            cues.push(CueDef {
                track_number: 3,
                start_ms: s,
                duration_ms: dur,
                payload: text,
                laced: false,
            });
        }
        cues.push(CueDef {
            track_number: 3,
            start_ms: 19_000,
            duration_ms: 1_000,
            payload: "[door slams]",
            laced: false,
        });

        let mkv_path = dir.path().join("paired.mkv");
        std::fs::write(&mkv_path, build_synthetic_mkv(&tracks, &cues)).unwrap();

        let provider = CountingProvider::new(make_asr_shift(&dialogue, 400));
        let ffmpeg = stub_ffmpeg(dir.path());
        let report = analyze_file(
            &mkv_path,
            &[],
            ffmpeg.as_os_str(),
            &provider,
            &PlaceConfig::default(),
        )
        .unwrap();

        assert_eq!(provider.call_count(), 1);
        assert_eq!(provider.recorded_languages(), vec![Some("en".to_owned())]);
        assert!(report.notes.is_empty(), "{:?}", report.notes);
        assert_eq!(report.tracks.len(), 1);
        let tr = &report.tracks[0];
        assert_eq!(tr.track_id, 2);
        assert_eq!(tr.track_name, "English SDH");
        assert_eq!(tr.paired_tracks, vec![(1, "English Plain".to_owned())]);
        assert_eq!(tr.audio_track_id, 0);
        assert_eq!(tr.audio_name, "English");
        assert!(
            matches!(tr.outcome, PlaceOutcome::Retimed(_)),
            "{:?}",
            tr.outcome
        );
    }

    #[test]
    fn analyze_file_reuses_audio_cache_across_unpaired_same_language_srt_tracks() {
        let dir = tempfile::tempdir().unwrap();
        let dialogue = [
            (1_000, 2_500, "alpha bravo charlie delta"),
            (4_000, 5_500, "echo foxtrot golf hotel"),
            (7_000, 8_500, "india juliet kilo lima"),
            (10_000, 11_500, "mike november oscar papa"),
            (13_000, 14_500, "quebec romeo sierra tango"),
            (16_000, 17_500, "uniform victor whiskey xray"),
        ];
        let tracks = [
            TrackDef {
                number: 1,
                kind: crate::mkv::TRACK_TYPE_AUDIO,
                codec: "A_FLAC",
                language: "eng",
                name: Some("English"),
                default: true,
                hearing_impaired: false,
            },
            TrackDef {
                number: 2,
                kind: crate::mkv::TRACK_TYPE_SUBTITLE,
                codec: "S_TEXT/UTF8",
                language: "eng",
                name: Some("English A"),
                default: true,
                hearing_impaired: false,
            },
            TrackDef {
                number: 3,
                kind: crate::mkv::TRACK_TYPE_SUBTITLE,
                codec: "S_TEXT/UTF8",
                language: "eng",
                name: Some("English B"),
                default: false,
                hearing_impaired: false,
            },
        ];

        let mut cues = Vec::new();
        for &(s, e, text) in &dialogue {
            let dur = u64::try_from(e - s).unwrap();
            cues.push(CueDef {
                track_number: 2,
                start_ms: s,
                duration_ms: dur,
                payload: text,
                laced: false,
            });
            // Offset cue times by 500 ms so track 3 does not pair with track 2.
            cues.push(CueDef {
                track_number: 3,
                start_ms: s + 500,
                duration_ms: dur,
                payload: text,
                laced: false,
            });
        }

        let mkv_path = dir.path().join("unpaired.mkv");
        std::fs::write(&mkv_path, build_synthetic_mkv(&tracks, &cues)).unwrap();

        let provider = CountingProvider::new(make_asr_shift(&dialogue, 400));
        let ffmpeg = stub_ffmpeg(dir.path());
        let report = analyze_file(
            &mkv_path,
            &[],
            ffmpeg.as_os_str(),
            &provider,
            &PlaceConfig::default(),
        )
        .unwrap();

        assert_eq!(provider.call_count(), 1);
        assert_eq!(report.tracks.len(), 2);
        assert_eq!(report.tracks[0].track_id, 1);
        assert_eq!(report.tracks[1].track_id, 2);
        assert_eq!(report.tracks[0].paired_tracks, []);
        assert_eq!(report.tracks[1].paired_tracks, []);
    }

    fn track_def<'a>(
        number: u64,
        kind: u64,
        codec: &'a str,
        language: &'a str,
        name: &'a str,
    ) -> TrackDef<'a> {
        TrackDef {
            number,
            kind,
            codec,
            language,
            name: Some(name),
            default: false,
            hearing_impaired: false,
        }
    }

    fn cue_def(track_number: u64, start_ms: i64, duration_ms: u64, payload: &str) -> CueDef<'_> {
        CueDef {
            track_number,
            start_ms,
            duration_ms,
            payload,
            laced: false,
        }
    }

    #[test]
    fn analyze_file_skips_non_srt_and_unmatched_audio_languages() {
        let dir = tempfile::tempdir().unwrap();
        let mut eng_audio = track_def(1, crate::mkv::TRACK_TYPE_AUDIO, "A_FLAC", "eng", "English");
        eng_audio.default = true;
        let mut eng_ass = track_def(
            2,
            crate::mkv::TRACK_TYPE_SUBTITLE,
            "S_TEXT/ASS",
            "eng",
            "English ASS",
        );
        eng_ass.default = true;
        let tracks = [
            eng_audio,
            eng_ass,
            track_def(
                3,
                crate::mkv::TRACK_TYPE_SUBTITLE,
                "S_TEXT/UTF8",
                "fre",
                "French SRT",
            ),
            track_def(
                4,
                crate::mkv::TRACK_TYPE_SUBTITLE,
                "S_TEXT/UTF8",
                "spa",
                "Spanish SRT",
            ),
        ];
        let mut broken = cue_def(4, 1_000, 1_000, "Hola");
        broken.laced = true;
        let cues = [
            cue_def(2, 1_000, 1_000, "0,0,Default,,0,0,0,,ASS dialogue"),
            cue_def(3, 1_000, 1_000, "Bonjour tout le monde"),
            broken,
        ];

        let mkv_path = dir.path().join("notes.mkv");
        std::fs::write(&mkv_path, build_synthetic_mkv(&tracks, &cues)).unwrap();

        let provider = CountingProvider::new(AsrOutput {
            words: Vec::new(),
            speech: Vec::new(),
        });
        let ffmpeg = stub_ffmpeg(dir.path());
        let report = analyze_file(
            &mkv_path,
            &[],
            ffmpeg.as_os_str(),
            &provider,
            &PlaceConfig::default(),
        )
        .unwrap();

        assert_eq!(provider.call_count(), 0);
        assert_eq!(report.tracks, []);
        let read_err = report
            .notes
            .iter()
            .find_map(|n| match n {
                TrackNote::ReadFailed { error, .. } => Some(error.clone()),
                _ => None,
            })
            .unwrap();
        assert_eq!(
            report.notes,
            vec![
                TrackNote::NonSrt {
                    track_id: 1,
                    track_name: "English ASS".to_owned(),
                },
                TrackNote::NoMatchingAudio {
                    track_id: 2,
                    track_name: "French SRT".to_owned(),
                    language: "fre".to_owned(),
                },
                TrackNote::ReadFailed {
                    track_id: 3,
                    track_name: "Spanish SRT".to_owned(),
                    error: read_err,
                },
            ]
        );

        let eng_only = analyze_file(
            &mkv_path,
            &["eng".to_owned()],
            ffmpeg.as_os_str(),
            &provider,
            &PlaceConfig::default(),
        )
        .unwrap();
        assert_eq!(
            eng_only.notes,
            vec![TrackNote::NonSrt {
                track_id: 1,
                track_name: "English ASS".to_owned(),
            }]
        );
    }

    fn sample_retimed_plan() -> PlacePlan {
        PlacePlan {
            summary: PlaceSummary {
                total_cues: 10,
                total_words: 50,
                matched_words: 48,
                word_match_pct: 96,
                has_vad: true,
                median_move_ms: 400,
                p90_move_ms: 420,
                max_move_ms: 450,
                vad_confirmed: 7,
                word_only: 1,
                gap_filled: 1,
                shifted: 1,
                sound: 0,
                flagged: 2,
            },
            cues: vec![
                PlacedCue {
                    index: 5,
                    old_start_ms: 12_000,
                    old_end_ms: 13_500,
                    new_start_ms: 12_400,
                    new_end_ms: 13_900,
                    class: PlacementClass::Shifted,
                    flags: vec![
                        CueFlag::UnanchoredDialogue,
                        CueFlag::OutlierDemoted,
                        CueFlag::WeakDemoted,
                        CueFlag::LowConfWordOnly,
                        CueFlag::StretchedWordOnly,
                        CueFlag::GapFilled,
                        CueFlag::LargeMove,
                        CueFlag::ShortDuration,
                    ],
                    move_ms: 400,
                    text_preview: "Wait for me!".to_owned(),
                },
                PlacedCue {
                    index: 6,
                    old_start_ms: 15_000,
                    old_end_ms: 16_000,
                    new_start_ms: 15_200,
                    new_end_ms: 16_200,
                    class: PlacementClass::VadConfirmed,
                    flags: Vec::new(),
                    move_ms: 200,
                    text_preview: "Fallback class".to_owned(),
                },
            ],
            flagged_order: vec![0, 1],
        }
    }

    fn sample_retime_report() -> FileRetimeReport {
        let aligned_summary = PlaceSummary {
            total_cues: 12,
            total_words: 60,
            matched_words: 58,
            word_match_pct: 97,
            has_vad: false,
            median_move_ms: 12,
            p90_move_ms: 35,
            max_move_ms: 60,
            vad_confirmed: 0,
            word_only: 12,
            gap_filled: 0,
            shifted: 0,
            sound: 0,
            flagged: 0,
        };
        let track = |track_id: usize, track_name: &str, paired_tracks, outcome| TrackRetimeReport {
            track_id,
            track_name: track_name.to_owned(),
            paired_tracks,
            audio_track_id: 0,
            audio_name: "English".to_owned(),
            outcome,
        };
        FileRetimeReport {
            truncated: None,
            tracks: vec![
                track(
                    2,
                    "English SDH",
                    vec![(1, "English Plain".to_owned())],
                    PlaceOutcome::Retimed(sample_retimed_plan()),
                ),
                track(
                    3,
                    "Synced",
                    Vec::new(),
                    PlaceOutcome::AlreadyAligned(aligned_summary),
                ),
                track(
                    4,
                    "Dub mismatch",
                    Vec::new(),
                    PlaceOutcome::Skipped {
                        word_match_pct: 48,
                        matched_words: 12,
                        reason: "48% word match (below 80%; likely wrong audio or translation)"
                            .to_owned(),
                    },
                ),
                track(
                    7,
                    "Too short",
                    Vec::new(),
                    PlaceOutcome::Skipped {
                        word_match_pct: 100,
                        matched_words: 10,
                        reason: "only 10 matched words (below minimum 20)".to_owned(),
                    },
                ),
            ],
            notes: vec![
                TrackNote::NonSrt {
                    track_id: 5,
                    track_name: "Signs ASS".to_owned(),
                },
                TrackNote::NoMatchingAudio {
                    track_id: 6,
                    track_name: "French".to_owned(),
                    language: "fre".to_owned(),
                },
                TrackNote::ReadFailed {
                    track_id: 8,
                    track_name: "Broken".to_owned(),
                    error: "laced block".to_owned(),
                },
            ],
        }
    }

    #[test]
    fn render_formats_retimed_already_aligned_skipped_and_verbose_flagged_cues() {
        let empty = FileRetimeReport {
            truncated: None,
            tracks: Vec::new(),
            notes: Vec::new(),
        };
        assert_eq!(
            render("empty.mkv", &empty, false),
            "empty.mkv\n  no subtitle tracks to check\n"
        );

        let report = sample_retime_report();

        let concise = render("episode.mkv", &report, false);
        assert!(concise.starts_with("episode.mkv\n"), "{concise}");
        assert!(concise.contains("track 2  English SDH"), "{concise}");
        assert!(concise.contains("retimed"), "{concise}");
        assert!(concise.contains("96% word match"), "{concise}");
        assert!(concise.contains("VAD"), "{concise}");
        assert!(
            concise.contains("+ paired track 1 English Plain"),
            "{concise}"
        );
        assert!(
            concise.contains("median 400 ms / p90 420 ms / max 450 ms"),
            "{concise}"
        );
        assert!(concise.contains("7 VAD-confirmed"), "{concise}");
        assert!(concise.contains("already aligned"), "{concise}");
        assert!(concise.contains("no VAD"), "{concise}");
        assert!(concise.contains("48% word match"), "{concise}");
        assert!(concise.contains("100% word match, 10 matched"), "{concise}");
        assert!(concise.contains("non-SRT"), "{concise}");
        assert!(concise.contains("no matching audio"), "{concise}");
        assert!(concise.contains("cannot read: laced block"), "{concise}");
        assert!(!concise.contains("Wait for me!"), "{concise}");

        let verbose = render("episode.mkv", &report, true);
        assert!(verbose.contains("cue 5"), "{verbose}");
        assert!(
            verbose.contains("0:00:12.000–0:00:13.500 → 0:00:12.400–0:00:13.900"),
            "{verbose}"
        );
        assert!(verbose.contains("unanchored dialogue"), "{verbose}");
        assert!(verbose.contains("short duration"), "{verbose}");
        assert!(verbose.contains("Wait for me!"), "{verbose}");
        assert!(
            verbose.contains("[VAD-confirmed]: Fallback class"),
            "{verbose}"
        );
    }
}
