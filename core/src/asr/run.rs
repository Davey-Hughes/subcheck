//! File-level ASR retime orchestration, audio caching across subtitle tracks, and report formatting.

use std::collections::hash_map::Entry;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ffi::OsStr;
use std::fmt::Write;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::apply::{exact, shift};
use crate::asr::ass;
use crate::asr::place::{CueFlag, PlaceOutcome, PlacePlan, PlacementClass, TrackGrid};
use crate::asr::provider::AsrProvider;
use crate::asr::{AsrOutput, CueInput, PlaceConfig, audio, pair, place, while_polling};
use crate::blocks::{self, Block};
use crate::group;
use crate::mkv::{self, TRACK_TYPE_SUBTITLE, Track};
use crate::scan::wanted_language;
use crate::store::{Finding, PairedCue, PairedRetimeTrack, RetimeCue, RetimeFix, RetimeTrackKind};
use crate::subs::{self, Kind};
use crate::text::{self, Occurrence};

/// Per-track retiming result produced for a qualifying subtitle track (and any paired subset tracks).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrackRetimeReport {
    pub track_id: usize,
    pub track_name: String,
    pub sid: Option<usize>,
    pub audio_aid: Option<usize>,
    pub first_cue_ms: Option<i64>,
    pub kind: Kind,
    pub untouched_blocks: usize,
    pub paired_tracks: Vec<(usize, String)>,
    pub audio_track_id: usize,
    pub audio_name: String,
    pub outcome: PlaceOutcome,
}

/// Informational or failure note for a subtitle track skipped before placement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrackNote {
    UnsupportedFormat {
        track_id: usize,
        track_name: String,
    },
    NoDialogue {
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
            Self::UnsupportedFormat { track_id, .. }
            | Self::NoDialogue { track_id, .. }
            | Self::NoMatchingAudio { track_id, .. }
            | Self::ReadFailed { track_id, .. } => *track_id,
        }
    }

    fn track_name(&self) -> &str {
        match self {
            Self::UnsupportedFormat { track_name, .. }
            | Self::NoDialogue { track_name, .. }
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

struct SubTrackData<'a> {
    track: &'a Track,
    kind: Kind,
    name: String,
    lang_key: String,
    sdh: bool,
    phase_ms: i64,
    blocks: Vec<Block>,
    cues: Vec<CueInput>,
    cue_blocks: Vec<usize>,
    cue_styles: Vec<String>,
    untouched_blocks: usize,
}

impl SubTrackData<'_> {
    fn grid(&self) -> TrackGrid {
        match self.kind {
            Kind::Srt => TrackGrid::SRT,
            Kind::Ass | Kind::Ssa => TrackGrid::ass(self.phase_ms),
        }
    }

    fn ass_candidates(&self) -> Vec<ass::AssCandidate> {
        self.cues
            .iter()
            .zip(&self.cue_blocks)
            .zip(&self.cue_styles)
            .map(|((cue, &block), style)| ass::AssCandidate {
                block,
                style: style.clone(),
                start_ms: cue.start_ms,
                end_ms: cue.end_ms,
                text: cue.text.clone(),
            })
            .collect()
    }

    fn drop_styles(&mut self, dropped: &BTreeSet<String>) {
        if dropped.is_empty() {
            return;
        }
        let before = self.cues.len();
        let mut kept_cues = Vec::with_capacity(before);
        let mut kept_blocks = Vec::with_capacity(before);
        let mut kept_styles = Vec::with_capacity(before);

        for ((mut cue, block), style) in self
            .cues
            .drain(..)
            .zip(self.cue_blocks.drain(..))
            .zip(self.cue_styles.drain(..))
        {
            if dropped.contains(&style) {
                continue;
            }
            cue.index = kept_cues.len();
            kept_cues.push(cue);
            kept_blocks.push(block);
            kept_styles.push(style);
        }

        self.untouched_blocks += before - kept_cues.len();
        self.cues = kept_cues;
        self.cue_blocks = kept_blocks;
        self.cue_styles = kept_styles;
    }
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

const fn kind_order(kind: Kind) -> u8 {
    match kind {
        Kind::Srt => 0,
        Kind::Ass => 1,
        Kind::Ssa => 2,
    }
}

fn build_sub_track_data<'a>(
    track: &'a Track,
    kind: Kind,
    mut blocks: Vec<Block>,
    layout: &mkv::Layout,
    notes: &mut Vec<TrackNote>,
) -> Option<SubTrackData<'a>> {
    // Match apply::Source::open so scan-time before_ns reflects explicit Lavf zeroes.
    exact::preserve_lavf_ass_zeroes(layout.writing_app.as_deref(), track, &mut blocks);
    match kind {
        Kind::Srt => {
            let cues: Vec<CueInput> = text::events(
                track.id,
                Kind::Srt,
                &blocks,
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
            let cue_blocks = (0..cues.len()).collect();
            let cue_styles = vec![String::new(); cues.len()];
            Some(SubTrackData {
                track,
                kind,
                name: track.shown_name(),
                lang_key: normalized_lang_key(track),
                sdh: is_sdh_track(track),
                phase_ms: 0,
                blocks,
                cues,
                cue_blocks,
                cue_styles,
                untouched_blocks: 0,
            })
        }
        Kind::Ass | Kind::Ssa => {
            let phase_ms = exact::track_early_ms(
                kind,
                &blocks,
                layout.timestamp_scale,
                track.default_duration,
            );
            let filtered = ass::filter_stage12(
                track.id,
                kind,
                &blocks,
                layout.timestamp_scale,
                track.default_duration,
            );
            if filtered.candidates.is_empty() {
                notes.push(TrackNote::NoDialogue {
                    track_id: track.id,
                    track_name: track.shown_name(),
                });
                return None;
            }
            let count = filtered.candidates.len();
            let mut cues = Vec::with_capacity(count);
            let mut cue_blocks = Vec::with_capacity(count);
            let mut cue_styles = Vec::with_capacity(count);
            for (index, c) in filtered.candidates.into_iter().enumerate() {
                cues.push(CueInput {
                    index,
                    start_ms: c.start_ms,
                    end_ms: c.end_ms,
                    text: c.text,
                });
                cue_blocks.push(c.block);
                cue_styles.push(c.style);
            }
            Some(SubTrackData {
                track,
                kind,
                name: track.shown_name(),
                lang_key: normalized_lang_key(track),
                sdh: is_sdh_track(track),
                phase_ms,
                blocks,
                cues,
                cue_blocks,
                cue_styles,
                untouched_blocks: filtered.untouched_blocks,
            })
        }
    }
}

fn read_sub_tracks<'a>(
    r: &crate::ebml::Reader,
    layout: &mkv::Layout,
    sub_tracks: Vec<(&'a Track, Kind)>,
    notes: &mut Vec<TrackNote>,
) -> Vec<SubTrackData<'a>> {
    if sub_tracks.is_empty() {
        return Vec::new();
    }
    let numbers: Vec<u64> = sub_tracks.iter().map(|(t, _)| t.number).collect();
    let reads = blocks::read_each(r, layout, &numbers);
    let mut data = Vec::with_capacity(sub_tracks.len());

    for ((track, kind), read) in sub_tracks.into_iter().zip(reads) {
        match read {
            Ok(tb) => {
                if let Some(item) = build_sub_track_data(track, kind, tb.blocks, layout, notes) {
                    data.push(item);
                }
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
    primary: &SubTrackData<'_>,
    paired: &[SubTrackData<'_>],
    outcome: &PlaceOutcome,
    grid: TrackGrid,
) {
    let PlaceOutcome::Retimed(plan) = outcome else {
        return;
    };
    let superset_times: Vec<(i64, i64)> = plan
        .cues
        .iter()
        .map(|c| (c.new_start_ms, c.new_end_ms))
        .collect();
    for sub in paired {
        let twins = pair::map_subset_twins(&primary.cues, &sub.cues);
        let derived = pair::derive_subset_times_on_grid(
            &superset_times,
            &primary.cues,
            &sub.cues,
            &twins,
            grid,
        );
        debug_assert!(derived.is_none_or(|times| times.len() == sub.cues.len()));
    }
}

struct AnalyzedTrack<'a> {
    primary: SubTrackData<'a>,
    paired: Vec<SubTrackData<'a>>,
    selected: audio::SelectedAudio,
    outcome: PlaceOutcome,
}

fn collect_sub_data<'a>(
    r: &crate::ebml::Reader,
    layout: &'a mkv::Layout,
    langs: &[String],
    notes: &mut Vec<TrackNote>,
) -> Vec<SubTrackData<'a>> {
    let mut sub_tracks = Vec::new();
    for track in &layout.tracks {
        if track.kind != TRACK_TYPE_SUBTITLE {
            continue;
        }
        if !langs.is_empty() && !wanted_language(track, langs) {
            continue;
        }
        match Kind::of(track) {
            Some(kind @ (Kind::Srt | Kind::Ass | Kind::Ssa)) => sub_tracks.push((track, kind)),
            None => notes.push(TrackNote::UnsupportedFormat {
                track_id: track.id,
                track_name: track.shown_name(),
            }),
        }
    }
    read_sub_tracks(r, layout, sub_tracks, notes)
}

fn place_unpaired_subset<'a>(
    mut sub: SubTrackData<'a>,
    asr_output: &AsrOutput,
    cfg: &PlaceConfig,
    grid: TrackGrid,
    selected: &audio::SelectedAudio,
    analyzed: &mut Vec<AnalyzedTrack<'a>>,
    notes: &mut Vec<TrackNote>,
) {
    if matches!(sub.kind, Kind::Ass | Kind::Ssa) {
        let dropped = ass::filter_stage3_styles(&sub.ass_candidates(), asr_output, cfg);
        sub.drop_styles(&dropped);
    }
    if sub.cues.is_empty() {
        notes.push(TrackNote::NoDialogue {
            track_id: sub.track.id,
            track_name: sub.name,
        });
        return;
    }
    let outcome = place::place_track_with_grid(&sub.cues, asr_output, cfg, grid);
    analyzed.push(AnalyzedTrack {
        primary: sub,
        paired: Vec::new(),
        selected: selected.clone(),
        outcome,
    });
}

fn build_pair_groups(sub_data: &[SubTrackData<'_>]) -> Vec<pair::TrackGroup> {
    let mut by_key: BTreeMap<(&str, u8, i64), Vec<usize>> = BTreeMap::new();
    for (idx, item) in sub_data.iter().enumerate() {
        by_key
            .entry((&item.lang_key, kind_order(item.kind), item.phase_ms))
            .or_default()
            .push(idx);
    }

    let mut groups = Vec::new();
    for indices in by_key.values() {
        // `sub_data` is already ordered by `track.id`, so `idx` preserves track-ID tie-breaking.
        let summaries: Vec<pair::TrackSummary<'_>> = indices
            .iter()
            .map(|&idx| {
                let item = &sub_data[idx];
                pair::TrackSummary {
                    id: idx,
                    language: &item.lang_key,
                    sdh: item.sdh,
                    cues: &item.cues,
                }
            })
            .collect();
        groups.extend(pair::detect_pairs(&summaries));
    }
    groups
}

#[allow(clippy::too_many_arguments)]
fn apply_stage3_and_unpair<'a>(
    primary: &mut SubTrackData<'a>,
    subs: Vec<SubTrackData<'a>>,
    asr_output: &AsrOutput,
    cfg: &PlaceConfig,
    grid: TrackGrid,
    selected: &audio::SelectedAudio,
    analyzed: &mut Vec<AnalyzedTrack<'a>>,
    notes: &mut Vec<TrackNote>,
) -> Option<Vec<SubTrackData<'a>>> {
    if !matches!(primary.kind, Kind::Ass | Kind::Ssa) {
        return Some(subs);
    }
    let candidates = primary.ass_candidates();
    let dropped_styles = ass::filter_stage3_styles(&candidates, asr_output, cfg);
    if dropped_styles.is_empty() {
        return Some(subs);
    }
    primary.drop_styles(&dropped_styles);
    let mut subs = subs;
    for sub in &mut subs {
        sub.drop_styles(&dropped_styles);
    }
    if primary.cues.is_empty() {
        notes.push(TrackNote::NoDialogue {
            track_id: primary.track.id,
            track_name: primary.name.clone(),
        });
        for sub in subs {
            place_unpaired_subset(sub, asr_output, cfg, grid, selected, analyzed, notes);
        }
        return None;
    }
    let mut kept_paired = Vec::with_capacity(subs.len());
    for sub in subs {
        let keeps_cardinality = primary.cues.len() > sub.cues.len()
            || (primary.cues.len() == sub.cues.len() && primary.sdh && !sub.sdh);
        if !sub.cues.is_empty()
            && keeps_cardinality
            && pair::is_valid_subset_pair(&primary.cues, &sub.cues)
        {
            kept_paired.push(sub);
        } else {
            place_unpaired_subset(sub, asr_output, cfg, grid, selected, analyzed, notes);
        }
    }
    Some(kept_paired)
}

/// Decode one audio stream and transcribe it. `None` when cancelled; an `Err` is that stream's
/// own failure, which says nothing about the file's other streams.
#[allow(clippy::too_many_arguments)]
fn transcribe_audio(
    path: &Path,
    r: &crate::ebml::Reader,
    layout: &mkv::Layout,
    selected: &audio::SelectedAudio,
    ffmpeg: &OsStr,
    provider: &dyn AsrProvider,
    cancel: &AtomicBool,
    scope: Option<&group::CancelScope>,
) -> Option<Result<AsrOutput, String>> {
    let origin_ms = audio::first_audio_origin_ms(r, layout, selected.track_number);
    let decoded =
        match audio::decode_16k_mono_in(ffmpeg, path, selected.audio_index, origin_ms, scope) {
            Ok(Some(decoded)) => decoded,
            Ok(None) => return None,
            Err(err) => return Some(Err(err)),
        };
    if cancel.load(Ordering::Acquire) {
        return None;
    }
    provider
        .transcribe_in(&decoded, selected.iso639_1.as_deref(), scope)
        .transpose()
}

/// Analyze every group of tracks against its audio. An audio stream that cannot be decoded or
/// transcribed costs only the tracks that needed it, each of which gets a note, as long as some
/// other stream of the file went through; when none did, the first failure is the file's error, so
/// that a scan counts the file as failed and checks it again (a server that is down, a missing
/// model or ffmpeg).
#[allow(clippy::too_many_arguments)]
fn run_groups<'a>(
    path: &Path,
    r: &crate::ebml::Reader,
    layout: &mkv::Layout,
    sub_data: Vec<SubTrackData<'a>>,
    ffmpeg: &OsStr,
    provider: &dyn AsrProvider,
    cfg: &PlaceConfig,
    cancel: &AtomicBool,
    scope: Option<&group::CancelScope>,
    notes: &mut Vec<TrackNote>,
) -> Result<Option<Vec<AnalyzedTrack<'a>>>, String> {
    let groups = build_pair_groups(&sub_data);
    let mut slots: Vec<Option<SubTrackData<'a>>> = sub_data.into_iter().map(Some).collect();
    let mut audio_cache: HashMap<usize, Result<AsrOutput, String>> = HashMap::new();
    let mut first_failure: Option<String> = None;
    let mut analyzed = Vec::new();

    for group in groups {
        if cancel.load(Ordering::Acquire) {
            return Ok(None);
        }
        let mut primary = slots[group.primary]
            .take()
            .expect("each track index appears in one group");
        let subs: Vec<SubTrackData<'a>> = group
            .paired
            .iter()
            .map(|&idx| {
                slots[idx]
                    .take()
                    .expect("each paired track index appears in one group")
            })
            .collect();

        let Some(selected) = audio::select_audio_track(&layout.tracks, primary.track) else {
            for item in std::iter::once(&primary).chain(&subs) {
                notes.push(TrackNote::NoMatchingAudio {
                    track_id: item.track.id,
                    track_name: item.name.clone(),
                    language: item.track.shown_language().to_owned(),
                });
            }
            continue;
        };

        let transcribed = match audio_cache.entry(selected.audio_index) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => {
                if cancel.load(Ordering::Acquire) {
                    return Ok(None);
                }
                let Some(result) =
                    transcribe_audio(path, r, layout, &selected, ffmpeg, provider, cancel, scope)
                else {
                    return Ok(None);
                };
                entry.insert(result)
            }
        };
        let asr_output = match transcribed {
            Ok(output) => &*output,
            Err(err) => {
                for item in std::iter::once(&primary).chain(&subs) {
                    notes.push(TrackNote::ReadFailed {
                        track_id: item.track.id,
                        track_name: item.name.clone(),
                        error: format!(
                            "audio track {} {}: {err}",
                            selected.track_id, selected.name
                        ),
                    });
                }
                first_failure.get_or_insert_with(|| err.clone());
                continue;
            }
        };

        let grid = primary.grid();
        let Some(mut subs) = apply_stage3_and_unpair(
            &mut primary,
            subs,
            asr_output,
            cfg,
            grid,
            &selected,
            &mut analyzed,
            notes,
        ) else {
            continue;
        };

        let outcome = place::place_track_with_grid(&primary.cues, asr_output, cfg, grid);
        #[cfg(debug_assertions)]
        validate_paired_subsets(&primary, &subs, &outcome, grid);

        subs.sort_by_key(|sub| sub.track.id);
        analyzed.push(AnalyzedTrack {
            primary,
            paired: subs,
            selected,
            outcome,
        });
    }

    if let Some(err) = first_failure
        && !audio_cache.values().any(Result::is_ok)
    {
        return Err(err);
    }
    analyzed.sort_by_key(|t| t.primary.track.id);
    notes.sort_by_key(TrackNote::track_id);
    Ok(Some(analyzed))
}

fn clean_cue_raw(kind: Kind, block: &Block) -> Option<String> {
    let payload = std::str::from_utf8(subs::c_bytes(&block.payload)).ok()?;
    Some(text::raw(kind, payload).replace('\r', ""))
}

fn build_retime_fix(
    primary: &SubTrackData<'_>,
    paired_tracks: &[SubTrackData<'_>],
    selected: &audio::SelectedAudio,
    plan: PlacePlan,
    layout: &mkv::Layout,
    lead_ms: i64,
) -> Option<RetimeFix> {
    if primary.cue_blocks.len() != plan.cues.len() || primary.cue_styles.len() != plan.cues.len() {
        return None;
    }
    let mut cues = Vec::with_capacity(plan.cues.len());
    for (ci, cue) in plan.cues.into_iter().enumerate() {
        let block_idx = primary.cue_blocks[ci];
        let block = primary.blocks.get(block_idx)?;
        let raw = clean_cue_raw(primary.kind, block)?;
        let before_ns = shift::scope_times(
            block,
            layout.timestamp_scale,
            primary.track.default_duration,
        )?;
        let after_start_ns = cue.new_start_ms.checked_mul(1_000_000)?;
        let after_end_ns = cue.new_end_ms.checked_mul(1_000_000)?;
        if after_start_ns < 0 || after_end_ns < after_start_ns {
            return None;
        }
        let text_preview = if cue.flags.is_empty() {
            String::new()
        } else {
            cue.text_preview
        };
        cues.push(RetimeCue {
            block: block_idx,
            style: primary.cue_styles[ci].clone(),
            raw,
            before_ns,
            after_ns: (after_start_ns, after_end_ns),
            old_start_ms: cue.old_start_ms,
            old_end_ms: cue.old_end_ms,
            new_start_ms: cue.new_start_ms,
            new_end_ms: cue.new_end_ms,
            class: cue.class,
            flags: cue.flags,
            move_ms: cue.move_ms,
            text_preview,
        });
    }

    let mut paired = Vec::with_capacity(paired_tracks.len());
    for sub in paired_tracks {
        if sub.cue_blocks.len() != sub.cues.len() || sub.cue_styles.len() != sub.cues.len() {
            return None;
        }
        let twins = pair::map_subset_twins(&primary.cues, &sub.cues);
        if twins.len() != sub.cues.len() {
            return None;
        }
        let mut paired_cues = Vec::with_capacity(sub.cues.len());
        for (ci, (cue, twin)) in sub.cues.iter().zip(twins).enumerate() {
            let block_idx = sub.cue_blocks[ci];
            let block = sub.blocks.get(block_idx)?;
            let raw = clean_cue_raw(sub.kind, block)?;
            let before_ns =
                shift::scope_times(block, layout.timestamp_scale, sub.track.default_duration)?;
            paired_cues.push(PairedCue {
                block: block_idx,
                style: sub.cue_styles[ci].clone(),
                raw,
                before_ns,
                old_start_ms: cue.start_ms,
                old_end_ms: cue.end_ms,
                superset_index: twin.superset_index,
                exact_time: twin.exact_time,
            });
        }
        paired.push(PairedRetimeTrack {
            track: sub.track.id,
            name: sub.name.clone(),
            block_count: sub.blocks.len(),
            untouched_blocks: sub.untouched_blocks,
            cues: paired_cues,
        });
    }

    Some(RetimeFix {
        track: primary.track.id,
        kind: RetimeTrackKind::from(primary.kind),
        block_count: primary.blocks.len(),
        phase_ms: primary.phase_ms,
        untouched_blocks: primary.untouched_blocks,
        audio_track: selected.track_id,
        audio_name: selected.name.clone(),
        audio_language: selected.language.clone(),
        lead_ms,
        summary: plan.summary,
        cues,
        flagged_order: plan.flagged_order,
        paired,
    })
}

fn build_finding(path: &Path, selected: &audio::SelectedAudio, fix: RetimeFix) -> Finding {
    let s = &fix.summary;
    let vad = vad_label(s.has_vad);
    let jump_idx = fix
        .flagged_order
        .first()
        .copied()
        .or_else(|| {
            fix.cues
                .iter()
                .enumerate()
                .max_by_key(|(_, c)| c.move_ms.abs())
                .map(|(i, _)| i)
        })
        .unwrap_or(0);
    let occurrences = fix
        .cues
        .get(jump_idx)
        .map(|cue| {
            vec![Occurrence {
                track: fix.track,
                start_ms: cue.old_start_ms,
                end_ms: cue.old_end_ms,
            }]
        })
        .unwrap_or_default();
    let original = format!(
        "ASR retime: median {} ms / p90 {} ms / max {} ms ({} cues)",
        s.median_move_ms, s.p90_move_ms, s.max_move_ms, s.total_cues
    );
    let paired_note = match fix.paired.len() {
        0 => String::new(),
        1 => " (+ 1 paired track)".into(),
        n => format!(" (+ {n} paired tracks)"),
    };
    let suggestion = format!(
        "retime {} cues{paired_note} to speech onsets ({}% word match, {vad})",
        s.total_cues, s.word_match_pct
    );
    let reason = format!(
        "{}% word match ({}/{} words), {vad}, {} flagged; audio track {} {}",
        s.word_match_pct,
        s.matched_words,
        s.total_words,
        s.flagged,
        selected.track_id,
        selected.name
    );
    Finding {
        id: 0,
        file: path.to_string_lossy().into_owned(),
        style: String::new(),
        original,
        suggestion,
        reason,
        source: "asr".into(),
        occurrences,
        before: Vec::new(),
        after: Vec::new(),
        timing: None,
        retime: Some(Box::new(fix)),
    }
}

/// Run `work` with a [`group::CancelScope`] that is cancelled once `cancel` is set. A scan has
/// only the flag, which nothing can wait on, and it takes a scope to kill ffmpeg or an ASR command
/// mid-run and to stop a whisper transcription: a thread that lives as long as `work` watches the
/// flag and cancels the scope.
fn with_scope_following<T>(cancel: &AtomicBool, work: impl FnOnce(&group::CancelScope) -> T) -> T {
    let scope = group::CancelScope::new();
    let follow = || {
        let cancelled = cancel.load(Ordering::Acquire);
        if cancelled {
            scope.cancel();
        }
        cancelled
    };
    while_polling(follow, || work(&scope))
}

/// Findings and skip notes returned by [`check_file`].
pub type FileCheck = (Vec<Finding>, Vec<String>);

/// Run the ASR retime check on an already-opened MKV for `scan`, producing store [`Finding`]s and
/// skip notes. Returns `Ok(None)` if `cancel` fires before transcription finishes, ending a decode
/// or a transcription that is under way.
#[allow(clippy::too_many_arguments)]
pub fn check_file(
    path: &Path,
    reader: &crate::ebml::Reader,
    layout: &mkv::Layout,
    langs: &[String],
    ffmpeg: &OsStr,
    provider: &dyn AsrProvider,
    cfg: &PlaceConfig,
    cancel: &AtomicBool,
) -> Result<Option<FileCheck>, String> {
    let mut track_notes = Vec::new();
    let sub_data = collect_sub_data(reader, layout, langs, &mut track_notes);
    let Some(analyzed) = with_scope_following(cancel, |scope| {
        run_groups(
            path,
            reader,
            layout,
            sub_data,
            ffmpeg,
            provider,
            cfg,
            cancel,
            Some(scope),
            &mut track_notes,
        )
    })?
    else {
        return Ok(None);
    };

    let mut findings = Vec::new();
    let mut notes: Vec<String> = track_notes
        .into_iter()
        .map(|note| match note {
            TrackNote::UnsupportedFormat {
                track_id,
                track_name,
            } => format!(
                "skipped ASR retime on track {track_id} {track_name}: unsupported subtitle format"
            ),
            TrackNote::NoDialogue {
                track_id,
                track_name,
            } => format!(
                "skipped ASR retime on track {track_id} {track_name}: no retimable dialogue; signs/songs only"
            ),
            TrackNote::NoMatchingAudio {
                track_id,
                track_name,
                language,
            } => format!(
                "skipped ASR retime on track {track_id} {track_name}: no matching {language} audio track"
            ),
            TrackNote::ReadFailed {
                track_id,
                track_name,
                error,
            } => format!(
                "skipped ASR retime on track {track_id} {track_name}: {error}; scan the file with \
                 --force to try again"
            ),
        })
        .collect();
    for AnalyzedTrack {
        primary,
        paired,
        selected,
        outcome,
    } in analyzed
    {
        match outcome {
            PlaceOutcome::Retimed(plan) => {
                if let Some(fix) =
                    build_retime_fix(&primary, &paired, &selected, plan, layout, cfg.lead_ms)
                {
                    findings.push(build_finding(path, &selected, fix));
                } else {
                    notes.push(format!(
                        "skipped ASR retime on track {} {}: track has non-UTF-8 or invalid-duration cues",
                        primary.track.id, primary.name
                    ));
                }
            }
            PlaceOutcome::Skipped { reason, .. } => {
                notes.push(format!(
                    "skipped ASR retime on track {} {}: {reason}",
                    primary.track.id, primary.name
                ));
            }
            PlaceOutcome::AlreadyAligned(_) => {
                notes.push(format!(
                    "track {} {}: already aligned (no ASR retime needed)",
                    primary.track.id, primary.name
                ));
            }
        }
    }
    Ok(Some((findings, notes)))
}

/// Analyze eligible subtitle tracks in `path` against matching-language audio via `provider`.
pub fn analyze_file(
    path: &Path,
    langs: &[String],
    ffmpeg: &OsStr,
    provider: &dyn AsrProvider,
    cfg: &PlaceConfig,
) -> Result<FileRetimeReport, String> {
    let scope = group::CancelScope::new();
    analyze_file_until(path, langs, ffmpeg, provider, cfg, &scope)
        .map(|opt| opt.expect("uncancelled analyze_file"))
}

/// Cancellable variant of [`analyze_file`], returning `Ok(None)` when `scope` cancels.
pub fn analyze_file_until(
    path: &Path,
    langs: &[String],
    ffmpeg: &OsStr,
    provider: &dyn AsrProvider,
    cfg: &PlaceConfig,
    scope: &group::CancelScope,
) -> Result<Option<FileRetimeReport>, String> {
    if scope.is_cancelled() {
        return Ok(None);
    }
    let (r, layout) = mkv::open(path).map_err(|e| e.to_string())?;
    if scope.is_cancelled() {
        return Ok(None);
    }
    let mut notes = Vec::new();
    let sub_data = collect_sub_data(&r, &layout, langs, &mut notes);
    let Some(analyzed) = run_groups(
        path,
        &r,
        &layout,
        sub_data,
        ffmpeg,
        provider,
        cfg,
        scope.flag(),
        Some(scope),
        &mut notes,
    )?
    else {
        return Ok(None);
    };

    let sid_map = mkv::mpv_sid_map(&layout.tracks);
    let aid_map = mkv::mpv_aid_map(&layout.tracks);
    let tracks = analyzed
        .into_iter()
        .map(|item| {
            let first_cue_ms = match &item.outcome {
                PlaceOutcome::Retimed(plan) => plan
                    .cues
                    .first()
                    .map(|c| c.new_start_ms)
                    .or_else(|| item.primary.cues.first().map(|c| c.start_ms)),
                PlaceOutcome::AlreadyAligned(_) | PlaceOutcome::Skipped { .. } => {
                    item.primary.cues.first().map(|c| c.start_ms)
                }
            };
            TrackRetimeReport {
                track_id: item.primary.track.id,
                track_name: item.primary.name,
                sid: sid_map.get(&item.primary.track.id).copied(),
                audio_aid: aid_map.get(&item.selected.track_id).copied(),
                first_cue_ms,
                kind: item.primary.kind,
                untouched_blocks: item.primary.untouched_blocks,
                paired_tracks: item
                    .paired
                    .into_iter()
                    .map(|sub| (sub.track.id, sub.name))
                    .collect(),
                audio_track_id: item.selected.track_id,
                audio_name: item.selected.name,
                outcome: item.outcome,
            }
        })
        .collect();
    Ok(Some(FileRetimeReport {
        truncated: layout.truncated,
        tracks,
        notes,
    }))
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

pub(crate) const fn vad_label(has_vad: bool) -> &'static str {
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

pub(crate) const fn placement_class_label(class: PlacementClass) -> &'static str {
    match class {
        PlacementClass::VadConfirmed => "VAD-confirmed",
        PlacementClass::WordOnly => "word-only",
        PlacementClass::GapFilled => "gap-filled",
        PlacementClass::Shifted => "shifted",
        PlacementClass::Sound => "sound",
    }
}

/// Format a flagged cue's risk flags as a concise reviewer-facing explanation.
pub(crate) fn format_cue_flags(flags: &[CueFlag], duration_ms: i64) -> String {
    flags
        .iter()
        .map(|&flag| match flag {
            CueFlag::LowConfWordOnly => "word-only, low confidence".to_owned(),
            CueFlag::StretchedWordOnly => "word-only, stretched".to_owned(),
            CueFlag::UnanchoredDialogue => "shifted (unanchored)".to_owned(),
            CueFlag::OutlierDemoted => "shifted (outlier)".to_owned(),
            CueFlag::WeakDemoted => "shifted (weak anchor)".to_owned(),
            CueFlag::GapFilled => "gap-filled".to_owned(),
            CueFlag::LargeMove => "large move".to_owned(),
            CueFlag::ShortDuration => format!("short ({duration_ms} ms)"),
        })
        .collect::<Vec<_>>()
        .join("; ")
}

fn render_paired(out: &mut String, indent: &str, paired_tracks: &[(usize, String)]) {
    for (pid, pname) in paired_tracks {
        let _ = writeln!(out, "{indent}+ paired track {pid} {pname}");
    }
}

fn render_flagged_cues(out: &mut String, indent: &str, kind: Kind, plan: &PlacePlan) {
    let fmt_ts = match kind {
        Kind::Srt => text::timestamp_ms,
        Kind::Ass | Kind::Ssa => text::timestamp,
    };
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
            "{indent}cue #{}  {}–{} → {}–{} ({:+} ms) [{reason}]: {}",
            cue.index + 1,
            fmt_ts(cue.old_start_ms),
            fmt_ts(cue.old_end_ms),
            fmt_ts(cue.new_start_ms),
            fmt_ts(cue.new_end_ms),
            cue.move_ms,
            cue.text_preview,
        );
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
    let untouched = if t.untouched_blocks > 0 {
        format!(" ({} non-dialogue untouched)", t.untouched_blocks)
    } else {
        String::new()
    };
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
                "{indent}moves: median {} ms / p90 {} ms / max {} ms ({} cues: {} VAD-confirmed, {} word-only, {} gap-filled, {} shifted, {} sound; {} flagged){untouched}",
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
                render_flagged_cues(out, indent, t.kind, plan);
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
                "{indent}moves: median {} ms / p90 {} ms / max {} ms ({} cues){untouched}",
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
        TrackNote::UnsupportedFormat {
            track_id,
            track_name,
        } => format!(
            "  track {track_id:<id_width$}  {track_name:<name_width$}  {:<16} (unsupported subtitle format)",
            "skipped"
        ),
        TrackNote::NoDialogue {
            track_id,
            track_name,
        } => format!(
            "  track {track_id:<id_width$}  {track_name:<name_width$}  {:<16} (no retimable dialogue; signs/songs only)",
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
pub(crate) mod tests {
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

    struct RawCueDef<'a> {
        track_number: u64,
        start_ms: i64,
        duration_ms: Option<u64>,
        payload: &'a str,
        laced: bool,
    }

    fn build_synthetic_mkv(tracks: &[TrackDef<'_>], cues: &[CueDef<'_>]) -> Vec<u8> {
        let raw_cues: Vec<RawCueDef<'_>> = cues
            .iter()
            .map(|c| RawCueDef {
                track_number: c.track_number,
                start_ms: c.start_ms,
                duration_ms: Some(c.duration_ms),
                payload: c.payload,
                laced: c.laced,
            })
            .collect();
        build_synthetic_mkv_with_app(None, tracks, &raw_cues)
    }

    fn build_synthetic_mkv_with_app(
        writing_app: Option<&str>,
        tracks: &[TrackDef<'_>],
        cues: &[RawCueDef<'_>],
    ) -> Vec<u8> {
        let ebml = el(&[0x1A, 0x45, 0xDF, 0xA3], &[]);
        let mut info_body = el(&[0x2A, 0xD7, 0xB1], &1_000_000u32.to_be_bytes());
        if let Some(app) = writing_app {
            info_body.extend_from_slice(&el(&[0x57, 0x41], app.as_bytes()));
        }
        let info = el(&[0x15, 0x49, 0xA9, 0x66], &info_body);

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
            let mut group_body = block;
            if let Some(duration_ms) = c.duration_ms {
                group_body.extend_from_slice(&el(&[0x9B], &duration_ms.to_be_bytes()));
            }
            let group = el(&[0xA0], &group_body);
            cluster_body.extend_from_slice(&group);
            clusters.extend_from_slice(&el(&[0x1F, 0x43, 0xB6, 0x75], &cluster_body));
        }

        let seg = el(
            &[0x18, 0x53, 0x80, 0x67],
            &[info, tracks_el, clusters].concat(),
        );
        [ebml, seg].concat()
    }

    /// An MKV whose one track is English subtitles, a cue for each of `lines`.
    pub(crate) fn english_mkv(lines: &[String]) -> Vec<u8> {
        let track = track_def(
            1,
            crate::mkv::TRACK_TYPE_SUBTITLE,
            "S_TEXT/UTF8",
            "eng",
            "English",
        );
        let cues: Vec<CueDef<'_>> = (0..)
            .step_by(2_000)
            .zip(lines)
            .map(|(start_ms, line)| cue_def(1, start_ms, 1_000, line))
            .collect();
        build_synthetic_mkv(&[track], &cues)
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
    fn analyze_file_skips_unsupported_formats_and_unmatched_audio_languages() {
        let dir = tempfile::tempdir().unwrap();
        let mut eng_audio = track_def(1, crate::mkv::TRACK_TYPE_AUDIO, "A_FLAC", "eng", "English");
        eng_audio.default = true;
        let mut eng_pgs = track_def(
            2,
            crate::mkv::TRACK_TYPE_SUBTITLE,
            "S_HDMV/PGS",
            "eng",
            "English PGS",
        );
        eng_pgs.default = true;
        let tracks = [
            eng_audio,
            eng_pgs,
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
            cue_def(2, 1_000, 1_000, "pgs-packet"),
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
                TrackNote::UnsupportedFormat {
                    track_id: 1,
                    track_name: "English PGS".to_owned(),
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
            vec![TrackNote::UnsupportedFormat {
                track_id: 1,
                track_name: "English PGS".to_owned(),
            }]
        );
    }

    #[test]
    fn analyze_file_uses_a_files_only_audio_track_when_it_is_und() {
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
            track_def(1, crate::mkv::TRACK_TYPE_AUDIO, "A_FLAC", "und", "Stereo"),
            track_def(
                2,
                crate::mkv::TRACK_TYPE_SUBTITLE,
                "S_TEXT/UTF8",
                "eng",
                "English SRT",
            ),
        ];
        let cues: Vec<CueDef<'_>> = dialogue
            .iter()
            .map(|&(s, e, text)| cue_def(2, s, u64::try_from(e - s).unwrap(), text))
            .collect();
        let mkv_path = dir.path().join("und-audio.mkv");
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

        // The backend is given no language: the tag does not say what is spoken.
        assert_eq!(provider.recorded_languages(), vec![None]);
        assert_eq!(report.notes, []);
        assert_eq!(report.tracks.len(), 1);
        assert_eq!(report.tracks[0].audio_name, "Stereo");
        assert!(matches!(report.tracks[0].outcome, PlaceOutcome::Retimed(_)));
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
            sid: None,
            audio_aid: None,
            first_cue_ms: None,
            kind: Kind::Srt,
            untouched_blocks: 0,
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
                TrackNote::UnsupportedFormat {
                    track_id: 5,
                    track_name: "Signs PGS".to_owned(),
                },
                TrackNote::NoDialogue {
                    track_id: 9,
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
        assert!(concise.contains("unsupported subtitle format"), "{concise}");
        assert!(
            concise.contains("no retimable dialogue; signs/songs only"),
            "{concise}"
        );
        assert!(concise.contains("no matching audio"), "{concise}");
        assert!(concise.contains("cannot read: laced block"), "{concise}");
        assert!(!concise.contains("Wait for me!"), "{concise}");

        let verbose = render("episode.mkv", &report, true);
        assert!(verbose.contains("cue #6"), "{verbose}");
        assert!(verbose.contains("cue #7"), "{verbose}");
        assert!(!verbose.contains("cue 5"), "{verbose}");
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

        let aligned_ass = FileRetimeReport {
            truncated: None,
            tracks: vec![TrackRetimeReport {
                track_id: 1,
                track_name: "Aligned ASS".to_owned(),
                sid: None,
                audio_aid: None,
                first_cue_ms: None,
                kind: Kind::Ass,
                untouched_blocks: 4,
                paired_tracks: Vec::new(),
                audio_track_id: 0,
                audio_name: "English".to_owned(),
                outcome: PlaceOutcome::AlreadyAligned(PlaceSummary {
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
                }),
            }],
            notes: Vec::new(),
        };
        let aligned_out = render("aligned.mkv", &aligned_ass, false);
        assert!(
            aligned_out.contains("(12 cues) (4 non-dialogue untouched)"),
            "{aligned_out}"
        );
    }

    fn build_paired_check_mkv(dir: &Path) -> (std::path::PathBuf, AsrOutput) {
        let dialogue = [
            (1_000, 2_500, "alpha bravo charlie delta"),
            (4_000, 5_500, "echo foxtrot golf hotel"),
            (7_000, 8_500, "india juliet kilo lima"),
            (10_000, 11_500, "mike november oscar papa"),
            (13_000, 14_500, "quebec romeo sierra tango"),
            (16_000, 17_500, "uniform victor whiskey xray"),
        ];
        let mk = |number, kind, codec, name, default, hearing_impaired| TrackDef {
            number,
            kind,
            codec,
            language: "eng",
            name: Some(name),
            default,
            hearing_impaired,
        };
        let tracks = [
            mk(
                1,
                crate::mkv::TRACK_TYPE_AUDIO,
                "A_FLAC",
                "English",
                true,
                false,
            ),
            mk(
                2,
                crate::mkv::TRACK_TYPE_SUBTITLE,
                "S_TEXT/UTF8",
                "English Plain",
                true,
                false,
            ),
            mk(
                3,
                crate::mkv::TRACK_TYPE_SUBTITLE,
                "S_TEXT/UTF8",
                "English SDH",
                false,
                true,
            ),
        ];
        let mut cues: Vec<CueDef<'_>> = dialogue
            .iter()
            .flat_map(|&(s, e, text)| {
                let dur = u64::try_from(e - s).unwrap();
                [2, 3].map(move |track_number| CueDef {
                    track_number,
                    start_ms: s,
                    duration_ms: dur,
                    payload: text,
                    laced: false,
                })
            })
            .collect();
        cues.push(CueDef {
            track_number: 3,
            start_ms: 19_000,
            duration_ms: 1_000,
            payload: "[door slams]",
            laced: false,
        });
        let mkv_path = dir.join("paired.mkv");
        std::fs::write(&mkv_path, build_synthetic_mkv(&tracks, &cues)).unwrap();
        (mkv_path, make_asr_shift(&dialogue, 400))
    }

    #[test]
    fn check_file_emits_retime_finding_with_paired_track_raw_and_ns() {
        let dir = tempfile::tempdir().unwrap();
        let (mkv_path, asr_out) = build_paired_check_mkv(dir.path());
        let (r, layout) = mkv::open(&mkv_path).unwrap();
        let provider = CountingProvider::new(asr_out);
        let ffmpeg = stub_ffmpeg(dir.path());
        let cancel = std::sync::atomic::AtomicBool::new(false);

        let (findings, notes) = check_file(
            &mkv_path,
            &r,
            &layout,
            &["eng".into()],
            ffmpeg.as_os_str(),
            &provider,
            &PlaceConfig::default(),
            &cancel,
        )
        .unwrap()
        .expect("uncancelled");

        assert_eq!(provider.call_count(), 1);
        assert_eq!(notes, Vec::<String>::new());
        assert_eq!(findings.len(), 1);
        let f = &findings[0];
        assert_eq!(f.source, "asr");
        assert_eq!(f.occurrences.len(), 1);
        assert_eq!(f.occurrences[0].track, 2);
        let fix = f.retime.as_deref().expect("retime fix");
        assert_eq!(fix.track, 2);
        assert_eq!(fix.audio_track, 0);
        assert_eq!(fix.cues.len(), 7);
        assert_eq!(fix.cues[0].block, 0);
        assert_eq!(fix.cues[0].raw, "alpha bravo charlie delta");
        assert_eq!(fix.cues[0].before_ns, (1_000_000_000, 2_500_000_000));
        assert_eq!(
            fix.cues[0].after_ns,
            (
                fix.cues[0].new_start_ms * 1_000_000,
                fix.cues[0].new_end_ms * 1_000_000
            )
        );
        assert_eq!(fix.paired.len(), 1);
        assert_eq!(fix.paired[0].track, 1);
        assert_eq!(fix.paired[0].cues.len(), 6);
        assert_eq!(fix.paired[0].cues[0].raw, "alpha bravo charlie delta");
        assert_eq!(fix.paired[0].cues[0].superset_index, 0);
        assert!(fix.paired[0].cues[0].exact_time);
    }

    #[test]
    fn check_file_logs_translation_skip_and_respects_cancel() {
        let dir = tempfile::tempdir().unwrap();
        let dialogue = [
            (1_000, 2_500, "alpha bravo charlie delta"),
            (4_000, 5_500, "echo foxtrot golf hotel"),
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
                name: Some("English Translation"),
                default: true,
                hearing_impaired: false,
            },
        ];
        let cues: Vec<CueDef<'_>> = dialogue
            .iter()
            .map(|&(s, e, text)| CueDef {
                track_number: 2,
                start_ms: s,
                duration_ms: u64::try_from(e - s).unwrap(),
                payload: text,
                laced: false,
            })
            .collect();
        let mkv_path = dir.path().join("trans.mkv");
        std::fs::write(&mkv_path, build_synthetic_mkv(&tracks, &cues)).unwrap();
        let (r, layout) = mkv::open(&mkv_path).unwrap();
        let ffmpeg = stub_ffmpeg(dir.path());

        let provider = CountingProvider::new(AsrOutput {
            words: vec![AsrWord {
                start_ms: 1_000,
                end_ms: 1_400,
                text: "unrelated".into(),
                prob: 0.9,
            }],
            speech: vec![],
        });
        let cancel = std::sync::atomic::AtomicBool::new(false);
        let (findings, notes) = check_file(
            &mkv_path,
            &r,
            &layout,
            &["eng".into()],
            ffmpeg.as_os_str(),
            &provider,
            &PlaceConfig::default(),
            &cancel,
        )
        .unwrap()
        .expect("uncancelled");
        assert_eq!(findings, []);
        assert!(
            notes
                .iter()
                .any(|n| n.contains("skipped ASR retime on track 1")),
            "{notes:?}"
        );

        let cancel_provider = CountingProvider::new(make_asr_shift(&dialogue, 400));
        let cancelled = std::sync::atomic::AtomicBool::new(true);
        let res = check_file(
            &mkv_path,
            &r,
            &layout,
            &["eng".into()],
            ffmpeg.as_os_str(),
            &cancel_provider,
            &PlaceConfig::default(),
            &cancelled,
        )
        .unwrap();
        assert_eq!(res, None);
        assert_eq!(cancel_provider.call_count(), 0);
    }

    #[test]
    fn check_file_cancelled_mid_decode_kills_ffmpeg_instead_of_waiting_for_it() {
        let dir = tempfile::tempdir().unwrap();
        let (mkv_path, asr_out) = build_paired_check_mkv(dir.path());
        let (r, layout) = mkv::open(&mkv_path).unwrap();
        let provider = CountingProvider::new(asr_out);
        // An ffmpeg that says it has started and then decodes for a minute.
        let started = dir.path().join("started");
        let ffmpeg = script(
            dir.path(),
            "ffmpeg",
            &format!(": > '{}'\nsleep 60\n", started.display()),
        );
        let cancel = std::sync::atomic::AtomicBool::new(false);

        let began = std::time::Instant::now();
        let res = std::thread::scope(|threads| {
            threads.spawn(|| {
                while !started.exists() && began.elapsed() < std::time::Duration::from_secs(30) {
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
                cancel.store(true, Ordering::Release);
            });
            check_file(
                &mkv_path,
                &r,
                &layout,
                &["eng".into()],
                ffmpeg.as_os_str(),
                &provider,
                &PlaceConfig::default(),
                &cancel,
            )
        });

        assert_eq!(res, Ok(None));
        assert!(started.exists());
        assert!(
            began.elapsed() < std::time::Duration::from_secs(30),
            "waited {:?} for the decode",
            began.elapsed()
        );
        assert_eq!(provider.call_count(), 0);
    }

    /// A provider that transcribes every language but `refused`.
    struct RefusingProvider {
        refused: &'static str,
        output: AsrOutput,
    }

    impl AsrProvider for RefusingProvider {
        fn label(&self) -> String {
            "mock:refusing".to_owned()
        }

        fn ready(&self) -> Result<(), String> {
            Ok(())
        }

        fn transcribe(
            &self,
            _audio: &DecodedAudio,
            language: Option<&str>,
        ) -> Result<AsrOutput, String> {
            if language == Some(self.refused) {
                return Err(format!("no model for {}", self.refused));
            }
            Ok(self.output.clone())
        }
    }

    /// English and French audio, each with a subtitle track of its own language; the ASR output
    /// that retimes the English one.
    fn build_two_language_mkv(dir: &Path) -> (std::path::PathBuf, AsrOutput) {
        let dialogue = [
            (1_000, 2_500, "alpha bravo charlie delta"),
            (4_000, 5_500, "echo foxtrot golf hotel"),
            (7_000, 8_500, "india juliet kilo lima"),
            (10_000, 11_500, "mike november oscar papa"),
            (13_000, 14_500, "quebec romeo sierra tango"),
            (16_000, 17_500, "uniform victor whiskey xray"),
        ];
        let mut eng_audio = track_def(1, crate::mkv::TRACK_TYPE_AUDIO, "A_FLAC", "eng", "English");
        eng_audio.default = true;
        let tracks = [
            eng_audio,
            track_def(2, crate::mkv::TRACK_TYPE_AUDIO, "A_FLAC", "fre", "French"),
            track_def(
                3,
                crate::mkv::TRACK_TYPE_SUBTITLE,
                "S_TEXT/UTF8",
                "eng",
                "English SRT",
            ),
            track_def(
                4,
                crate::mkv::TRACK_TYPE_SUBTITLE,
                "S_TEXT/UTF8",
                "fre",
                "French SRT",
            ),
        ];
        let mut cues = Vec::new();
        for &(s, e, text) in &dialogue {
            cues.push(cue_def(3, s, u64::try_from(e - s).unwrap(), text));
            cues.push(cue_def(
                4,
                s,
                u64::try_from(e - s).unwrap(),
                "un deux trois",
            ));
        }
        let mkv_path = dir.join("two-languages.mkv");
        std::fs::write(&mkv_path, build_synthetic_mkv(&tracks, &cues)).unwrap();
        (mkv_path, make_asr_shift(&dialogue, 400))
    }

    #[test]
    fn one_audio_tracks_failure_is_a_note_on_its_tracks_and_the_others_are_analysed() {
        let dir = tempfile::tempdir().unwrap();
        let (mkv_path, asr_out) = build_two_language_mkv(dir.path());
        let french_failed = |error: &str| {
            vec![TrackNote::ReadFailed {
                track_id: 3,
                track_name: "French SRT".to_owned(),
                error: error.to_owned(),
            }]
        };

        // ffmpeg cannot decode the second audio stream.
        let ffmpeg = script(
            dir.path(),
            "ffmpeg",
            "case \" $* \" in *\" 0:a:1 \"*) echo 'no such stream' >&2; exit 1;; esac\n\
             printf '\\000\\000\\000\\000'\n",
        );
        let provider = CountingProvider::new(asr_out.clone());
        let report = analyze_file(
            &mkv_path,
            &[],
            ffmpeg.as_os_str(),
            &provider,
            &PlaceConfig::default(),
        )
        .unwrap();
        assert_eq!(provider.call_count(), 1);
        assert_eq!(report.tracks.len(), 1);
        assert_eq!(report.tracks[0].track_id, 2);
        assert!(matches!(report.tracks[0].outcome, PlaceOutcome::Retimed(_)));
        assert_eq!(
            report.notes,
            french_failed("audio track 1 French: ffmpeg failed (exit status: 1): no such stream")
        );

        // The provider cannot transcribe French: scan keeps the English finding and says why the
        // French track has none.
        let ffmpeg = stub_ffmpeg(dir.path());
        let refusing = RefusingProvider {
            refused: "fr",
            output: asr_out.clone(),
        };
        let (r, layout) = mkv::open(&mkv_path).unwrap();
        let cancel = AtomicBool::new(false);
        let (findings, notes) = check_file(
            &mkv_path,
            &r,
            &layout,
            &[],
            ffmpeg.as_os_str(),
            &refusing,
            &PlaceConfig::default(),
            &cancel,
        )
        .unwrap()
        .expect("uncancelled");
        assert_eq!(findings.len(), 1);
        assert_eq!(findings[0].retime.as_deref().unwrap().track, 2);
        assert_eq!(
            notes,
            vec![
                "skipped ASR retime on track 3 French SRT: audio track 1 French: no model for fr; \
                 scan the file with --force to try again"
                    .to_owned()
            ]
        );

        // With no audio stream transcribed there is nothing to keep, and the failure is the
        // file's: only French is asked for here, and then English is refused too.
        let err = analyze_file(
            &mkv_path,
            &["fre".to_owned()],
            ffmpeg.as_os_str(),
            &refusing,
            &PlaceConfig::default(),
        )
        .unwrap_err();
        assert_eq!(err, "no model for fr");
        let refusing_english = RefusingProvider {
            refused: "en",
            output: asr_out,
        };
        let failing_ffmpeg = script(
            dir.path(),
            "ffmpeg-fails",
            "echo 'cannot open' >&2\nexit 1\n",
        );
        let err = analyze_file(
            &mkv_path,
            &[],
            failing_ffmpeg.as_os_str(),
            &refusing_english,
            &PlaceConfig::default(),
        )
        .unwrap_err();
        assert_eq!(err, "ffmpeg failed (exit status: 1): cannot open");
    }

    #[test]
    fn a_panic_in_a_check_goes_on_instead_of_waiting_for_a_cancel() {
        struct PanickingProvider;
        impl AsrProvider for PanickingProvider {
            fn label(&self) -> String {
                "mock:panicking".to_owned()
            }

            fn ready(&self) -> Result<(), String> {
                Ok(())
            }

            fn transcribe(
                &self,
                _audio: &DecodedAudio,
                _language: Option<&str>,
            ) -> Result<AsrOutput, String> {
                panic!("a provider's bug")
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let (mkv_path, _) = build_paired_check_mkv(dir.path());
        let ffmpeg = stub_ffmpeg(dir.path());
        // On a thread of its own, so that a check that never ends fails the test.
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let (r, layout) = mkv::open(&mkv_path).unwrap();
            let ended = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                check_file(
                    &mkv_path,
                    &r,
                    &layout,
                    &["eng".into()],
                    ffmpeg.as_os_str(),
                    &PanickingProvider,
                    &PlaceConfig::default(),
                    &AtomicBool::new(false),
                )
            }));
            let _ = tx.send(ended.is_err());
        });
        assert_eq!(
            rx.recv_timeout(std::time::Duration::from_secs(20)),
            Ok(true)
        );
    }

    #[test]
    fn with_scope_following_cancels_the_scope_when_the_flag_is_set() {
        let cancel = AtomicBool::new(false);
        assert!(!with_scope_following(
            &cancel,
            group::CancelScope::is_cancelled
        ));

        let seen = with_scope_following(&cancel, |scope| {
            cancel.store(true, Ordering::Release);
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
            while !scope.is_cancelled() && std::time::Instant::now() < deadline {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            scope.is_cancelled()
        });
        assert!(seen);
    }

    fn build_mixed_ass_mkv(dir: &Path, dialogue: &[(i64, i64, &str)]) -> std::path::PathBuf {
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

        let payloads: Vec<String> = dialogue
            .iter()
            .enumerate()
            .map(|(i, &(_, _, text))| format!("{},0,Default,,0,0,0,,{text}", i + 2))
            .collect();

        // Block 0: Lavf duration=None Sign (untouched)
        // Block 1: Lavf duration=None Default cue (kept, flagged UnanchoredDialogue/ShortDuration)
        // Blocks 2..=7: matched dialogue shifted +400 ms on % 10 == 3 phase
        // Block 8: \pos sign at 2003 ms (untouched, interleaved before block 3)
        // Block 9: OP1 lyric at 18003 ms (untouched)
        let mut raw_cues = vec![
            RawCueDef {
                track_number: 2,
                start_ms: 303,
                duration_ms: None,
                payload: "0,0,SignTop,,0,0,0,,Episode Title",
                laced: false,
            },
            RawCueDef {
                track_number: 2,
                start_ms: 503,
                duration_ms: None,
                payload: "1,0,Default,,0,0,0,,{\\i1}Wait!",
                laced: false,
            },
        ];
        for (idx, &(s, e, _)) in dialogue.iter().enumerate() {
            raw_cues.push(RawCueDef {
                track_number: 2,
                start_ms: s,
                duration_ms: Some(u64::try_from(e - s).unwrap()),
                payload: &payloads[idx],
                laced: false,
            });
        }
        raw_cues.push(RawCueDef {
            track_number: 2,
            start_ms: 2_003,
            duration_ms: Some(1_500),
            payload: "8,0,Default,,0,0,0,,{\\pos(320,240)}Store Sign",
            laced: false,
        });
        raw_cues.push(RawCueDef {
            track_number: 2,
            start_ms: 18_003,
            duration_ms: Some(2_000),
            payload: "9,0,OP1,,0,0,0,,Opening lyric line",
            laced: false,
        });

        let mkv_path = dir.join("mixed-ass.mkv");
        std::fs::write(
            &mkv_path,
            build_synthetic_mkv_with_app(Some("Lavf61.7.100"), &[eng_audio, eng_ass], &raw_cues),
        )
        .unwrap();
        mkv_path
    }

    #[test]
    fn analyze_and_check_file_retime_mixed_ass_track_with_signs_early_phase_and_lavf_zeroes() {
        let dir = tempfile::tempdir().unwrap();
        let dialogue = [
            (1_003_i64, 2_503_i64, "alpha bravo charlie delta"),
            (4_003, 5_503, "echo foxtrot golf hotel"),
            (7_003, 8_503, "india juliet kilo lima"),
            (10_003, 11_503, "mike november oscar papa"),
            (13_003, 14_503, "quebec romeo sierra tango"),
            (16_003, 17_503, "uniform victor whiskey xray"),
        ];
        let mkv_path = build_mixed_ass_mkv(dir.path(), &dialogue);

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
        assert!(report.notes.is_empty(), "{:?}", report.notes);
        assert_eq!(report.tracks.len(), 1);
        let tr = &report.tracks[0];
        assert_eq!(tr.kind, Kind::Ass);
        assert_eq!(tr.untouched_blocks, 3);
        let PlaceOutcome::Retimed(plan) = &tr.outcome else {
            panic!("expected Retimed, got {:?}", tr.outcome);
        };
        assert_eq!(plan.cues.len(), 7);
        for cue in &plan.cues {
            assert_eq!(
                cue.new_start_ms % 10,
                3,
                "cue {} start {}",
                cue.index,
                cue.new_start_ms
            );
            assert_eq!(
                cue.new_end_ms % 10,
                3,
                "cue {} end {}",
                cue.index,
                cue.new_end_ms
            );
        }

        let verbose = render("mixed-ass.mkv", &report, true);
        assert!(verbose.contains("(3 non-dialogue untouched)"), "{verbose}");
        assert!(
            verbose.contains("cue #1  0:00:00.50–0:00:00.50 → 0:00:00.90–0:00:00.91"),
            "{verbose}"
        );
        assert!(verbose.contains("Wait!"), "{verbose}");
        assert!(!verbose.contains("{\\i1}"), "{verbose}");

        let (r, layout) = mkv::open(&mkv_path).unwrap();
        let cancel = AtomicBool::new(false);
        let (findings, notes) = check_file(
            &mkv_path,
            &r,
            &layout,
            &["eng".into()],
            ffmpeg.as_os_str(),
            &provider,
            &PlaceConfig::default(),
            &cancel,
        )
        .unwrap()
        .expect("uncancelled");
        assert!(notes.is_empty(), "{notes:?}");
        assert_eq!(findings.len(), 1);
        let fix = findings[0].retime.as_deref().expect("retime fix");
        assert_eq!(fix.kind, RetimeTrackKind::Ass);
        assert_eq!(fix.phase_ms, 3);
        assert_eq!(fix.block_count, 10);
        assert_eq!(fix.untouched_blocks, 3);
        assert_eq!(fix.cues.len(), 7);
        assert_eq!(fix.cues[0].block, 1);
        assert_eq!(fix.cues[0].style, "Default");
        assert_eq!(fix.cues[0].raw, "0,Default,,0,0,0,,{\\i1}Wait!");
        assert!(!fix.cues[0].raw.starts_with("1,"), "{}", fix.cues[0].raw);
        assert_eq!(fix.cues[0].before_ns, (503_000_000, 503_000_000));
        assert_eq!(fix.cues[1].block, 2);
        assert_eq!(fix.cues[1].before_ns, (1_003_000_000, 2_503_000_000));
    }

    #[test]
    fn signs_only_ass_track_emits_no_dialogue_without_running_asr() {
        let dir = tempfile::tempdir().unwrap();
        let mut eng_audio = track_def(1, crate::mkv::TRACK_TYPE_AUDIO, "A_FLAC", "eng", "English");
        eng_audio.default = true;
        let mut signs_ass = track_def(
            2,
            crate::mkv::TRACK_TYPE_SUBTITLE,
            "S_TEXT/ASS",
            "eng",
            "Signs & Songs",
        );
        signs_ass.default = true;
        let cues = [
            cue_def(
                2,
                1_000,
                1_500,
                "0,0,Default,,0,0,0,,{\\pos(320,240)}Title Sign",
            ),
            cue_def(2, 3_000, 2_000, "1,0,OP,,0,0,0,,Opening lyric line"),
            cue_def(2, 6_000, 2_000, "2,0,OP1,,0,0,0,,Second lyric line"),
        ];

        let mkv_path = dir.path().join("signs-only.mkv");
        std::fs::write(
            &mkv_path,
            build_synthetic_mkv(&[eng_audio, signs_ass], &cues),
        )
        .unwrap();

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
        assert_eq!(
            report.notes,
            vec![TrackNote::NoDialogue {
                track_id: 1,
                track_name: "Signs & Songs".to_owned(),
            }]
        );
        let rendered = render("signs-only.mkv", &report, false);
        assert!(rendered.contains("skipped"), "{rendered}");
        assert!(
            rendered.contains("(no retimable dialogue; signs/songs only)"),
            "{rendered}"
        );

        let (r, layout) = mkv::open(&mkv_path).unwrap();
        let cancel = AtomicBool::new(false);
        let (findings, notes) = check_file(
            &mkv_path,
            &r,
            &layout,
            &["eng".into()],
            ffmpeg.as_os_str(),
            &provider,
            &PlaceConfig::default(),
            &cancel,
        )
        .unwrap()
        .expect("uncancelled");
        assert_eq!(provider.call_count(), 0);
        assert!(findings.is_empty(), "{findings:?}");
        assert_eq!(
            notes,
            vec![
                "skipped ASR retime on track 1 Signs & Songs: no retimable dialogue; signs/songs only"
            ]
        );
    }

    fn assert_ass_and_srt_do_not_pair(dir: &Path, ffmpeg: &OsStr, dialogue: &[(i64, i64, &str)]) {
        let mut eng_audio = track_def(1, crate::mkv::TRACK_TYPE_AUDIO, "A_FLAC", "eng", "English");
        eng_audio.default = true;
        let mut ass_sdh = track_def(
            2,
            crate::mkv::TRACK_TYPE_SUBTITLE,
            "S_TEXT/ASS",
            "eng",
            "English ASS SDH",
        );
        ass_sdh.hearing_impaired = true;
        let mut srt_plain = track_def(
            3,
            crate::mkv::TRACK_TYPE_SUBTITLE,
            "S_TEXT/UTF8",
            "eng",
            "English SRT Plain",
        );
        srt_plain.default = true;

        let ass_payloads: Vec<String> = dialogue
            .iter()
            .enumerate()
            .map(|(i, &(_, _, text))| format!("{i},0,Default,,0,0,0,,{text}"))
            .collect();
        let mut cues = Vec::new();
        for (i, &(s, e, text)) in dialogue.iter().enumerate() {
            let dur = u64::try_from(e - s).unwrap();
            cues.push(cue_def(2, s, dur, &ass_payloads[i]));
            cues.push(cue_def(3, s, dur, text));
        }
        let mkv_path = dir.join("ass-and-srt.mkv");
        std::fs::write(
            &mkv_path,
            build_synthetic_mkv(&[eng_audio, ass_sdh, srt_plain], &cues),
        )
        .unwrap();

        let provider = CountingProvider::new(make_asr_shift(dialogue, 400));
        let report =
            analyze_file(&mkv_path, &[], ffmpeg, &provider, &PlaceConfig::default()).unwrap();
        assert_eq!(provider.call_count(), 1);
        assert_eq!(report.tracks.len(), 2);
        assert_eq!(report.tracks[0].kind, Kind::Ass);
        assert_eq!(report.tracks[0].paired_tracks, []);
        assert_eq!(report.tracks[1].kind, Kind::Srt);
        assert_eq!(report.tracks[1].paired_tracks, []);
    }

    fn assert_different_phases_do_not_pair(dir: &Path, ffmpeg: &OsStr) {
        let mixed_phase_cues = [
            // 6 cues with % 10 == 3, 4 cues with % 10 == 0 -> track B (10 cues) has phase_ms = 3
            (1_003_i64, 2_503_i64, "alpha bravo charlie delta"),
            (4_003, 5_503, "echo foxtrot golf hotel"),
            (7_003, 8_503, "india juliet kilo lima"),
            (10_003, 11_503, "mike november oscar papa"),
            (13_003, 14_503, "quebec romeo sierra tango"),
            (16_003, 17_503, "uniform victor whiskey xray"),
            (19_000, 20_500, "alpha bravo charlie delta"),
            (22_000, 23_500, "echo foxtrot golf hotel"),
            (25_000, 26_500, "india juliet kilo lima"),
            (28_000, 29_500, "mike november oscar papa"),
            // 4 extra % 10 == 0 cues on track A (14 cues: 8 at % 10 == 0, 6 at % 10 == 3 -> phase_ms = 0)
            (31_000, 32_500, "quebec romeo sierra tango"),
            (34_000, 35_500, "uniform victor whiskey xray"),
            (37_000, 38_500, "alpha bravo charlie delta"),
            (40_000, 41_500, "echo foxtrot golf hotel"),
        ];
        let mut eng_audio = track_def(1, crate::mkv::TRACK_TYPE_AUDIO, "A_FLAC", "eng", "English");
        eng_audio.default = true;
        let mut ass_p0 = track_def(
            2,
            crate::mkv::TRACK_TYPE_SUBTITLE,
            "S_TEXT/ASS",
            "eng",
            "ASS Phase 0",
        );
        ass_p0.hearing_impaired = true;
        let ass_p3 = track_def(
            3,
            crate::mkv::TRACK_TYPE_SUBTITLE,
            "S_TEXT/ASS",
            "eng",
            "ASS Phase 3",
        );

        let payloads: Vec<String> = mixed_phase_cues
            .iter()
            .enumerate()
            .map(|(i, &(_, _, text))| format!("{i},0,Default,,0,0,0,,{text}"))
            .collect();
        let mut cues = Vec::new();
        for (i, &(s, e, _)) in mixed_phase_cues.iter().enumerate() {
            let dur = u64::try_from(e - s).unwrap();
            cues.push(cue_def(2, s, dur, &payloads[i]));
            if i < 10 {
                cues.push(cue_def(3, s, dur, &payloads[i]));
            }
        }
        let mkv_path = dir.join("ass-phases.mkv");
        std::fs::write(
            &mkv_path,
            build_synthetic_mkv(&[eng_audio, ass_p0, ass_p3], &cues),
        )
        .unwrap();

        let provider = CountingProvider::new(make_asr_shift(&mixed_phase_cues, 400));
        let (r, layout) = mkv::open(&mkv_path).unwrap();
        let cancel = AtomicBool::new(false);
        let (findings, notes) = check_file(
            &mkv_path,
            &r,
            &layout,
            &["eng".into()],
            ffmpeg,
            &provider,
            &PlaceConfig::default(),
            &cancel,
        )
        .unwrap()
        .expect("uncancelled");
        assert_eq!(provider.call_count(), 1);
        assert!(notes.is_empty(), "{notes:?}");
        assert_eq!(findings.len(), 2);
        let fix0 = findings[0].retime.as_deref().unwrap();
        let fix1 = findings[1].retime.as_deref().unwrap();
        assert_eq!(fix0.phase_ms, 0);
        assert_eq!(fix1.phase_ms, 3);
        assert_eq!(fix0.paired, []);
        assert_eq!(fix1.paired, []);
    }

    fn build_stage3_sdh_plain_mkv(
        path: &Path,
        dialogue: &[(i64, i64, &str)],
        plain_entries: Vec<(i64, u64, String)>,
    ) {
        let mut eng_audio = track_def(1, crate::mkv::TRACK_TYPE_AUDIO, "A_FLAC", "eng", "English");
        eng_audio.default = true;
        let mut ass_sdh = track_def(
            2,
            crate::mkv::TRACK_TYPE_SUBTITLE,
            "S_TEXT/ASS",
            "eng",
            "ASS SDH",
        );
        ass_sdh.hearing_impaired = true;
        let ass_plain = track_def(
            3,
            crate::mkv::TRACK_TYPE_SUBTITLE,
            "S_TEXT/ASS",
            "eng",
            "ASS Plain",
        );

        let mut sdh_entries: Vec<(i64, u64, String)> = dialogue
            .iter()
            .enumerate()
            .map(|(i, &(s, e, text))| {
                (
                    s,
                    u64::try_from(e - s).unwrap(),
                    format!("{i},0,Default,,0,0,0,,{text}"),
                )
            })
            .collect();
        let mut plain = plain_entries;
        for i in 0..5 {
            let s = 20_000 + i * 2_000;
            let line = format!("{},0,Chalkboard,,0,0,0,,chalkboard diagram label", 10 + i);
            sdh_entries.push((s, 1_000, line.clone()));
            plain.push((s, 1_000, line));
        }
        sdh_entries.push((
            32_000,
            1_000,
            "20,0,Default,,0,0,0,,[door slams]".to_owned(),
        ));

        let mut cues = Vec::new();
        for (s, dur, p) in &sdh_entries {
            cues.push(cue_def(2, *s, *dur, p));
        }
        for (s, dur, p) in &plain {
            cues.push(cue_def(3, *s, *dur, p));
        }
        std::fs::write(
            path,
            build_synthetic_mkv(&[eng_audio, ass_sdh, ass_plain], &cues),
        )
        .unwrap();
    }

    fn assert_stage3_unpairs_broken_subset(
        dir: &Path,
        ffmpeg: &OsStr,
        dialogue: &[(i64, i64, &str)],
    ) {
        let mut plain_entries: Vec<(i64, u64, String)> = dialogue[..4]
            .iter()
            .enumerate()
            .map(|(i, &(s, e, text))| {
                (
                    s,
                    u64::try_from(e - s).unwrap(),
                    format!("{i},0,Default,,0,0,0,,{text}"),
                )
            })
            .collect();
        // 5th Plain cue is shifted 500 ms from SDH's 13_000 cue (still matches ASR at 13_550).
        plain_entries.push((
            13_500,
            1_500,
            format!("4,0,Default,,0,0,0,,{}", dialogue[4].2),
        ));

        let mkv_path = dir.join("stage3-unpair.mkv");
        build_stage3_sdh_plain_mkv(&mkv_path, dialogue, plain_entries);

        let provider = CountingProvider::new(make_asr_shift(dialogue, 400));
        let report =
            analyze_file(&mkv_path, &[], ffmpeg, &provider, &PlaceConfig::default()).unwrap();
        assert_eq!(provider.call_count(), 1);
        assert!(report.notes.is_empty(), "{:?}", report.notes);
        assert_eq!(report.tracks.len(), 2);
        assert_eq!(report.tracks[0].track_id, 1);
        assert_eq!(report.tracks[0].paired_tracks, []);
        assert_eq!(report.tracks[0].untouched_blocks, 5);
        assert_eq!(report.tracks[1].track_id, 2);
        assert_eq!(report.tracks[1].paired_tracks, []);
        assert_eq!(report.tracks[1].untouched_blocks, 5);

        let check_provider = CountingProvider::new(make_asr_shift(dialogue, 400));
        let (r, layout) = mkv::open(&mkv_path).unwrap();
        let cancel = AtomicBool::new(false);
        let (findings, notes) = check_file(
            &mkv_path,
            &r,
            &layout,
            &["eng".into()],
            ffmpeg,
            &check_provider,
            &PlaceConfig::default(),
            &cancel,
        )
        .unwrap()
        .expect("uncancelled");
        assert_eq!(check_provider.call_count(), 1);
        assert!(notes.is_empty(), "{notes:?}");
        assert_eq!(findings.len(), 2);
        let sdh_fix = findings[0].retime.as_deref().unwrap();
        assert_eq!(sdh_fix.block_count, 12);
        assert_eq!(sdh_fix.untouched_blocks, 5);
        assert_eq!(sdh_fix.cues.len(), 7);
        assert_eq!(sdh_fix.paired, []);
        let plain_fix = findings[1].retime.as_deref().unwrap();
        assert_eq!(plain_fix.block_count, 10);
        assert_eq!(plain_fix.untouched_blocks, 5);
        assert_eq!(plain_fix.cues.len(), 5);
        assert_eq!(plain_fix.paired, []);
    }

    fn assert_stage3_keeps_valid_subset(dir: &Path, ffmpeg: &OsStr, dialogue: &[(i64, i64, &str)]) {
        let plain_entries: Vec<(i64, u64, String)> = dialogue
            .iter()
            .enumerate()
            .map(|(i, &(s, e, text))| {
                (
                    s,
                    u64::try_from(e - s).unwrap(),
                    format!("{i},0,Default,,0,0,0,,{text}"),
                )
            })
            .collect();
        let mkv_path = dir.join("stage3-stay-paired.mkv");
        build_stage3_sdh_plain_mkv(&mkv_path, dialogue, plain_entries);

        let provider = CountingProvider::new(make_asr_shift(dialogue, 400));
        let (r, layout) = mkv::open(&mkv_path).unwrap();
        let cancel = AtomicBool::new(false);
        let (findings, notes) = check_file(
            &mkv_path,
            &r,
            &layout,
            &["eng".into()],
            ffmpeg,
            &provider,
            &PlaceConfig::default(),
            &cancel,
        )
        .unwrap()
        .expect("uncancelled");
        assert_eq!(provider.call_count(), 1);
        assert!(notes.is_empty(), "{notes:?}");
        assert_eq!(findings.len(), 1);
        let fix = findings[0].retime.as_deref().unwrap();
        assert_eq!(fix.block_count, 12);
        assert_eq!(fix.untouched_blocks, 5);
        assert_eq!(fix.cues.len(), 7);
        assert_eq!(fix.paired.len(), 1);
        assert_eq!(fix.paired[0].block_count, 11);
        assert_eq!(fix.paired[0].untouched_blocks, 5);
        assert_eq!(fix.paired[0].cues.len(), 6);
    }

    #[test]
    fn pairing_groups_by_kind_and_phase_and_unpairs_when_stage3_breaks_subset() {
        let dir = tempfile::tempdir().unwrap();
        let ffmpeg = stub_ffmpeg(dir.path());
        let dialogue = [
            (1_000_i64, 2_500_i64, "alpha bravo charlie delta"),
            (4_000, 5_500, "echo foxtrot golf hotel"),
            (7_000, 8_500, "india juliet kilo lima"),
            (10_000, 11_500, "mike november oscar papa"),
            (13_000, 14_500, "quebec romeo sierra tango"),
            (16_000, 17_500, "uniform victor whiskey xray"),
        ];

        assert_ass_and_srt_do_not_pair(dir.path(), ffmpeg.as_os_str(), &dialogue);
        assert_different_phases_do_not_pair(dir.path(), ffmpeg.as_os_str());
        assert_stage3_unpairs_broken_subset(dir.path(), ffmpeg.as_os_str(), &dialogue);
        assert_stage3_keeps_valid_subset(dir.path(), ffmpeg.as_os_str(), &dialogue);
    }

    fn dialogue_entries(
        dialogue: &[(i64, i64, &str)],
        style: &str,
        start_id: usize,
    ) -> Vec<(i64, u64, String)> {
        dialogue
            .iter()
            .enumerate()
            .map(|(i, &(s, e, text))| {
                (
                    s,
                    u64::try_from(e - s).unwrap(),
                    format!("{},0,{style},,0,0,0,,{text}", start_id + i),
                )
            })
            .collect()
    }

    fn write_ass_pair_mkv(
        path: &Path,
        audio: TrackDef<'_>,
        pri: TrackDef<'_>,
        sub: TrackDef<'_>,
        pri_entries: &[(i64, u64, String)],
        sub_entries: &[(i64, u64, String)],
    ) {
        let mut cues = Vec::with_capacity(pri_entries.len() + sub_entries.len());
        for (s, dur, p) in pri_entries {
            cues.push(cue_def(pri.number, *s, *dur, p));
        }
        for (s, dur, p) in sub_entries {
            cues.push(cue_def(sub.number, *s, *dur, p));
        }
        std::fs::write(path, build_synthetic_mkv(&[audio, pri, sub], &cues)).unwrap();
    }

    #[test]
    fn stage3_runs_on_unpaired_subset_carrying_its_own_secondary_style() {
        let dir = tempfile::tempdir().unwrap();
        let ffmpeg = stub_ffmpeg(dir.path());
        let dialogue = [
            (1_000_i64, 2_500_i64, "alpha bravo charlie delta"),
            (4_000, 5_500, "echo foxtrot golf hotel"),
            (7_000, 8_500, "india juliet kilo lima"),
            (10_000, 11_500, "mike november oscar papa"),
            (13_000, 14_500, "quebec romeo sierra tango"),
            (16_000, 17_500, "uniform victor whiskey xray"),
            (19_000, 20_500, "yankee zulu amber coral"),
            (22_000, 23_500, "delta epsilon zeta eta"),
        ];

        let mut eng_audio = track_def(1, crate::mkv::TRACK_TYPE_AUDIO, "A_FLAC", "eng", "English");
        eng_audio.default = true;
        let mut ass_sdh = track_def(
            2,
            crate::mkv::TRACK_TYPE_SUBTITLE,
            "S_TEXT/ASS",
            "eng",
            "ASS SDH",
        );
        ass_sdh.hearing_impaired = true;
        let ass_plain = track_def(
            3,
            crate::mkv::TRACK_TYPE_SUBTITLE,
            "S_TEXT/ASS",
            "eng",
            "ASS Plain",
        );

        let mut sdh_entries = dialogue_entries(&dialogue, "Default", 0);
        for i in 0..4 {
            sdh_entries.push((
                52_000 + i * 2_000,
                1_000,
                format!("{},0,Default,,0,0,0,,[sigh]", 20 + i),
            ));
        }

        let mut plain_entries = dialogue_entries(&dialogue[..6], "Default", 0);
        // Shifted 500 ms so it breaks subset time matching once Chalkboard is dropped from primary.
        plain_entries.push((
            dialogue[6].0 + 500,
            1_500,
            format!("6,0,Default,,0,0,0,,{}", dialogue[6].2),
        ));

        // 5 matching-time cues in `SubPoster` (absent from primary) vs `Chalkboard` in primary:
        // before Stage 3, 11/12 plain cues match primary timestamps; after primary drops Chalkboard,
        // plain unpairs (6/12) and Stage 3 must drop `SubPoster` during independent placement.
        for i in 0..5 {
            let s = 30_000 + i * 2_000;
            sdh_entries.push((
                s,
                1_000,
                format!("{},0,Chalkboard,,0,0,0,,chalkboard diagram label", 10 + i),
            ));
            plain_entries.push((
                s,
                1_000,
                format!("{},0,SubPoster,,0,0,0,,wall poster text", 10 + i),
            ));
        }

        let mkv_path = dir.path().join("stage3-unpaired-sub-style.mkv");
        write_ass_pair_mkv(
            &mkv_path,
            eng_audio,
            ass_sdh,
            ass_plain,
            &sdh_entries,
            &plain_entries,
        );

        let provider = CountingProvider::new(make_asr_shift(&dialogue, 400));
        let report = analyze_file(
            &mkv_path,
            &[],
            ffmpeg.as_os_str(),
            &provider,
            &PlaceConfig::default(),
        )
        .unwrap();
        assert_eq!(provider.call_count(), 1);
        assert!(report.notes.is_empty(), "{:?}", report.notes);
        assert_eq!(report.tracks.len(), 2);
        assert_eq!(report.tracks[0].paired_tracks, []);
        assert_eq!(report.tracks[0].untouched_blocks, 5);
        assert_eq!(report.tracks[1].paired_tracks, []);
        assert_eq!(report.tracks[1].untouched_blocks, 5);
        let PlaceOutcome::Retimed(sub_plan) = &report.tracks[1].outcome else {
            panic!(
                "expected Retimed on unpaired subset, got {:?}",
                report.tracks[1].outcome
            );
        };
        assert_eq!(sub_plan.cues.len(), 7);
    }

    fn assert_stage3_unpairs_cardinality_inversion(
        dir: &Path,
        ffmpeg: &OsStr,
        dialogue: &[(i64, i64, &str)],
        eng_audio: TrackDef<'_>,
    ) {
        let mut ass_sdh = track_def(
            2,
            crate::mkv::TRACK_TYPE_SUBTITLE,
            "S_TEXT/ASS",
            "eng",
            "ASS SDH",
        );
        ass_sdh.hearing_impaired = true;
        let ass_plain = track_def(
            3,
            crate::mkv::TRACK_TYPE_SUBTITLE,
            "S_TEXT/ASS",
            "eng",
            "ASS Plain",
        );

        let mut sdh_entries = dialogue_entries(dialogue, "Default", 0);
        for i in 0..6 {
            sdh_entries.push((
                200_000 + i * 2_000,
                1_000,
                format!("{},0,Chalkboard,,0,0,0,,chalkboard diagram label", 100 + i),
            ));
        }

        let mut plain_entries = dialogue_entries(dialogue, "Default", 0);
        for i in 0..5 {
            plain_entries.push((
                250_000 + i * 2_000,
                1_000,
                format!("{},0,SubPoster,,0,0,0,,wall poster text", 100 + i),
            ));
        }

        let mkv_path = dir.join("stage3-shrink-cardinality.mkv");
        write_ass_pair_mkv(
            &mkv_path,
            eng_audio,
            ass_sdh,
            ass_plain,
            &sdh_entries,
            &plain_entries,
        );

        let provider = CountingProvider::new(make_asr_shift(dialogue, 400));
        let report =
            analyze_file(&mkv_path, &[], ffmpeg, &provider, &PlaceConfig::default()).unwrap();
        assert_eq!(provider.call_count(), 1);
        assert!(report.notes.is_empty(), "{:?}", report.notes);
        assert_eq!(report.tracks.len(), 2);
        assert_eq!(report.tracks[0].paired_tracks, []);
        assert_eq!(report.tracks[0].untouched_blocks, 6);
        assert_eq!(report.tracks[1].paired_tracks, []);
        assert_eq!(report.tracks[1].untouched_blocks, 5);
        let PlaceOutcome::Retimed(sub_plan) = &report.tracks[1].outcome else {
            panic!(
                "expected Retimed on unpaired subset, got {:?}",
                report.tracks[1].outcome
            );
        };
        assert_eq!(sub_plan.cues.len(), 45);
    }

    fn assert_stage3_unpairs_equal_sdh_reversal(
        dir: &Path,
        ffmpeg: &OsStr,
        short_dialogue: &[(i64, i64, &str)],
        eng_audio: TrackDef<'_>,
    ) {
        let mut plain_primary = track_def(
            2,
            crate::mkv::TRACK_TYPE_SUBTITLE,
            "S_TEXT/ASS",
            "eng",
            "ASS Plain",
        );
        plain_primary.default = true;
        let mut sdh_subset = track_def(
            3,
            crate::mkv::TRACK_TYPE_SUBTITLE,
            "S_TEXT/ASS",
            "eng",
            "ASS SDH",
        );
        sdh_subset.hearing_impaired = true;

        let mut pri_entries = dialogue_entries(short_dialogue, "Default", 0);
        let sub_entries = pri_entries.clone();
        for i in 0..5 {
            pri_entries.push((
                50_000 + i * 2_000,
                1_000,
                format!("{},0,Chalkboard,,0,0,0,,chalkboard diagram label", 20 + i),
            ));
        }

        let eq_mkv = dir.join("stage3-equal-sdh-reversal.mkv");
        write_ass_pair_mkv(
            &eq_mkv,
            eng_audio,
            plain_primary,
            sdh_subset,
            &pri_entries,
            &sub_entries,
        );
        let eq_provider = CountingProvider::new(make_asr_shift(short_dialogue, 400));
        let eq_report =
            analyze_file(&eq_mkv, &[], ffmpeg, &eq_provider, &PlaceConfig::default()).unwrap();
        assert_eq!(eq_report.tracks.len(), 2);
        assert_eq!(eq_report.tracks[0].paired_tracks, []);
        assert_eq!(eq_report.tracks[1].paired_tracks, []);
    }

    #[test]
    fn stage3_unpairs_when_primary_shrinks_below_subset_len_and_runs_stage3_on_subset() {
        let dir = tempfile::tempdir().unwrap();
        let ffmpeg = stub_ffmpeg(dir.path());
        let mut owned_lines = Vec::with_capacity(45);
        for i in 0..45_usize {
            let a = char::from(b'a' + u8::try_from(i / 26).unwrap());
            let b = char::from(b'a' + u8::try_from(i % 26).unwrap());
            owned_lines.push((
                1_000 + i64::try_from(i).unwrap() * 3_000,
                2_500 + i64::try_from(i).unwrap() * 3_000,
                format!("cue{a}{b} bravo charlie delta"),
            ));
        }
        let dialogue: Vec<(i64, i64, &str)> = owned_lines
            .iter()
            .map(|(s, e, text)| (*s, *e, text.as_str()))
            .collect();
        let mut eng_audio = track_def(1, crate::mkv::TRACK_TYPE_AUDIO, "A_FLAC", "eng", "English");
        eng_audio.default = true;

        assert_stage3_unpairs_cardinality_inversion(
            dir.path(),
            ffmpeg.as_os_str(),
            &dialogue,
            eng_audio,
        );
        assert_stage3_unpairs_equal_sdh_reversal(
            dir.path(),
            ffmpeg.as_os_str(),
            &dialogue[..10],
            eng_audio,
        );
    }

    #[test]
    fn analyze_and_check_file_retime_ssa_track_uses_centiseconds_and_ssa_kind() {
        let dir = tempfile::tempdir().unwrap();
        let dialogue = [
            (1_000_i64, 2_500_i64, "alpha bravo charlie delta"),
            (4_000, 5_500, "echo foxtrot golf hotel"),
            (7_000, 8_500, "india juliet kilo lima"),
            (10_000, 11_500, "mike november oscar papa"),
            (13_000, 14_500, "quebec romeo sierra tango"),
            (16_000, 17_500, "uniform victor whiskey xray"),
        ];

        let mut eng_audio = track_def(1, crate::mkv::TRACK_TYPE_AUDIO, "A_FLAC", "eng", "English");
        eng_audio.default = true;
        let mut eng_ssa = track_def(
            2,
            crate::mkv::TRACK_TYPE_SUBTITLE,
            "S_TEXT/SSA",
            "eng",
            "English SSA",
        );
        eng_ssa.default = true;

        let mut entries = vec![(
            500_i64,
            100_u64,
            "0,0,Default,,0,0,0,,{\\i1}Wait!".to_owned(),
        )];
        entries.extend(dialogue_entries(&dialogue, "Default", 1));
        entries.push((
            18_000,
            2_000,
            "7,0,OP1,,0,0,0,,Opening lyric line".to_owned(),
        ));
        let cues: Vec<_> = entries
            .iter()
            .map(|(s, dur, payload)| cue_def(2, *s, *dur, payload))
            .collect();

        let mkv_path = dir.path().join("sample-ssa.mkv");
        std::fs::write(&mkv_path, build_synthetic_mkv(&[eng_audio, eng_ssa], &cues)).unwrap();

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

        assert!(report.notes.is_empty(), "{:?}", report.notes);
        assert_eq!(report.tracks.len(), 1);
        let tr = &report.tracks[0];
        assert_eq!(tr.kind, Kind::Ssa);
        assert_eq!(tr.untouched_blocks, 1);
        let PlaceOutcome::Retimed(plan) = &tr.outcome else {
            panic!("expected Retimed, got {:?}", tr.outcome);
        };
        assert_eq!(plan.cues.len(), 7);
        assert!(
            plan.cues
                .iter()
                .all(|cue| cue.new_start_ms % 10 == 0 && cue.new_end_ms % 10 == 0)
        );

        let verbose = render("sample-ssa.mkv", &report, true);
        assert!(
            verbose.contains("cue #1  0:00:00.50–0:00:00.60 → 0:00:00.90–0:00:01.00"),
            "{verbose}"
        );
        assert!(!verbose.contains("0:00:00.500"), "{verbose}");

        let (r, layout) = mkv::open(&mkv_path).unwrap();
        let cancel = AtomicBool::new(false);
        let (findings, notes) = check_file(
            &mkv_path,
            &r,
            &layout,
            &["eng".into()],
            ffmpeg.as_os_str(),
            &provider,
            &PlaceConfig::default(),
            &cancel,
        )
        .unwrap()
        .expect("uncancelled");
        assert!(notes.is_empty(), "{notes:?}");
        assert_eq!(findings.len(), 1);
        let fix = findings[0].retime.as_deref().expect("retime fix");
        assert_eq!(fix.kind, RetimeTrackKind::Ssa);
        assert_eq!(fix.untouched_blocks, 1);
        assert_eq!(fix.cues.len(), 7);
    }
}
