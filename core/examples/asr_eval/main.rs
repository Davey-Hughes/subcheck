//! Offline ASR retiming evaluation harness: speech-band onset energy and two-model stability.

mod cache;
mod energy;
mod stability;

use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use subcheck_core::asr::PlaceConfig;
use subcheck_core::asr::audio::track_iso639_1;
use subcheck_core::asr::place::{PlaceOutcome, PlacementClass};
use subcheck_core::asr::provider::{self, AsrProvider};
use subcheck_core::asr::run::{self, FileRetimeReport, TrackNote, TrackRetimeReport};
use subcheck_core::audio::decode;
use subcheck_core::group;
use subcheck_core::mkv::{self, TRACK_TYPE_AUDIO, Track};
use subcheck_core::scan::{file_stamp, mkv_files};
use subcheck_core::settings::{AsrBackend, AsrSettings, Settings};

use crate::cache::{FileFingerprint, RecordingCachingProvider};
use crate::energy::{EnergyEnvelope, EnergyPool, EnergyStats, before_after_pools};
use crate::stability::{HeldOutBuckets, StabilityAccumulator, StabilitySummary};

const TOP_DISAGREEMENTS: usize = 20;

const USAGE: &str = "\
usage: asr_eval [OPTIONS] <paths...>

Evaluate ASR per-line retiming across MKV files or directories.

Options:
  --lang <LANG>                Filter subtitle tracks by ISO 639-2 code (repeatable)
  --compare-model <PATH>       Compare primary Whisper model against another GGML model
  --compare-config <TOML>      Compare primary [asr] against another config.toml
  --cache <DIR>                Cache AsrOutput JSON per (file, lang, provider)
  --lead-ms <N>                Override [asr].lead_ms (0..=500)
  --min-match-percent <N>      Override [asr].min_match_percent (1..=100)
  --ffmpeg <PATH>              Override ffmpeg executable
  -v, --verbose                Print top 20 per-cue disagreements when comparing
  -h, --help                   Show this help message";

#[derive(Debug, PartialEq, Eq)]
struct Args {
    langs: Vec<String>,
    compare_model: Option<PathBuf>,
    compare_config: Option<PathBuf>,
    cache_dir: Option<PathBuf>,
    lead_ms: Option<i64>,
    min_match_percent: Option<u8>,
    ffmpeg: Option<PathBuf>,
    verbose: bool,
    paths: Vec<PathBuf>,
}

#[derive(Debug, PartialEq, Eq)]
enum ParsedArgs {
    Help,
    Run(Args),
}

struct EnergyRow {
    episode: String,
    track_name: String,
    before: Option<EnergyStats>,
    after: Option<EnergyStats>,
}

struct StatusNote {
    episode: String,
    track_name: String,
    status: String,
}

struct EvalCollector {
    energy_rows: Vec<EnergyRow>,
    total_before: EnergyPool,
    total_after: EnergyPool,
    status_notes: Vec<StatusNote>,
    stability: StabilityAccumulator,
    cache_hits: usize,
    cache_misses: usize,
    failed: bool,
}

impl EvalCollector {
    fn new() -> Self {
        Self {
            energy_rows: Vec::new(),
            total_before: EnergyPool::new(),
            total_after: EnergyPool::new(),
            status_notes: Vec::new(),
            stability: StabilityAccumulator::new(),
            cache_hits: 0,
            cache_misses: 0,
            failed: false,
        }
    }

    fn record_track_notes(&mut self, episode: &str, notes: &[TrackNote]) {
        for note in notes {
            let (track_name, status) = match note {
                TrackNote::UnsupportedFormat { track_name, .. } => (
                    track_name.clone(),
                    "skipped (unsupported subtitle format)".to_string(),
                ),
                TrackNote::NoDialogue { track_name, .. } => (
                    track_name.clone(),
                    "skipped (no retimable dialogue)".to_string(),
                ),
                TrackNote::NoMatchingAudio {
                    track_name,
                    language,
                    ..
                } => (
                    track_name.clone(),
                    format!("skipped (no matching {language} audio)"),
                ),
                TrackNote::ReadFailed {
                    track_name, error, ..
                } => {
                    self.failed = true;
                    (track_name.clone(), format!("failed: {error}"))
                }
            };
            self.status_notes.push(StatusNote {
                episode: episode.to_owned(),
                track_name,
                status,
            });
        }
    }

    fn record_compare_notes(&mut self, episode: &str, notes: &[TrackNote], stderr: &mut dyn Write) {
        for note in notes {
            if let TrackNote::ReadFailed {
                track_name, error, ..
            } = note
            {
                self.failed = true;
                let _ = writeln!(stderr, "error: {episode} {track_name} (compare): {error}");
                self.status_notes.push(StatusNote {
                    episode: episode.to_owned(),
                    track_name: track_name.clone(),
                    status: format!("failed (compare): {error}"),
                });
            }
        }
    }

    fn collect_primary_energy(
        &mut self,
        episode: &str,
        report: &FileRetimeReport,
        audio_langs: &HashMap<usize, Option<String>>,
        envelopes: &HashMap<Option<String>, EnergyEnvelope>,
    ) {
        for track in &report.tracks {
            match &track.outcome {
                PlaceOutcome::Retimed(plan) => {
                    let Some(lang_key) = audio_langs.get(&track.audio_track_id) else {
                        self.status_notes.push(StatusNote {
                            episode: episode.to_owned(),
                            track_name: track.track_name.clone(),
                            status: format!(
                                "missing audio track {} metadata for energy evaluation",
                                track.audio_track_id
                            ),
                        });
                        continue;
                    };
                    let Some(env) = envelopes.get(lang_key) else {
                        self.status_notes.push(StatusNote {
                            episode: episode.to_owned(),
                            track_name: track.track_name.clone(),
                            status: "missing recorded audio envelope for energy evaluation"
                                .to_string(),
                        });
                        continue;
                    };
                    let (before_pool, after_pool) = before_after_pools(env, &plan.cues);
                    self.energy_rows.push(EnergyRow {
                        episode: episode.to_owned(),
                        track_name: track.track_name.clone(),
                        before: before_pool.stats(),
                        after: after_pool.stats(),
                    });
                    self.total_before.extend(&before_pool);
                    self.total_after.extend(&after_pool);
                }
                PlaceOutcome::AlreadyAligned(summary) => {
                    self.status_notes.push(StatusNote {
                        episode: episode.to_owned(),
                        track_name: track.track_name.clone(),
                        status: format!(
                            "already aligned (median {} ms, p90 {} ms)",
                            summary.median_move_ms, summary.p90_move_ms
                        ),
                    });
                }
                PlaceOutcome::Skipped {
                    word_match_pct,
                    matched_words,
                    reason,
                } => {
                    self.status_notes.push(StatusNote {
                        episode: episode.to_owned(),
                        track_name: track.track_name.clone(),
                        status: format!(
                            "skipped ({word_match_pct}% match, {matched_words} words: {reason})"
                        ),
                    });
                }
            }
        }
    }
}

struct EvalReport {
    primary_label: String,
    compare_label: Option<String>,
    energy_rows: Vec<EnergyRow>,
    total_before: Option<EnergyStats>,
    total_after: Option<EnergyStats>,
    status_notes: Vec<StatusNote>,
    stability: Option<StabilitySummary>,
}

fn next_flag_value<'a>(
    flag: &str,
    iter: &mut std::slice::Iter<'a, String>,
) -> Result<&'a str, String> {
    iter.next()
        .map(String::as_str)
        .ok_or_else(|| format!("missing value for {flag}"))
}

fn next_nonempty_flag_value<'a>(
    flag: &str,
    iter: &mut std::slice::Iter<'a, String>,
) -> Result<&'a str, String> {
    let val = next_flag_value(flag, iter)?;
    if val.trim().is_empty() {
        return Err(format!("{flag} cannot be empty"));
    }
    Ok(val)
}

fn parse_args(raw: &[String]) -> Result<ParsedArgs, String> {
    let mut langs = Vec::new();
    let mut compare_model = None;
    let mut compare_config = None;
    let mut cache_dir = None;
    let mut lead_ms = None;
    let mut min_match_percent = None;
    let mut ffmpeg = None;
    let mut verbose = false;
    let mut paths = Vec::new();
    let mut end_of_flags = false;

    let mut iter = raw.iter();
    while let Some(arg) = iter.next() {
        if end_of_flags {
            paths.push(PathBuf::from(arg));
            continue;
        }
        match arg.as_str() {
            "-h" | "--help" => return Ok(ParsedArgs::Help),
            "-v" | "--verbose" => verbose = true,
            "--" => end_of_flags = true,
            "--lang" => {
                let val = next_flag_value("--lang", &mut iter)?.trim();
                if val.is_empty() {
                    return Err("--lang cannot be empty".to_string());
                }
                langs.push(val.to_string());
            }
            "--compare-model" => {
                compare_model = Some(PathBuf::from(next_nonempty_flag_value(
                    "--compare-model",
                    &mut iter,
                )?));
            }
            "--compare-config" => {
                compare_config = Some(PathBuf::from(next_nonempty_flag_value(
                    "--compare-config",
                    &mut iter,
                )?));
            }
            "--cache" => {
                cache_dir = Some(PathBuf::from(next_nonempty_flag_value(
                    "--cache", &mut iter,
                )?));
            }
            "--lead-ms" => {
                let val = next_flag_value("--lead-ms", &mut iter)?;
                let parsed: i64 = val
                    .parse()
                    .map_err(|_| format!("invalid --lead-ms {val:?}: expected integer 0..=500"))?;
                if !(0..=500).contains(&parsed) {
                    return Err(format!("--lead-ms must be between 0 and 500, got {parsed}"));
                }
                lead_ms = Some(parsed);
            }
            "--min-match-percent" => {
                let val = next_flag_value("--min-match-percent", &mut iter)?;
                let parsed: u8 = val.parse().map_err(|_| {
                    format!("invalid --min-match-percent {val:?}: expected integer 1..=100")
                })?;
                if !(1..=100).contains(&parsed) {
                    return Err(format!(
                        "--min-match-percent must be between 1 and 100, got {parsed}"
                    ));
                }
                min_match_percent = Some(parsed);
            }
            "--ffmpeg" => {
                ffmpeg = Some(PathBuf::from(next_nonempty_flag_value(
                    "--ffmpeg", &mut iter,
                )?));
            }
            flag if flag.starts_with('-') => {
                return Err(format!("unknown option {flag:?}\n{USAGE}"));
            }
            path => paths.push(PathBuf::from(path)),
        }
    }

    if compare_model.is_some() && compare_config.is_some() {
        return Err("--compare-model and --compare-config cannot be used together".to_string());
    }
    if paths.is_empty() {
        return Err(format!(
            "at least one MKV file or directory is required\n{USAGE}"
        ));
    }

    Ok(ParsedArgs::Run(Args {
        langs,
        compare_model,
        compare_config,
        cache_dir,
        lead_ms,
        min_match_percent,
        ffmpeg,
        verbose,
        paths,
    }))
}

fn build_compare_settings(
    primary: &AsrSettings,
    compare_model: Option<&Path>,
    compare_config: Option<&Path>,
) -> Result<Option<AsrSettings>, String> {
    match (compare_model, compare_config) {
        (Some(_), Some(_)) => {
            Err("--compare-model and --compare-config cannot be used together".to_string())
        }
        (Some(model_path), None) => match &primary.backend {
            AsrBackend::Whisper(entry) => {
                let mut cloned = entry.clone();
                cloned.model = model_path.to_path_buf();
                // Clear primary's dtw_preset so WhisperProvider infers the preset for the replacement model.
                cloned.dtw_preset = None;
                let mut out = primary.clone();
                out.backend = AsrBackend::Whisper(cloned);
                Ok(Some(out))
            }
            AsrBackend::Command(_) | AsrBackend::Server(_) => Err(
                "--compare-model requires a Whisper [asr] primary config; use --compare-config <TOML> instead"
                    .to_string(),
            ),
        },
        (None, Some(cfg_path)) => {
            let text = std::fs::read_to_string(cfg_path)
                .map_err(|err| format!("cannot read {}: {err}", cfg_path.display()))?;
            let settings = Settings::parse(cfg_path, &text)?;
            let asr = settings.asr.ok_or_else(|| {
                format!(
                    "{}: [asr] is not configured in comparison config",
                    cfg_path.display()
                )
            })?;
            Ok(Some(asr))
        }
        (None, None) => Ok(None),
    }
}

fn apply_place_overrides(
    base: &AsrSettings,
    lead_ms: Option<i64>,
    min_match_percent: Option<u8>,
) -> PlaceConfig {
    let mut cfg = base.place_config();
    if let Some(lead) = lead_ms {
        cfg.lead_ms = lead;
    }
    if let Some(min_match) = min_match_percent {
        cfg.min_match_percent = min_match;
    }
    cfg
}

fn audio_lang_map(tracks: &[Track]) -> HashMap<usize, Option<String>> {
    tracks
        .iter()
        .filter(|t| t.kind == TRACK_TYPE_AUDIO)
        .map(|t| (t.id, track_iso639_1(t)))
        .collect()
}

fn episode_label(path: &Path) -> String {
    path.file_name().map_or_else(
        || path.display().to_string(),
        |n| n.to_string_lossy().into_owned(),
    )
}

fn build_fingerprint(path: &Path, episode: &str) -> Result<FileFingerprint, String> {
    let (byte_len, mtime) = file_stamp(path).map_err(|err| format!("{}: {err}", path.display()))?;
    Ok(FileFingerprint {
        file_name: episode.to_owned(),
        byte_len,
        mtime_secs: mtime.as_second(),
    })
}

struct EvalContext<'a> {
    args: &'a Args,
    ffmpeg: &'a std::ffi::OsStr,
    place_cfg: &'a PlaceConfig,
    primary_provider: &'a dyn AsrProvider,
    compare_provider: Option<&'a dyn AsrProvider>,
}

fn evaluate_file(
    path: &Path,
    ctx: &EvalContext<'_>,
    acc: &mut EvalCollector,
    stderr: &mut dyn Write,
) -> Result<(), String> {
    let episode = episode_label(path);
    let fp = build_fingerprint(path, &episode)?;
    let (_reader, layout) = mkv::open(path).map_err(|err| format!("{}: {err}", path.display()))?;
    let audio_langs = audio_lang_map(&layout.tracks);

    let primary_wrapped = RecordingCachingProvider::new(
        ctx.primary_provider,
        ctx.args.cache_dir.as_deref(),
        fp.clone(),
        true,
    );
    let primary_report = run::analyze_file(
        path,
        &ctx.args.langs,
        ctx.ffmpeg,
        &primary_wrapped,
        ctx.place_cfg,
    )?;
    acc.cache_hits += primary_wrapped.cache_hits();
    acc.cache_misses += primary_wrapped.cache_misses();

    if let Some(t) = primary_report.truncated {
        let _ = writeln!(stderr, "{}", t.warning(path));
    }
    acc.record_track_notes(&episode, &primary_report.notes);

    let envelopes = primary_wrapped.take_envelopes();
    acc.collect_primary_energy(&episode, &primary_report, &audio_langs, &envelopes);

    if let Some(cmp_prov) = ctx.compare_provider {
        let cmp_wrapped =
            RecordingCachingProvider::new(cmp_prov, ctx.args.cache_dir.as_deref(), fp, false);
        let cmp_report = run::analyze_file(
            path,
            &ctx.args.langs,
            ctx.ffmpeg,
            &cmp_wrapped,
            ctx.place_cfg,
        )?;
        acc.cache_hits += cmp_wrapped.cache_hits();
        acc.cache_misses += cmp_wrapped.cache_misses();

        acc.record_compare_notes(&episode, &cmp_report.notes, stderr);
        compare_tracks(
            &episode,
            &primary_report.tracks,
            &cmp_report.tracks,
            &mut acc.stability,
            stderr,
        );
    }

    Ok(())
}

fn run_eval(args: &Args) -> Result<bool, String> {
    let settings = Settings::load()?;
    let primary_settings = settings.asr.as_ref().ok_or_else(|| {
        format!(
            "{}: [asr] is not configured; add an [asr] table to run asr_eval",
            settings.path.display()
        )
    })?;
    let compare_settings = build_compare_settings(
        primary_settings,
        args.compare_model.as_deref(),
        args.compare_config.as_deref(),
    )?;

    let ffmpeg_path = args
        .ffmpeg
        .clone()
        .or_else(|| primary_settings.ffmpeg.clone())
        .unwrap_or_else(|| PathBuf::from("ffmpeg"));
    let ffmpeg = ffmpeg_path.as_os_str();
    decode::check(ffmpeg)?;

    let primary_provider = provider::from_settings(primary_settings)?;
    primary_provider.ready()?;
    let compare_provider: Option<(String, Box<dyn AsrProvider>)> = match &compare_settings {
        Some(cfg) => {
            let prov = provider::from_settings(cfg)?;
            prov.ready()?;
            Some((cfg.backend_label(), prov))
        }
        None => None,
    };

    let (files, warnings) =
        mkv_files(&args.paths).map_err(|err| format!("failed to scan paths: {err}"))?;
    for w in &warnings {
        eprintln!("warning: {w}");
    }
    if files.is_empty() {
        return Err("no MKV files found".to_string());
    }

    let place_cfg = apply_place_overrides(primary_settings, args.lead_ms, args.min_match_percent);
    let ctx = EvalContext {
        args,
        ffmpeg,
        place_cfg: &place_cfg,
        primary_provider: primary_provider.as_ref(),
        compare_provider: compare_provider.as_ref().map(|(_, p)| p.as_ref()),
    };

    let mut acc = EvalCollector::new();
    let mut stderr = io::stderr().lock();
    for (idx, path) in files.iter().enumerate() {
        let episode = episode_label(path);
        let _ = writeln!(stderr, "[{}/{}] {episode}", idx + 1, files.len());
        evaluate_file(path, &ctx, &mut acc, &mut stderr)?;
    }

    if args.cache_dir.is_some() {
        let _ = writeln!(
            stderr,
            "cache: {} hits, {} misses",
            acc.cache_hits, acc.cache_misses
        );
    }

    let eval_report = EvalReport {
        primary_label: primary_settings.backend_label(),
        compare_label: compare_provider.as_ref().map(|(label, _)| label.clone()),
        energy_rows: acc.energy_rows,
        total_before: acc.total_before.stats(),
        total_after: acc.total_after.stats(),
        status_notes: acc.status_notes,
        stability: compare_provider
            .as_ref()
            .map(|_| acc.stability.summarize(TOP_DISAGREEMENTS)),
    };

    let rendered = render_report(&eval_report, args.verbose);
    write_report(&mut io::stdout().lock(), &rendered)?;

    Ok(acc.failed)
}

fn write_report(out: &mut dyn Write, report: &str) -> Result<(), String> {
    match out.write_all(report.as_bytes()).and_then(|()| out.flush()) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::BrokenPipe => Ok(()),
        Err(err) => Err(format!("failed to write report: {err}")),
    }
}

fn outcome_label(outcome: &PlaceOutcome) -> &'static str {
    match outcome {
        PlaceOutcome::Retimed(_) => "retimed",
        PlaceOutcome::AlreadyAligned(_) => "already aligned",
        PlaceOutcome::Skipped { .. } => "skipped",
    }
}

fn compare_tracks(
    episode: &str,
    primary_tracks: &[TrackRetimeReport],
    compare_tracks: &[TrackRetimeReport],
    stability: &mut StabilityAccumulator,
    stderr: &mut dyn Write,
) {
    let mut by_id: BTreeMap<usize, (Option<&TrackRetimeReport>, Option<&TrackRetimeReport>)> =
        BTreeMap::new();
    for track in primary_tracks {
        by_id.entry(track.track_id).or_default().0 = Some(track);
    }
    for track in compare_tracks {
        by_id.entry(track.track_id).or_default().1 = Some(track);
    }

    for (track_id, pair) in by_id {
        match pair {
            (Some(p), Some(c)) => match (&p.outcome, &c.outcome) {
                (PlaceOutcome::Retimed(p_plan), PlaceOutcome::Retimed(c_plan)) => {
                    let matched = stability.add_track(episode, &p.track_name, p_plan, c_plan);
                    if matched == 0 {
                        let _ = writeln!(
                            stderr,
                            "note: {episode} track {track_id} ({}): retimed by both models with 0 overlapping cue indices",
                            p.track_name
                        );
                    }
                }
                (PlaceOutcome::Retimed(_), other) => {
                    let _ = writeln!(
                        stderr,
                        "note: {episode} track {track_id} ({}): retimed by primary only (compare: {})",
                        p.track_name,
                        outcome_label(other)
                    );
                }
                (other, PlaceOutcome::Retimed(_)) => {
                    let _ = writeln!(
                        stderr,
                        "note: {episode} track {track_id} ({}): retimed by compare only (primary: {})",
                        c.track_name,
                        outcome_label(other)
                    );
                }
                _ => {}
            },
            (Some(p), None) if matches!(p.outcome, PlaceOutcome::Retimed(_)) => {
                let _ = writeln!(
                    stderr,
                    "note: {episode} track {track_id} ({}): retimed by primary only (absent from compare report)",
                    p.track_name
                );
            }
            (None, Some(c)) if matches!(c.outcome, PlaceOutcome::Retimed(_)) => {
                let _ = writeln!(
                    stderr,
                    "note: {episode} track {track_id} ({}): retimed by compare only (absent from primary report)",
                    c.track_name
                );
            }
            _ => {}
        }
    }
}

fn fmt_cues(before: Option<EnergyStats>, after: Option<EnergyStats>) -> String {
    match (before.map(|s| s.cue_count), after.map(|s| s.cue_count)) {
        (Some(b), Some(a)) if b == a => b.to_string(),
        (Some(b), Some(a)) => format!("{b}/{a}"),
        (Some(b), None) => format!("{b}/-"),
        (None, Some(a)) => format!("-/{a}"),
        (None, None) => "-".to_string(),
    }
}

fn fmt_ms_pair(before: Option<f64>, after: Option<f64>, signed: bool) -> String {
    let fmt_val = |v: Option<f64>| match v {
        Some(n) if signed => format!("{n:+.1}"),
        Some(n) => format!("{n:.1}"),
        None => "-".to_string(),
    };
    format!("{} -> {} ms", fmt_val(before), fmt_val(after))
}

fn fmt_slope_pair(before: Option<f64>, after: Option<f64>) -> String {
    let fmt_val = |v: Option<f64>| match v {
        Some(n) => format!("{n:.3}"),
        None => "-".to_string(),
    };
    format!("{} -> {}", fmt_val(before), fmt_val(after))
}

fn render_aligned_table(
    out: &mut String,
    headers: &[&str],
    rows: &[Vec<String>],
    right_from: usize,
) {
    let mut widths: Vec<usize> = headers.iter().map(|h| h.chars().count()).collect();
    for row in rows {
        for (width, cell) in widths.iter_mut().zip(row) {
            *width = (*width).max(cell.chars().count());
        }
    }

    let write_line = |out: &mut String, cells: &[String]| {
        let padded: Vec<String> = cells
            .iter()
            .zip(&widths)
            .enumerate()
            .map(|(idx, (cell, &width))| {
                if idx < right_from {
                    format!("{cell:<width$}")
                } else {
                    format!("{cell:>width$}")
                }
            })
            .collect();
        out.push_str(padded.join("  ").trim_end());
        out.push('\n');
    };

    let header_cells: Vec<String> = headers.iter().map(|h| (*h).to_string()).collect();
    write_line(out, &header_cells);
    for row in rows {
        write_line(out, row);
    }
}

fn energy_cells(
    episode: &str,
    track_name: &str,
    before: Option<EnergyStats>,
    after: Option<EnergyStats>,
) -> Vec<String> {
    vec![
        episode.to_string(),
        track_name.to_string(),
        fmt_cues(before, after),
        fmt_ms_pair(
            before.map(|s| s.half_rise_ms),
            after.map(|s| s.half_rise_ms),
            true,
        ),
        fmt_slope_pair(
            before.map(|s| s.steepest_rise),
            after.map(|s| s.steepest_rise),
        ),
        fmt_ms_pair(before.map(|s| s.iqr_ms), after.map(|s| s.iqr_ms), false),
    ]
}

fn render_energy_section(out: &mut String, report: &EvalReport) {
    let _ = writeln!(
        out,
        "Speech-band onset energy (primary: {})",
        report.primary_label
    );
    if report.energy_rows.is_empty() {
        out.push_str("  (no retimed tracks)\n");
    } else {
        let headers = ["episode", "track", "cues", "half-rise", "slope", "iqr"];
        let mut rows: Vec<Vec<String>> = report
            .energy_rows
            .iter()
            .map(|r| energy_cells(&r.episode, &r.track_name, r.before, r.after))
            .collect();
        if report.energy_rows.len() >= 2 {
            rows.push(energy_cells(
                "TOTAL",
                "",
                report.total_before,
                report.total_after,
            ));
        }
        render_aligned_table(out, &headers, &rows, 2);
    }

    if !report.status_notes.is_empty() {
        out.push_str("\nTrack status notes:\n");
        for note in &report.status_notes {
            let _ = writeln!(
                out,
                "  {}  {}: {}",
                note.episode, note.track_name, note.status
            );
        }
    }
}

fn format_held_out_line(label: &str, buckets: Option<HeldOutBuckets>) -> String {
    match buckets {
        Some(b) => format!(
            "  {label:<6}  <150ms: {:5.1}%   <300ms: {:5.1}%   >500ms: {:5.1}%  ({} cues)",
            b.lt_150ms_pct, b.lt_300ms_pct, b.gt_500ms_pct, b.count
        ),
        None => format!("  {label:<6}  (no matched dialogue cues)"),
    }
}

const fn class_label(class: PlacementClass) -> &'static str {
    match class {
        PlacementClass::VadConfirmed => "VAD-confirmed",
        PlacementClass::WordOnly => "word-only",
        PlacementClass::GapFilled => "gap-filled",
        PlacementClass::Shifted => "shifted",
        PlacementClass::Sound => "sound",
    }
}

fn render_stability_section(
    out: &mut String,
    primary_label: &str,
    compare_label: &str,
    summary: &StabilitySummary,
    verbose: bool,
) {
    let _ = writeln!(
        out,
        "\nTwo-model placement stability ({primary_label} vs {compare_label})"
    );
    let headers = ["class", "count", "<=100ms", ">500ms", "median |dt|"];
    let rows: Vec<Vec<String>> = summary
        .buckets
        .iter()
        .map(|b| {
            vec![
                b.label.to_string(),
                b.count.to_string(),
                format!("{:.1}%", b.within_100ms_pct),
                format!("{:.1}%", b.over_500ms_pct),
                format!("{:.1} ms", b.median_abs_ms),
            ]
        })
        .collect();
    render_aligned_table(out, &headers, &rows, 1);

    out.push_str("\nDialogue held-out vs compare:\n");
    out.push_str(&format_held_out_line("before", summary.before_vs_compare));
    out.push('\n');
    out.push_str(&format_held_out_line("after", summary.after_vs_compare));
    out.push('\n');

    if verbose && !summary.worst.is_empty() {
        let _ = writeln!(out, "\nTop {} disagreements:", summary.worst.len());
        for d in &summary.worst {
            let _ = writeln!(
                out,
                "  {}  {}  #{} [{}]  primary={}ms  compare={}ms  delta={:+}ms  {:?}",
                d.episode,
                d.track_name,
                d.cue_index + 1,
                class_label(d.class),
                d.primary_ms,
                d.compare_ms,
                d.delta_ms,
                d.text_preview
            );
        }
    }
}

fn render_report(report: &EvalReport, verbose: bool) -> String {
    let mut out = String::new();
    render_energy_section(&mut out, report);
    if let (Some(compare_label), Some(summary)) = (&report.compare_label, &report.stability) {
        render_stability_section(
            &mut out,
            &report.primary_label,
            compare_label,
            summary,
            verbose,
        );
    }
    out
}

fn run() -> ExitCode {
    let raw: Vec<String> = std::env::args().skip(1).collect();
    let args = match parse_args(&raw) {
        Ok(ParsedArgs::Help) => {
            println!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        Ok(ParsedArgs::Run(args)) => args,
        Err(msg) => {
            eprintln!("asr_eval: {msg}");
            return ExitCode::from(2);
        }
    };

    match run_eval(&args) {
        Ok(false) => ExitCode::SUCCESS,
        Ok(true) => ExitCode::FAILURE,
        Err(err) => {
            eprintln!("asr_eval: {err}");
            ExitCode::FAILURE
        }
    }
}

fn main() -> ExitCode {
    let code = run();
    // Let any signal-terminated child group exit cleanly before returning a process code.
    group::finish();
    code
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::path::{Path, PathBuf};
    use std::time::Duration;

    use subcheck_core::asr::AsrOutput;
    use subcheck_core::asr::audio::DecodedAudio;
    use subcheck_core::asr::place::{PlacePlan, PlaceSummary, PlacedCue, PlacementClass};
    use subcheck_core::asr::provider::AsrProvider;
    use subcheck_core::mkv::{self, Flags, TRACK_TYPE_AUDIO, TRACK_TYPE_SUBTITLE, Track};
    use subcheck_core::settings::{
        AsrBackend, AsrSettings, CommandAsrEntry, KeySource, ServerAsrEntry, WhisperAsrEntry,
    };
    use subcheck_core::test_support::fixture;

    use super::*;
    use crate::cache::{FileFingerprint, RecordingCachingProvider};
    use crate::energy::EnergyStats;
    use crate::stability::StabilityAccumulator;

    fn strings(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| (*s).to_string()).collect()
    }

    #[test]
    fn parse_args_accepts_all_flags_and_paths() {
        let raw = strings(&[
            "--lang",
            "eng",
            "--lang",
            "jpn",
            "--compare-model",
            "/models/ggml-large-v3.bin",
            "--cache",
            "/tmp/asr-cache",
            "--lead-ms",
            "120",
            "--min-match-percent",
            "85",
            "--ffmpeg",
            "/usr/local/bin/ffmpeg",
            "-v",
            "ep01.mkv",
            "episodes/",
        ]);

        let ParsedArgs::Run(args) = parse_args(&raw).expect("valid args") else {
            panic!("expected Run, got Help");
        };
        assert_eq!(args.langs, vec!["eng", "jpn"]);
        assert_eq!(
            args.compare_model,
            Some(PathBuf::from("/models/ggml-large-v3.bin"))
        );
        assert_eq!(args.compare_config, None);
        assert_eq!(args.cache_dir, Some(PathBuf::from("/tmp/asr-cache")));
        assert_eq!(args.lead_ms, Some(120));
        assert_eq!(args.min_match_percent, Some(85));
        assert_eq!(args.ffmpeg, Some(PathBuf::from("/usr/local/bin/ffmpeg")));
        assert!(args.verbose);
        assert_eq!(
            args.paths,
            vec![PathBuf::from("ep01.mkv"), PathBuf::from("episodes/")]
        );

        let with_cfg = strings(&[
            "--verbose",
            "--compare-config",
            "/etc/subcheck/compare.toml",
            "ep02.mkv",
        ]);
        let ParsedArgs::Run(cfg_args) = parse_args(&with_cfg).expect("valid config args") else {
            panic!("expected Run, got Help");
        };
        assert!(cfg_args.verbose);
        assert_eq!(cfg_args.compare_model, None);
        assert_eq!(
            cfg_args.compare_config,
            Some(PathBuf::from("/etc/subcheck/compare.toml"))
        );

        assert!(matches!(
            parse_args(&strings(&["--help"])),
            Ok(ParsedArgs::Help)
        ));
        assert!(matches!(
            parse_args(&strings(&["-h"])),
            Ok(ParsedArgs::Help)
        ));
    }

    #[test]
    fn parse_args_rejects_invalid_combinations_and_bounds() {
        let cases = [
            vec![
                "--compare-model",
                "/a.bin",
                "--compare-config",
                "/b.toml",
                "ep.mkv",
            ],
            vec!["--verbose"],
            vec!["--lead-ms", "501", "ep.mkv"],
            vec!["--lead-ms", "-1", "ep.mkv"],
            vec!["--min-match-percent", "0", "ep.mkv"],
            vec!["--min-match-percent", "101", "ep.mkv"],
            vec!["--bogus", "ep.mkv"],
            vec!["--lang"],
            vec!["--compare-model"],
            vec!["--compare-config"],
            vec!["--cache"],
            vec!["--lead-ms"],
            vec!["--min-match-percent"],
            vec!["--ffmpeg"],
            vec!["--lang", "", "ep.mkv"],
            vec!["--lang", "   ", "ep.mkv"],
            vec!["--cache", "", "ep.mkv"],
            vec!["--cache", "   ", "ep.mkv"],
            vec!["--compare-model", "", "ep.mkv"],
            vec!["--compare-model", "   ", "ep.mkv"],
            vec!["--compare-config", "", "ep.mkv"],
            vec!["--compare-config", "   ", "ep.mkv"],
            vec!["--ffmpeg", "", "ep.mkv"],
            vec!["--ffmpeg", "   ", "ep.mkv"],
        ];

        for case in cases {
            let err = parse_args(&strings(&case)).expect_err(&format!("expected Err for {case:?}"));
            assert_ne!(err, "");
        }
    }

    #[test]
    fn build_compare_settings_clones_whisper_and_clears_dtw_preset() {
        let primary_whisper = AsrSettings {
            enabled: true,
            backend: AsrBackend::Whisper(WhisperAsrEntry {
                model: PathBuf::from("/models/ggml-small.en.bin"),
                vad_model: Some(PathBuf::from("/models/silero.bin")),
                threads: Some(6),
                dtw_preset: Some("small.en".to_string()),
                use_gpu: Some(false),
                gpu_device: Some(1),
            }),
            lead_ms: Some(150),
            min_match_percent: Some(80),
            ffmpeg: None,
        };

        let cmp = build_compare_settings(
            &primary_whisper,
            Some(Path::new("/models/ggml-small-q5_1.bin")),
            None,
        )
        .expect("whisper compare-model succeeds")
        .expect("compare settings present");

        match &cmp.backend {
            AsrBackend::Whisper(entry) => {
                assert_eq!(entry.model, PathBuf::from("/models/ggml-small-q5_1.bin"));
                assert_eq!(entry.dtw_preset, None);
                assert_eq!(entry.vad_model, Some(PathBuf::from("/models/silero.bin")));
                assert_eq!(entry.threads, Some(6));
                assert_eq!(entry.use_gpu, Some(false));
                assert_eq!(entry.gpu_device, Some(1));
            }
            other => panic!("expected Whisper backend, got {other:?}"),
        }

        let cmd_settings = AsrSettings {
            enabled: true,
            backend: AsrBackend::Command(CommandAsrEntry {
                command: "asr-cli".to_string(),
                vad_model: None,
                vad_command: None,
            }),
            lead_ms: None,
            min_match_percent: None,
            ffmpeg: None,
        };
        let err = build_compare_settings(&cmd_settings, Some(Path::new("/m.bin")), None)
            .expect_err("command backend must reject --compare-model");
        assert!(err.contains("--compare-config"), "{err}");

        let srv_settings = AsrSettings {
            enabled: true,
            backend: AsrBackend::Server(ServerAsrEntry {
                url: "http://127.0.0.1:8000/v1".to_string(),
                model: "whisper-1".to_string(),
                key: KeySource::None,
                vad_model: None,
                vad_command: None,
                timeout: Some(Duration::from_secs(30)),
            }),
            lead_ms: None,
            min_match_percent: None,
            ffmpeg: None,
        };
        let err = build_compare_settings(&srv_settings, Some(Path::new("/m.bin")), None)
            .expect_err("server backend must reject --compare-model");
        assert!(err.contains("--compare-config"), "{err}");

        let dir = tempfile::tempdir().unwrap();
        let cfg_path = dir.path().join("compare.toml");
        std::fs::write(&cfg_path, "[asr]\ncommand = \"compare-asr\"\n").unwrap();
        let from_cfg = build_compare_settings(&cmd_settings, None, Some(&cfg_path))
            .expect("compare-config succeeds")
            .expect("compare settings present");
        assert_eq!(from_cfg.backend_label(), "cmd:compare-asr");
    }

    #[test]
    fn build_compare_settings_errors_on_missing_compare_config() {
        let primary = AsrSettings {
            enabled: true,
            backend: AsrBackend::Command(CommandAsrEntry {
                command: "asr-cli".to_string(),
                vad_model: None,
                vad_command: None,
            }),
            lead_ms: None,
            min_match_percent: None,
            ffmpeg: None,
        };
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("does-not-exist.toml");
        let err = build_compare_settings(&primary, None, Some(&missing))
            .expect_err("missing compare-config must error");
        assert!(err.contains("cannot read"), "{err}");
        let missing_str = missing.display().to_string();
        assert!(err.contains(&missing_str), "{err}");
    }

    #[test]
    fn apply_place_overrides_updates_lead_and_min_match() {
        let base = AsrSettings {
            enabled: true,
            backend: AsrBackend::Command(CommandAsrEntry {
                command: "asr-cli".to_string(),
                vad_model: None,
                vad_command: None,
            }),
            lead_ms: Some(140),
            min_match_percent: Some(75),
            ffmpeg: None,
        };

        let untouched = apply_place_overrides(&base, None, None);
        assert_eq!(untouched.lead_ms, 140);
        assert_eq!(untouched.min_match_percent, 75);

        let overridden = apply_place_overrides(&base, Some(110), Some(90));
        assert_eq!(overridden.lead_ms, 110);
        assert_eq!(overridden.min_match_percent, 90);
    }

    fn sample_summary() -> PlaceSummary {
        PlaceSummary {
            total_cues: 2,
            total_words: 4,
            matched_words: 4,
            word_match_pct: 100,
            has_vad: true,
            median_move_ms: 100,
            p90_move_ms: 200,
            max_move_ms: 200,
            vad_confirmed: 1,
            word_only: 1,
            gap_filled: 0,
            shifted: 0,
            sound: 0,
            flagged: 0,
        }
    }

    fn sample_cue(
        index: usize,
        class: PlacementClass,
        old_start_ms: i64,
        new_start_ms: i64,
        text: &str,
    ) -> PlacedCue {
        PlacedCue {
            index,
            old_start_ms,
            old_end_ms: old_start_ms + 800,
            new_start_ms,
            new_end_ms: new_start_ms + 800,
            class,
            flags: Vec::new(),
            move_ms: new_start_ms - old_start_ms,
            text_preview: text.to_string(),
        }
    }

    fn sample_energy_stats(
        cue_count: usize,
        half_rise_ms: f64,
        steepest_rise: f64,
        iqr_ms: f64,
    ) -> EnergyStats {
        EnergyStats {
            cue_count,
            half_rise_ms,
            steepest_rise,
            iqr_ms,
        }
    }

    #[test]
    fn render_energy_and_stability_tables_format_cleanly() {
        let summary = sample_summary();
        let primary = PlacePlan {
            summary: summary.clone(),
            cues: vec![
                sample_cue(0, PlacementClass::VadConfirmed, 1000, 1200, "first line"),
                sample_cue(1, PlacementClass::WordOnly, 3000, 3500, "second line"),
            ],
            flagged_order: Vec::new(),
        };
        let compare = PlacePlan {
            summary,
            cues: vec![
                sample_cue(0, PlacementClass::VadConfirmed, 1000, 1230, "first line"),
                sample_cue(1, PlacementClass::WordOnly, 3000, 2900, "second line"),
            ],
            flagged_order: Vec::new(),
        };

        let mut stability_acc = StabilityAccumulator::new();
        stability_acc.add_track("ep01.mkv", "English", &primary, &compare);
        let stability = stability_acc.summarize(TOP_DISAGREEMENTS);

        let report = EvalReport {
            primary_label: "whisper:small.en".to_string(),
            compare_label: Some("whisper:large-v3".to_string()),
            energy_rows: vec![
                EnergyRow {
                    episode: "ep01.mkv".to_string(),
                    track_name: "English".to_string(),
                    before: Some(sample_energy_stats(20, 190.0, 0.21, 120.0)),
                    after: Some(sample_energy_stats(20, 150.0, 0.45, 30.0)),
                },
                EnergyRow {
                    episode: "ep02.mkv".to_string(),
                    track_name: "English".to_string(),
                    before: Some(sample_energy_stats(25, 210.0, 0.19, 140.0)),
                    after: Some(sample_energy_stats(25, 155.0, 0.41, 40.0)),
                },
            ],
            total_before: Some(sample_energy_stats(45, 200.0, 0.20, 130.0)),
            total_after: Some(sample_energy_stats(45, 152.5, 0.43, 35.0)),
            status_notes: vec![
                StatusNote {
                    episode: "ep01.mkv".to_string(),
                    track_name: "Japanese".to_string(),
                    status: "already aligned".to_string(),
                },
                StatusNote {
                    episode: "ep02.mkv".to_string(),
                    track_name: "Signs".to_string(),
                    status: "skipped (10% match)".to_string(),
                },
            ],
            stability: Some(stability),
        };

        let brief = render_report(&report, false);
        assert!(brief.contains("ep01.mkv"), "{brief}");
        assert!(brief.contains("ep02.mkv"), "{brief}");
        assert!(brief.contains("TOTAL"), "{brief}");
        assert!(brief.contains("already aligned"), "{brief}");
        assert!(brief.contains("skipped (10% match)"), "{brief}");
        assert!(brief.contains("VAD-confirmed"), "{brief}");
        assert!(brief.contains("<150ms"), "{brief}");
        assert!(brief.contains("<300ms"), "{brief}");
        assert!(brief.contains(">500ms"), "{brief}");
        assert!(!brief.contains("second line"), "{brief}");

        let verbose = render_report(&report, true);
        assert!(verbose.contains("second line"), "{verbose}");
        assert!(verbose.contains("first line"), "{verbose}");
        assert!(verbose.contains("#2 [word-only]"), "{verbose}");
        assert!(verbose.contains("#1 [VAD-confirmed]"), "{verbose}");
        assert!(!verbose.contains("#0 "), "{verbose}");
    }

    struct StubProvider;
    impl AsrProvider for StubProvider {
        fn label(&self) -> String {
            "stub".to_string()
        }
        fn ready(&self) -> Result<(), String> {
            Ok(())
        }
        fn transcribe(
            &self,
            _audio: &DecodedAudio,
            _language: Option<&str>,
        ) -> Result<AsrOutput, String> {
            Ok(AsrOutput {
                words: Vec::new(),
                speech: Vec::new(),
            })
        }
    }

    #[test]
    fn audio_lang_map_extracts_iso639_1_per_audio_track() {
        let (_r, layout) = mkv::open(&fixture("audio.mkv")).expect("open audio.mkv");
        let fixture_map = audio_lang_map(&layout.tracks);
        assert_eq!(fixture_map.get(&0), Some(&Some("en".to_string())));
        assert_eq!(fixture_map.get(&1), Some(&Some("ja".to_string())));

        let synthetic_track = |id: usize, kind: u64, language: &str, bcp47: Option<&str>| Track {
            id,
            number: u64::try_from(id + 1).unwrap(),
            uid: u64::try_from(100 + id).unwrap(),
            kind,
            codec: if kind == TRACK_TYPE_AUDIO {
                "A_FLAC".to_string()
            } else {
                "S_TEXT/UTF8".to_string()
            },
            name: None,
            language: language.to_string(),
            language_element: true,
            language_bcp47: bcp47.map(str::to_string),
            default: id == 0,
            forced: false,
            lacing_allowed: true,
            default_duration: None,
            exact_timing: mkv::ExactTiming::default(),
            codec_private: Vec::new(),
            encodings: Vec::new(),
            flags: Flags::default(),
            video: None,
            audio: None,
        };

        let tracks = vec![
            synthetic_track(0, TRACK_TYPE_AUDIO, "eng", Some("ja-JP")),
            synthetic_track(1, TRACK_TYPE_AUDIO, "und", None),
            synthetic_track(2, TRACK_TYPE_SUBTITLE, "eng", None),
        ];

        let map = audio_lang_map(&tracks);
        assert_eq!(map.len(), 2);
        assert_eq!(map.get(&0), Some(&Some("ja".to_string())));
        assert_eq!(map.get(&1), Some(&None));
        assert!(!map.contains_key(&2));

        let stub = StubProvider;
        let fp = FileFingerprint {
            file_name: "ep.mkv".to_string(),
            byte_len: 100,
            mtime_secs: 1000,
        };
        let provider = RecordingCachingProvider::new(&stub, None, fp, true);
        let audio = DecodedAudio {
            samples: vec![0.1; 16_000],
            offset_ms: 0,
        };
        provider.transcribe(&audio, Some("ja")).unwrap();
        provider.transcribe(&audio, None).unwrap();
        let envs: HashMap<Option<String>, _> = provider.take_envelopes();

        assert!(envs.contains_key(map.get(&0).unwrap()));
        assert!(envs.contains_key(map.get(&1).unwrap()));
    }

    fn sample_track_report(track_id: usize, outcome: PlaceOutcome) -> TrackRetimeReport {
        TrackRetimeReport {
            track_id,
            track_name: format!("Track {track_id}"),
            sid: None,
            audio_aid: None,
            first_cue_ms: None,
            kind: subcheck_core::subs::Kind::Srt,
            untouched_blocks: 0,
            paired_tracks: Vec::new(),
            audio_track_id: 0,
            audio_name: "Audio".to_string(),
            outcome,
        }
    }

    #[test]
    fn compare_tracks_and_track_notes_handle_mismatched_outcomes() {
        let summary = sample_summary();
        let plan = PlacePlan {
            summary: summary.clone(),
            cues: vec![sample_cue(
                0,
                PlacementClass::VadConfirmed,
                1000,
                1200,
                "hi",
            )],
            flagged_order: Vec::new(),
        };

        let primary = vec![
            sample_track_report(1, PlaceOutcome::Retimed(plan.clone())),
            sample_track_report(2, PlaceOutcome::AlreadyAligned(summary.clone())),
            sample_track_report(
                3,
                PlaceOutcome::Skipped {
                    word_match_pct: 15,
                    matched_words: 3,
                    reason: "below threshold".to_string(),
                },
            ),
        ];
        let compare = vec![
            sample_track_report(1, PlaceOutcome::AlreadyAligned(summary)),
            sample_track_report(2, PlaceOutcome::Retimed(plan)),
        ];

        let mut acc = EvalCollector::new();
        let mut stderr_buf = Vec::new();
        compare_tracks(
            "ep.mkv",
            &primary,
            &compare,
            &mut acc.stability,
            &mut stderr_buf,
        );
        let log = String::from_utf8(stderr_buf).unwrap();
        assert!(log.contains("retimed by primary only"), "{log}");
        assert!(log.contains("retimed by compare only"), "{log}");

        acc.record_track_notes(
            "ep.mkv",
            &[
                TrackNote::UnsupportedFormat {
                    track_id: 4,
                    track_name: "PGS".to_string(),
                },
                TrackNote::NoDialogue {
                    track_id: 5,
                    track_name: "Signs".to_string(),
                },
                TrackNote::NoMatchingAudio {
                    track_id: 6,
                    track_name: "French".to_string(),
                    language: "fre".to_string(),
                },
                TrackNote::ReadFailed {
                    track_id: 7,
                    track_name: "Broken".to_string(),
                    error: "corrupt".to_string(),
                },
            ],
        );
        assert!(acc.failed);
        assert_eq!(acc.status_notes.len(), 4);

        let empty_report = EvalReport {
            primary_label: "whisper:base".to_string(),
            compare_label: None,
            energy_rows: Vec::new(),
            total_before: None,
            total_after: None,
            status_notes: acc.status_notes,
            stability: None,
        };
        let rendered = render_report(&empty_report, false);
        assert!(rendered.contains("(no retimed tracks)"), "{rendered}");
        assert!(rendered.contains("failed: corrupt"), "{rendered}");
    }

    #[test]
    fn record_compare_notes_logs_read_failed_and_sets_failed() {
        let mut cmp_acc = EvalCollector::new();
        let mut cmp_stderr = Vec::new();
        cmp_acc.record_compare_notes(
            "ep.mkv",
            &[
                TrackNote::UnsupportedFormat {
                    track_id: 4,
                    track_name: "PGS".to_string(),
                },
                TrackNote::ReadFailed {
                    track_id: 8,
                    track_name: "BrokenCmp".to_string(),
                    error: "read timeout".to_string(),
                },
            ],
            &mut cmp_stderr,
        );
        assert!(cmp_acc.failed);
        let cmp_err_log = String::from_utf8(cmp_stderr).unwrap();
        assert!(cmp_err_log.contains("BrokenCmp"), "{cmp_err_log}");
        assert!(cmp_err_log.contains("read timeout"), "{cmp_err_log}");
        assert_eq!(cmp_acc.status_notes.len(), 1);
        assert!(
            cmp_acc.status_notes[0]
                .status
                .contains("failed (compare): read timeout")
        );
    }

    struct FailingWriter(io::ErrorKind);

    impl Write for FailingWriter {
        fn write(&mut self, _: &[u8]) -> io::Result<usize> {
            Err(self.0.into())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn write_report_ignores_broken_pipe_and_surfaces_other_errors() {
        write_report(&mut FailingWriter(io::ErrorKind::BrokenPipe), "ok\n")
            .expect("broken pipe should be ignored");
        let err = write_report(&mut FailingWriter(io::ErrorKind::PermissionDenied), "ok\n")
            .expect_err("non-broken-pipe error should propagate");
        assert!(err.contains("failed to write report"), "{err}");

        let mut buf = Vec::new();
        write_report(&mut buf, "hello\n").expect("normal write succeeds");
        assert_eq!(buf, b"hello\n");
    }
}
