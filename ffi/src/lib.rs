//! Review for a UI in another language: core's [`session::Session`] behind UniFFI, whose bindgen
//! writes the other side (uniffi-bindgen-cpp, for the Qt app). Only what a window uses crosses.
//!
//! Core has no UniFFI dependency, so each type that crosses has a mirror here. Each conversion
//! names every variant and field of what it reads, and builds every field of what it makes, so a
//! field added on either side, or a variant added to the side a conversion reads, fails the build
//! here until it is handled. Actions convert both ways, so that an action added to core fails the
//! build here too: every one of them crosses.

use std::ops::Range;
use std::path::PathBuf;
use std::sync::Arc;

use subcheck_core::review::{detail, jobs::JobEnd, model, progress, session, status, update};
use subcheck_core::{apply, asr, group, list, llm, login_env, mkv, player, scan, store, tools};

uniffi::setup_scaffolding!();

/// One run under review, for a UI on any thread; a UI opens one per process, and switches the view
/// inside it (`Action::OpenView`) rather than open another ([`session::Session`]).
///
/// `next_event` blocks, so a UI calls it from a thread of its own. On every way out, a UI calls
/// `close`, then waits for that thread to return, then lets go. A `next_event` that waits holds a
/// reference to the session for as long as it waits, so letting go alone ends nothing while one
/// does: the session ends itself only when nobody holds it, and nobody reads it.
#[derive(uniffi::Object)]
pub struct Session(session::Session);

#[uniffi::export]
impl Session {
    /// Open the view `selector` names (`[run | paths…]`, as `subcheck review` takes it). Returns at
    /// once: what goes wrong opening it is the first event, an `Ended`, and actions sent before
    /// then wait their turn. `karaoke`: its apply re-spaces per-letter karaoke, as
    /// `apply --karaoke` does.
    #[uniffi::constructor]
    pub fn open(selector: Vec<String>, karaoke: bool) -> Arc<Session> {
        Arc::new(Session(session::Session::open(selector, karaoke)))
    }

    /// Queue `action` and return. After the end it goes nowhere.
    pub fn send(&self, action: Action) {
        self.0.send(action.into());
    }

    /// Say how the player's last command went. After the end it goes nowhere.
    pub fn report(&self, report: PlayerReport) {
        self.0.report(report.into());
    }

    /// The next event, waiting for one; none once the session is over, every time and at once.
    pub fn next_event(&self) -> Option<Event> {
        self.0.next_event().map(Event::from)
    }

    /// End the stream, and stop the session when it can next be stopped. With no job running or
    /// starting, and review not failed, it returns at once, whatever the session is doing.
    /// Otherwise it first ends the process groups, which can wait for a start stuck in exec or a
    /// file to remove on a stalled mount. What was queued before still comes out of `next_event`
    /// first, a player command among them, so a UI ignores what it reads after calling this, but
    /// for the last event, an `Ended`. It is this call's, whose outro says how to finish a job it
    /// stopped and whose `fatal` is none, whatever the groups ended for; unless review, ending by
    /// itself as this ran, put its own first, which can carry review's `fatal`. A later call adds
    /// nothing to the stream, and returns once the groups the first is ending have ended; at once
    /// when the first ended none. Letting the session go after this returns at once.
    pub fn close(&self) {
        self.0.close();
    }
}

/// To call as the app's main returns, once its session is let go of, as the terminal's main does:
/// while a signal is ending the process, it waits for the signal's cleanup to end it, so that the
/// process does not exit first, with a status of its own, leaving a job's process groups running
/// ([`group::finish`]). At once otherwise.
#[uniffi::export]
pub fn finish() {
    group::finish();
}

/// To call first in the app's main, before any thread starts: when macOS itself started the
/// process, the login shell's environment over launchd's, so that the app finds what it does from
/// a terminal ([`login_env`]). None at once otherwise, and off macOS. `Some` says why the
/// environment could not be read.
///
/// The caller's contract, unchecked here as an export is a safe function: no other thread exists
/// yet, as it sets environment variables, which another thread could be reading.
#[uniffi::export]
pub fn import_login_environment() -> Option<String> {
    // SAFETY: the caller's, that it is called first in main, before any thread starts.
    unsafe { login_env::import_login_environment() }
}

/// Available LLM backends, ASR toggle state, and any configuration problem read from `config.toml`
/// ([`scan::ScanConfig`]).
#[derive(uniffi::Record, Debug, Clone, PartialEq, Eq)]
pub struct ScanConfig {
    pub entries: Vec<String>,
    pub default_llm: String,
    pub presets: Vec<String>,
    pub config_error: Option<String>,
    pub asr_configured: bool,
    pub asr_enabled: bool,
}

/// Read [`ScanConfig`] from the process's default config path ([`scan::config`]).
#[uniffi::export]
pub fn scan_config() -> ScanConfig {
    ScanConfig::from(scan::config())
}

/// Cancellable streaming runner for read-only tool jobs ([`tools::ToolRun`]).
#[derive(uniffi::Object)]
pub struct ToolRun(tools::ToolRun);

#[uniffi::export]
impl ToolRun {
    /// Start executing `request` on a detached background worker thread.
    #[uniffi::constructor]
    pub fn start(request: ToolRequest) -> Arc<ToolRun> {
        Arc::new(ToolRun(tools::ToolRun::start(request.into())))
    }

    /// Block until the next event is ready, returning `None` once finished or closed.
    pub fn next_event(&self) -> Option<ToolEvent> {
        self.0.next_event().map(ToolEvent::from)
    }

    /// Request cooperative cancellation before remaining files are processed.
    pub fn cancel(&self) {
        self.0.cancel();
    }

    /// Cancel and unblock any waiting `next_event()` immediately without joining the worker.
    pub fn close(&self) {
        self.0.close();
    }
}

/// What a streaming [`ToolRun`] executes ([`tools::ToolRequest`]).
#[derive(uniffi::Enum, Debug, Clone, PartialEq, Eq)]
pub enum ToolRequest {
    Timing {
        paths: Vec<String>,
        langs: Vec<String>,
    },
    Audio {
        paths: Vec<String>,
    },
    Retime {
        paths: Vec<String>,
        langs: Vec<String>,
    },
}

/// Events emitted in order by [`ToolRun::next_event`] ([`tools::ToolEvent`]).
#[derive(uniffi::Enum, Debug, Clone, PartialEq, Eq)]
#[allow(clippy::large_enum_variant)] // UniFFI enum variants cannot be boxed
pub enum ToolEvent {
    Started {
        total: u64,
        warnings: Vec<String>,
        errors: Vec<String>,
    },
    TimingFile {
        done: u64,
        total: u64,
        report: TimingFileReport,
    },
    AudioFile {
        done: u64,
        total: u64,
        report: AudioFileReport,
    },
    RetimeFile {
        done: u64,
        total: u64,
        report: RetimeFileReport,
    },
    Finished {
        cancelled: bool,
        failed: u64,
    },
}

/// Effective timing verdict category ([`tools::timing::TimingVerdictKind`]).
#[derive(uniffi::Enum, Debug, Clone, Copy, PartialEq, Eq)]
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

/// One time range row under a partial or masked shifted track ([`tools::timing::TimingRangeRow`]).
#[derive(uniffi::Record, Debug, Clone, PartialEq, Eq)]
pub struct TimingRangeRow {
    pub label: String,
    pub from: String,
    pub to: String,
    pub start_ms: Option<i64>,
    pub sample_ms: Option<i64>,
    pub sample_exact_frame: bool,
}

/// One style row in the per-offset table ([`tools::timing::TimingStyleRow`]).
#[derive(uniffi::Record, Debug, Clone, PartialEq, Eq)]
pub struct TimingStyleRow {
    pub style: String,
    pub counts: Vec<u64>,
    pub used: bool,
}

/// Structured timing report for one subtitle track ([`tools::timing::TrackTimingItem`]).
#[derive(uniffi::Record, Debug, Clone, PartialEq, Eq)]
pub struct TimingTrackReport {
    pub track_id: u64,
    pub track_name: String,
    pub sid: Option<u64>,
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

/// Structured timing report for one MKV file ([`tools::timing::FileTimingReport`]).
#[derive(uniffi::Record, Debug, Clone, PartialEq, Eq)]
pub struct TimingFileReport {
    pub path: String,
    pub label: String,
    pub truncated_warning: Option<String>,
    pub video_fps: Option<String>,
    pub cuts_summary: Option<String>,
    pub error: Option<String>,
    pub tracks: Vec<TimingTrackReport>,
    pub rendered_text: String,
    pub rendered_verbose_text: String,
}

/// Effective audio sync verdict category ([`tools::audio::AudioVerdictKind`]).
#[derive(uniffi::Enum, Debug, Clone, Copy, PartialEq, Eq)]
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

/// One decoded window's lag and correlation score inside an [`AudioPairWindows`] table
/// ([`tools::audio::AudioWindowLag`]).
#[derive(uniffi::Record, Debug, Clone, PartialEq, Eq)]
pub struct AudioWindowLag {
    pub time: String,
    pub start_ms: i64,
    pub lag_ms: Option<String>,
    pub score: Option<String>,
    pub status: String,
}

/// Per-window correlation lags between `track_a` and `track_b` with directional heading
/// ([`tools::audio::AudioPairWindows`]).
#[derive(uniffi::Record, Debug, Clone, PartialEq, Eq)]
pub struct AudioPairWindows {
    pub track_a: u64,
    pub track_b: u64,
    pub aid_a: u64,
    pub aid_b: u64,
    pub label_a: String,
    pub label_b: String,
    pub heading: String,
    pub windows: Vec<AudioWindowLag>,
}

/// Structured audio sync report for one audio track ([`tools::audio::TrackAudioItem`]).
#[derive(uniffi::Record, Debug, Clone, PartialEq, Eq)]
pub struct AudioTrackReport {
    pub track_id: u64,
    pub aid: u64,
    pub track_name: String,
    pub verdict_kind: AudioVerdictKind,
    pub verdict_label: String,
    pub is_issue: bool,
    pub reference_track_id: Option<u64>,
    pub sync_command: Option<String>,
    pub alt_sync_command: Option<String>,
    pub advice_note: Option<String>,
    pub unclear_windows: Vec<String>,
    pub language_note: Option<String>,
    pub pair_windows: Vec<AudioPairWindows>,
}

/// Structured audio sync report for one MKV file ([`tools::audio::FileAudioReport`]).
#[derive(uniffi::Record, Debug, Clone, PartialEq, Eq)]
pub struct AudioFileReport {
    pub path: String,
    pub label: String,
    pub truncated_warning: Option<String>,
    pub error: Option<String>,
    pub empty_reason: Option<String>,
    pub tracks: Vec<AudioTrackReport>,
    pub rendered_text: String,
    pub rendered_verbose_text: String,
}

/// Preflight status for `[asr]` configuration before starting an ASR retime preview
/// ([`tools::retime::RetimePreflight`]).
#[derive(uniffi::Record, Debug, Clone, PartialEq, Eq)]
pub struct RetimePreflight {
    pub ready: bool,
    pub backend_label: Option<String>,
    pub error: Option<String>,
}

/// Effective ASR retime verdict category ([`tools::retime::RetimeVerdictKind`]).
#[derive(uniffi::Enum, Debug, Clone, Copy, PartialEq, Eq)]
pub enum RetimeVerdictKind {
    Retimed,
    AlreadyAligned,
    Skipped,
    UnsupportedFormat,
    NoDialogue,
    NoMatchingAudio,
    ReadError,
}

/// A subset subtitle track paired to a primary track during ASR retiming
/// ([`tools::retime::RetimePairedTrack`]).
#[derive(uniffi::Record, Debug, Clone, PartialEq, Eq)]
pub struct RetimePairedTrack {
    pub track_id: u64,
    pub track_name: String,
}

/// One flagged cue entry for inspector display ([`tools::retime::RetimeCueItem`]).
#[derive(uniffi::Record, Debug, Clone, PartialEq, Eq)]
pub struct RetimeCueItem {
    pub cue_number: u64,
    pub old_range: String,
    pub new_range: String,
    pub old_start_ms: i64,
    pub new_start_ms: i64,
    pub move_ms: i64,
    pub reason: String,
    pub text_preview: String,
}

/// Structured ASR retime preview report for one subtitle track
/// ([`tools::retime::TrackRetimeItem`]).
#[derive(uniffi::Record, Debug, Clone, PartialEq, Eq)]
pub struct RetimeTrackReport {
    pub track_id: u64,
    pub track_name: String,
    pub sid: Option<u64>,
    pub verdict_kind: RetimeVerdictKind,
    pub verdict_label: String,
    pub is_issue: bool,
    pub detail: Option<String>,
    pub paired_tracks: Vec<RetimePairedTrack>,
    pub audio_track_id: Option<u64>,
    pub audio_aid: Option<u64>,
    pub audio_name: Option<String>,
    pub word_match_pct: Option<u8>,
    pub matched_words: Option<u64>,
    pub total_words: Option<u64>,
    pub has_vad: Option<bool>,
    pub total_cues: Option<u64>,
    pub untouched_blocks: u64,
    pub median_move_ms: Option<i64>,
    pub p90_move_ms: Option<i64>,
    pub max_move_ms: Option<i64>,
    pub vad_confirmed: Option<u64>,
    pub word_only: Option<u64>,
    pub gap_filled: Option<u64>,
    pub shifted: Option<u64>,
    pub sound: Option<u64>,
    pub flagged_count: u64,
    pub sample_ms: Option<i64>,
    pub skip_reason: Option<String>,
    pub flagged_cues: Vec<RetimeCueItem>,
}

/// Structured ASR retime preview report for one MKV file ([`tools::retime::FileRetimeReport`]).
#[derive(uniffi::Record, Debug, Clone, PartialEq, Eq)]
pub struct RetimeFileReport {
    pub path: String,
    pub label: String,
    pub truncated_warning: Option<String>,
    pub error: Option<String>,
    pub tracks: Vec<RetimeTrackReport>,
    pub rendered_text: String,
    pub rendered_verbose_text: String,
}

/// Metadata for one text subtitle track in an MKV file ([`tools::extract::SubtitleTrackInfo`]).
#[derive(uniffi::Record, Debug, Clone, PartialEq, Eq)]
pub struct SubtitleTrackInfo {
    pub id: u64,
    pub format: String,
    pub extension: String,
    pub language: String,
    pub name: Option<String>,
    pub default_output_path: String,
}

/// Text subtitle tracks discovered in one MKV file ([`tools::extract::InspectTracksResult`]).
#[derive(uniffi::Record, Debug, Clone, PartialEq, Eq)]
pub struct InspectTracksResult {
    pub path: String,
    pub truncated_warning: Option<String>,
    pub tracks: Vec<SubtitleTrackInfo>,
}

/// Result of [`inspect_subtitle_tracks`], avoiding UniFFI exceptions.
#[derive(uniffi::Enum, Debug, Clone, PartialEq, Eq)]
pub enum InspectTracksOutcome {
    Ok { result: InspectTracksResult },
    Err { message: String },
}

/// Request to extract one subtitle track to disk ([`tools::extract::ExtractRequest`]).
#[derive(uniffi::Record, Debug, Clone, PartialEq, Eq)]
pub struct ExtractRequest {
    pub file: String,
    pub track_id: u64,
    pub output: String,
    pub overwrite: bool,
}

/// Result of extracting one subtitle track to disk ([`tools::extract::ExtractResult`]).
#[derive(uniffi::Record, Debug, Clone, PartialEq, Eq)]
pub struct ExtractResult {
    pub track_id: u64,
    pub events: u64,
    pub output: String,
    pub truncated_warning: Option<String>,
}

/// Result of [`extract_subtitle_track`], avoiding UniFFI exceptions.
#[derive(uniffi::Enum, Debug, Clone, PartialEq, Eq)]
pub enum ExtractOutcome {
    Ok { result: ExtractResult },
    Err { message: String },
}

/// Open `path`'s Matroska headers and list its text subtitle tracks.
#[uniffi::export]
#[allow(clippy::needless_pass_by_value)] // UniFFI export boundary takes owned String
pub fn inspect_subtitle_tracks(path: String) -> InspectTracksOutcome {
    // On the caller's thread, with no worker to catch a panic: answered as this call's own error,
    // since one that crossed the boundary would end the macOS app (`tools::caught`).
    match tools::caught("reading the subtitle tracks", || {
        tools::extract::inspect_subtitle_tracks(std::path::Path::new(&path))
    }) {
        Ok(result) => InspectTracksOutcome::Ok {
            result: result.into(),
        },
        Err(message) => InspectTracksOutcome::Err { message },
    }
}

/// Extract the requested subtitle track in memory and write it to disk without silent overwrite.
#[uniffi::export]
pub fn extract_subtitle_track(request: ExtractRequest) -> ExtractOutcome {
    // As `inspect_subtitle_tracks` does: a panic is this call's error, not the end of the app.
    match tools::caught("extracting the subtitle track", || {
        tools::extract::extract_track(&request.into())
    }) {
        Ok(result) => ExtractOutcome::Ok {
            result: result.into(),
        },
        Err(message) => ExtractOutcome::Err { message },
    }
}

/// Split a comma/whitespace-separated language filter string into ISO 639-2 codes.
#[uniffi::export]
#[allow(clippy::needless_pass_by_value)] // UniFFI export boundary takes owned String
pub fn parse_tool_langs(input: String) -> Vec<String> {
    tools::timing::parse_langs(&input)
}

/// Format all whole-track `mkvmerge --sync` fixes grouped by `# <label>`.
#[uniffi::export]
pub fn format_timing_sync_commands(files: Vec<TimingFileReport>) -> String {
    let core_files: Vec<tools::timing::FileTimingReport> =
        files.into_iter().map(Into::into).collect();
    tools::timing::format_all_sync_commands(&core_files)
}

/// Format all audio `mkvmerge --sync` fixes grouped by `# <label>`.
#[uniffi::export]
pub fn format_audio_sync_commands(files: Vec<AudioFileReport>) -> String {
    let core_files: Vec<tools::audio::FileAudioReport> =
        files.into_iter().map(Into::into).collect();
    tools::audio::format_all_sync_commands(&core_files)
}

/// Check whether `config.toml` has a valid `[asr]` configuration without spawning subprocesses.
#[uniffi::export]
pub fn retime_preflight() -> RetimePreflight {
    RetimePreflight::from(tools::retime::preflight())
}

/// Default paths, filenames, and compile-time feature flag for ASR model downloads
/// ([`asr::models::AsrModelsDefaults`]).
#[derive(uniffi::Record, Debug, Clone, PartialEq, Eq)]
pub struct AsrModelsDefaults {
    pub default_dir: String,
    pub config_path: Option<String>,
    pub has_asr_feature: bool,
    pub whisper_filename: String,
    pub vad_filename: String,
}

/// Query default destination directory, `config.toml` path, and compiled ASR support
/// ([`asr::models::defaults`]).
#[uniffi::export]
pub fn asr_models_defaults() -> AsrModelsDefaults {
    AsrModelsDefaults::from(asr::models::defaults())
}

/// Options for a streaming [`AsrModelsRun`] ([`asr::models::AsrModelsRequest`]).
#[derive(uniffi::Record, Debug, Clone, PartialEq, Eq)]
pub struct AsrModelsRequest {
    pub dest_dir: Option<String>,
    pub vad_only: bool,
    pub force: bool,
}

/// Events emitted in order by [`AsrModelsRun::next_event`] ([`asr::models::AsrModelsEvent`]).
#[derive(uniffi::Enum, Debug, Clone, PartialEq, Eq)]
pub enum AsrModelsEvent {
    Progress {
        /// Zero-based index of the model currently downloading.
        model_index: u64,
        total_models: u64,
        filename: String,
        downloaded: u64,
        total: Option<u64>,
    },
    ModelDone {
        /// Zero-based index of the model that finished.
        model_index: u64,
        total_models: u64,
        filename: String,
        up_to_date: bool,
        bytes: u64,
    },
    Finished {
        cancelled: bool,
        error: Option<String>,
        dest_dir: Option<String>,
        snippet: Option<String>,
        config_path: Option<String>,
        has_asr_feature: bool,
    },
}

/// Cancellable streaming runner for downloading and verifying ASR GGML models
/// ([`asr::models::AsrModelsRun`]).
#[derive(uniffi::Object)]
pub struct AsrModelsRun(asr::models::AsrModelsRun);

#[uniffi::export]
impl AsrModelsRun {
    /// Start executing `request` on a detached background worker thread.
    #[uniffi::constructor]
    pub fn start(request: AsrModelsRequest) -> Arc<AsrModelsRun> {
        Arc::new(AsrModelsRun(asr::models::AsrModelsRun::start(
            request.into(),
        )))
    }

    /// Block until the next event is ready, returning `None` once finished or closed.
    pub fn next_event(&self) -> Option<AsrModelsEvent> {
        self.0.next_event().map(AsrModelsEvent::from)
    }

    /// Request cooperative cancellation of the in-flight download.
    pub fn cancel(&self) {
        self.0.cancel();
    }

    /// Cancel and unblock any waiting `next_event()` immediately without joining the worker.
    pub fn close(&self) {
        self.0.close();
    }
}

/// Which mode an apply run is in ([`apply::ApplyKind`]).
#[derive(uniffi::Enum, Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApplyKind {
    Apply,
    DryRun,
    TracksOnly,
    Check,
}

/// How `Action::RunApply` runs apply ([`apply::Mode`]).
#[derive(uniffi::Enum, Debug, Clone, PartialEq, Eq)]
pub enum ApplyMode {
    /// Remux, check and swap in place.
    Apply { backup: bool, full: bool },
    /// Say what would change, and write nothing.
    DryRun,
    /// Write fixed tracks to `dir` and emit `mkvmerge` commands.
    TracksOnly { dir: String },
    /// Check remuxes made elsewhere beside their originals.
    Check { full: bool },
}

/// Which findings `Action::RunApply` targets ([`update::ApplyTarget`]).
#[derive(uniffi::Enum, Debug, Clone, PartialEq, Eq)]
pub enum ApplyTarget {
    Current,
    Folder { path: String },
    Paths { paths: Vec<String> },
}

/// What `Action::RunApply` asks to run ([`update::ApplyRequest`]).
#[derive(uniffi::Record, Debug, Clone, PartialEq, Eq)]
pub struct ApplyRequest {
    pub target: ApplyTarget,
    pub mode: ApplyMode,
    pub karaoke: bool,
}

/// What `Action::StartScan` asks to check ([`update::ScanRequest`]).
#[derive(uniffi::Record, Debug, Clone, PartialEq, Eq)]
pub struct ScanRequest {
    pub paths: Vec<String>,
    /// `None` or empty uses `config.toml`'s default (else `"claude"`).
    pub llm: Option<String>,
    /// Empty defaults to `["eng"]`.
    pub langs: Vec<String>,
    pub force: bool,
    pub asr_enabled: bool,
    pub asr_only: bool,
}

/// What a call waits on before the LLM can answer ([`llm::Wait`]).
#[derive(uniffi::Enum, Debug, Clone, PartialEq, Eq)]
pub enum Wait {
    KeyCommand { line: String },
    Asking { line: String },
    Loading { line: String },
}

/// Where a scan is while preparing, before planning finishes and files are queued
/// ([`progress::PrepareStage`]).
#[derive(uniffi::Enum, Debug, Clone, PartialEq, Eq)]
pub enum PrepareStage {
    Starting,
    ScanningFolders,
    Waiting { wait: Wait },
}

/// An entry by its findings' IDs, which outlast a remake of the rows: a row by every member's, so
/// that any one still there finds it, and a member by its own ([`model::EntryKey`]).
#[derive(uniffi::Enum, Debug, Clone, PartialEq, Eq)]
pub enum EntryKey {
    Row(Vec<u64>),
    Member(u64),
}

/// A finding's decision ([`store::State`]).
#[derive(uniffi::Enum, Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Pending,
    Accepted,
    Rejected,
}

/// The findings the list shows ([`list::Filter`]): all, or those of one decision.
#[derive(uniffi::Enum, Debug, Clone, Copy, PartialEq, Eq)]
pub enum Filter {
    All,
    Pending,
    Accepted,
    Rejected,
}

/// Which list a UI shows ([`model::Pane`]): the findings, or the run's files.
#[derive(uniffi::Enum, Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pane {
    Findings,
    Files,
}

/// What a `Playback` action asks of the player ([`player::Playback`]).
#[derive(uniffi::Enum, Debug, Clone, Copy, PartialEq, Eq)]
pub enum Playback {
    /// Pause, or resume.
    Pause,
    /// Seek this many seconds; back when negative.
    Seek(i32),
    /// One frame on, or back; the player pauses there.
    NextFrame,
    PreviousFrame,
    /// Switch mpv's `--aid` on the currently open file without reloading.
    SetAudio {
        aid: u64,
    },
}

/// Where playback is, as the player reports it ([`player::PlayState`]).
#[derive(uniffi::Record, Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlayState {
    pub paused: bool,
    pub at_ms: i64,
}

/// A moment to open ([`player::Moment`]): the file, where to seek, the subtitles and audio to show.
#[derive(uniffi::Record, Debug, Clone, PartialEq, Eq)]
pub struct Moment {
    pub file: String,
    /// Where the player seeks, in µs, as review gives it, for mpv to show the frame review means.
    pub start_us: i64,
    /// mpv's `--sid`; none leaves the choice to the player.
    pub sid: Option<u64>,
    /// mpv's `--aid`; none leaves the player's default or current audio track unchanged.
    pub aid: Option<u64>,
}

/// How the player reaches a moment ([`player::How`]): in the file its mpv has open, or by loading
/// the file.
#[derive(uniffi::Enum, Debug, Clone, Copy, PartialEq, Eq)]
pub enum How {
    Seek,
    Load,
}

/// What review asks of the UI's player ([`player::PlayerCommand`]), which says how it went
/// through `Session::report`.
#[derive(uniffi::Enum, Debug, Clone, PartialEq, Eq)]
pub enum PlayerCommand {
    /// Open the moment as `how` says, in the steps core's `PlayerCommand::Open` names: pause; for
    /// a seek, in the file mpv has open, the subtitle track and subtitles on, the exact seek, then
    /// pause off if mpv played or `play` is set, or a load instead should any of it be refused or
    /// mpv have another file open; for a load, the file with its start, subtitle track, subtitles
    /// on, every one of `options` and pause as mpv is to end up (off if mpv played or `play` is
    /// set), as options of that file alone.
    Open {
        moment: Moment,
        how: How,
        options: Vec<FileOption>,
        /// Land playing, whatever mpv's own state says: the user pressed Space in subcheck while
        /// this open waited for its file's check, with no file of review's in the player for the
        /// Space to toggle. Unset, the play state is mpv's own, a pause made in its window among
        /// it.
        play: bool,
        /// Keep mpv paused after landing, overriding both mpv's prior state and `play`.
        force_pause: bool,
    },
    /// Pause or seek the open player.
    Playback(Playback),
    /// Close the player, and leave review open.
    Close,
}

/// Build a [`PlayerCommand::Open`] for a tool-window video preview at `at_ms`.
#[allow(clippy::too_many_arguments, clippy::fn_params_excessive_bools)]
#[uniffi::export]
pub fn tool_preview_open(
    file: String,
    at_ms: i64,
    exact_frame: bool,
    sid: Option<u64>,
    aid: Option<u64>,
    play: bool,
    force_pause: bool,
    same_file: bool,
) -> PlayerCommand {
    player::tool_preview_open(
        file,
        at_ms,
        exact_frame,
        sid.map(narrow),
        aid.map(narrow),
        play,
        force_pause,
        same_file,
    )
    .into()
}

/// One line of the list ([`session::EntryView`]), as a UI shows it: a row, or a member of an
/// expanded row.
#[derive(uniffi::Record, Debug, Clone, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)] // as core's, each says a thing of its own
pub struct EntryView {
    /// What names it to `Action::Select`.
    pub key: EntryKey,
    /// Its colour in the list: a row with anything pending is pending, however its decided
    /// members differ; else what its shown members agree on, and none when they do not.
    pub state: Option<State>,
    pub is_member: bool,
    /// Whether its members are the lines below it: never for a member, or a row of one.
    pub expanded: bool,
    /// The name its file goes by in the list, of a row's first shown member.
    pub label: String,
    /// The members the filter shows, and all it has. A member counts itself.
    pub shown: u64,
    pub total: u64,
    /// For a row, this, `original`, `wording`, `style` and `track` are its first shown member's.
    pub at_ms: i64,
    pub original: String,
    pub wording: String,
    pub style: String,
    /// What apply did or would do with the findings it shows: each kind with how many have it, in
    /// the order its findings come; none when none has a mark.
    pub marks: Vec<MarkCount>,
    /// A timing finding's track, as the list tells it apart; none for others.
    pub track: Option<ListTrack>,
    /// A timing finding's fixes, of the findings it shows: each with how many have it, the most
    /// common first; none for others.
    pub fixes: Vec<FixCount>,
    /// A scan is checking its file again: any shown member's, for a row.
    pub checking: bool,
    /// How its file differs from when it was scanned: of a row's first shown member, as `label`.
    pub note: Option<FileNote>,
    /// Its shown members' decisions differ, which its `state` does not say of a row with one
    /// pending: never a member's.
    pub mixed: bool,
    /// The check that found it: of a row's first shown member, as `original` is.
    pub check: Check,
    /// The part of `original` that differs from `wording`, in UTF-16 code units, as `Detail`'s.
    pub original_changed: Span,
    /// The part of `wording` that differs from `original`, in UTF-16 code units, as `Detail`'s.
    pub wording_changed: Span,
    /// Why it was found, empty when nothing says: of a row's first shown member, as `label`.
    pub reason: String,
    /// Its file, as the store names it: of a row's first shown member, as `label`.
    pub file: String,
    /// Whether `Action::Edit` on it opens an edit: `Edit`'s own rule, so that a UI greys what
    /// review would refuse.
    pub editable: bool,
}

/// What found a finding ([`store::Check`]): the LLM, timing, or ASR retime check.
#[derive(uniffi::Enum, Debug, Clone, Copy, PartialEq, Eq)]
pub enum Check {
    Llm,
    Timing,
    Asr,
}

/// A kind of mark, and how many of the findings an entry shows have it.
#[derive(uniffi::Record, Debug, Clone, Copy, PartialEq, Eq)]
pub struct MarkCount {
    pub kind: MarkKind,
    pub findings: u64,
}

/// What a mark says, without apply's reason ([`model::MarkKind`]): what the list counts, so that
/// two findings left by hand for different reasons count as one kind.
#[derive(uniffi::Enum, Debug, Clone, Copy, PartialEq, Eq)]
pub enum MarkKind {
    ByHand,
    NotFound,
    WouldApply,
    AlreadyApplied,
    WouldBeByHand,
    WouldNotBeFound,
    Failed,
    WouldFail,
    Applied,
}

/// A timing finding's fix, and how many of the findings an entry shows have it.
#[derive(uniffi::Record, Debug, Clone, Copy, PartialEq, Eq)]
pub struct FixCount {
    pub fix: Fix,
    pub findings: u64,
}

/// A timing finding's track as the list tells it apart ([`model::ListTrack`]): mkvmerge's ID; its
/// own name and language, as `Detail`'s track has them, when its file's record lists the track
/// (`language` none when not); and whether no other track of its file has that name.
#[derive(uniffi::Record, Debug, Clone, PartialEq, Eq)]
pub struct ListTrack {
    pub id: u64,
    pub name: Option<String>,
    pub language: Option<String>,
    pub apart: bool,
}

/// How a file differs from when it was scanned ([`model::FileNote`]).
#[derive(uniffi::Enum, Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileNote {
    Changed,
    Missing,
}

/// A change to the rows the UI holds ([`session::Splice`]): the `removed` rows at `at` give
/// way to `inserted`.
#[derive(uniffi::Record, Debug, Clone, PartialEq, Eq)]
pub struct Splice {
    pub at: u64,
    pub removed: u64,
    pub inserted: Vec<EntryView>,
}

/// What a UI shows beside the list ([`session::Summary`]), sent whole with any change to it.
#[derive(uniffi::Record, Debug, Clone, PartialEq)]
#[allow(clippy::struct_excessive_bools)] // as core's, each says a thing of its own
pub struct Summary {
    /// Whether a review view is open; `false` on an empty-store launch before any scan or view has
    /// opened.
    pub has_review: bool,
    /// What the view is called.
    pub title: String,
    /// An index into the rows the UI holds; none when it holds none.
    pub selected: Option<u64>,
    /// Review's message, none when it has none: data the UI words, as it does the question and
    /// the job.
    pub status: Option<Status>,
    /// Findings pending, accepted and rejected: the whole view's, whatever the filter shows.
    pub pending: u64,
    pub accepted: u64,
    pub rejected: u64,
    /// Distinct files holding accepted fixes.
    pub apply_files: u64,
    /// Accepted fixes already recorded as applied in their files.
    pub apply_already: u64,
    /// Whether a job runs.
    pub busy: bool,
    /// `Play` waits for its file's check, before the player is asked anything: a UI shows the
    /// video loading from the press.
    pub stamping: bool,
    /// The player is asked to open a file right after this change: a UI shows the video loading
    /// from it, as from `stamping`, so that `Play`'s wait is one from the press to the open. A
    /// player Open event uses it up: read it as false from that event on, until a change says true
    /// again, which is sent even when the last change sent also said true.
    pub open_follows: bool,
    /// Review saves decisions right after this change, whose answer is the next change: a UI
    /// waits for that one before it ends what it shows for the action.
    pub saving: bool,
    /// A video is open: Play/Pause toggles it, where with none it opens the focused finding to
    /// play. An open waiting for its file's check, or in the player, counts.
    pub video_open: bool,
    /// An index into the rows the UI holds: the row the video was opened for, while a video is
    /// open and the list shows it.
    pub video_row: Option<u64>,
    /// A Space is held for the open under way: the video lands playing.
    pub held: bool,
    /// When review asks the UI to send `Wake`, in whole milliseconds since the Unix epoch on the
    /// clock review reads its `now` from (the system's), rounded up: a wake that comes before
    /// review's time does nothing, so a UI that wakes it at this millisecond is never early by the
    /// rounding. None while nothing is due, or while a question or an edit holds a due follow back.
    pub wake_ms: Option<i64>,
    pub filter: Filter,
    pub pane: Pane,
    /// The edit under way; none once it ends, or when what it edits has gone.
    pub edit: Option<Editing>,
    pub can_preview_line_break: bool,
    pub line_break_preview: Option<LineBreakPreview>,
    /// The open question, which `Answer` answers.
    pub question: Option<Question>,
    /// The job under way, or the last to end, kept until the next starts, or the view changes.
    pub job: Option<Job>,
    /// What the running scan waits on, a busy server say: a UI shows it beside how far the scan is,
    /// since the scan's other calls can go on meanwhile. None while a scan is being prepared, whose
    /// waits are in its `PrepareStage`, and once it is being canceled.
    pub waiting: Option<Wait>,
    /// An index into the files list the UI holds; none when it holds none.
    pub file_selected: Option<u64>,
    /// What the view's LLM calls used, which the terminal's box of keys shows.
    pub spent: Spent,
    /// The view is of paths (a folder's, the newest run's folders, files), not a run's: what
    /// `SwitchView` opens from it, the newest run that named the selected file where a run's view
    /// opens the run's folders.
    pub of_paths: bool,
    /// Active view paths when a paths/folder view is open; empty in a run view or before any view
    /// opens.
    pub view_paths: Vec<String>,
    /// Outcome of the last non-empty `Find`, if any.
    pub last_find: Option<FindOutcome>,
    /// How many of the UI's actions review has taken. Each one adds to it, so every action is
    /// answered, by the first event to carry its count: a change, or `Event::Answered` when
    /// nothing else changed.
    pub answered: u64,
    /// A higher number each time the detail comes to show another finding, or none, in this session
    /// or a later one: a UI's details go to their top as it changes, and stay where they are
    /// scrolled to while it does not. The selected entry's key cannot
    /// tell: a new check names the same finding anew, and a row's shown finding can change under
    /// one key.
    #[uniffi(default = 0)]
    pub finding: u64,
}

/// Outcome of the last non-empty `Find` ([`model::FindOutcome`]).
#[derive(uniffi::Record, Debug, Clone, Copy, PartialEq, Eq)]
pub struct FindOutcome {
    pub seq: u64,
    pub matched: bool,
}

/// The rows and extent of one exact file finding's offer.
#[derive(uniffi::Record, Debug, Clone, PartialEq, Eq)]
pub struct LineBreakPreview {
    pub id: u64,
    pub source_rows: Vec<String>,
    pub result_rows: Vec<String>,
    pub events: u64,
    pub tracks: u64,
}

/// An edit under way ([`session::Editing`]).
#[derive(uniffi::Record, Debug, Clone, PartialEq, Eq)]
pub struct Editing {
    /// The entry it was opened on, which `Reword` decides.
    pub entry: EntryKey,
    /// The wording to start from: the user's, else the suggestion.
    pub wording: String,
}

/// Review's message as data, for a UI to word ([`status::Status`]): what an action, a task or the
/// player did, or why an action did nothing. Files by the names the list gives them, but a missing
/// file's path; an error in the words of whoever made it.
#[derive(uniffi::Enum, Debug, Clone, PartialEq, Eq)]
pub enum Status {
    /// `Accept`, `Reject` or `Reword` put `findings` findings at `state`: `replaced` of them had
    /// the user's wording, which the suggestion replaced; `kept`, the row's members it left.
    Decided {
        state: State,
        findings: u64,
        replaced: u64,
        kept: Option<Kept>,
    },
    /// `Clear` put `findings` findings back to pending.
    Cleared { findings: u64 },
    /// `ToggleRetimeSkip` skipped or kept cue `cue_index` on the focused ASR retime finding.
    RetimeSkip { cue_index: u64, skipped: bool },
    /// `Undo` put `findings` findings back, in the files `labels` names, each once.
    Undone { findings: u64, labels: Vec<String> },
    /// `findings` new findings of file `label` took their rows' decision, `state` the first's.
    Inherited {
        label: String,
        findings: u64,
        state: State,
    },
    /// A decision's finding was replaced by a check of file `label`: the decision went to the new
    /// one, or with none (`gone`) nowhere.
    Replaced { label: String, gone: bool },
    /// A check of file `label` left the edit with none of its findings, and ended it.
    EditEnded { label: String },
    /// The action did nothing, for this reason.
    Refused { why: Refusal },
    /// File `label` is queued to be checked again once the scan ends.
    QueuedAgain { label: String },
    /// `y` to `Recheck`'s question started checking file `label` again; the scan's line takes its
    /// place once the scan starts.
    CheckingAgain { label: String },
    /// A check again left out file `label`, the first of those no longer on disk.
    NoSuchFile { label: String },
    /// A view switch (`SwitchView`, `OpenView`, `OpenFolder`) is reading the view it opens. The
    /// view shown stays, and works, until it comes.
    OpeningView,
    /// `StartScan` found nothing to check (`files == 0`, or all `cached` files are already
    /// checked).
    ScanNothing { files: u64, cached: u64 },
    /// `StartScan` was cancelled before a scan started.
    ScanCancelled,
    /// `Apply` was cancelled before it started.
    ApplyCancelled,
    /// `Play` asks the player to open file `label` at `at_ms`. With `play`, the video lands
    /// playing, for a Space pressed while the open waited; a later Space goes to the player, which
    /// toggles the video as it lands, and the line stops saying so.
    Opening {
        label: String,
        at_ms: i64,
        play: bool,
    },
    /// The check of file `label`, which `Play` waits for, has not answered in a while: its share
    /// is slow or down. The wait goes on.
    NotAnswering { label: String },
    /// `ClosePlayer` ended `Play`'s wait for the check of file `label`: nothing opens when it
    /// answers.
    StoppedWaiting { label: String },
    /// The player opened it, and left mpv paused or playing.
    Opened { paused: bool },
    /// Where playback is after a `Playback`.
    Played { state: PlayState },
    /// The player closed.
    Closed,
    /// The person turned following on or off.
    Following { on: bool },
    /// The player has no mpv to ask, or none open to close; `asked` is what it was asked.
    NotOpen { asked: Asked },
    /// mpv has no file open.
    NoFile,
    /// mpv is still opening the file.
    StillOpening,
    /// mpv could not open file `label`.
    CouldNotOpen { label: String },
    /// mpv did not answer in the player's time.
    NoAnswer,
    /// mpv closed the connection without answering.
    HungUp,
    /// The video pane could not show video in the player's time.
    NoVideo,
    /// What failed, and its error in the words of whoever made it.
    Failed { what: Failure, error: String },
    /// What a scan warned of as it planned: the first warning, and how many more.
    Warned { first: String, more: u64 },
    /// Preview progress or why a layout could not be used.
    LineBreak { message: String },
}

/// The members a row's decision left as they were ([`status::Kept`]): how many, and the decision
/// of the first.
#[derive(uniffi::Record, Debug, Clone, Copy, PartialEq, Eq)]
pub struct Kept {
    pub findings: u64,
    pub state: State,
}

/// Why an action did nothing ([`status::Refusal`]).
#[derive(uniffi::Enum, Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    /// `Select` named an entry whose findings went, or that the list no longer shows.
    SelectionStays,
    /// `SelectFile` named file `label`, which the files view does not have.
    NotInView { label: String },
    /// `Edit` on a timing fix, which is accepted or rejected, never reworded.
    TimingFix,
    /// `ToggleRetimeSkip` on an ASR retime finding that has already been applied.
    RetimeApplied,
    /// `ToggleRetimeSkip` on a cue whose original time conflicts with a neighbour's ordering.
    RetimeSkipConflict { reason: String },
    /// `Reword` with no text: the edit goes on.
    EmptyWording,
    /// `Reword` on an edit none of whose findings is left.
    EditOutOfDate,
    /// `Accept`, `Reject` or `Reword`: every finding is `state` already, with that wording.
    Already { state: State },
    /// `Clear` on findings none of which is decided.
    NothingToClear,
    /// `Undo` with no decision of this session left.
    NothingToUndo,
    /// `NextFile` on the last file.
    LastFile,
    /// `PreviousFile` on the first file.
    FirstFile,
    /// `Play` on a file not on disk, at `path`.
    FileMissing { path: String },
    /// `Play` on a timing finding no line of whose track moves.
    NothingToOpen,
    /// A new view, apply or a dry run while the scan runs.
    ScanRunning,
    /// A new view, or a check again, while apply runs.
    ApplyRunning,
    /// `Apply` while apply runs.
    AlreadyApplying,
    /// `Apply` with no accepted fix.
    NoAcceptedFixes,
    /// `Recheck` on file `label`, which the scan is checking now.
    BeingChecked { label: String },
    /// `ShowFileFindings`: the filter shows no finding of file `label`.
    NoFindingsShown { label: String },
}

/// What failed, for `Status::Failed` ([`status::Failure`]).
#[derive(uniffi::Enum, Debug, Clone, PartialEq, Eq)]
pub enum Failure {
    /// Writing the decisions: none was saved.
    Save,
    /// Reading another view: the view stays.
    Switch,
    /// Reading file `label` back from the store.
    ReadBack { label: String },
    /// Checking a file again: finding its run, or starting the scan.
    Recheck,
    /// Preparing or starting a new scan (`Action::StartScan`).
    Scan,
    /// Preparing or starting an apply run.
    Apply,
    /// A request mpv refused.
    Mpv,
    /// Starting mpv, or reaching it.
    Player,
}

/// What the player was asked, for `Status::NotOpen` ([`status::Asked`]).
#[derive(uniffi::Enum, Debug, Clone, Copy, PartialEq, Eq)]
pub enum Asked {
    Open,
    Playback,
    Close,
}

/// The open question as data, for a UI to word ([`model::Question`]): what a yes does, with what
/// its words need. Files by the names the list gives them.
#[derive(uniffi::Enum, Debug, Clone, PartialEq, Eq)]
pub enum Question {
    /// Quit, stopping the job under way.
    Quit { stopping: Stopping },
    /// Check file `label` again, with `backend`, the LLM its run was scanned with.
    Recheck { label: String, backend: String },
    /// Apply the view's accepted fixes: `fixes` of them, in `files` files, `applied` of them in
    /// their files already.
    Apply {
        fixes: u64,
        files: u64,
        applied: u64,
    },
}

/// The job a quit would stop, and how far it is ([`progress::Stopping`]).
#[derive(uniffi::Enum, Debug, Clone, PartialEq, Eq)]
pub enum Stopping {
    /// The scan: the files done of those it checks, and the files `Recheck` queued for after it,
    /// which quitting leaves unchecked.
    Scan { done: u64, queued: u64, again: u64 },
    /// Apply, in `kind`: the files done of those with fixes, and where it is.
    Apply {
        kind: ApplyKind,
        done: u64,
        queued: u64,
        at: ApplyAt,
    },
}

/// Where apply is ([`progress::ApplyAt`]), a file by the name the list gives it.
#[derive(uniffi::Enum, Debug, Clone, PartialEq, Eq)]
pub enum ApplyAt {
    /// A file at a stage.
    On { file: String, stage: ApplyStage },
    /// No file at a stage: the next it goes to.
    Before { file: String },
    /// Past its last file.
    Finishing,
    /// It has not said its files yet.
    Starting,
}

/// Where apply is with a file ([`apply::Stage`]).
#[derive(uniffi::Enum, Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApplyStage {
    /// Reading its tracks and finding each fix's events.
    Plan,
    /// Writing the fixed tracks and remuxing with mkvmerge.
    Remux,
    /// Checking the remux against the original.
    Check,
    /// Putting the remux in the original's place.
    Swap,
}

/// Where a scan is with a file it checks ([`progress::Checking`]).
#[derive(uniffi::Enum, Debug, Clone, Copy, PartialEq, Eq)]
pub enum Checking {
    Queued,
    Reading,
    /// Read; `answered` of the `chunks` its lines need have come back from the LLM.
    Asking {
        answered: u64,
        chunks: u64,
    },
}

/// A file a scan is on, by the name the list gives it ([`progress::UnderWay`]).
#[derive(uniffi::Record, Debug, Clone, PartialEq, Eq)]
pub struct UnderWay {
    pub file: String,
    pub stage: Checking,
}

/// What some LLM calls used ([`llm::Spent`]): a scan's, or the view's.
#[derive(uniffi::Record, Debug, Clone, PartialEq)]
pub struct Spent {
    pub calls: u64,
    /// Of them, those whose backend said nothing of what they used: the sums leave them out.
    pub unreported: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    /// The calls that reported a price, and its sum in US dollars, at the provider's API rates.
    pub priced: u64,
    pub cost_usd: f64,
}

/// What a scan came to ([`scan::Summary`]).
#[derive(uniffi::Record, Debug, Clone, PartialEq)]
pub struct ScanSummary {
    pub run: String,
    pub files: u64,
    pub checked: u64,
    pub failed: u64,
    /// Files unchanged since an earlier scan, so not checked again.
    pub cached: u64,
    pub findings: u64,
    /// Of the findings, those of the timing check.
    pub timing: u64,
    pub spent: Spent,
    /// The paths the scan was given, absolute.
    pub paths: Vec<String>,
}

/// What apply came to ([`apply::Summary`]): fixes made (by a dry run, to make), in their files
/// already, left for a fix by hand, and not found; files remuxed, and files it failed on.
#[derive(uniffi::Record, Debug, Clone, Copy, PartialEq, Eq)]
pub struct ApplySummary {
    pub fixed: u64,
    pub already: u64,
    pub by_hand: u64,
    pub not_found: u64,
    pub remuxed: u64,
    pub failed: u64,
}

/// The job under way, or the last to end ([`progress::Job`]), kept until the next starts, or the
/// view changes.
#[derive(uniffi::Enum, Debug, Clone, PartialEq)]
pub enum Job {
    /// A scan preparing (loading config, checking server, or scanning folders) before files are
    /// queued.
    PreparingScan {
        stage: PrepareStage,
        cancelling: bool,
    },
    /// An apply run preparing before files are queued.
    PreparingApply { kind: ApplyKind, cancelling: bool },
    /// A scan running into run `run`; `adding` when it adds to that run, as a re-check does. Of
    /// the files it checks, those done, and of those the ones that failed; the findings it found;
    /// the files it is reading or asking the LLM about; and what its LLM calls have used.
    Scanning {
        run: String,
        adding: bool,
        done: u64,
        queued: u64,
        failed: u64,
        findings: u64,
        under_way: Vec<UnderWay>,
        spent: Spent,
        cancelling: bool,
    },
    /// The last scan, done: its run is its summary's.
    ScanDone { adding: bool, summary: ScanSummary },
    /// The last scan, cancelled with partial results: its run is its summary's.
    ScanCancelled { adding: bool, summary: ScanSummary },
    /// The last scan, failed, and why.
    ScanFailed {
        run: String,
        adding: bool,
        error: String,
    },
    /// Apply running, in `kind`: the files done of those with fixes, where it is, and what the
    /// files done came to.
    Applying {
        kind: ApplyKind,
        done: u64,
        queued: u64,
        at: ApplyAt,
        so_far: ApplySummary,
        cancelling: bool,
    },
    /// The last apply run, done.
    ApplyDone {
        kind: ApplyKind,
        summary: ApplySummary,
        commands: Vec<String>,
        check_hint: Option<String>,
    },
    /// The last apply run, cancelled with partial results.
    ApplyCancelled {
        kind: ApplyKind,
        summary: ApplySummary,
        commands: Vec<String>,
        check_hint: Option<String>,
    },
    /// The last apply run, failed as a whole, and why.
    ApplyFailed { kind: ApplyKind, error: String },
}

/// What a UI hears, in order, from `Session::next_event` ([`session::Event`]).
#[derive(uniffi::Enum, Debug, Clone, PartialEq)]
#[allow(clippy::large_enum_variant)] // as core's, each is made once and moved across
pub enum Event {
    /// What the UI shows changed. `rows`, `files`, `detail`, `logs` and `folders` are none when
    /// they did not, but never in the first event, which carries a splice of each list from empty
    /// even for a run with no findings, and the detail, the logs and the folders even when there
    /// are none.
    Changed {
        rows: Option<Splice>,
        summary: Summary,
        /// The selected finding's detail, when it changed.
        detail: Option<DetailNow>,
        /// The files list's change, as `rows` is the findings list's.
        files: Option<FilesSplice>,
        /// The selected file's logs, when they changed.
        logs: Option<LogsNow>,
        /// The store's show folders, newest first, the whole list when any of it changed.
        folders: Option<Vec<FolderView>>,
    },
    /// Review took one of the UI's actions, and nothing the UI shows changed: the count of actions
    /// taken alone (`Summary::answered`), the rest of the summary as last sent.
    Answered { answered: u64 },
    /// For the UI's player, which runs it and says how it went through `Session::report`.
    Player(PlayerCommand),
    /// The last event: why review could not go on, if it could not, and what is left to say of the
    /// jobs it ran. A job's process groups are ended before it comes.
    Ended {
        fatal: Option<String>,
        outro: Vec<String>,
    },
}

/// What a UI shows of the selected finding beside the list ([`detail::Detail`]), as data each UI
/// words: the one the list has selected, or the first its selected row shows.
#[derive(uniffi::Record, Debug, Clone, PartialEq, Eq)]
pub struct Detail {
    /// Its file, as the store names it.
    pub file: String,
    /// The name the list gives that file.
    pub label: String,
    /// What the row is when the list has a row of several selected.
    pub group: Option<Group>,
    /// Where its line starts, on the occurrence the list goes by; none for a timing finding,
    /// whose fix is a whole track's.
    pub at_ms: Option<i64>,
    /// The track that occurrence is on, or a timing finding's track, when the record of its file
    /// names that track.
    pub track: Option<Track>,
    /// Its line's other occurrences; none are counted for a timing finding.
    pub more: u64,
    pub note: Option<FileNote>,
    /// Where the scan checking its file again is with that file.
    pub checking: Option<Checking>,
    /// The scan read a copy of its file that was cut short.
    pub truncated: Option<Truncated>,
    pub state: State,
    /// The wording is the user's, not the suggestion.
    pub edited: bool,
    /// What apply did, or would do, with its fix.
    pub mark: Option<Mark>,
    pub original: String,
    pub wording: String,
    /// The part of `original` that differs from `wording`, in UTF-16 code units, as QML, NSString
    /// and C# count a string; for a timing finding, all of it, as its two sides are descriptions,
    /// not lines of the file.
    pub original_changed: Span,
    /// The part of `wording` that differs from `original`, in UTF-16 code units; for a timing
    /// finding, all of it.
    pub wording_changed: Span,
    /// Why it was found; empty when nothing says.
    pub reason: String,
    pub kind: Kind,
}

/// The selected finding's detail as it is now: none when nothing is selected. A record of its own,
/// so that "unchanged" (no `DetailNow` in a change) and "now none" stay two things in every
/// language a binding is made for: an optional of an optional is one in some, and no type in C#.
#[derive(uniffi::Record, Debug, Clone, PartialEq, Eq)]
pub struct DetailNow {
    pub detail: Option<Detail>,
}

/// The selected file's logs as they are now: none when the files list is empty. A record of its
/// own, as `DetailNow` is.
#[derive(uniffi::Record, Debug, Clone, PartialEq, Eq)]
pub struct LogsNow {
    pub logs: Option<FileLogs>,
}

/// A part of a string, from `start` up to `end`, in UTF-16 code units.
#[derive(uniffi::Record, Debug, Clone, Copy, PartialEq, Eq)]
pub struct Span {
    pub start: u64,
    pub end: u64,
}

/// A row of several ([`detail::Group`]): the members the filter shows, in the row's order, never
/// none, and how many it hides.
#[derive(uniffi::Record, Debug, Clone, PartialEq, Eq)]
pub struct Group {
    pub members: Vec<Member>,
    pub hidden: u64,
}

/// A member of a row ([`detail::Member`]): the name its file goes by in the list, and a timing
/// finding's fix.
#[derive(uniffi::Record, Debug, Clone, PartialEq, Eq)]
pub struct Member {
    pub label: String,
    pub fix: Option<Fix>,
}

/// A timing finding's fix ([`model::Fix`]).
#[derive(uniffi::Enum, Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fix {
    /// The whole track, by its one stretch's frames, which are late when positive: the fix moves
    /// it earlier.
    Shift { frames: i64 },
    /// Stretches of the track, each by its own frames, or none.
    Partial,
}

/// A track of a finding's file, as its record has it ([`detail::Track`]): mkvmerge's ID, mpv's
/// `sid`, its own name if it has one, and its language (the BCP 47 tag, when it has one).
#[derive(uniffi::Record, Debug, Clone, PartialEq, Eq)]
pub struct Track {
    pub id: u64,
    pub sid: u64,
    pub name: Option<String>,
    pub language: String,
}

/// A copy of a file cut short ([`mkv::Truncated`]): the length its Segment declares, one past its
/// last byte, and the file's own.
#[derive(uniffi::Record, Debug, Clone, Copy, PartialEq, Eq)]
pub struct Truncated {
    pub declared_end: u64,
    pub file_size: u64,
}

/// What apply said of a finding's fix, else that the fix is in its file ([`model::Marked`]). A
/// reason is apply's own words, as a job's error is.
#[derive(uniffi::Enum, Debug, Clone, PartialEq, Eq)]
pub enum Mark {
    /// Left for a fix by hand, and why.
    ByHand {
        why: String,
    },
    NotFound,
    WouldApply,
    /// A dry run found the fix in its file already.
    AlreadyApplied,
    WouldBeByHand {
        why: String,
    },
    WouldNotBeFound,
    /// Apply failed on its file, and why: the fix is not in it.
    Failed {
        why: String,
    },
    /// A dry run failed on its file, and why.
    WouldFail {
        why: String,
    },
    /// Nothing apply said since the view opened: the fix is in its file.
    Applied,
}

/// What differs by kind of finding ([`detail::Kind`]).
#[derive(uniffi::Enum, Debug, Clone, PartialEq, Eq)]
#[allow(clippy::large_enum_variant)] // UniFFI enum variants cannot be boxed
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
    Retime { detail: RetimeDetail },
}

/// Placement method used for an individual subtitle cue ([`asr::place::PlacementClass`]).
#[derive(uniffi::Enum, Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlacementClass {
    VadConfirmed,
    WordOnly,
    GapFilled,
    Shifted,
    Sound,
}

/// Summary and flagged-cue inspection state for an ASR per-line retime finding
/// ([`detail::RetimeDetail`]).
#[derive(uniffi::Record, Debug, Clone, PartialEq, Eq)]
pub struct RetimeDetail {
    pub track_name: String,
    pub paired_tracks: Vec<String>,
    pub audio_track: u64,
    pub audio_name: String,
    pub audio_language: String,
    pub total_cues: u64,
    pub word_match_pct: u8,
    pub has_vad: bool,
    pub median_move_ms: i64,
    pub p90_move_ms: i64,
    pub max_move_ms: i64,
    pub vad_confirmed: u64,
    pub word_only: u64,
    pub gap_filled: u64,
    pub shifted: u64,
    pub sound: u64,
    pub skipped_count: u64,
    pub untouched_blocks: u64,
    pub locked: bool,
    pub flagged: Vec<FlaggedCue>,
    pub opens: Option<RetimeMoment>,
}

/// Default or explicit cue playback point on an ASR retime finding ([`detail::RetimeMoment`]).
#[derive(uniffi::Record, Debug, Clone, Copy, PartialEq, Eq)]
pub struct RetimeMoment {
    pub cue_index: u64,
    pub at_ms: i64,
    pub sid: Option<u64>,
}

/// One flagged cue surfaced for manual spot-checking and optional skip toggling
/// ([`detail::FlaggedCue`]).
#[derive(uniffi::Record, Debug, Clone, PartialEq, Eq)]
pub struct FlaggedCue {
    pub cue_index: u64,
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

/// Part of a track at one offset ([`detail::Stretch`]): how many frames late (early when negative;
/// 0 in sync), from its first line's start to its last line's end; none from the track's start,
/// or to its end.
#[derive(uniffi::Record, Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stretch {
    pub frames: i64,
    pub from_ms: Option<i64>,
    pub to_ms: Option<i64>,
}

/// When a line starts and ends ([`detail::Times`]).
#[derive(uniffi::Record, Debug, Clone, Copy, PartialEq, Eq)]
pub struct Times {
    pub start_ms: i64,
    pub end_ms: i64,
}

/// Where `Play` opens a timing finding ([`list::TimingMoment`]): on the frame that shows the error,
/// or else on the first line of a shifted stretch; on mpv's `sid` for its track.
#[derive(uniffi::Record, Debug, Clone, Copy, PartialEq, Eq)]
pub struct TimingMoment {
    pub at_ms: i64,
    pub sid: Option<u64>,
    pub on_frame: bool,
}

/// One line of the files list ([`session::FileView`]): a file of the run, and where the scan and
/// apply are with it.
#[derive(uniffi::Record, Debug, Clone, PartialEq, Eq)]
pub struct FileView {
    /// The file as the store names it, which `SelectFile` takes.
    pub path: String,
    /// The name it goes by in the list.
    pub label: String,
    /// Where the scan is with it; for a file not scanned since the view opened, as recorded.
    pub stage: ScanStage,
    /// Where the latest apply or dry run is with it, which a UI shows in place of `stage`: none
    /// until that apply queues it, and once a later scan checks it again.
    pub applying: Option<FileApply>,
    /// Distinct lines checked, from its record.
    pub lines: Option<u64>,
    /// Checked for timing alone, with no lines checked by the LLM to count.
    pub timing_only: bool,
}

/// Where a file is in the scan ([`progress::Stage`]). Unlike `Checking`, which is a row's and a
/// detail's, it is the files list's, which shows each stage, and a stage left by a scan that ended.
#[derive(uniffi::Enum, Debug, Clone, PartialEq, Eq)]
pub enum ScanStage {
    /// Waiting for the reader.
    Queued,
    /// Queued by `Recheck` while a scan runs: checked again when it ends.
    QueuedAgain,
    Reading,
    /// Read; `answered` of the `chunks` its lines need have come back from the LLM.
    Asking {
        answered: u64,
        chunks: u64,
    },
    Done {
        findings: u64,
    },
    /// Why the scan could not check it, in the scan's words.
    Failed {
        error: String,
    },
}

/// Where a file is in the latest apply run ([`progress::ApplyStage`]).
#[derive(uniffi::Enum, Debug, Clone, PartialEq, Eq)]
pub enum FileApply {
    /// It has fixes, and apply has not reached it.
    Queued {
        kind: ApplyKind,
    },
    At {
        kind: ApplyKind,
        stage: ApplyStage,
    },
    /// Done, in `kind`; whether it was remuxed, and what became of its fixes.
    Done {
        kind: ApplyKind,
        remuxed: bool,
        counts: ApplyCounts,
    },
    /// Why apply failed on it, in apply's words.
    Failed {
        kind: ApplyKind,
        error: String,
    },
}

/// What apply said of a file's fixes, counted ([`progress::Counts`]): made (by a dry run, to
/// make), in the file already, left for a fix by hand, and not found.
#[derive(uniffi::Record, Debug, Clone, Copy, PartialEq, Eq)]
pub struct ApplyCounts {
    pub applied: u64,
    pub already: u64,
    pub by_hand: u64,
    pub not_found: u64,
}

/// A change to the files list the UI holds ([`session::Splice`]), as `Splice` is to the rows.
#[derive(uniffi::Record, Debug, Clone, PartialEq, Eq)]
pub struct FilesSplice {
    pub at: u64,
    pub removed: u64,
    pub inserted: Vec<FileView>,
}

/// What the scan and the screen's applies wrote for the selected file ([`session::FileLogs`]):
/// lines of text, in the jobs' words.
#[derive(uniffi::Record, Debug, Clone, PartialEq, Eq)]
pub struct FileLogs {
    pub log: Vec<String>,
    pub apply_log: Vec<String>,
}

/// One of the store's show folders ([`session::FolderView`]): the folders every run's files sit
/// in, a folder inside another left out, for a UI to open one with `OpenFolder`.
#[derive(uniffi::Record, Debug, Clone, PartialEq, Eq)]
pub struct FolderView {
    /// The folder as the store names its files' paths, which `OpenFolder` takes.
    pub path: String,
    /// What its view is called once open.
    pub name: String,
    /// How many of the findings recorded under it are pending.
    pub to_review: u64,
    /// The view shown is of paths, one of which is this folder or a path inside it.
    pub open: bool,
}

/// What a UI asks of review ([`update::Action`]): each of core's actions. While a question is
/// open, every action but `Answer`, `Interrupt` and the UI's own (`SetFollowing`, `Wake`) lets
/// it go and does nothing else.
#[derive(uniffi::Enum, Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// Quit; while a job runs, ask first (the summary's `question`).
    Quit,
    /// As `Quit`, asking first while a job runs; but a second, with the question open, quits.
    Interrupt,
    /// Select the entry this key names. A member of a collapsed row selects its row; a key whose
    /// entry the list does not show leaves the selection where it is, and the status line says so.
    Select {
        key: EntryKey,
    },
    /// Select the entry `by` places on in the list as shown, or back when negative, stopping at
    /// its first and last: at an end, the entry already selected. Review works it out from its own
    /// selection, so that each of several quick moves starts where the one before ended.
    Move {
        by: i32,
    },
    /// Expand the selected row into its members, or collapse it (from the row or a member).
    Toggle,
    /// Select `key` as the list shows it and expand or collapse it in one step.
    ToggleEntry {
        key: EntryKey,
    },
    /// Select the next (or with `back`, previous) shown entry matching `query`.
    Find {
        query: String,
        back: bool,
    },
    /// Show the findings under this filter, the selection kept on its finding's row.
    SetFilter {
        filter: Filter,
    },
    /// Select the first entry of the next file in the list, or of the file before.
    NextFile,
    PreviousFile,
    Accept,
    Reject,
    /// Put the selected entry's decided findings back to pending.
    Clear,
    Undo,
    /// Start rewording the selected entry: the summary's `edit` gives the wording to start from.
    Edit,
    /// Accept the edit's findings with this wording.
    Reword {
        wording: String,
    },
    CancelEdit,
    PreviewLineBreak,
    UseLineBreak {
        preview: u64,
    },
    CancelLineBreak {
        preview: u64,
    },
    ShowPane {
        pane: Pane,
    },
    /// Open the other view of the findings: from a run's, the run's folders; from a paths view,
    /// the newest run that named the selected file. Not while a job runs.
    SwitchView,
    /// Open the view these words select (`[run | paths…]`, as `Session::open` takes them) in place
    /// of the one shown. Should it fail, the view stays, and the status line says why. Not while a
    /// job runs.
    OpenView {
        selector: Vec<String>,
    },
    /// Open the view of every file recorded under this folder, a `FolderView`'s path, in place of
    /// the one shown, whether or not the folder is on disk. Should it fail, the view stays, and the
    /// status line says why. Not while a job runs.
    OpenFolder {
        folder: String,
    },
    /// Apply the view's accepted fixes, once asked; with `dry_run`, at once, saying what would
    /// change and writing nothing.
    Apply {
        dry_run: bool,
    },
    /// Apply accepted fixes in the requested mode and target.
    RunApply {
        request: ApplyRequest,
    },
    /// Start a new scan on a background worker thread and switch into its folder view once
    /// planned.
    StartScan {
        request: ScanRequest,
    },
    /// Cooperatively cancel the active job between steps.
    CancelJob,
    /// Open the selected entry's moment in the player.
    Play,
    /// Open or seek mpv to a specific cue of the focused ASR retime finding.
    PlayRetimeCue {
        cue_index: u64,
    },
    /// Toggle skip on a specific cue of the focused ASR retime finding.
    ToggleRetimeSkip {
        cue_index: u64,
    },
    /// The UI's setting of whether its video follows the selection, sent as review starts and at
    /// each change. On, each change that selects another row while a video is open switches the
    /// video to that row's moment once the selection has rested, and turning it on with the video
    /// on another row switches it at once. It lets no question or message go.
    SetFollowing {
        on: bool,
    },
    /// The person's press to switch whether the video follows the selection.
    ToggleFollowing,
    /// What a UI sends at the time review asks to be woken: a follow of the selection come due
    /// opens the selected entry's moment as `Play` does, unless the video was last opened for it;
    /// but not as the person's press, so a message on the status line stays through the open's own
    /// words, and a finding with nothing to open says nothing. Before that time, or under a
    /// question or an edit, it does nothing, and it lets no question or message go.
    Wake,
    ClosePlayer,
    /// The person's press of Play/Pause. `shows_play`: the UI's button reads Play (`Some(true)`)
    /// or Pause (`Some(false)`); none where the UI has no word of its own, and review goes by what
    /// it last heard of mpv's pause. `may_open`: false where a press must not open a finding (the
    /// window's greyed episode view). With no video open, it opens the selected entry to play.
    /// With the video left where it is as the selection moves (`SetFollowing` off), a press on a
    /// paused video opened for another moment than the selected entry's opens that entry's moment
    /// to play. Any other press goes to the player.
    PlayPause {
        shows_play: Option<bool>,
        may_open: bool,
    },
    /// A playback key. `Playback::Pause` is the press of Play/Pause with no word of the UI's own,
    /// which may open: `PlayPause` with `shows_play` none and `may_open` true.
    Playback {
        playback: Playback,
    },
    /// Answer the open question: yes, or let it go.
    Answer {
        yes: bool,
    },
    /// Select the file at this path in the files list. A path the list does not have leaves the
    /// selection where it is, and the status line says so.
    SelectFile {
        path: String,
    },
    /// The findings, on the first entry with one of the selected file's.
    ShowFileFindings,
    /// Check the selected file again, once asked.
    Recheck,
    /// Check the file at this path again, once asked, without moving `file_selected`.
    RecheckFile {
        path: String,
    },
    /// Only lets the status message go: what a UI sends for a key, button or click with no action
    /// of its own.
    Dismiss,
}

/// One of mpv's options for the one file a load opens ([`player::FileOption`]), as `--name=value`
/// names it: words the player hands mpv as they are.
#[derive(uniffi::Record, Debug, Clone, PartialEq, Eq)]
pub struct FileOption {
    pub name: String,
    pub value: String,
}

/// What went wrong with a player command ([`player::PlayerError`]), for review to make its message
/// of (`Status`), which each UI words.
#[derive(uniffi::Enum, Debug, Clone, PartialEq, Eq)]
pub enum PlayerError {
    /// No mpv to ask, or nothing open in it to close.
    NotOpen,
    /// mpv has no file open.
    NoFile,
    /// mpv is still opening the file: it names it, but has no position yet.
    StillOpening,
    /// mpv could not open this file: its load ended on an error.
    CouldNotOpen { file: String },
    /// mpv did not answer a request within the player's time.
    NoAnswer,
    /// mpv closed the connection without answering.
    HungUp,
    /// The video pane could not show video within the player's time.
    NoVideo,
    /// mpv refused a request: its words.
    Mpv(String),
    /// Anything else: starting mpv, or reaching it.
    Failed(String),
}

/// What the UI's player says of a command it ran, or later of a file it had said was open
/// ([`session::PlayerReport`]). A failure is a variant of its own: UniFFI has no `Result` to
/// carry it in.
#[derive(uniffi::Enum, Debug, Clone, PartialEq, Eq)]
pub enum PlayerReport {
    /// The moment opened, and whether mpv was left paused there.
    Opened { paused: bool },
    /// Why an `Open` failed.
    OpenFailed { error: PlayerError },
    /// Where playback is after a `Playback`.
    Played { state: PlayState },
    /// Why a `Playback` failed.
    PlayFailed { error: PlayerError },
    /// The player closed, or why not.
    Closed { error: Option<PlayerError> },
    /// A file the player had said was open failed after all: a load that outlasted the player's
    /// wait for it, then ended on an error.
    Failed { error: PlayerError },
}

/// A position or a count, as UniFFI carries it: it has no `usize`, and no Rust target's is wider
/// than a u64.
fn wide(n: usize) -> u64 {
    n as u64
}

/// Inverse of [`wide`] for cue indices crossing into core: saturates on 32-bit targets so an
/// out-of-range index stays out of bounds rather than wrapping to a valid cue.
fn narrow(n: u64) -> usize {
    usize::try_from(n).unwrap_or(usize::MAX)
}

/// `chars`, a range of `s`'s characters as core counts them (Rust's `char`s), in UTF-16 code
/// units, as the UIs count: a character past U+FFFF takes two.
fn utf16(s: &str, chars: &Range<usize>) -> Span {
    let units = |n: usize| s.chars().take(n).map(char::len_utf16).sum::<usize>();
    Span {
        start: wide(units(chars.start)),
        end: wide(units(chars.end)),
    }
}

impl From<apply::ApplyKind> for ApplyKind {
    fn from(kind: apply::ApplyKind) -> ApplyKind {
        match kind {
            apply::ApplyKind::Apply => ApplyKind::Apply,
            apply::ApplyKind::DryRun => ApplyKind::DryRun,
            apply::ApplyKind::TracksOnly => ApplyKind::TracksOnly,
            apply::ApplyKind::Check => ApplyKind::Check,
        }
    }
}

impl From<ApplyMode> for apply::Mode {
    fn from(mode: ApplyMode) -> apply::Mode {
        match mode {
            ApplyMode::Apply { backup, full } => apply::Mode::Apply { backup, full },
            ApplyMode::DryRun => apply::Mode::DryRun,
            ApplyMode::TracksOnly { dir } => apply::Mode::TracksOnly(PathBuf::from(dir)),
            ApplyMode::Check { full } => apply::Mode::Check { full },
        }
    }
}

impl From<apply::Mode> for ApplyMode {
    fn from(mode: apply::Mode) -> ApplyMode {
        match mode {
            apply::Mode::Apply { backup, full } => ApplyMode::Apply { backup, full },
            apply::Mode::DryRun => ApplyMode::DryRun,
            apply::Mode::TracksOnly(dir) => ApplyMode::TracksOnly {
                dir: dir.to_string_lossy().into_owned(),
            },
            apply::Mode::Check { full } => ApplyMode::Check { full },
        }
    }
}

impl From<ApplyTarget> for update::ApplyTarget {
    fn from(target: ApplyTarget) -> update::ApplyTarget {
        match target {
            ApplyTarget::Current => update::ApplyTarget::Current,
            ApplyTarget::Folder { path } => update::ApplyTarget::Folder(path),
            ApplyTarget::Paths { paths } => {
                update::ApplyTarget::Paths(paths.into_iter().map(PathBuf::from).collect())
            }
        }
    }
}

impl From<update::ApplyTarget> for ApplyTarget {
    fn from(target: update::ApplyTarget) -> ApplyTarget {
        match target {
            update::ApplyTarget::Current => ApplyTarget::Current,
            update::ApplyTarget::Folder(path) => ApplyTarget::Folder { path },
            update::ApplyTarget::Paths(paths) => ApplyTarget::Paths {
                paths: paths
                    .into_iter()
                    .map(|p| p.to_string_lossy().into_owned())
                    .collect(),
            },
        }
    }
}

impl From<ApplyRequest> for update::ApplyRequest {
    fn from(request: ApplyRequest) -> update::ApplyRequest {
        let ApplyRequest {
            target,
            mode,
            karaoke,
        } = request;
        update::ApplyRequest {
            target: target.into(),
            mode: mode.into(),
            karaoke,
        }
    }
}

impl From<update::ApplyRequest> for ApplyRequest {
    fn from(request: update::ApplyRequest) -> ApplyRequest {
        let update::ApplyRequest {
            target,
            mode,
            karaoke,
        } = request;
        ApplyRequest {
            target: target.into(),
            mode: mode.into(),
            karaoke,
        }
    }
}

impl From<scan::ScanConfig> for ScanConfig {
    fn from(config: scan::ScanConfig) -> ScanConfig {
        let scan::ScanConfig {
            entries,
            default_llm,
            presets,
            config_error,
            asr_configured,
            asr_enabled,
        } = config;
        ScanConfig {
            entries,
            default_llm,
            presets,
            config_error,
            asr_configured,
            asr_enabled,
        }
    }
}

impl From<ScanRequest> for update::ScanRequest {
    fn from(request: ScanRequest) -> update::ScanRequest {
        let ScanRequest {
            paths,
            llm,
            langs,
            force,
            asr_enabled,
            asr_only,
        } = request;
        update::ScanRequest {
            paths: paths.into_iter().map(PathBuf::from).collect(),
            llm,
            langs,
            force,
            asr_enabled,
            asr_only,
        }
    }
}

impl From<update::ScanRequest> for ScanRequest {
    fn from(request: update::ScanRequest) -> ScanRequest {
        let update::ScanRequest {
            paths,
            llm,
            langs,
            force,
            asr_enabled,
            asr_only,
        } = request;
        ScanRequest {
            paths: paths
                .into_iter()
                .map(|p| p.to_string_lossy().into_owned())
                .collect(),
            llm,
            langs,
            force,
            asr_enabled,
            asr_only,
        }
    }
}

impl From<llm::Wait> for Wait {
    fn from(wait: llm::Wait) -> Wait {
        match wait {
            llm::Wait::KeyCommand(line) => Wait::KeyCommand { line },
            llm::Wait::Asking(line) => Wait::Asking { line },
            llm::Wait::Loading(line) => Wait::Loading { line },
        }
    }
}

impl From<progress::PrepareStage> for PrepareStage {
    fn from(stage: progress::PrepareStage) -> PrepareStage {
        match stage {
            progress::PrepareStage::Starting => PrepareStage::Starting,
            progress::PrepareStage::ScanningFolders => PrepareStage::ScanningFolders,
            progress::PrepareStage::Waiting(wait) => PrepareStage::Waiting { wait: wait.into() },
        }
    }
}

impl From<model::EntryKey> for EntryKey {
    fn from(key: model::EntryKey) -> EntryKey {
        match key {
            model::EntryKey::Row(ids) => EntryKey::Row(ids),
            model::EntryKey::Member(id) => EntryKey::Member(id),
        }
    }
}

impl From<EntryKey> for model::EntryKey {
    fn from(key: EntryKey) -> model::EntryKey {
        match key {
            EntryKey::Row(ids) => model::EntryKey::Row(ids),
            EntryKey::Member(id) => model::EntryKey::Member(id),
        }
    }
}

impl From<store::State> for State {
    fn from(state: store::State) -> State {
        match state {
            store::State::Pending => State::Pending,
            store::State::Accepted => State::Accepted,
            store::State::Rejected => State::Rejected,
        }
    }
}

impl From<list::Filter> for Filter {
    fn from(filter: list::Filter) -> Filter {
        match filter {
            list::Filter::All => Filter::All,
            list::Filter::Only(store::State::Pending) => Filter::Pending,
            list::Filter::Only(store::State::Accepted) => Filter::Accepted,
            list::Filter::Only(store::State::Rejected) => Filter::Rejected,
        }
    }
}

impl From<Filter> for list::Filter {
    fn from(filter: Filter) -> list::Filter {
        match filter {
            Filter::All => list::Filter::All,
            Filter::Pending => list::Filter::Only(store::State::Pending),
            Filter::Accepted => list::Filter::Only(store::State::Accepted),
            Filter::Rejected => list::Filter::Only(store::State::Rejected),
        }
    }
}

impl From<model::Pane> for Pane {
    fn from(pane: model::Pane) -> Pane {
        match pane {
            model::Pane::Findings => Pane::Findings,
            model::Pane::Files => Pane::Files,
        }
    }
}

impl From<Pane> for model::Pane {
    fn from(pane: Pane) -> model::Pane {
        match pane {
            Pane::Findings => model::Pane::Findings,
            Pane::Files => model::Pane::Files,
        }
    }
}

impl From<player::Playback> for Playback {
    fn from(playback: player::Playback) -> Playback {
        match playback {
            player::Playback::Pause => Playback::Pause,
            player::Playback::Seek(seconds) => Playback::Seek(seconds),
            player::Playback::NextFrame => Playback::NextFrame,
            player::Playback::PreviousFrame => Playback::PreviousFrame,
            player::Playback::SetAudio(aid) => Playback::SetAudio { aid: wide(aid) },
        }
    }
}

impl From<Playback> for player::Playback {
    fn from(playback: Playback) -> player::Playback {
        match playback {
            Playback::Pause => player::Playback::Pause,
            Playback::Seek(seconds) => player::Playback::Seek(seconds),
            Playback::NextFrame => player::Playback::NextFrame,
            Playback::PreviousFrame => player::Playback::PreviousFrame,
            Playback::SetAudio { aid } => player::Playback::SetAudio(narrow(aid)),
        }
    }
}

impl From<PlayState> for player::PlayState {
    fn from(state: PlayState) -> player::PlayState {
        let PlayState { paused, at_ms } = state;
        player::PlayState { paused, at_ms }
    }
}

impl From<player::PlayState> for PlayState {
    fn from(state: player::PlayState) -> PlayState {
        let player::PlayState { paused, at_ms } = state;
        PlayState { paused, at_ms }
    }
}

impl From<player::Moment> for Moment {
    fn from(moment: player::Moment) -> Moment {
        let player::Moment {
            file,
            start_us,
            sid,
            aid,
        } = moment;
        Moment {
            file,
            start_us,
            sid: sid.map(wide),
            aid: aid.map(wide),
        }
    }
}

impl From<player::FileOption> for FileOption {
    fn from(option: player::FileOption) -> FileOption {
        let player::FileOption { name, value } = option;
        FileOption { name, value }
    }
}

impl From<player::How> for How {
    fn from(how: player::How) -> How {
        match how {
            player::How::Seek => How::Seek,
            player::How::Load => How::Load,
        }
    }
}

impl From<player::PlayerCommand> for PlayerCommand {
    fn from(command: player::PlayerCommand) -> PlayerCommand {
        match command {
            player::PlayerCommand::Open {
                moment,
                how,
                options,
                play,
                force_pause,
                existing_only: _,
            } => PlayerCommand::Open {
                moment: moment.into(),
                how: how.into(),
                options: options.into_iter().map(FileOption::from).collect(),
                play,
                force_pause,
            },
            player::PlayerCommand::Playback(playback) => PlayerCommand::Playback(playback.into()),
            player::PlayerCommand::Close => PlayerCommand::Close,
        }
    }
}

impl From<session::EntryView> for EntryView {
    fn from(view: session::EntryView) -> EntryView {
        let session::EntryView {
            key,
            state,
            is_member,
            expanded,
            label,
            shown,
            total,
            at_ms,
            original,
            wording,
            style,
            marks,
            track,
            fixes,
            checking,
            note,
            mixed,
            check,
            original_changed,
            wording_changed,
            reason,
            file,
            editable,
        } = view;
        EntryView {
            key: key.into(),
            state: state.map(State::from),
            is_member,
            expanded,
            label,
            shown: wide(shown),
            total: wide(total),
            at_ms,
            original_changed: utf16(&original, &original_changed),
            wording_changed: utf16(&wording, &wording_changed),
            original,
            wording,
            style,
            marks: marks
                .into_iter()
                .map(|(kind, n)| MarkCount {
                    kind: kind.into(),
                    findings: wide(n),
                })
                .collect(),
            track: track.map(ListTrack::from),
            fixes: fixes
                .into_iter()
                .map(|(fix, n)| FixCount {
                    fix: fix.into(),
                    findings: wide(n),
                })
                .collect(),
            checking,
            note: note.map(FileNote::from),
            mixed,
            check: check.into(),
            reason,
            file,
            editable,
        }
    }
}

impl From<store::Check> for Check {
    fn from(check: store::Check) -> Check {
        match check {
            store::Check::Llm => Check::Llm,
            store::Check::Timing => Check::Timing,
            store::Check::Asr => Check::Asr,
        }
    }
}

impl From<model::MarkKind> for MarkKind {
    fn from(kind: model::MarkKind) -> MarkKind {
        match kind {
            model::MarkKind::ByHand => MarkKind::ByHand,
            model::MarkKind::NotFound => MarkKind::NotFound,
            model::MarkKind::WouldApply => MarkKind::WouldApply,
            model::MarkKind::AlreadyApplied => MarkKind::AlreadyApplied,
            model::MarkKind::WouldBeByHand => MarkKind::WouldBeByHand,
            model::MarkKind::WouldNotBeFound => MarkKind::WouldNotBeFound,
            model::MarkKind::Failed => MarkKind::Failed,
            model::MarkKind::WouldFail => MarkKind::WouldFail,
            model::MarkKind::Applied => MarkKind::Applied,
        }
    }
}

impl From<model::ListTrack> for ListTrack {
    fn from(track: model::ListTrack) -> ListTrack {
        let model::ListTrack {
            id,
            name,
            language,
            apart,
        } = track;
        ListTrack {
            id: wide(id),
            name,
            language,
            apart,
        }
    }
}

impl From<model::FileNote> for FileNote {
    fn from(note: model::FileNote) -> FileNote {
        match note {
            model::FileNote::Changed => FileNote::Changed,
            model::FileNote::Missing => FileNote::Missing,
        }
    }
}

impl From<session::Splice> for Splice {
    fn from(splice: session::Splice) -> Splice {
        let session::Splice {
            at,
            removed,
            inserted,
        } = splice;
        Splice {
            at: wide(at),
            removed: wide(removed),
            inserted: inserted.into_iter().map(EntryView::from).collect(),
        }
    }
}

impl From<session::Summary> for Summary {
    fn from(summary: session::Summary) -> Summary {
        let session::Summary {
            has_review,
            title,
            selected,
            status,
            pending,
            accepted,
            rejected,
            apply_files,
            apply_already,
            busy,
            stamping,
            open_follows,
            saving,
            video_open,
            video_row,
            held,
            wake,
            filter,
            pane,
            edit,
            can_preview_line_break,
            line_break_preview,
            question,
            job,
            waiting,
            file_selected,
            spent,
            of_paths,
            view_paths,
            last_find,
            answered,
            finding,
        } = summary;
        Summary {
            has_review,
            title,
            selected: selected.map(wide),
            status: status.map(Status::from),
            pending: wide(pending),
            accepted: wide(accepted),
            rejected: wide(rejected),
            apply_files: wide(apply_files),
            apply_already: wide(apply_already),
            busy,
            stamping,
            open_follows,
            saving,
            video_open,
            video_row: video_row.map(wide),
            held,
            wake_ms: wake.map(|at| {
                // Rounded up. `as_millisecond` truncates toward zero: up before the epoch, where
                // the fraction is negative and adds nothing, and down after it, where it adds one.
                at.as_millisecond() + i64::from(at.subsec_nanosecond() % 1_000_000 > 0)
            }),
            filter: filter.into(),
            pane: pane.into(),
            edit: edit.map(Editing::from),
            can_preview_line_break,
            line_break_preview: line_break_preview.map(LineBreakPreview::from),
            question: question.map(Question::from),
            job: job.map(Job::from),
            waiting: waiting.map(Wait::from),
            file_selected: file_selected.map(wide),
            spent: spent.into(),
            of_paths,
            view_paths,
            last_find: last_find.map(FindOutcome::from),
            answered,
            finding,
        }
    }
}

impl From<model::FindOutcome> for FindOutcome {
    fn from(outcome: model::FindOutcome) -> FindOutcome {
        FindOutcome {
            seq: outcome.seq,
            matched: outcome.matched,
        }
    }
}

impl From<model::LineBreakPreview> for LineBreakPreview {
    fn from(preview: model::LineBreakPreview) -> Self {
        Self {
            id: preview.id,
            source_rows: preview.source_rows,
            result_rows: preview.result_rows,
            events: wide(preview.events),
            tracks: wide(preview.tracks),
        }
    }
}

impl From<session::Editing> for Editing {
    fn from(edit: session::Editing) -> Editing {
        let session::Editing { entry, wording } = edit;
        Editing {
            entry: entry.into(),
            wording,
        }
    }
}

impl From<status::Status> for Status {
    fn from(status: status::Status) -> Status {
        match status {
            status::Status::LineBreak { message } => Status::LineBreak { message },
            status::Status::Decided {
                state,
                findings,
                replaced,
                kept,
            } => Status::Decided {
                state: state.into(),
                findings: wide(findings),
                replaced: wide(replaced),
                kept: kept.map(Kept::from),
            },
            status::Status::Cleared { findings } => Status::Cleared {
                findings: wide(findings),
            },
            status::Status::RetimeSkip { cue_index, skipped } => Status::RetimeSkip {
                cue_index: wide(cue_index),
                skipped,
            },
            status::Status::Undone { findings, labels } => Status::Undone {
                findings: wide(findings),
                labels,
            },
            status::Status::Inherited {
                label,
                findings,
                state,
            } => Status::Inherited {
                label,
                findings: wide(findings),
                state: state.into(),
            },
            status::Status::Replaced { label, gone } => Status::Replaced { label, gone },
            status::Status::EditEnded { label } => Status::EditEnded { label },
            status::Status::Refused(why) => Status::Refused { why: why.into() },
            status::Status::QueuedAgain { label } => Status::QueuedAgain { label },
            status::Status::CheckingAgain { label } => Status::CheckingAgain { label },
            status::Status::NoSuchFile { label } => Status::NoSuchFile { label },
            status::Status::OpeningView => Status::OpeningView,
            status::Status::ScanNothing { files, cached } => Status::ScanNothing {
                files: wide(files),
                cached: wide(cached),
            },
            status::Status::ScanCancelled => Status::ScanCancelled,
            status::Status::ApplyCancelled => Status::ApplyCancelled,
            status::Status::Opening { label, at_ms, play } => {
                Status::Opening { label, at_ms, play }
            }
            status::Status::NotAnswering { label } => Status::NotAnswering { label },
            status::Status::StoppedWaiting { label } => Status::StoppedWaiting { label },
            status::Status::Opened { paused } => Status::Opened { paused },
            status::Status::Played(state) => Status::Played {
                state: state.into(),
            },
            status::Status::Closed => Status::Closed,
            status::Status::Following { on } => Status::Following { on },
            status::Status::NotOpen { asked } => Status::NotOpen {
                asked: asked.into(),
            },
            status::Status::NoFile => Status::NoFile,
            status::Status::StillOpening => Status::StillOpening,
            status::Status::CouldNotOpen { label } => Status::CouldNotOpen { label },
            status::Status::NoAnswer => Status::NoAnswer,
            status::Status::HungUp => Status::HungUp,
            status::Status::NoVideo => Status::NoVideo,
            status::Status::Failed { what, error } => Status::Failed {
                what: what.into(),
                error,
            },
            status::Status::Warned { first, more } => Status::Warned {
                first,
                more: wide(more),
            },
        }
    }
}

impl From<status::Kept> for Kept {
    fn from(kept: status::Kept) -> Kept {
        let status::Kept { findings, state } = kept;
        Kept {
            findings: wide(findings),
            state: state.into(),
        }
    }
}

impl From<status::Refusal> for Refusal {
    fn from(why: status::Refusal) -> Refusal {
        match why {
            status::Refusal::SelectionStays => Refusal::SelectionStays,
            status::Refusal::NotInView { label } => Refusal::NotInView { label },
            status::Refusal::TimingFix => Refusal::TimingFix,
            status::Refusal::RetimeApplied => Refusal::RetimeApplied,
            status::Refusal::RetimeSkipConflict { reason } => {
                Refusal::RetimeSkipConflict { reason }
            }
            status::Refusal::EmptyWording => Refusal::EmptyWording,
            status::Refusal::EditOutOfDate => Refusal::EditOutOfDate,
            status::Refusal::Already { state } => Refusal::Already {
                state: state.into(),
            },
            status::Refusal::NothingToClear => Refusal::NothingToClear,
            status::Refusal::NothingToUndo => Refusal::NothingToUndo,
            status::Refusal::LastFile => Refusal::LastFile,
            status::Refusal::FirstFile => Refusal::FirstFile,
            status::Refusal::FileMissing { path } => Refusal::FileMissing { path },
            status::Refusal::NothingToOpen => Refusal::NothingToOpen,
            status::Refusal::ScanRunning => Refusal::ScanRunning,
            status::Refusal::ApplyRunning => Refusal::ApplyRunning,
            status::Refusal::AlreadyApplying => Refusal::AlreadyApplying,
            status::Refusal::NoAcceptedFixes => Refusal::NoAcceptedFixes,
            status::Refusal::BeingChecked { label } => Refusal::BeingChecked { label },
            status::Refusal::NoFindingsShown { label } => Refusal::NoFindingsShown { label },
        }
    }
}

impl From<status::Failure> for Failure {
    fn from(what: status::Failure) -> Failure {
        match what {
            status::Failure::Save => Failure::Save,
            status::Failure::Switch => Failure::Switch,
            status::Failure::ReadBack { label } => Failure::ReadBack { label },
            status::Failure::Recheck => Failure::Recheck,
            status::Failure::Scan => Failure::Scan,
            status::Failure::Apply => Failure::Apply,
            status::Failure::Mpv => Failure::Mpv,
            status::Failure::Player => Failure::Player,
        }
    }
}

impl From<status::Asked> for Asked {
    fn from(asked: status::Asked) -> Asked {
        match asked {
            status::Asked::Open => Asked::Open,
            status::Asked::Playback => Asked::Playback,
            status::Asked::Close => Asked::Close,
        }
    }
}

impl From<model::Question> for Question {
    fn from(question: model::Question) -> Question {
        match question {
            model::Question::Quit(stopping) => Question::Quit {
                stopping: stopping.into(),
            },
            model::Question::Recheck { label, backend } => Question::Recheck { label, backend },
            model::Question::Apply {
                fixes,
                files,
                applied,
            } => Question::Apply {
                fixes: wide(fixes),
                files: wide(files),
                applied: wide(applied),
            },
        }
    }
}

impl From<progress::Stopping> for Stopping {
    fn from(stopping: progress::Stopping) -> Stopping {
        match stopping {
            progress::Stopping::Scan {
                done,
                queued,
                again,
            } => Stopping::Scan {
                done: wide(done),
                queued: wide(queued),
                again: wide(again),
            },
            progress::Stopping::Apply {
                kind,
                done,
                queued,
                at,
            } => Stopping::Apply {
                kind: kind.into(),
                done: wide(done),
                queued: wide(queued),
                at: at.into(),
            },
        }
    }
}

impl From<progress::ApplyAt> for ApplyAt {
    fn from(at: progress::ApplyAt) -> ApplyAt {
        match at {
            progress::ApplyAt::On { file, stage } => ApplyAt::On {
                file,
                stage: stage.into(),
            },
            progress::ApplyAt::Before { file } => ApplyAt::Before { file },
            progress::ApplyAt::Finishing => ApplyAt::Finishing,
            progress::ApplyAt::Starting => ApplyAt::Starting,
        }
    }
}

impl From<apply::Stage> for ApplyStage {
    fn from(stage: apply::Stage) -> ApplyStage {
        match stage {
            apply::Stage::Plan => ApplyStage::Plan,
            apply::Stage::Remux => ApplyStage::Remux,
            apply::Stage::Check => ApplyStage::Check,
            apply::Stage::Swap => ApplyStage::Swap,
        }
    }
}

impl From<progress::Checking> for Checking {
    fn from(checking: progress::Checking) -> Checking {
        match checking {
            progress::Checking::Queued => Checking::Queued,
            progress::Checking::Reading => Checking::Reading,
            progress::Checking::Asking { answered, chunks } => Checking::Asking {
                answered: wide(answered),
                chunks: wide(chunks),
            },
        }
    }
}

impl From<progress::UnderWay> for UnderWay {
    fn from(under_way: progress::UnderWay) -> UnderWay {
        let progress::UnderWay { file, stage } = under_way;
        UnderWay {
            file,
            stage: stage.into(),
        }
    }
}

impl From<llm::Spent> for Spent {
    fn from(spent: llm::Spent) -> Spent {
        let llm::Spent {
            calls,
            unreported,
            input_tokens,
            output_tokens,
            priced,
            cost_usd,
        } = spent;
        Spent {
            calls: wide(calls),
            unreported: wide(unreported),
            input_tokens,
            output_tokens,
            priced: wide(priced),
            cost_usd,
        }
    }
}

impl From<scan::Summary> for ScanSummary {
    fn from(summary: scan::Summary) -> ScanSummary {
        let scan::Summary {
            run,
            files,
            checked,
            failed,
            cached,
            findings,
            timing,
            asr: _,
            asr_failed: _,
            spent,
            // Said in words on the status line, as `Status::Warned`.
            unrecorded: _,
            paths,
        } = summary;
        ScanSummary {
            run,
            files: wide(files),
            checked: wide(checked),
            failed: wide(failed),
            cached: wide(cached),
            findings: wide(findings),
            timing: wide(timing),
            spent: spent.into(),
            paths: paths
                .iter()
                .map(|p| p.to_string_lossy().into_owned())
                .collect(),
        }
    }
}

impl From<apply::Summary> for ApplySummary {
    fn from(summary: apply::Summary) -> ApplySummary {
        let apply::Summary {
            fixed,
            already,
            by_hand,
            not_found,
            remuxed,
            failed,
        } = summary;
        ApplySummary {
            fixed: wide(fixed),
            already: wide(already),
            by_hand: wide(by_hand),
            not_found: wide(not_found),
            remuxed: wide(remuxed),
            failed: wide(failed),
        }
    }
}

impl From<progress::Job> for Job {
    fn from(job: progress::Job) -> Job {
        match job {
            progress::Job::PreparingScan { stage, cancelling } => Job::PreparingScan {
                stage: stage.into(),
                cancelling,
            },
            progress::Job::PreparingApply { kind, cancelling } => Job::PreparingApply {
                kind: kind.into(),
                cancelling,
            },
            progress::Job::Scanning {
                run,
                adding,
                done,
                queued,
                failed,
                findings,
                under_way,
                spent,
                cancelling,
            } => Job::Scanning {
                run,
                adding,
                done: wide(done),
                queued: wide(queued),
                failed: wide(failed),
                findings: wide(findings),
                under_way: under_way.into_iter().map(UnderWay::from).collect(),
                spent: spent.into(),
                cancelling,
            },
            // The run is named again in the summary, which a scan that ended keeps.
            progress::Job::Scanned {
                run: _,
                adding,
                ended: JobEnd::Done(summary),
            } => Job::ScanDone {
                adding,
                summary: summary.into(),
            },
            progress::Job::Scanned {
                run: _,
                adding,
                ended: JobEnd::Cancelled(summary),
            } => Job::ScanCancelled {
                adding,
                summary: summary.into(),
            },
            progress::Job::Scanned {
                run,
                adding,
                ended: JobEnd::Failed(error),
            } => Job::ScanFailed { run, adding, error },
            progress::Job::Applying {
                kind,
                done,
                queued,
                at,
                so_far,
                cancelling,
            } => Job::Applying {
                kind: kind.into(),
                done: wide(done),
                queued: wide(queued),
                at: at.into(),
                so_far: so_far.into(),
                cancelling,
            },
            progress::Job::Applied {
                kind,
                ended: JobEnd::Done(summary),
                commands,
                check_hint,
            } => Job::ApplyDone {
                kind: kind.into(),
                summary: summary.into(),
                commands,
                check_hint,
            },
            progress::Job::Applied {
                kind,
                ended: JobEnd::Cancelled(summary),
                commands,
                check_hint,
            } => Job::ApplyCancelled {
                kind: kind.into(),
                summary: summary.into(),
                commands,
                check_hint,
            },
            progress::Job::Applied {
                kind,
                ended: JobEnd::Failed(error),
                commands: _,
                check_hint: _,
            } => Job::ApplyFailed {
                kind: kind.into(),
                error,
            },
        }
    }
}

impl From<session::Event> for Event {
    fn from(event: session::Event) -> Event {
        match event {
            session::Event::Changed {
                rows,
                summary,
                detail,
                files,
                logs,
                folders,
            } => Event::Changed {
                rows: rows.map(Splice::from),
                summary: summary.into(),
                detail: detail.map(|now| DetailNow {
                    detail: now.map(Detail::from),
                }),
                files: files.map(FilesSplice::from),
                logs: logs.map(|now| LogsNow {
                    logs: now.map(FileLogs::from),
                }),
                folders: folders.map(|all| all.into_iter().map(FolderView::from).collect()),
            },
            session::Event::Answered { answered } => Event::Answered { answered },
            session::Event::Player(command) => Event::Player(command.into()),
            session::Event::Ended { fatal, outro } => Event::Ended { fatal, outro },
        }
    }
}

impl From<detail::Detail> for Detail {
    fn from(d: detail::Detail) -> Detail {
        let detail::Detail {
            file,
            label,
            group,
            at_ms,
            track,
            more,
            note,
            checking,
            truncated,
            state,
            edited,
            mark,
            original,
            wording,
            original_changed,
            wording_changed,
            reason,
            kind,
        } = d;
        Detail {
            file,
            label,
            group: group.map(Group::from),
            at_ms,
            track: track.map(Track::from),
            more: wide(more),
            note: note.map(FileNote::from),
            checking: checking.map(Checking::from),
            truncated: truncated.map(Truncated::from),
            state: state.into(),
            edited,
            mark: mark.map(Mark::from),
            original_changed: utf16(&original, &original_changed),
            wording_changed: utf16(&wording, &wording_changed),
            original,
            wording,
            reason,
            kind: kind.into(),
        }
    }
}

impl From<detail::Group> for Group {
    fn from(group: detail::Group) -> Group {
        let detail::Group { members, hidden } = group;
        Group {
            members: members.into_iter().map(Member::from).collect(),
            hidden: wide(hidden),
        }
    }
}

impl From<detail::Member> for Member {
    fn from(member: detail::Member) -> Member {
        let detail::Member { label, fix } = member;
        Member {
            label,
            fix: fix.map(Fix::from),
        }
    }
}

impl From<model::Fix> for Fix {
    fn from(fix: model::Fix) -> Fix {
        match fix {
            model::Fix::Shift(frames) => Fix::Shift { frames },
            model::Fix::Partial => Fix::Partial,
        }
    }
}

impl From<detail::Track> for Track {
    fn from(track: detail::Track) -> Track {
        let detail::Track {
            id,
            sid,
            name,
            language,
        } = track;
        Track {
            id: wide(id),
            sid: wide(sid),
            name,
            language,
        }
    }
}

impl From<mkv::Truncated> for Truncated {
    fn from(truncated: mkv::Truncated) -> Truncated {
        let mkv::Truncated {
            declared_end,
            file_size,
        } = truncated;
        Truncated {
            declared_end,
            file_size,
        }
    }
}

impl From<model::Marked> for Mark {
    fn from(marked: model::Marked) -> Mark {
        match marked {
            model::Marked::Said(model::Mark::ByHand(why)) => Mark::ByHand { why },
            model::Marked::Said(model::Mark::NotFound) => Mark::NotFound,
            model::Marked::Said(model::Mark::WouldApply) => Mark::WouldApply,
            model::Marked::Said(model::Mark::AlreadyApplied) => Mark::AlreadyApplied,
            model::Marked::Said(model::Mark::WouldBeByHand(why)) => Mark::WouldBeByHand { why },
            model::Marked::Said(model::Mark::WouldNotBeFound) => Mark::WouldNotBeFound,
            model::Marked::Said(model::Mark::Failed(why)) => Mark::Failed { why },
            model::Marked::Said(model::Mark::WouldFail(why)) => Mark::WouldFail { why },
            model::Marked::Applied => Mark::Applied,
        }
    }
}

impl From<detail::Kind> for Kind {
    fn from(kind: detail::Kind) -> Kind {
        match kind {
            detail::Kind::Line { before, after } => Kind::Line { before, after },
            detail::Kind::Timing {
                stretches,
                unshifted,
                opens,
            } => Kind::Timing {
                stretches: stretches.into_iter().map(Stretch::from).collect(),
                unshifted: unshifted.into_iter().map(Times::from).collect(),
                opens: opens.map(TimingMoment::from),
            },
            detail::Kind::Retime(detail) => Kind::Retime {
                detail: (*detail).into(),
            },
        }
    }
}

impl From<asr::place::PlacementClass> for PlacementClass {
    fn from(class: asr::place::PlacementClass) -> PlacementClass {
        match class {
            asr::place::PlacementClass::VadConfirmed => PlacementClass::VadConfirmed,
            asr::place::PlacementClass::WordOnly => PlacementClass::WordOnly,
            asr::place::PlacementClass::GapFilled => PlacementClass::GapFilled,
            asr::place::PlacementClass::Shifted => PlacementClass::Shifted,
            asr::place::PlacementClass::Sound => PlacementClass::Sound,
        }
    }
}

impl From<detail::RetimeDetail> for RetimeDetail {
    fn from(detail: detail::RetimeDetail) -> RetimeDetail {
        let detail::RetimeDetail {
            track_name,
            paired_tracks,
            audio_track,
            audio_name,
            audio_language,
            total_cues,
            word_match_pct,
            has_vad,
            median_move_ms,
            p90_move_ms,
            max_move_ms,
            vad_confirmed,
            word_only,
            gap_filled,
            shifted,
            sound,
            skipped_count,
            untouched_blocks,
            locked,
            flagged,
            opens,
        } = detail;
        RetimeDetail {
            track_name,
            paired_tracks,
            audio_track: wide(audio_track),
            audio_name,
            audio_language,
            total_cues: wide(total_cues),
            word_match_pct,
            has_vad,
            median_move_ms,
            p90_move_ms,
            max_move_ms,
            vad_confirmed: wide(vad_confirmed),
            word_only: wide(word_only),
            gap_filled: wide(gap_filled),
            shifted: wide(shifted),
            sound: wide(sound),
            skipped_count: wide(skipped_count),
            untouched_blocks: wide(untouched_blocks),
            locked,
            flagged: flagged.into_iter().map(FlaggedCue::from).collect(),
            opens: opens.map(RetimeMoment::from),
        }
    }
}

impl From<detail::RetimeMoment> for RetimeMoment {
    fn from(moment: detail::RetimeMoment) -> RetimeMoment {
        let detail::RetimeMoment {
            cue_index,
            at_ms,
            sid,
        } = moment;
        RetimeMoment {
            cue_index: wide(cue_index),
            at_ms,
            sid: sid.map(wide),
        }
    }
}

impl From<detail::FlaggedCue> for FlaggedCue {
    fn from(cue: detail::FlaggedCue) -> FlaggedCue {
        let detail::FlaggedCue {
            cue_index,
            old_start_ms,
            new_start_ms,
            move_ms,
            duration_ms,
            class,
            reason,
            text,
            skipped,
            skip_conflict,
        } = cue;
        FlaggedCue {
            cue_index: wide(cue_index),
            old_start_ms,
            new_start_ms,
            move_ms,
            duration_ms,
            class: class.into(),
            reason,
            text,
            skipped,
            skip_conflict,
        }
    }
}

impl From<detail::Stretch> for Stretch {
    fn from(stretch: detail::Stretch) -> Stretch {
        let detail::Stretch {
            frames,
            from_ms,
            to_ms,
        } = stretch;
        Stretch {
            frames,
            from_ms,
            to_ms,
        }
    }
}

impl From<detail::Times> for Times {
    fn from(times: detail::Times) -> Times {
        let detail::Times { start_ms, end_ms } = times;
        Times { start_ms, end_ms }
    }
}

impl From<list::TimingMoment> for TimingMoment {
    fn from(moment: list::TimingMoment) -> TimingMoment {
        let list::TimingMoment {
            at_ms,
            sid,
            on_frame,
        } = moment;
        TimingMoment {
            at_ms,
            sid: sid.map(wide),
            on_frame,
        }
    }
}

impl From<session::FileView> for FileView {
    fn from(view: session::FileView) -> FileView {
        let session::FileView {
            path,
            label,
            stage,
            applying,
            lines,
            timing_only,
        } = view;
        FileView {
            path,
            label,
            stage: stage.into(),
            applying: applying.map(FileApply::from),
            lines: lines.map(wide),
            timing_only,
        }
    }
}

impl From<progress::Stage> for ScanStage {
    fn from(stage: progress::Stage) -> ScanStage {
        match stage {
            progress::Stage::Queued => ScanStage::Queued,
            progress::Stage::QueuedAgain => ScanStage::QueuedAgain,
            progress::Stage::Reading => ScanStage::Reading,
            progress::Stage::Asking { answered, chunks } => ScanStage::Asking {
                answered: wide(answered),
                chunks: wide(chunks),
            },
            progress::Stage::Done { findings } => ScanStage::Done {
                findings: wide(findings),
            },
            progress::Stage::Failed(error) => ScanStage::Failed { error },
        }
    }
}

impl From<progress::ApplyStage> for FileApply {
    fn from(stage: progress::ApplyStage) -> FileApply {
        match stage {
            progress::ApplyStage::Queued(kind) => FileApply::Queued { kind: kind.into() },
            progress::ApplyStage::At { kind, stage } => FileApply::At {
                kind: kind.into(),
                stage: stage.into(),
            },
            progress::ApplyStage::Done {
                kind,
                remuxed,
                counts,
            } => FileApply::Done {
                kind: kind.into(),
                remuxed,
                counts: counts.into(),
            },
            progress::ApplyStage::Failed { kind, error } => FileApply::Failed {
                kind: kind.into(),
                error,
            },
        }
    }
}

impl From<progress::Counts> for ApplyCounts {
    fn from(counts: progress::Counts) -> ApplyCounts {
        let progress::Counts {
            applied,
            already,
            by_hand,
            not_found,
        } = counts;
        ApplyCounts {
            applied: wide(applied),
            already: wide(already),
            by_hand: wide(by_hand),
            not_found: wide(not_found),
        }
    }
}

impl From<session::Splice<session::FileView>> for FilesSplice {
    fn from(splice: session::Splice<session::FileView>) -> FilesSplice {
        let session::Splice {
            at,
            removed,
            inserted,
        } = splice;
        FilesSplice {
            at: wide(at),
            removed: wide(removed),
            inserted: inserted.into_iter().map(FileView::from).collect(),
        }
    }
}

impl From<session::FileLogs> for FileLogs {
    fn from(logs: session::FileLogs) -> FileLogs {
        let session::FileLogs { log, apply_log } = logs;
        FileLogs { log, apply_log }
    }
}

impl From<session::FolderView> for FolderView {
    fn from(folder: session::FolderView) -> FolderView {
        let session::FolderView {
            path,
            name,
            to_review,
            open,
        } = folder;
        FolderView {
            path,
            name,
            to_review: wide(to_review),
            open,
        }
    }
}

impl From<Action> for update::Action {
    fn from(action: Action) -> update::Action {
        match action {
            Action::Quit => update::Action::Quit,
            Action::Interrupt => update::Action::Interrupt,
            Action::Select { key } => update::Action::Select(key.into()),
            Action::Move { by } => update::Action::Move(by),
            Action::Toggle => update::Action::Toggle,
            Action::ToggleEntry { key } => update::Action::ToggleEntry(key.into()),
            Action::Find { query, back } => update::Action::Find { query, back },
            Action::SetFilter { filter } => update::Action::SetFilter(filter.into()),
            Action::NextFile => update::Action::NextFile,
            Action::PreviousFile => update::Action::PreviousFile,
            Action::Accept => update::Action::Accept,
            Action::Reject => update::Action::Reject,
            Action::Clear => update::Action::Clear,
            Action::Undo => update::Action::Undo,
            Action::Edit => update::Action::Edit,
            Action::Reword { wording } => update::Action::Reword(wording),
            Action::CancelEdit => update::Action::CancelEdit,
            Action::PreviewLineBreak => update::Action::PreviewLineBreak,
            Action::UseLineBreak { preview } => update::Action::UseLineBreak { preview },
            Action::CancelLineBreak { preview } => update::Action::CancelLineBreak { preview },
            Action::ShowPane { pane } => update::Action::ShowPane(pane.into()),
            Action::SwitchView => update::Action::SwitchView,
            Action::OpenView { selector } => update::Action::OpenView(selector),
            Action::OpenFolder { folder } => update::Action::OpenFolder(folder),
            Action::Apply { dry_run } => update::Action::Apply { dry_run },
            Action::RunApply { request } => update::Action::RunApply(request.into()),
            Action::StartScan { request } => update::Action::StartScan(request.into()),
            Action::CancelJob => update::Action::CancelJob,
            Action::Play => update::Action::Play,
            Action::PlayRetimeCue { cue_index } => update::Action::PlayRetimeCue {
                cue_index: narrow(cue_index),
            },
            Action::ToggleRetimeSkip { cue_index } => update::Action::ToggleRetimeSkip {
                cue_index: narrow(cue_index),
            },
            Action::SetFollowing { on } => update::Action::SetFollowing(on),
            Action::ToggleFollowing => update::Action::ToggleFollowing,
            Action::Wake => update::Action::Wake,
            Action::ClosePlayer => update::Action::ClosePlayer,
            Action::PlayPause {
                shows_play,
                may_open,
            } => update::Action::PlayPause {
                shows_play,
                may_open,
            },
            Action::Playback { playback } => update::Action::Playback(playback.into()),
            Action::Answer { yes } => update::Action::Answer(yes),
            Action::SelectFile { path } => update::Action::SelectFile(path),
            Action::ShowFileFindings => update::Action::ShowFileFindings,
            Action::Recheck => update::Action::Recheck,
            Action::RecheckFile { path } => update::Action::RecheckFile(path),
            Action::Dismiss => update::Action::Dismiss,
        }
    }
}

/// The other way, which nothing sends: it names every core action, so that one added to core
/// fails the build here until it crosses.
impl From<update::Action> for Action {
    fn from(action: update::Action) -> Action {
        match action {
            update::Action::Quit => Action::Quit,
            update::Action::Interrupt => Action::Interrupt,
            update::Action::Select(key) => Action::Select { key: key.into() },
            update::Action::Move(by) => Action::Move { by },
            update::Action::Toggle => Action::Toggle,
            update::Action::ToggleEntry(key) => Action::ToggleEntry { key: key.into() },
            update::Action::Find { query, back } => Action::Find { query, back },
            update::Action::SetFilter(filter) => Action::SetFilter {
                filter: filter.into(),
            },
            update::Action::NextFile => Action::NextFile,
            update::Action::PreviousFile => Action::PreviousFile,
            update::Action::Accept => Action::Accept,
            update::Action::Reject => Action::Reject,
            update::Action::Clear => Action::Clear,
            update::Action::Undo => Action::Undo,
            update::Action::Edit => Action::Edit,
            update::Action::Reword(wording) => Action::Reword { wording },
            update::Action::CancelEdit => Action::CancelEdit,
            update::Action::PreviewLineBreak => Action::PreviewLineBreak,
            update::Action::UseLineBreak { preview } => Action::UseLineBreak { preview },
            update::Action::CancelLineBreak { preview } => Action::CancelLineBreak { preview },
            update::Action::ShowPane(pane) => Action::ShowPane { pane: pane.into() },
            update::Action::SwitchView => Action::SwitchView,
            update::Action::OpenView(selector) => Action::OpenView { selector },
            update::Action::OpenFolder(folder) => Action::OpenFolder { folder },
            update::Action::Apply { dry_run } => Action::Apply { dry_run },
            update::Action::RunApply(request) => Action::RunApply {
                request: request.into(),
            },
            update::Action::StartScan(request) => Action::StartScan {
                request: request.into(),
            },
            update::Action::CancelJob => Action::CancelJob,
            update::Action::Play => Action::Play,
            update::Action::PlayRetimeCue { cue_index } => Action::PlayRetimeCue {
                cue_index: wide(cue_index),
            },
            update::Action::ToggleRetimeSkip { cue_index } => Action::ToggleRetimeSkip {
                cue_index: wide(cue_index),
            },
            update::Action::SetFollowing(on) => Action::SetFollowing { on },
            update::Action::ToggleFollowing => Action::ToggleFollowing,
            update::Action::Wake => Action::Wake,
            update::Action::ClosePlayer => Action::ClosePlayer,
            update::Action::PlayPause {
                shows_play,
                may_open,
            } => Action::PlayPause {
                shows_play,
                may_open,
            },
            update::Action::Playback(playback) => Action::Playback {
                playback: playback.into(),
            },
            update::Action::Answer(yes) => Action::Answer { yes },
            update::Action::SelectFile(path) => Action::SelectFile { path },
            update::Action::ShowFileFindings => Action::ShowFileFindings,
            update::Action::Recheck => Action::Recheck,
            update::Action::RecheckFile(path) => Action::RecheckFile { path },
            update::Action::Dismiss => Action::Dismiss,
        }
    }
}

impl From<PlayerError> for player::PlayerError {
    fn from(error: PlayerError) -> player::PlayerError {
        match error {
            PlayerError::NotOpen => player::PlayerError::NotOpen,
            PlayerError::NoFile => player::PlayerError::NoFile,
            PlayerError::StillOpening => player::PlayerError::StillOpening,
            PlayerError::CouldNotOpen { file } => player::PlayerError::CouldNotOpen { file },
            PlayerError::NoAnswer => player::PlayerError::NoAnswer,
            PlayerError::HungUp => player::PlayerError::HungUp,
            PlayerError::NoVideo => player::PlayerError::NoVideo,
            PlayerError::Mpv(error) => player::PlayerError::Mpv(error),
            PlayerError::Failed(error) => player::PlayerError::Failed(error),
        }
    }
}

impl From<PlayerReport> for session::PlayerReport {
    fn from(report: PlayerReport) -> session::PlayerReport {
        match report {
            PlayerReport::Opened { paused } => {
                session::PlayerReport::Opened(Ok(player::Opened { paused }))
            }
            PlayerReport::OpenFailed { error } => session::PlayerReport::Opened(Err(error.into())),
            PlayerReport::Played { state } => session::PlayerReport::Played(Ok(state.into())),
            PlayerReport::PlayFailed { error } => session::PlayerReport::Played(Err(error.into())),
            PlayerReport::Closed { error } => {
                session::PlayerReport::Closed(error.map_or(Ok(()), |e| Err(e.into())))
            }
            PlayerReport::Failed { error } => session::PlayerReport::Failed(error.into()),
        }
    }
}

impl From<ToolRequest> for tools::ToolRequest {
    fn from(request: ToolRequest) -> tools::ToolRequest {
        match request {
            ToolRequest::Timing { paths, langs } => tools::ToolRequest::Timing {
                paths: paths.into_iter().map(PathBuf::from).collect(),
                langs,
            },
            ToolRequest::Audio { paths } => tools::ToolRequest::Audio {
                paths: paths.into_iter().map(PathBuf::from).collect(),
            },
            ToolRequest::Retime { paths, langs } => tools::ToolRequest::Retime {
                paths: paths.into_iter().map(PathBuf::from).collect(),
                langs,
            },
        }
    }
}

impl From<tools::ToolRequest> for ToolRequest {
    fn from(request: tools::ToolRequest) -> ToolRequest {
        match request {
            tools::ToolRequest::Timing { paths, langs } => ToolRequest::Timing {
                paths: paths
                    .into_iter()
                    .map(|p| p.to_string_lossy().into_owned())
                    .collect(),
                langs,
            },
            tools::ToolRequest::Audio { paths } => ToolRequest::Audio {
                paths: paths
                    .into_iter()
                    .map(|p| p.to_string_lossy().into_owned())
                    .collect(),
            },
            tools::ToolRequest::Retime { paths, langs } => ToolRequest::Retime {
                paths: paths
                    .into_iter()
                    .map(|p| p.to_string_lossy().into_owned())
                    .collect(),
                langs,
            },
        }
    }
}

impl From<tools::timing::TimingVerdictKind> for TimingVerdictKind {
    fn from(kind: tools::timing::TimingVerdictKind) -> TimingVerdictKind {
        match kind {
            tools::timing::TimingVerdictKind::InSync => TimingVerdictKind::InSync,
            tools::timing::TimingVerdictKind::Shifted => TimingVerdictKind::Shifted,
            tools::timing::TimingVerdictKind::Partial => TimingVerdictKind::Partial,
            tools::timing::TimingVerdictKind::Conflict => TimingVerdictKind::Conflict,
            tools::timing::TimingVerdictKind::TooFew => TimingVerdictKind::TooFew,
            tools::timing::TimingVerdictKind::Unclear => TimingVerdictKind::Unclear,
            tools::timing::TimingVerdictKind::Unsupported => TimingVerdictKind::Unsupported,
            tools::timing::TimingVerdictKind::ReadError => TimingVerdictKind::ReadError,
        }
    }
}

impl From<TimingVerdictKind> for tools::timing::TimingVerdictKind {
    fn from(kind: TimingVerdictKind) -> tools::timing::TimingVerdictKind {
        match kind {
            TimingVerdictKind::InSync => tools::timing::TimingVerdictKind::InSync,
            TimingVerdictKind::Shifted => tools::timing::TimingVerdictKind::Shifted,
            TimingVerdictKind::Partial => tools::timing::TimingVerdictKind::Partial,
            TimingVerdictKind::Conflict => tools::timing::TimingVerdictKind::Conflict,
            TimingVerdictKind::TooFew => tools::timing::TimingVerdictKind::TooFew,
            TimingVerdictKind::Unclear => tools::timing::TimingVerdictKind::Unclear,
            TimingVerdictKind::Unsupported => tools::timing::TimingVerdictKind::Unsupported,
            TimingVerdictKind::ReadError => tools::timing::TimingVerdictKind::ReadError,
        }
    }
}

impl From<tools::timing::TimingRangeRow> for TimingRangeRow {
    fn from(row: tools::timing::TimingRangeRow) -> TimingRangeRow {
        let tools::timing::TimingRangeRow {
            label,
            from,
            to,
            start_ms,
            sample_ms,
            sample_exact_frame,
        } = row;
        TimingRangeRow {
            label,
            from,
            to,
            start_ms,
            sample_ms,
            sample_exact_frame,
        }
    }
}

impl From<TimingRangeRow> for tools::timing::TimingRangeRow {
    fn from(row: TimingRangeRow) -> tools::timing::TimingRangeRow {
        let TimingRangeRow {
            label,
            from,
            to,
            start_ms,
            sample_ms,
            sample_exact_frame,
        } = row;
        tools::timing::TimingRangeRow {
            label,
            from,
            to,
            start_ms,
            sample_ms,
            sample_exact_frame,
        }
    }
}

impl From<tools::timing::TimingStyleRow> for TimingStyleRow {
    fn from(row: tools::timing::TimingStyleRow) -> TimingStyleRow {
        let tools::timing::TimingStyleRow {
            style,
            counts,
            used,
        } = row;
        TimingStyleRow {
            style,
            counts,
            used,
        }
    }
}

impl From<TimingStyleRow> for tools::timing::TimingStyleRow {
    fn from(row: TimingStyleRow) -> tools::timing::TimingStyleRow {
        let TimingStyleRow {
            style,
            counts,
            used,
        } = row;
        tools::timing::TimingStyleRow {
            style,
            counts,
            used,
        }
    }
}

impl From<tools::timing::TrackTimingItem> for TimingTrackReport {
    fn from(item: tools::timing::TrackTimingItem) -> TimingTrackReport {
        let tools::timing::TrackTimingItem {
            track_id,
            track_name,
            sid,
            verdict_kind,
            verdict_label,
            own_verdict_label,
            is_issue,
            detail,
            sync_command,
            stretches,
            sample_ms,
            sample_exact_frame,
            rival_note,
            shared_note,
            mixed_note,
            offset_headers,
            style_rows,
            wide_peaks,
        } = item;
        TimingTrackReport {
            track_id: wide(track_id),
            track_name,
            sid: sid.map(wide),
            verdict_kind: verdict_kind.into(),
            verdict_label,
            own_verdict_label,
            is_issue,
            detail,
            sync_command,
            stretches: stretches.into_iter().map(TimingRangeRow::from).collect(),
            sample_ms,
            sample_exact_frame,
            rival_note,
            shared_note,
            mixed_note,
            offset_headers,
            style_rows: style_rows.into_iter().map(TimingStyleRow::from).collect(),
            wide_peaks,
        }
    }
}

impl From<TimingTrackReport> for tools::timing::TrackTimingItem {
    fn from(report: TimingTrackReport) -> tools::timing::TrackTimingItem {
        let TimingTrackReport {
            track_id,
            track_name,
            sid,
            verdict_kind,
            verdict_label,
            own_verdict_label,
            is_issue,
            detail,
            sync_command,
            stretches,
            sample_ms,
            sample_exact_frame,
            rival_note,
            shared_note,
            mixed_note,
            offset_headers,
            style_rows,
            wide_peaks,
        } = report;
        tools::timing::TrackTimingItem {
            track_id: narrow(track_id),
            track_name,
            sid: sid.map(narrow),
            verdict_kind: verdict_kind.into(),
            verdict_label,
            own_verdict_label,
            is_issue,
            detail,
            sync_command,
            stretches: stretches
                .into_iter()
                .map(tools::timing::TimingRangeRow::from)
                .collect(),
            sample_ms,
            sample_exact_frame,
            rival_note,
            shared_note,
            mixed_note,
            offset_headers,
            style_rows: style_rows
                .into_iter()
                .map(tools::timing::TimingStyleRow::from)
                .collect(),
            wide_peaks,
        }
    }
}

impl From<tools::timing::FileTimingReport> for TimingFileReport {
    fn from(report: tools::timing::FileTimingReport) -> TimingFileReport {
        let tools::timing::FileTimingReport {
            path,
            label,
            truncated_warning,
            video_fps,
            cuts_summary,
            error,
            tracks,
            rendered_text,
            rendered_verbose_text,
        } = report;
        TimingFileReport {
            path,
            label,
            truncated_warning,
            video_fps,
            cuts_summary,
            error,
            tracks: tracks.into_iter().map(TimingTrackReport::from).collect(),
            rendered_text,
            rendered_verbose_text,
        }
    }
}

impl From<TimingFileReport> for tools::timing::FileTimingReport {
    fn from(report: TimingFileReport) -> tools::timing::FileTimingReport {
        let TimingFileReport {
            path,
            label,
            truncated_warning,
            video_fps,
            cuts_summary,
            error,
            tracks,
            rendered_text,
            rendered_verbose_text,
        } = report;
        tools::timing::FileTimingReport {
            path,
            label,
            truncated_warning,
            video_fps,
            cuts_summary,
            error,
            tracks: tracks
                .into_iter()
                .map(tools::timing::TrackTimingItem::from)
                .collect(),
            rendered_text,
            rendered_verbose_text,
        }
    }
}

impl From<tools::ToolEvent> for ToolEvent {
    fn from(event: tools::ToolEvent) -> ToolEvent {
        match event {
            tools::ToolEvent::Started {
                total,
                warnings,
                errors,
            } => ToolEvent::Started {
                total: wide(total),
                warnings,
                errors,
            },
            tools::ToolEvent::TimingFile {
                done,
                total,
                report,
            } => ToolEvent::TimingFile {
                done: wide(done),
                total: wide(total),
                report: report.into(),
            },
            tools::ToolEvent::AudioFile {
                done,
                total,
                report,
            } => ToolEvent::AudioFile {
                done: wide(done),
                total: wide(total),
                report: report.into(),
            },
            tools::ToolEvent::RetimeFile {
                done,
                total,
                report,
            } => ToolEvent::RetimeFile {
                done: wide(done),
                total: wide(total),
                report: report.into(),
            },
            tools::ToolEvent::Finished { cancelled, failed } => ToolEvent::Finished {
                cancelled,
                failed: wide(failed),
            },
        }
    }
}

impl From<ToolEvent> for tools::ToolEvent {
    fn from(event: ToolEvent) -> tools::ToolEvent {
        match event {
            ToolEvent::Started {
                total,
                warnings,
                errors,
            } => tools::ToolEvent::Started {
                total: narrow(total),
                warnings,
                errors,
            },
            ToolEvent::TimingFile {
                done,
                total,
                report,
            } => tools::ToolEvent::TimingFile {
                done: narrow(done),
                total: narrow(total),
                report: report.into(),
            },
            ToolEvent::AudioFile {
                done,
                total,
                report,
            } => tools::ToolEvent::AudioFile {
                done: narrow(done),
                total: narrow(total),
                report: report.into(),
            },
            ToolEvent::RetimeFile {
                done,
                total,
                report,
            } => tools::ToolEvent::RetimeFile {
                done: narrow(done),
                total: narrow(total),
                report: report.into(),
            },
            ToolEvent::Finished { cancelled, failed } => tools::ToolEvent::Finished {
                cancelled,
                failed: narrow(failed),
            },
        }
    }
}

impl From<asr::models::AsrModelsDefaults> for AsrModelsDefaults {
    fn from(d: asr::models::AsrModelsDefaults) -> AsrModelsDefaults {
        let asr::models::AsrModelsDefaults {
            default_dir,
            config_path,
            has_asr_feature,
            whisper_filename,
            vad_filename,
        } = d;
        AsrModelsDefaults {
            default_dir,
            config_path,
            has_asr_feature,
            whisper_filename,
            vad_filename,
        }
    }
}

impl From<AsrModelsDefaults> for asr::models::AsrModelsDefaults {
    fn from(d: AsrModelsDefaults) -> asr::models::AsrModelsDefaults {
        let AsrModelsDefaults {
            default_dir,
            config_path,
            has_asr_feature,
            whisper_filename,
            vad_filename,
        } = d;
        asr::models::AsrModelsDefaults {
            default_dir,
            config_path,
            has_asr_feature,
            whisper_filename,
            vad_filename,
        }
    }
}

impl From<AsrModelsRequest> for asr::models::AsrModelsRequest {
    fn from(r: AsrModelsRequest) -> asr::models::AsrModelsRequest {
        let AsrModelsRequest {
            dest_dir,
            vad_only,
            force,
        } = r;
        asr::models::AsrModelsRequest {
            dest_dir: dest_dir.map(PathBuf::from),
            vad_only,
            force,
        }
    }
}

impl From<asr::models::AsrModelsRequest> for AsrModelsRequest {
    fn from(r: asr::models::AsrModelsRequest) -> AsrModelsRequest {
        let asr::models::AsrModelsRequest {
            dest_dir,
            vad_only,
            force,
        } = r;
        AsrModelsRequest {
            dest_dir: dest_dir.map(|p| p.to_string_lossy().into_owned()),
            vad_only,
            force,
        }
    }
}

impl From<asr::models::AsrModelsEvent> for AsrModelsEvent {
    fn from(ev: asr::models::AsrModelsEvent) -> AsrModelsEvent {
        match ev {
            asr::models::AsrModelsEvent::Progress {
                model_index,
                total_models,
                filename,
                downloaded,
                total,
            } => AsrModelsEvent::Progress {
                model_index,
                total_models,
                filename,
                downloaded,
                total,
            },
            asr::models::AsrModelsEvent::ModelDone {
                model_index,
                total_models,
                filename,
                up_to_date,
                bytes,
            } => AsrModelsEvent::ModelDone {
                model_index,
                total_models,
                filename,
                up_to_date,
                bytes,
            },
            asr::models::AsrModelsEvent::Finished {
                cancelled,
                error,
                dest_dir,
                snippet,
                config_path,
                has_asr_feature,
            } => AsrModelsEvent::Finished {
                cancelled,
                error,
                dest_dir,
                snippet,
                config_path,
                has_asr_feature,
            },
        }
    }
}

impl From<AsrModelsEvent> for asr::models::AsrModelsEvent {
    fn from(ev: AsrModelsEvent) -> asr::models::AsrModelsEvent {
        match ev {
            AsrModelsEvent::Progress {
                model_index,
                total_models,
                filename,
                downloaded,
                total,
            } => asr::models::AsrModelsEvent::Progress {
                model_index,
                total_models,
                filename,
                downloaded,
                total,
            },
            AsrModelsEvent::ModelDone {
                model_index,
                total_models,
                filename,
                up_to_date,
                bytes,
            } => asr::models::AsrModelsEvent::ModelDone {
                model_index,
                total_models,
                filename,
                up_to_date,
                bytes,
            },
            AsrModelsEvent::Finished {
                cancelled,
                error,
                dest_dir,
                snippet,
                config_path,
                has_asr_feature,
            } => asr::models::AsrModelsEvent::Finished {
                cancelled,
                error,
                dest_dir,
                snippet,
                config_path,
                has_asr_feature,
            },
        }
    }
}

impl From<tools::audio::AudioVerdictKind> for AudioVerdictKind {
    fn from(kind: tools::audio::AudioVerdictKind) -> AudioVerdictKind {
        match kind {
            tools::audio::AudioVerdictKind::Reference => AudioVerdictKind::Reference,
            tools::audio::AudioVerdictKind::InSync => AudioVerdictKind::InSync,
            tools::audio::AudioVerdictKind::FollowsOff => AudioVerdictKind::FollowsOff,
            tools::audio::AudioVerdictKind::Off => AudioVerdictKind::Off,
            tools::audio::AudioVerdictKind::Drifts => AudioVerdictKind::Drifts,
            tools::audio::AudioVerdictKind::Matched => AudioVerdictKind::Matched,
            tools::audio::AudioVerdictKind::Alone => AudioVerdictKind::Alone,
            tools::audio::AudioVerdictKind::TooQuiet => AudioVerdictKind::TooQuiet,
        }
    }
}

impl From<AudioVerdictKind> for tools::audio::AudioVerdictKind {
    fn from(kind: AudioVerdictKind) -> tools::audio::AudioVerdictKind {
        match kind {
            AudioVerdictKind::Reference => tools::audio::AudioVerdictKind::Reference,
            AudioVerdictKind::InSync => tools::audio::AudioVerdictKind::InSync,
            AudioVerdictKind::FollowsOff => tools::audio::AudioVerdictKind::FollowsOff,
            AudioVerdictKind::Off => tools::audio::AudioVerdictKind::Off,
            AudioVerdictKind::Drifts => tools::audio::AudioVerdictKind::Drifts,
            AudioVerdictKind::Matched => tools::audio::AudioVerdictKind::Matched,
            AudioVerdictKind::Alone => tools::audio::AudioVerdictKind::Alone,
            AudioVerdictKind::TooQuiet => tools::audio::AudioVerdictKind::TooQuiet,
        }
    }
}

impl From<tools::audio::AudioWindowLag> for AudioWindowLag {
    fn from(lag: tools::audio::AudioWindowLag) -> AudioWindowLag {
        let tools::audio::AudioWindowLag {
            time,
            start_ms,
            lag_ms,
            score,
            status,
        } = lag;
        AudioWindowLag {
            time,
            start_ms,
            lag_ms,
            score,
            status,
        }
    }
}

impl From<AudioWindowLag> for tools::audio::AudioWindowLag {
    fn from(lag: AudioWindowLag) -> tools::audio::AudioWindowLag {
        let AudioWindowLag {
            time,
            start_ms,
            lag_ms,
            score,
            status,
        } = lag;
        tools::audio::AudioWindowLag {
            time,
            start_ms,
            lag_ms,
            score,
            status,
        }
    }
}

impl From<tools::audio::AudioPairWindows> for AudioPairWindows {
    fn from(pair: tools::audio::AudioPairWindows) -> AudioPairWindows {
        let tools::audio::AudioPairWindows {
            track_a,
            track_b,
            aid_a,
            aid_b,
            label_a,
            label_b,
            heading,
            windows,
        } = pair;
        AudioPairWindows {
            track_a: wide(track_a),
            track_b: wide(track_b),
            aid_a: wide(aid_a),
            aid_b: wide(aid_b),
            label_a,
            label_b,
            heading,
            windows: windows.into_iter().map(AudioWindowLag::from).collect(),
        }
    }
}

impl From<AudioPairWindows> for tools::audio::AudioPairWindows {
    fn from(pair: AudioPairWindows) -> tools::audio::AudioPairWindows {
        let AudioPairWindows {
            track_a,
            track_b,
            aid_a,
            aid_b,
            label_a,
            label_b,
            heading,
            windows,
        } = pair;
        tools::audio::AudioPairWindows {
            track_a: narrow(track_a),
            track_b: narrow(track_b),
            aid_a: narrow(aid_a),
            aid_b: narrow(aid_b),
            label_a,
            label_b,
            heading,
            windows: windows
                .into_iter()
                .map(tools::audio::AudioWindowLag::from)
                .collect(),
        }
    }
}

impl From<tools::audio::TrackAudioItem> for AudioTrackReport {
    fn from(item: tools::audio::TrackAudioItem) -> AudioTrackReport {
        let tools::audio::TrackAudioItem {
            track_id,
            aid,
            track_name,
            verdict_kind,
            verdict_label,
            is_issue,
            reference_track_id,
            sync_command,
            alt_sync_command,
            advice_note,
            unclear_windows,
            language_note,
            pair_windows,
        } = item;
        AudioTrackReport {
            track_id: wide(track_id),
            aid: wide(aid),
            track_name,
            verdict_kind: verdict_kind.into(),
            verdict_label,
            is_issue,
            reference_track_id: reference_track_id.map(wide),
            sync_command,
            alt_sync_command,
            advice_note,
            unclear_windows,
            language_note,
            pair_windows: pair_windows
                .into_iter()
                .map(AudioPairWindows::from)
                .collect(),
        }
    }
}

impl From<AudioTrackReport> for tools::audio::TrackAudioItem {
    fn from(report: AudioTrackReport) -> tools::audio::TrackAudioItem {
        let AudioTrackReport {
            track_id,
            aid,
            track_name,
            verdict_kind,
            verdict_label,
            is_issue,
            reference_track_id,
            sync_command,
            alt_sync_command,
            advice_note,
            unclear_windows,
            language_note,
            pair_windows,
        } = report;
        tools::audio::TrackAudioItem {
            track_id: narrow(track_id),
            aid: narrow(aid),
            track_name,
            verdict_kind: verdict_kind.into(),
            verdict_label,
            is_issue,
            reference_track_id: reference_track_id.map(narrow),
            sync_command,
            alt_sync_command,
            advice_note,
            unclear_windows,
            language_note,
            pair_windows: pair_windows
                .into_iter()
                .map(tools::audio::AudioPairWindows::from)
                .collect(),
        }
    }
}

impl From<tools::audio::FileAudioReport> for AudioFileReport {
    fn from(report: tools::audio::FileAudioReport) -> AudioFileReport {
        let tools::audio::FileAudioReport {
            path,
            label,
            truncated_warning,
            error,
            empty_reason,
            tracks,
            rendered_text,
            rendered_verbose_text,
        } = report;
        AudioFileReport {
            path,
            label,
            truncated_warning,
            error,
            empty_reason,
            tracks: tracks.into_iter().map(AudioTrackReport::from).collect(),
            rendered_text,
            rendered_verbose_text,
        }
    }
}

impl From<AudioFileReport> for tools::audio::FileAudioReport {
    fn from(report: AudioFileReport) -> tools::audio::FileAudioReport {
        let AudioFileReport {
            path,
            label,
            truncated_warning,
            error,
            empty_reason,
            tracks,
            rendered_text,
            rendered_verbose_text,
        } = report;
        tools::audio::FileAudioReport {
            path,
            label,
            truncated_warning,
            error,
            empty_reason,
            tracks: tracks
                .into_iter()
                .map(tools::audio::TrackAudioItem::from)
                .collect(),
            rendered_text,
            rendered_verbose_text,
        }
    }
}

impl From<tools::retime::RetimePreflight> for RetimePreflight {
    fn from(preflight: tools::retime::RetimePreflight) -> RetimePreflight {
        let tools::retime::RetimePreflight {
            ready,
            backend_label,
            error,
        } = preflight;
        RetimePreflight {
            ready,
            backend_label,
            error,
        }
    }
}

impl From<RetimePreflight> for tools::retime::RetimePreflight {
    fn from(preflight: RetimePreflight) -> tools::retime::RetimePreflight {
        let RetimePreflight {
            ready,
            backend_label,
            error,
        } = preflight;
        tools::retime::RetimePreflight {
            ready,
            backend_label,
            error,
        }
    }
}

impl From<tools::retime::RetimeVerdictKind> for RetimeVerdictKind {
    fn from(kind: tools::retime::RetimeVerdictKind) -> RetimeVerdictKind {
        match kind {
            tools::retime::RetimeVerdictKind::Retimed => RetimeVerdictKind::Retimed,
            tools::retime::RetimeVerdictKind::AlreadyAligned => RetimeVerdictKind::AlreadyAligned,
            tools::retime::RetimeVerdictKind::Skipped => RetimeVerdictKind::Skipped,
            tools::retime::RetimeVerdictKind::UnsupportedFormat => {
                RetimeVerdictKind::UnsupportedFormat
            }
            tools::retime::RetimeVerdictKind::NoDialogue => RetimeVerdictKind::NoDialogue,
            tools::retime::RetimeVerdictKind::NoMatchingAudio => RetimeVerdictKind::NoMatchingAudio,
            tools::retime::RetimeVerdictKind::ReadError => RetimeVerdictKind::ReadError,
        }
    }
}

impl From<RetimeVerdictKind> for tools::retime::RetimeVerdictKind {
    fn from(kind: RetimeVerdictKind) -> tools::retime::RetimeVerdictKind {
        match kind {
            RetimeVerdictKind::Retimed => tools::retime::RetimeVerdictKind::Retimed,
            RetimeVerdictKind::AlreadyAligned => tools::retime::RetimeVerdictKind::AlreadyAligned,
            RetimeVerdictKind::Skipped => tools::retime::RetimeVerdictKind::Skipped,
            RetimeVerdictKind::UnsupportedFormat => {
                tools::retime::RetimeVerdictKind::UnsupportedFormat
            }
            RetimeVerdictKind::NoDialogue => tools::retime::RetimeVerdictKind::NoDialogue,
            RetimeVerdictKind::NoMatchingAudio => tools::retime::RetimeVerdictKind::NoMatchingAudio,
            RetimeVerdictKind::ReadError => tools::retime::RetimeVerdictKind::ReadError,
        }
    }
}

impl From<tools::retime::RetimePairedTrack> for RetimePairedTrack {
    fn from(track: tools::retime::RetimePairedTrack) -> RetimePairedTrack {
        let tools::retime::RetimePairedTrack {
            track_id,
            track_name,
        } = track;
        RetimePairedTrack {
            track_id: wide(track_id),
            track_name,
        }
    }
}

impl From<RetimePairedTrack> for tools::retime::RetimePairedTrack {
    fn from(track: RetimePairedTrack) -> tools::retime::RetimePairedTrack {
        let RetimePairedTrack {
            track_id,
            track_name,
        } = track;
        tools::retime::RetimePairedTrack {
            track_id: narrow(track_id),
            track_name,
        }
    }
}

impl From<tools::retime::RetimeCueItem> for RetimeCueItem {
    fn from(item: tools::retime::RetimeCueItem) -> RetimeCueItem {
        let tools::retime::RetimeCueItem {
            cue_number,
            old_range,
            new_range,
            old_start_ms,
            new_start_ms,
            move_ms,
            reason,
            text_preview,
        } = item;
        RetimeCueItem {
            cue_number: wide(cue_number),
            old_range,
            new_range,
            old_start_ms,
            new_start_ms,
            move_ms,
            reason,
            text_preview,
        }
    }
}

impl From<RetimeCueItem> for tools::retime::RetimeCueItem {
    fn from(item: RetimeCueItem) -> tools::retime::RetimeCueItem {
        let RetimeCueItem {
            cue_number,
            old_range,
            new_range,
            old_start_ms,
            new_start_ms,
            move_ms,
            reason,
            text_preview,
        } = item;
        tools::retime::RetimeCueItem {
            cue_number: narrow(cue_number),
            old_range,
            new_range,
            old_start_ms,
            new_start_ms,
            move_ms,
            reason,
            text_preview,
        }
    }
}

impl From<tools::retime::TrackRetimeItem> for RetimeTrackReport {
    fn from(item: tools::retime::TrackRetimeItem) -> RetimeTrackReport {
        let tools::retime::TrackRetimeItem {
            track_id,
            track_name,
            sid,
            verdict_kind,
            verdict_label,
            is_issue,
            detail,
            paired_tracks,
            audio_track_id,
            audio_aid,
            audio_name,
            word_match_pct,
            matched_words,
            total_words,
            has_vad,
            total_cues,
            untouched_blocks,
            median_move_ms,
            p90_move_ms,
            max_move_ms,
            vad_confirmed,
            word_only,
            gap_filled,
            shifted,
            sound,
            flagged_count,
            sample_ms,
            skip_reason,
            flagged_cues,
        } = item;
        RetimeTrackReport {
            track_id: wide(track_id),
            track_name,
            sid: sid.map(wide),
            verdict_kind: verdict_kind.into(),
            verdict_label,
            is_issue,
            detail,
            paired_tracks: paired_tracks
                .into_iter()
                .map(RetimePairedTrack::from)
                .collect(),
            audio_track_id: audio_track_id.map(wide),
            audio_aid: audio_aid.map(wide),
            audio_name,
            word_match_pct,
            matched_words: matched_words.map(wide),
            total_words: total_words.map(wide),
            has_vad,
            total_cues: total_cues.map(wide),
            untouched_blocks: wide(untouched_blocks),
            median_move_ms,
            p90_move_ms,
            max_move_ms,
            vad_confirmed: vad_confirmed.map(wide),
            word_only: word_only.map(wide),
            gap_filled: gap_filled.map(wide),
            shifted: shifted.map(wide),
            sound: sound.map(wide),
            flagged_count: wide(flagged_count),
            sample_ms,
            skip_reason,
            flagged_cues: flagged_cues.into_iter().map(RetimeCueItem::from).collect(),
        }
    }
}

impl From<RetimeTrackReport> for tools::retime::TrackRetimeItem {
    fn from(report: RetimeTrackReport) -> tools::retime::TrackRetimeItem {
        let RetimeTrackReport {
            track_id,
            track_name,
            sid,
            verdict_kind,
            verdict_label,
            is_issue,
            detail,
            paired_tracks,
            audio_track_id,
            audio_aid,
            audio_name,
            word_match_pct,
            matched_words,
            total_words,
            has_vad,
            total_cues,
            untouched_blocks,
            median_move_ms,
            p90_move_ms,
            max_move_ms,
            vad_confirmed,
            word_only,
            gap_filled,
            shifted,
            sound,
            flagged_count,
            sample_ms,
            skip_reason,
            flagged_cues,
        } = report;
        tools::retime::TrackRetimeItem {
            track_id: narrow(track_id),
            track_name,
            sid: sid.map(narrow),
            verdict_kind: verdict_kind.into(),
            verdict_label,
            is_issue,
            detail,
            paired_tracks: paired_tracks
                .into_iter()
                .map(tools::retime::RetimePairedTrack::from)
                .collect(),
            audio_track_id: audio_track_id.map(narrow),
            audio_aid: audio_aid.map(narrow),
            audio_name,
            word_match_pct,
            matched_words: matched_words.map(narrow),
            total_words: total_words.map(narrow),
            has_vad,
            total_cues: total_cues.map(narrow),
            untouched_blocks: narrow(untouched_blocks),
            median_move_ms,
            p90_move_ms,
            max_move_ms,
            vad_confirmed: vad_confirmed.map(narrow),
            word_only: word_only.map(narrow),
            gap_filled: gap_filled.map(narrow),
            shifted: shifted.map(narrow),
            sound: sound.map(narrow),
            flagged_count: narrow(flagged_count),
            sample_ms,
            skip_reason,
            flagged_cues: flagged_cues
                .into_iter()
                .map(tools::retime::RetimeCueItem::from)
                .collect(),
        }
    }
}

impl From<tools::retime::FileRetimeReport> for RetimeFileReport {
    fn from(report: tools::retime::FileRetimeReport) -> RetimeFileReport {
        let tools::retime::FileRetimeReport {
            path,
            label,
            truncated_warning,
            error,
            tracks,
            rendered_text,
            rendered_verbose_text,
        } = report;
        RetimeFileReport {
            path,
            label,
            truncated_warning,
            error,
            tracks: tracks.into_iter().map(RetimeTrackReport::from).collect(),
            rendered_text,
            rendered_verbose_text,
        }
    }
}

impl From<RetimeFileReport> for tools::retime::FileRetimeReport {
    fn from(report: RetimeFileReport) -> tools::retime::FileRetimeReport {
        let RetimeFileReport {
            path,
            label,
            truncated_warning,
            error,
            tracks,
            rendered_text,
            rendered_verbose_text,
        } = report;
        tools::retime::FileRetimeReport {
            path,
            label,
            truncated_warning,
            error,
            tracks: tracks
                .into_iter()
                .map(tools::retime::TrackRetimeItem::from)
                .collect(),
            rendered_text,
            rendered_verbose_text,
        }
    }
}

impl From<tools::extract::SubtitleTrackInfo> for SubtitleTrackInfo {
    fn from(info: tools::extract::SubtitleTrackInfo) -> SubtitleTrackInfo {
        let tools::extract::SubtitleTrackInfo {
            id,
            format,
            extension,
            language,
            name,
            default_output_path,
        } = info;
        SubtitleTrackInfo {
            id: wide(id),
            format,
            extension,
            language,
            name,
            default_output_path,
        }
    }
}

impl From<SubtitleTrackInfo> for tools::extract::SubtitleTrackInfo {
    fn from(info: SubtitleTrackInfo) -> tools::extract::SubtitleTrackInfo {
        let SubtitleTrackInfo {
            id,
            format,
            extension,
            language,
            name,
            default_output_path,
        } = info;
        tools::extract::SubtitleTrackInfo {
            id: narrow(id),
            format,
            extension,
            language,
            name,
            default_output_path,
        }
    }
}

impl From<tools::extract::InspectTracksResult> for InspectTracksResult {
    fn from(result: tools::extract::InspectTracksResult) -> InspectTracksResult {
        let tools::extract::InspectTracksResult {
            path,
            truncated_warning,
            tracks,
        } = result;
        InspectTracksResult {
            path,
            truncated_warning,
            tracks: tracks.into_iter().map(SubtitleTrackInfo::from).collect(),
        }
    }
}

impl From<InspectTracksResult> for tools::extract::InspectTracksResult {
    fn from(result: InspectTracksResult) -> tools::extract::InspectTracksResult {
        let InspectTracksResult {
            path,
            truncated_warning,
            tracks,
        } = result;
        tools::extract::InspectTracksResult {
            path,
            truncated_warning,
            tracks: tracks
                .into_iter()
                .map(tools::extract::SubtitleTrackInfo::from)
                .collect(),
        }
    }
}

impl From<ExtractRequest> for tools::extract::ExtractRequest {
    fn from(request: ExtractRequest) -> tools::extract::ExtractRequest {
        let ExtractRequest {
            file,
            track_id,
            output,
            overwrite,
        } = request;
        tools::extract::ExtractRequest {
            file: PathBuf::from(file),
            track_id: narrow(track_id),
            output: PathBuf::from(output),
            overwrite,
        }
    }
}

impl From<tools::extract::ExtractRequest> for ExtractRequest {
    fn from(request: tools::extract::ExtractRequest) -> ExtractRequest {
        let tools::extract::ExtractRequest {
            file,
            track_id,
            output,
            overwrite,
        } = request;
        ExtractRequest {
            file: file.to_string_lossy().into_owned(),
            track_id: wide(track_id),
            output: output.to_string_lossy().into_owned(),
            overwrite,
        }
    }
}

impl From<tools::extract::ExtractResult> for ExtractResult {
    fn from(result: tools::extract::ExtractResult) -> ExtractResult {
        let tools::extract::ExtractResult {
            track_id,
            events,
            output,
            truncated_warning,
        } = result;
        ExtractResult {
            track_id: wide(track_id),
            events: wide(events),
            output,
            truncated_warning,
        }
    }
}

impl From<ExtractResult> for tools::extract::ExtractResult {
    fn from(result: ExtractResult) -> tools::extract::ExtractResult {
        let ExtractResult {
            track_id,
            events,
            output,
            truncated_warning,
        } = result;
        tools::extract::ExtractResult {
            track_id: narrow(track_id),
            events: narrow(events),
            output,
            truncated_warning,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::path::Path;
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    use subcheck_core::review::model::tests_support;
    use subcheck_core::store::{Attempt, CheckedWith, Made, RunHeader, Store};

    /// Each field a value of its own, so a conversion that crossed two would show. Characters past
    /// U+FFFF at the start of each line, two in the original and one in the wording, set the UTF-16
    /// code units of its parts apart from their count in characters, and a span counted along one
    /// line apart from the same span counted along the other.
    fn core_view() -> session::EntryView {
        session::EntryView {
            key: model::EntryKey::Row(vec![3, u64::MAX]),
            state: Some(store::State::Rejected),
            is_member: true,
            expanded: false,
            label: "E01 字幕".into(),
            shown: 2,
            total: usize::MAX,
            at_ms: i64::MIN,
            original: "𝄞𝄞 befor".into(),
            wording: "𝄞 before".into(),
            style: "OP en".into(),
            marks: vec![
                (model::MarkKind::WouldBeByHand, 4),
                (model::MarkKind::Applied, 1),
            ],
            track: Some(model::ListTrack {
                id: 6,
                name: Some("English Signs".into()),
                language: Some("en-GB".into()),
                apart: true,
            }),
            fixes: vec![(model::Fix::Shift(-3), 7), (model::Fix::Partial, 2)],
            checking: true,
            note: Some(model::FileNote::Missing),
            mixed: false,
            check: store::Check::Timing,
            original_changed: 3..8,
            wording_changed: 0..8,
            reason: "befor for before".into(),
            file: "/m/E01 字幕.mkv".into(),
            editable: false,
        }
    }

    fn view() -> EntryView {
        EntryView {
            key: EntryKey::Row(vec![3, u64::MAX]),
            state: Some(State::Rejected),
            is_member: true,
            expanded: false,
            label: "E01 字幕".into(),
            shown: 2,
            total: u64::MAX,
            at_ms: i64::MIN,
            original: "𝄞𝄞 befor".into(),
            wording: "𝄞 before".into(),
            style: "OP en".into(),
            marks: vec![
                MarkCount {
                    kind: MarkKind::WouldBeByHand,
                    findings: 4,
                },
                MarkCount {
                    kind: MarkKind::Applied,
                    findings: 1,
                },
            ],
            track: Some(ListTrack {
                id: 6,
                name: Some("English Signs".into()),
                language: Some("en-GB".into()),
                apart: true,
            }),
            fixes: vec![
                FixCount {
                    fix: Fix::Shift { frames: -3 },
                    findings: 7,
                },
                FixCount {
                    fix: Fix::Partial,
                    findings: 2,
                },
            ],
            checking: true,
            note: Some(FileNote::Missing),
            mixed: false,
            check: Check::Timing,
            original_changed: Span { start: 5, end: 10 },
            wording_changed: Span { start: 0, end: 9 },
            reason: "befor for before".into(),
            file: "/m/E01 字幕.mkv".into(),
            editable: false,
        }
    }

    /// What a scan's LLM calls used, each count its own.
    fn core_spent() -> llm::Spent {
        llm::Spent {
            calls: 7,
            unreported: 1,
            input_tokens: 9000,
            output_tokens: 300,
            priced: 6,
            cost_usd: 0.84,
        }
    }

    fn spent() -> Spent {
        Spent {
            calls: 7,
            unreported: 1,
            input_tokens: 9000,
            output_tokens: 300,
            priced: 6,
            cost_usd: 0.84,
        }
    }

    /// A summary with nothing set: each field none, zero, false or its default.
    fn core_summary_with_nothing_set() -> session::Summary {
        session::Summary {
            has_review: false,
            title: String::new(),
            selected: None,
            status: None,
            pending: 0,
            accepted: 0,
            rejected: 0,
            apply_files: 0,
            apply_already: 0,
            busy: false,
            stamping: false,
            open_follows: false,
            saving: false,
            video_open: false,
            video_row: None,
            held: false,
            wake: None,
            filter: list::Filter::All,
            pane: model::Pane::Findings,
            edit: None,
            can_preview_line_break: false,
            line_break_preview: None,
            question: None,
            job: None,
            waiting: None,
            file_selected: None,
            spent: llm::Spent::default(),
            of_paths: false,
            view_paths: Vec::new(),
            last_find: None,
            answered: 0,
            finding: 0,
        }
    }

    #[test]
    fn apply_request_types_cross_both_ways() {
        for (ffi, core) in [
            (
                ApplyMode::Apply {
                    backup: true,
                    full: false,
                },
                apply::Mode::Apply {
                    backup: true,
                    full: false,
                },
            ),
            (
                ApplyMode::Apply {
                    backup: false,
                    full: true,
                },
                apply::Mode::Apply {
                    backup: false,
                    full: true,
                },
            ),
            (ApplyMode::DryRun, apply::Mode::DryRun),
            (
                ApplyMode::TracksOnly {
                    dir: "/tmp/tracks".into(),
                },
                apply::Mode::TracksOnly(PathBuf::from("/tmp/tracks")),
            ),
            (
                ApplyMode::Check { full: true },
                apply::Mode::Check { full: true },
            ),
            (
                ApplyMode::Check { full: false },
                apply::Mode::Check { full: false },
            ),
        ] {
            assert_eq!(apply::Mode::from(ffi.clone()), core);
            assert_eq!(ApplyMode::from(core), ffi);
        }

        for (ffi, core) in [
            (ApplyTarget::Current, update::ApplyTarget::Current),
            (
                ApplyTarget::Folder {
                    path: "/m/Show".into(),
                },
                update::ApplyTarget::Folder("/m/Show".into()),
            ),
            (
                ApplyTarget::Paths {
                    paths: vec!["/m/E01.mkv".into(), "/m/E02.mkv".into()],
                },
                update::ApplyTarget::Paths(vec![
                    PathBuf::from("/m/E01.mkv"),
                    PathBuf::from("/m/E02.mkv"),
                ]),
            ),
        ] {
            assert_eq!(update::ApplyTarget::from(ffi.clone()), core);
            assert_eq!(ApplyTarget::from(core), ffi);
        }

        let req_ffi = ApplyRequest {
            target: ApplyTarget::Folder {
                path: "/m/Show".into(),
            },
            mode: ApplyMode::TracksOnly {
                dir: "/m/out".into(),
            },
            karaoke: true,
        };
        let req_core = update::ApplyRequest {
            target: update::ApplyTarget::Folder("/m/Show".into()),
            mode: apply::Mode::TracksOnly(PathBuf::from("/m/out")),
            karaoke: true,
        };
        assert_eq!(update::ApplyRequest::from(req_ffi.clone()), req_core);
        assert_eq!(ApplyRequest::from(req_core.clone()), req_ffi);
        assert_eq!(
            update::Action::from(Action::RunApply {
                request: req_ffi.clone(),
            }),
            update::Action::RunApply(req_core.clone())
        );
        assert_eq!(
            Action::from(update::Action::RunApply(req_core)),
            Action::RunApply { request: req_ffi }
        );
    }

    #[test]
    fn apply_kind_status_and_summary_cross() {
        for (core, ffi) in [
            (apply::ApplyKind::Apply, ApplyKind::Apply),
            (apply::ApplyKind::DryRun, ApplyKind::DryRun),
            (apply::ApplyKind::TracksOnly, ApplyKind::TracksOnly),
            (apply::ApplyKind::Check, ApplyKind::Check),
        ] {
            assert_eq!(ApplyKind::from(core), ffi);
            let stopping = progress::Stopping::Apply {
                kind: core,
                done: 1,
                queued: 3,
                at: progress::ApplyAt::Starting,
            };
            assert_eq!(
                Stopping::from(stopping),
                Stopping::Apply {
                    kind: ffi,
                    done: 1,
                    queued: 3,
                    at: ApplyAt::Starting,
                }
            );
        }

        assert_eq!(
            Status::from(status::Status::ApplyCancelled),
            Status::ApplyCancelled
        );
        assert_eq!(Failure::from(status::Failure::Apply), Failure::Apply);

        let converted = Summary::from(session::Summary {
            apply_files: 4,
            apply_already: 2,
            ..core_summary_with_nothing_set()
        });
        assert_eq!(converted.apply_files, 4);
        assert_eq!(converted.apply_already, 2);
    }

    #[test]
    fn apply_jobs_cross() {
        let summary = apply::Summary {
            fixed: 1,
            already: 2,
            by_hand: 3,
            not_found: 4,
            remuxed: 5,
            failed: 6,
        };
        let crossed_summary = ApplySummary {
            fixed: 1,
            already: 2,
            by_hand: 3,
            not_found: 4,
            remuxed: 5,
            failed: 6,
        };
        assert_eq!(
            Job::from(progress::Job::PreparingApply {
                kind: apply::ApplyKind::Check,
                cancelling: true,
            }),
            Job::PreparingApply {
                kind: ApplyKind::Check,
                cancelling: true,
            }
        );
        assert_eq!(
            Job::from(progress::Job::Applying {
                kind: apply::ApplyKind::TracksOnly,
                done: 2,
                queued: 5,
                at: progress::ApplyAt::On {
                    file: "E01".into(),
                    stage: apply::Stage::Plan,
                },
                so_far: summary,
                cancelling: false,
            }),
            Job::Applying {
                kind: ApplyKind::TracksOnly,
                done: 2,
                queued: 5,
                at: ApplyAt::On {
                    file: "E01".into(),
                    stage: ApplyStage::Plan,
                },
                so_far: crossed_summary,
                cancelling: false,
            }
        );
        assert_eq!(
            Job::from(progress::Job::Applied {
                kind: apply::ApplyKind::TracksOnly,
                ended: JobEnd::Done(summary),
                commands: vec!["mkvmerge -o out.mkv in.mkv".into()],
                check_hint: Some("subcheck apply r --check".into()),
            }),
            Job::ApplyDone {
                kind: ApplyKind::TracksOnly,
                summary: crossed_summary,
                commands: vec!["mkvmerge -o out.mkv in.mkv".into()],
                check_hint: Some("subcheck apply r --check".into()),
            }
        );
        assert_eq!(
            Job::from(progress::Job::Applied {
                kind: apply::ApplyKind::TracksOnly,
                ended: JobEnd::Cancelled(summary),
                commands: vec!["mkvmerge -o out1.mkv in1.mkv".into()],
                check_hint: Some("subcheck apply r --check --karaoke".into()),
            }),
            Job::ApplyCancelled {
                kind: ApplyKind::TracksOnly,
                summary: crossed_summary,
                commands: vec!["mkvmerge -o out1.mkv in1.mkv".into()],
                check_hint: Some("subcheck apply r --check --karaoke".into()),
            }
        );
        assert_eq!(
            Job::from(progress::Job::Applied {
                kind: apply::ApplyKind::Check,
                ended: JobEnd::Failed("check failed".into()),
                commands: vec![],
                check_hint: None,
            }),
            Job::ApplyFailed {
                kind: ApplyKind::Check,
                error: "check failed".into(),
            }
        );
    }

    #[test]
    fn apply_file_stages_cross() {
        let counts = progress::Counts {
            applied: 1,
            already: 2,
            by_hand: 3,
            not_found: 4,
        };
        let crossed_counts = ApplyCounts {
            applied: 1,
            already: 2,
            by_hand: 3,
            not_found: 4,
        };
        for (core, ffi) in [
            (
                progress::ApplyStage::Queued(apply::ApplyKind::TracksOnly),
                FileApply::Queued {
                    kind: ApplyKind::TracksOnly,
                },
            ),
            (
                progress::ApplyStage::At {
                    kind: apply::ApplyKind::Check,
                    stage: apply::Stage::Check,
                },
                FileApply::At {
                    kind: ApplyKind::Check,
                    stage: ApplyStage::Check,
                },
            ),
            (
                progress::ApplyStage::Done {
                    kind: apply::ApplyKind::Apply,
                    remuxed: true,
                    counts,
                },
                FileApply::Done {
                    kind: ApplyKind::Apply,
                    remuxed: true,
                    counts: crossed_counts,
                },
            ),
            (
                progress::ApplyStage::Failed {
                    kind: apply::ApplyKind::DryRun,
                    error: "dry failed".into(),
                },
                FileApply::Failed {
                    kind: ApplyKind::DryRun,
                    error: "dry failed".into(),
                },
            ),
        ] {
            assert_eq!(FileApply::from(core), ffi);
        }
    }

    #[test]
    fn ass_line_break_converts_review_data() {
        let action = Action::UseLineBreak { preview: u64::MAX };
        assert_eq!(Action::from(update::Action::from(action.clone())), action);
        let message = "E07 changed; make a fresh line-break preview";
        let source_rows = vec!["Grape".into(), "fruit".into(), "water".into()];
        let result_rows = vec!["Grape-".into(), "fruit".into()];
        let converted = Summary::from(session::Summary {
            title: "E07".into(),
            status: Some(status::Status::LineBreak {
                message: message.into(),
            }),
            can_preview_line_break: true,
            line_break_preview: Some(model::LineBreakPreview {
                id: u64::MAX,
                source_rows: source_rows.clone(),
                result_rows: result_rows.clone(),
                events: 28,
                tracks: 2,
            }),
            ..core_summary_with_nothing_set()
        });
        assert!(converted.can_preview_line_break);
        assert_eq!(
            converted.status,
            Some(Status::LineBreak {
                message: message.into()
            })
        );
        assert_eq!(
            converted.line_break_preview,
            Some(LineBreakPreview {
                id: u64::MAX,
                source_rows,
                result_rows,
                events: 28,
                tracks: 2,
            })
        );
    }

    #[test]
    #[allow(clippy::too_many_lines)] // every part of a change, each with values of its own
    fn a_change_crosses_field_for_field() {
        let event = session::Event::Changed {
            rows: Some(session::Splice {
                at: 7,
                removed: 1,
                inserted: vec![core_view()],
            }),
            summary: session::Summary {
                has_review: true,
                title: "run r".into(),
                selected: Some(5),
                status: Some(status::Status::Decided {
                    state: store::State::Rejected,
                    findings: 4,
                    replaced: 2,
                    kept: Some(status::Kept {
                        findings: 3,
                        state: store::State::Pending,
                    }),
                }),
                pending: 1,
                accepted: 2,
                rejected: 3,
                apply_files: 7,
                apply_already: 4,
                busy: true,
                stamping: true,
                open_follows: true,
                saving: true,
                video_open: true,
                video_row: Some(1),
                held: true,
                wake: Some(jiff::Timestamp::from_millisecond(1_764_950_400_250).unwrap()),
                filter: list::Filter::Only(store::State::Accepted),
                pane: model::Pane::Files,
                edit: Some(session::Editing {
                    entry: model::EntryKey::Member(9),
                    wording: "My own, 字幕.".into(),
                }),
                can_preview_line_break: false,
                line_break_preview: None,
                question: Some(model::Question::Recheck {
                    label: "E02".into(),
                    backend: "claude".into(),
                }),
                waiting: Some(llm::Wait::Asking(
                    "srv: HTTP 429, waiting 4s to ask again".into(),
                )),
                job: Some(progress::Job::Scanning {
                    run: "r".into(),
                    adding: true,
                    done: 4,
                    queued: 24,
                    failed: 1,
                    findings: 31,
                    under_way: vec![progress::UnderWay {
                        file: "E05".into(),
                        stage: progress::Checking::Asking {
                            answered: 2,
                            chunks: 3,
                        },
                    }],
                    spent: core_spent(),
                    cancelling: false,
                }),
                file_selected: Some(6),
                spent: llm::Spent {
                    calls: 11,
                    unreported: 2,
                    input_tokens: 12_345,
                    output_tokens: 678,
                    priced: 9,
                    cost_usd: 1.5,
                },
                of_paths: false,
                view_paths: vec!["/m/Show".into(), "/m/E02.mkv".into()],
                last_find: Some(model::FindOutcome {
                    seq: 4,
                    matched: true,
                }),
                answered: 12,
                finding: 13,
            },
            detail: Some(Some(core_detail())),
            files: Some(session::Splice {
                at: 2,
                removed: 3,
                inserted: vec![core_file()],
            }),
            logs: Some(Some(session::FileLogs {
                log: vec!["400 lines, 2 findings".into()],
                apply_log: vec!["E02: would apply 1".into()],
            })),
            folders: Some(vec![
                session::FolderView {
                    path: "/m/Yuru Camp".into(),
                    name: "Yuru Camp".into(),
                    to_review: 4,
                    open: true,
                },
                session::FolderView {
                    path: "/m/K-On!".into(),
                    name: "K-On! 字幕".into(),
                    to_review: 0,
                    open: false,
                },
            ]),
        };
        let expected = Event::Changed {
            rows: Some(Splice {
                at: 7,
                removed: 1,
                inserted: vec![view()],
            }),
            summary: Summary {
                has_review: true,
                title: "run r".into(),
                selected: Some(5),
                status: Some(Status::Decided {
                    state: State::Rejected,
                    findings: 4,
                    replaced: 2,
                    kept: Some(Kept {
                        findings: 3,
                        state: State::Pending,
                    }),
                }),
                pending: 1,
                accepted: 2,
                rejected: 3,
                apply_files: 7,
                apply_already: 4,
                busy: true,
                stamping: true,
                open_follows: true,
                saving: true,
                video_open: true,
                video_row: Some(1),
                held: true,
                wake_ms: Some(1_764_950_400_250),
                filter: Filter::Accepted,
                pane: Pane::Files,
                edit: Some(Editing {
                    entry: EntryKey::Member(9),
                    wording: "My own, 字幕.".into(),
                }),
                can_preview_line_break: false,
                line_break_preview: None,
                question: Some(Question::Recheck {
                    label: "E02".into(),
                    backend: "claude".into(),
                }),
                job: Some(Job::Scanning {
                    run: "r".into(),
                    adding: true,
                    done: 4,
                    queued: 24,
                    failed: 1,
                    findings: 31,
                    under_way: vec![UnderWay {
                        file: "E05".into(),
                        stage: Checking::Asking {
                            answered: 2,
                            chunks: 3,
                        },
                    }],
                    spent: spent(),
                    cancelling: false,
                }),
                waiting: Some(Wait::Asking {
                    line: "srv: HTTP 429, waiting 4s to ask again".into(),
                }),
                file_selected: Some(6),
                spent: Spent {
                    calls: 11,
                    unreported: 2,
                    input_tokens: 12_345,
                    output_tokens: 678,
                    priced: 9,
                    cost_usd: 1.5,
                },
                of_paths: false,
                view_paths: vec!["/m/Show".into(), "/m/E02.mkv".into()],
                last_find: Some(FindOutcome {
                    seq: 4,
                    matched: true,
                }),
                answered: 12,
                finding: 13,
            },
            detail: Some(DetailNow {
                detail: Some(detail()),
            }),
            files: Some(FilesSplice {
                at: 2,
                removed: 3,
                inserted: vec![file()],
            }),
            logs: Some(LogsNow {
                logs: Some(FileLogs {
                    log: vec!["400 lines, 2 findings".into()],
                    apply_log: vec!["E02: would apply 1".into()],
                }),
            }),
            folders: Some(vec![
                FolderView {
                    path: "/m/Yuru Camp".into(),
                    name: "Yuru Camp".into(),
                    to_review: 4,
                    open: true,
                },
                FolderView {
                    path: "/m/K-On!".into(),
                    name: "K-On! 字幕".into(),
                    to_review: 0,
                    open: false,
                },
            ]),
        };
        assert_eq!(Event::from(event), expected);
    }

    /// A line finding's detail, each field a value of its own; a character past U+FFFF before
    /// each part that changed sets its UTF-16 code units apart from its characters, and one in the
    /// original's part sets each range apart from the same range counted along the other string.
    fn core_detail() -> detail::Detail {
        detail::Detail {
            file: "/m/E02.mkv".into(),
            label: "E02".into(),
            group: Some(detail::Group {
                members: vec![
                    detail::Member {
                        label: "E01".into(),
                        fix: None,
                    },
                    detail::Member {
                        label: "E03".into(),
                        fix: Some(model::Fix::Shift(-2)),
                    },
                ],
                hidden: 4,
            }),
            at_ms: Some(165_060),
            track: Some(detail::Track {
                id: 5,
                sid: 1,
                name: Some("English Full".into()),
                language: "en-US".into(),
            }),
            more: 3,
            note: Some(model::FileNote::Changed),
            checking: Some(progress::Checking::Asking {
                answered: 1,
                chunks: 7,
            }),
            truncated: Some(mkv::Truncated {
                declared_end: 2000,
                file_size: 1000,
            }),
            state: store::State::Accepted,
            edited: true,
            mark: Some(model::Marked::Said(model::Mark::WouldBeByHand(
                "two fixes on one line".into(),
            ))),
            original: "🎵 The beat gets 𝄞trough".into(),
            wording: "🎵 The beat gets through it".into(),
            original_changed: 16..23,
            wording_changed: 16..26,
            reason: "misspelling of \"through\"".into(),
            kind: detail::Kind::Line {
                before: vec!["The line before.".into()],
                after: vec!["The line after.".into(), "And the next.".into()],
            },
        }
    }

    fn detail() -> Detail {
        Detail {
            file: "/m/E02.mkv".into(),
            label: "E02".into(),
            group: Some(Group {
                members: vec![
                    Member {
                        label: "E01".into(),
                        fix: None,
                    },
                    Member {
                        label: "E03".into(),
                        fix: Some(Fix::Shift { frames: -2 }),
                    },
                ],
                hidden: 4,
            }),
            at_ms: Some(165_060),
            track: Some(Track {
                id: 5,
                sid: 1,
                name: Some("English Full".into()),
                language: "en-US".into(),
            }),
            more: 3,
            note: Some(FileNote::Changed),
            checking: Some(Checking::Asking {
                answered: 1,
                chunks: 7,
            }),
            truncated: Some(Truncated {
                declared_end: 2000,
                file_size: 1000,
            }),
            state: State::Accepted,
            edited: true,
            mark: Some(Mark::WouldBeByHand {
                why: "two fixes on one line".into(),
            }),
            original: "🎵 The beat gets 𝄞trough".into(),
            wording: "🎵 The beat gets through it".into(),
            original_changed: Span { start: 17, end: 25 },
            wording_changed: Span { start: 17, end: 27 },
            reason: "misspelling of \"through\"".into(),
            kind: Kind::Line {
                before: vec!["The line before.".into()],
                after: vec!["The line after.".into(), "And the next.".into()],
            },
        }
    }

    /// A file of the files list, each field a value of its own.
    fn core_file() -> session::FileView {
        session::FileView {
            path: "/m/E02.mkv".into(),
            label: "E02 字幕".into(),
            stage: progress::Stage::Asking {
                answered: 2,
                chunks: 5,
            },
            applying: Some(progress::ApplyStage::At {
                kind: apply::ApplyKind::Apply,
                stage: apply::Stage::Check,
            }),
            lines: Some(412),
            timing_only: true,
        }
    }

    fn file() -> FileView {
        FileView {
            path: "/m/E02.mkv".into(),
            label: "E02 字幕".into(),
            stage: ScanStage::Asking {
                answered: 2,
                chunks: 5,
            },
            applying: Some(FileApply::At {
                kind: ApplyKind::Apply,
                stage: ApplyStage::Check,
            }),
            lines: Some(412),
            timing_only: true,
        }
    }

    #[test]
    fn a_part_of_a_line_crosses_in_utf16_code_units() {
        // `ü` and `字` are one unit each, `𝄞` (U+1D11E) two.
        let s = "ü 字 𝄞 befor 𝄞";
        let chars = 6..11;
        assert_eq!(s.chars().skip(6).take(5).collect::<String>(), "befor");
        assert_eq!(utf16(s, &chars), Span { start: 7, end: 12 });
        assert_eq!(utf16(s, &(0..0)), Span { start: 0, end: 0 });
        assert_eq!(utf16(s, &(0..13)), Span { start: 0, end: 15 });
        // Empty, as where a wording only inserts: after one, and after both, past U+FFFF.
        assert_eq!(utf16(s, &(11..11)), Span { start: 12, end: 12 });
        assert_eq!(utf16(s, &(13..13)), Span { start: 15, end: 15 });
    }

    #[test]
    fn a_timing_findings_kind_crosses() {
        let core = detail::Kind::Timing {
            stretches: vec![
                detail::Stretch {
                    frames: 1,
                    from_ms: None,
                    to_ms: Some(475_780),
                },
                detail::Stretch {
                    frames: -2,
                    from_ms: Some(483_510),
                    to_ms: None,
                },
            ],
            unshifted: vec![detail::Times {
                start_ms: 1_300_000,
                end_ms: 1_302_000,
            }],
            opens: Some(list::TimingMoment {
                at_ms: 246_788,
                sid: Some(3),
                on_frame: true,
            }),
        };
        assert_eq!(
            Kind::from(core),
            Kind::Timing {
                stretches: vec![
                    Stretch {
                        frames: 1,
                        from_ms: None,
                        to_ms: Some(475_780),
                    },
                    Stretch {
                        frames: -2,
                        from_ms: Some(483_510),
                        to_ms: None,
                    },
                ],
                unshifted: vec![Times {
                    start_ms: 1_300_000,
                    end_ms: 1_302_000,
                }],
                opens: Some(TimingMoment {
                    at_ms: 246_788,
                    sid: Some(3),
                    on_frame: true,
                }),
            }
        );
        let off = list::TimingMoment {
            at_ms: 1000,
            sid: None,
            on_frame: false,
        };
        assert_eq!(
            TimingMoment::from(off),
            TimingMoment {
                at_ms: 1000,
                sid: None,
                on_frame: false,
            }
        );
        assert_eq!(Fix::from(model::Fix::Partial), Fix::Partial);
    }

    #[test]
    fn each_mark_crosses() {
        let said = |mark| model::Marked::Said(mark);
        for (core, ffi) in [
            (
                said(model::Mark::ByHand("a".into())),
                Mark::ByHand { why: "a".into() },
            ),
            (said(model::Mark::NotFound), Mark::NotFound),
            (said(model::Mark::WouldApply), Mark::WouldApply),
            (said(model::Mark::AlreadyApplied), Mark::AlreadyApplied),
            (
                said(model::Mark::WouldBeByHand("b".into())),
                Mark::WouldBeByHand { why: "b".into() },
            ),
            (said(model::Mark::WouldNotBeFound), Mark::WouldNotBeFound),
            (
                said(model::Mark::Failed("c".into())),
                Mark::Failed { why: "c".into() },
            ),
            (
                said(model::Mark::WouldFail("d".into())),
                Mark::WouldFail { why: "d".into() },
            ),
            (model::Marked::Applied, Mark::Applied),
        ] {
            assert_eq!(Mark::from(core), ffi);
        }
    }

    #[test]
    fn each_kind_of_mark_crosses() {
        for (core, ffi) in [
            (model::MarkKind::ByHand, MarkKind::ByHand),
            (model::MarkKind::NotFound, MarkKind::NotFound),
            (model::MarkKind::WouldApply, MarkKind::WouldApply),
            (model::MarkKind::AlreadyApplied, MarkKind::AlreadyApplied),
            (model::MarkKind::WouldBeByHand, MarkKind::WouldBeByHand),
            (model::MarkKind::WouldNotBeFound, MarkKind::WouldNotBeFound),
            (model::MarkKind::Failed, MarkKind::Failed),
            (model::MarkKind::WouldFail, MarkKind::WouldFail),
            (model::MarkKind::Applied, MarkKind::Applied),
        ] {
            assert_eq!(MarkKind::from(core), ffi);
        }
    }

    #[test]
    fn each_stage_of_a_file_crosses() {
        for (core, ffi) in [
            (progress::Stage::Queued, ScanStage::Queued),
            (progress::Stage::QueuedAgain, ScanStage::QueuedAgain),
            (progress::Stage::Reading, ScanStage::Reading),
            (
                progress::Stage::Asking {
                    answered: 3,
                    chunks: 4,
                },
                ScanStage::Asking {
                    answered: 3,
                    chunks: 4,
                },
            ),
            (
                progress::Stage::Done { findings: 9 },
                ScanStage::Done { findings: 9 },
            ),
            (
                progress::Stage::Failed("not a Matroska file".into()),
                ScanStage::Failed {
                    error: "not a Matroska file".into(),
                },
            ),
        ] {
            assert_eq!(ScanStage::from(core), ffi);
        }
        let counts = progress::Counts {
            applied: 1,
            already: 2,
            by_hand: 3,
            not_found: 4,
        };
        for (core, ffi) in [
            (
                progress::ApplyStage::Queued(apply::ApplyKind::Apply),
                FileApply::Queued {
                    kind: ApplyKind::Apply,
                },
            ),
            (
                progress::ApplyStage::Done {
                    kind: apply::ApplyKind::DryRun,
                    remuxed: false,
                    counts,
                },
                FileApply::Done {
                    kind: ApplyKind::DryRun,
                    remuxed: false,
                    counts: ApplyCounts {
                        applied: 1,
                        already: 2,
                        by_hand: 3,
                        not_found: 4,
                    },
                },
            ),
            (
                progress::ApplyStage::Done {
                    kind: apply::ApplyKind::Apply,
                    remuxed: true,
                    counts: progress::Counts::default(),
                },
                FileApply::Done {
                    kind: ApplyKind::Apply,
                    remuxed: true,
                    counts: ApplyCounts {
                        applied: 0,
                        already: 0,
                        by_hand: 0,
                        not_found: 0,
                    },
                },
            ),
            (
                progress::ApplyStage::Failed {
                    kind: apply::ApplyKind::Apply,
                    error: "mkvmerge failed".into(),
                },
                FileApply::Failed {
                    kind: ApplyKind::Apply,
                    error: "mkvmerge failed".into(),
                },
            ),
        ] {
            assert_eq!(FileApply::from(core), ffi);
        }
    }

    #[test]
    fn each_question_and_where_apply_is_cross() {
        let at = |stage| progress::ApplyAt::On {
            file: "E02".into(),
            stage,
        };
        let crossed = |stage| ApplyAt::On {
            file: "E02".into(),
            stage,
        };
        let stopping = |at| {
            model::Question::Quit(progress::Stopping::Apply {
                kind: apply::ApplyKind::DryRun,
                done: 1,
                queued: 2,
                at,
            })
        };
        let stops = |at| Question::Quit {
            stopping: Stopping::Apply {
                kind: ApplyKind::DryRun,
                done: 1,
                queued: 2,
                at,
            },
        };
        for (core, ffi) in [
            (
                model::Question::Quit(progress::Stopping::Scan {
                    done: 3,
                    queued: 9,
                    again: 2,
                }),
                Question::Quit {
                    stopping: Stopping::Scan {
                        done: 3,
                        queued: 9,
                        again: 2,
                    },
                },
            ),
            (
                stopping(at(apply::Stage::Plan)),
                stops(crossed(ApplyStage::Plan)),
            ),
            (
                stopping(at(apply::Stage::Remux)),
                stops(crossed(ApplyStage::Remux)),
            ),
            (
                stopping(at(apply::Stage::Check)),
                stops(crossed(ApplyStage::Check)),
            ),
            (
                stopping(at(apply::Stage::Swap)),
                stops(crossed(ApplyStage::Swap)),
            ),
            (
                stopping(progress::ApplyAt::Before { file: "E03".into() }),
                stops(ApplyAt::Before { file: "E03".into() }),
            ),
            (
                stopping(progress::ApplyAt::Finishing),
                stops(ApplyAt::Finishing),
            ),
            (
                stopping(progress::ApplyAt::Starting),
                stops(ApplyAt::Starting),
            ),
            (
                model::Question::Apply {
                    fixes: 14,
                    files: 11,
                    applied: 3,
                },
                Question::Apply {
                    fixes: 14,
                    files: 11,
                    applied: 3,
                },
            ),
        ] {
            assert_eq!(Question::from(core), ffi);
        }
    }

    #[test]
    #[allow(clippy::too_many_lines)] // each way a job ends, and the job under way, in turn
    fn each_job_crosses() {
        let so_far = apply::Summary {
            fixed: 1,
            already: 2,
            by_hand: 3,
            not_found: 4,
            remuxed: 5,
            failed: 6,
        };
        let crossed = ApplySummary {
            fixed: 1,
            already: 2,
            by_hand: 3,
            not_found: 4,
            remuxed: 5,
            failed: 6,
        };
        let summary = scan::Summary {
            run: "r".into(),
            files: 12,
            checked: 10,
            failed: 1,
            cached: 2,
            findings: 31,
            timing: 4,
            asr: 0,
            asr_failed: 0,
            spent: core_spent(),
            unrecorded: 0,
            paths: vec!["/m/K-On!".into(), "/m/E01 字幕.mkv".into()],
        };
        let crossed_scan = ScanSummary {
            run: "r".into(),
            files: 12,
            checked: 10,
            failed: 1,
            cached: 2,
            findings: 31,
            timing: 4,
            spent: spent(),
            paths: vec!["/m/K-On!".into(), "/m/E01 字幕.mkv".into()],
        };
        for (core, ffi) in [
            (
                progress::Job::PreparingScan {
                    stage: progress::PrepareStage::Starting,
                    cancelling: false,
                },
                Job::PreparingScan {
                    stage: PrepareStage::Starting,
                    cancelling: false,
                },
            ),
            (
                progress::Job::PreparingScan {
                    stage: progress::PrepareStage::ScanningFolders,
                    cancelling: true,
                },
                Job::PreparingScan {
                    stage: PrepareStage::ScanningFolders,
                    cancelling: true,
                },
            ),
            (
                progress::Job::PreparingScan {
                    stage: progress::PrepareStage::Waiting(llm::Wait::KeyCommand(
                        "srv: waiting for its key command".into(),
                    )),
                    cancelling: false,
                },
                Job::PreparingScan {
                    stage: PrepareStage::Waiting {
                        wait: Wait::KeyCommand {
                            line: "srv: waiting for its key command".into(),
                        },
                    },
                    cancelling: false,
                },
            ),
            (
                progress::Job::PreparingScan {
                    stage: progress::PrepareStage::Waiting(llm::Wait::Asking(
                        "srv: asking http://h/v1 what it serves".into(),
                    )),
                    cancelling: false,
                },
                Job::PreparingScan {
                    stage: PrepareStage::Waiting {
                        wait: Wait::Asking {
                            line: "srv: asking http://h/v1 what it serves".into(),
                        },
                    },
                    cancelling: false,
                },
            ),
            (
                progress::Job::PreparingScan {
                    stage: progress::PrepareStage::Waiting(llm::Wait::Loading(
                        "loading m into Ollama at http://h".into(),
                    )),
                    cancelling: true,
                },
                Job::PreparingScan {
                    stage: PrepareStage::Waiting {
                        wait: Wait::Loading {
                            line: "loading m into Ollama at http://h".into(),
                        },
                    },
                    cancelling: true,
                },
            ),
            (
                progress::Job::Scanning {
                    run: "r".into(),
                    adding: false,
                    done: 2,
                    queued: 5,
                    failed: 0,
                    findings: 3,
                    under_way: vec![],
                    spent: core_spent(),
                    cancelling: true,
                },
                Job::Scanning {
                    run: "r".into(),
                    adding: false,
                    done: 2,
                    queued: 5,
                    failed: 0,
                    findings: 3,
                    under_way: vec![],
                    spent: spent(),
                    cancelling: true,
                },
            ),
            (
                progress::Job::Scanned {
                    run: "r".into(),
                    adding: false,
                    ended: JobEnd::Done(summary.clone()),
                },
                Job::ScanDone {
                    adding: false,
                    summary: crossed_scan.clone(),
                },
            ),
            (
                progress::Job::Scanned {
                    run: "r".into(),
                    adding: true,
                    ended: JobEnd::Cancelled(summary),
                },
                Job::ScanCancelled {
                    adding: true,
                    summary: crossed_scan,
                },
            ),
            (
                progress::Job::Scanned {
                    run: "r".into(),
                    adding: true,
                    ended: JobEnd::Failed("the store is locked".into()),
                },
                Job::ScanFailed {
                    run: "r".into(),
                    adding: true,
                    error: "the store is locked".into(),
                },
            ),
            (
                progress::Job::Applying {
                    kind: apply::ApplyKind::Apply,
                    done: 3,
                    queued: 9,
                    at: progress::ApplyAt::Before { file: "E04".into() },
                    so_far,
                    cancelling: false,
                },
                Job::Applying {
                    kind: ApplyKind::Apply,
                    done: 3,
                    queued: 9,
                    at: ApplyAt::Before { file: "E04".into() },
                    so_far: crossed,
                    cancelling: false,
                },
            ),
            (
                progress::Job::Applying {
                    kind: apply::ApplyKind::DryRun,
                    done: 1,
                    queued: 4,
                    at: progress::ApplyAt::Finishing,
                    so_far,
                    cancelling: true,
                },
                Job::Applying {
                    kind: ApplyKind::DryRun,
                    done: 1,
                    queued: 4,
                    at: ApplyAt::Finishing,
                    so_far: crossed,
                    cancelling: true,
                },
            ),
            (
                progress::Job::Applied {
                    kind: apply::ApplyKind::DryRun,
                    ended: JobEnd::Done(so_far),
                    commands: Vec::new(),
                    check_hint: None,
                },
                Job::ApplyDone {
                    kind: ApplyKind::DryRun,
                    summary: crossed,
                    commands: Vec::new(),
                    check_hint: None,
                },
            ),
            (
                progress::Job::Applied {
                    kind: apply::ApplyKind::Apply,
                    ended: JobEnd::Cancelled(so_far),
                    commands: Vec::new(),
                    check_hint: None,
                },
                Job::ApplyCancelled {
                    kind: ApplyKind::Apply,
                    summary: crossed,
                    commands: Vec::new(),
                    check_hint: None,
                },
            ),
            (
                progress::Job::Applied {
                    kind: apply::ApplyKind::Apply,
                    ended: JobEnd::Failed("mkvmerge not found".into()),
                    commands: Vec::new(),
                    check_hint: None,
                },
                Job::ApplyFailed {
                    kind: ApplyKind::Apply,
                    error: "mkvmerge not found".into(),
                },
            ),
        ] {
            assert_eq!(Job::from(core), ffi);
        }
        for (core, ffi) in [
            (progress::Checking::Queued, Checking::Queued),
            (progress::Checking::Reading, Checking::Reading),
        ] {
            assert_eq!(Checking::from(core), ffi);
        }
    }

    #[test]
    #[allow(clippy::too_many_lines)] // every part of a change, each with nothing set
    fn a_change_with_nothing_set_crosses_as_nothing() {
        let mut core = core_view();
        core.key = model::EntryKey::Member(4);
        core.state = None;
        core.marks = vec![];
        core.track = Some(model::ListTrack {
            id: 7,
            name: None,
            language: None,
            apart: false,
        });
        core.fixes = vec![];
        core.check = store::Check::Llm;
        core.original_changed = 0..0;
        core.wording_changed = 0..0;
        core.reason = String::new();
        core.file = String::new();
        let summary = core_summary_with_nothing_set();
        // Unchanged, and now none: the detail unchanged and the logs none, then the other way;
        // the folders unchanged, then none now.
        let change = |detail, logs, folders| {
            Event::from(session::Event::Changed {
                rows: None,
                summary: summary.clone(),
                detail,
                files: None,
                logs,
                folders,
            })
        };
        let Event::Changed {
            rows,
            summary,
            detail,
            files,
            logs,
            folders,
        } = change(None, Some(None), None)
        else {
            panic!("not a change");
        };
        assert_eq!(rows, None);
        assert!(!summary.has_review);
        assert_eq!(summary.file_selected, None);
        assert_eq!(
            (detail, files, logs, folders),
            (None, None, Some(LogsNow { logs: None }), None)
        );
        let Event::Changed {
            detail,
            logs,
            folders,
            ..
        } = change(Some(None), None, Some(vec![]))
        else {
            panic!("not a change");
        };
        assert_eq!(
            (detail, logs, folders),
            (Some(DetailNow { detail: None }), None, Some(vec![]))
        );
        assert_eq!(summary.spent, Spent::from(llm::Spent::default()));
        assert_eq!((summary.selected, summary.status), (None, None));
        assert_eq!((summary.saving, summary.video_row), (false, None));
        assert_eq!(
            (summary.filter, summary.pane),
            (Filter::All, Pane::Findings)
        );
        assert_eq!(
            (summary.edit, summary.question, summary.job),
            (None, None, None)
        );
        assert_eq!(summary.last_find, None);
        assert_eq!(
            Summary::from(session::Summary {
                last_find: Some(model::FindOutcome {
                    seq: 7,
                    matched: false,
                }),
                ..core_summary_with_nothing_set()
            })
            .last_find,
            Some(FindOutcome {
                seq: 7,
                matched: false,
            })
        );
        core.checking = false;
        core.note = Some(model::FileNote::Changed);
        core.mixed = true;
        let crossed = EntryView::from(core);
        assert_eq!(crossed.key, EntryKey::Member(4));
        assert_eq!(
            (crossed.state, crossed.marks, crossed.fixes),
            (None, vec![], vec![])
        );
        assert_eq!(
            crossed.track,
            Some(ListTrack {
                id: 7,
                name: None,
                language: None,
                apart: false,
            })
        );
        assert_eq!(
            (crossed.checking, crossed.note, crossed.mixed),
            (false, Some(FileNote::Changed), true)
        );
        assert_eq!(
            (
                crossed.check,
                crossed.original_changed,
                crossed.wording_changed
            ),
            (
                Check::Llm,
                Span { start: 0, end: 0 },
                Span { start: 0, end: 0 }
            )
        );
        assert_eq!(
            (crossed.reason, crossed.file),
            (String::new(), String::new())
        );
    }

    #[test]
    fn the_wake_crosses_in_whole_milliseconds_rounded_up() {
        let at = jiff::Timestamp::from_millisecond(1_764_950_400_250).unwrap();
        let wake_ms = |wake| {
            Summary::from(session::Summary {
                wake,
                ..core_summary_with_nothing_set()
            })
            .wake_ms
        };
        assert_eq!(wake_ms(Some(at)), Some(1_764_950_400_250));
        let past = at + jiff::SignedDuration::from_nanos(1);
        assert_eq!(wake_ms(Some(past)), Some(1_764_950_400_251));
        assert_eq!(wake_ms(None), None);
    }

    #[test]
    fn each_state_crosses() {
        for (core, ffi) in [
            (store::State::Pending, State::Pending),
            (store::State::Accepted, State::Accepted),
            (store::State::Rejected, State::Rejected),
        ] {
            assert_eq!(State::from(core), ffi);
        }
    }

    #[test]
    fn each_player_command_and_the_end_cross() {
        let open = |how, play| player::PlayerCommand::Open {
            moment: player::Moment {
                file: "/m/E01.mkv".into(),
                start_us: 165_064_500,
                sid: Some(2),
                aid: Some(1),
            },
            how,
            play,
            force_pause: false,
            existing_only: true,
            options: vec![
                player::FileOption {
                    name: "a".into(),
                    value: "1".into(),
                },
                player::FileOption {
                    name: "b".into(),
                    value: String::new(),
                },
            ],
        };
        let crossed = |how, play| {
            Event::Player(PlayerCommand::Open {
                moment: Moment {
                    file: "/m/E01.mkv".into(),
                    start_us: 165_064_500,
                    sid: Some(2),
                    aid: Some(1),
                },
                how,
                play,
                force_pause: false,
                options: vec![
                    FileOption {
                        name: "a".into(),
                        value: "1".into(),
                    },
                    FileOption {
                        name: "b".into(),
                        value: String::new(),
                    },
                ],
            })
        };
        let cases = vec![
            (
                session::Event::Answered { answered: 7 },
                Event::Answered { answered: 7 },
            ),
            (
                session::Event::Player(open(player::How::Seek, false)),
                crossed(How::Seek, false),
            ),
            (
                session::Event::Player(open(player::How::Seek, true)),
                crossed(How::Seek, true),
            ),
            (
                session::Event::Player(open(player::How::Load, false)),
                crossed(How::Load, false),
            ),
            (
                session::Event::Player(open(player::How::Load, true)),
                crossed(How::Load, true),
            ),
            (
                session::Event::Player(player::PlayerCommand::Close),
                Event::Player(PlayerCommand::Close),
            ),
            (
                session::Event::Ended {
                    fatal: Some("no run named r".into()),
                    outro: vec!["a".into(), String::new()],
                },
                Event::Ended {
                    fatal: Some("no run named r".into()),
                    outro: vec!["a".into(), String::new()],
                },
            ),
        ];
        for (core, ffi) in cases {
            assert_eq!(Event::from(core), ffi);
        }
        let moment = player::Moment {
            file: String::new(),
            start_us: -1,
            sid: None,
            aid: None,
        };
        let crossed_moment = Moment::from(moment);
        assert_eq!(crossed_moment.sid, None);
        assert_eq!(crossed_moment.aid, None);
    }

    #[test]
    fn a_key_and_a_playback_cross_both_ways() {
        for key in [model::EntryKey::Row(vec![1, 2]), model::EntryKey::Member(9)] {
            assert_eq!(model::EntryKey::from(EntryKey::from(key.clone())), key);
        }
        for (core, ffi) in [
            (player::Playback::Pause, Playback::Pause),
            (player::Playback::Seek(-5), Playback::Seek(-5)),
            (player::Playback::NextFrame, Playback::NextFrame),
            (player::Playback::PreviousFrame, Playback::PreviousFrame),
            (player::Playback::SetAudio(3), Playback::SetAudio { aid: 3 }),
        ] {
            let command = player::PlayerCommand::Playback(core);
            let Event::Player(PlayerCommand::Playback(crossed)) =
                Event::from(session::Event::Player(command))
            else {
                panic!("not a playback");
            };
            assert_eq!(crossed, ffi);
            assert_eq!(player::Playback::from(ffi), core);
        }
    }

    #[test]
    fn moment_playback_and_tool_preview_open_round_trip() {
        let core_moment = player::Moment {
            file: "/m/Tool.mkv".into(),
            start_us: 12_500_000,
            sid: Some(3),
            aid: Some(2),
        };
        assert_eq!(
            Moment::from(core_moment),
            Moment {
                file: "/m/Tool.mkv".into(),
                start_us: 12_500_000,
                sid: Some(3),
                aid: Some(2),
            }
        );

        assert_eq!(
            Playback::from(player::Playback::SetAudio(2)),
            Playback::SetAudio { aid: 2 }
        );
        assert_eq!(
            player::Playback::from(Playback::SetAudio { aid: 2 }),
            player::Playback::SetAudio(2)
        );

        let forced = player::PlayerCommand::Open {
            moment: player::Moment {
                file: "/m/Tool.mkv".into(),
                start_us: 5_000_000,
                sid: Some(1),
                aid: Some(2),
            },
            how: player::How::Seek,
            options: player::load_options(),
            play: false,
            force_pause: true,
            existing_only: false,
        };
        assert_eq!(
            PlayerCommand::from(forced),
            PlayerCommand::Open {
                moment: Moment {
                    file: "/m/Tool.mkv".into(),
                    start_us: 5_000_000,
                    sid: Some(1),
                    aid: Some(2),
                },
                how: How::Seek,
                options: player::load_options()
                    .into_iter()
                    .map(FileOption::from)
                    .collect(),
                play: false,
                force_pause: true,
            }
        );

        for (at_ms, exact_frame, sid, aid, play, force_pause, same_file) in [
            (12_500, true, Some(3), Some(2), false, true, false),
            (4_000, false, Some(1), None, true, false, true),
            (-250, true, None, Some(4), true, true, false),
        ] {
            assert_eq!(
                tool_preview_open(
                    "/m/Tool.mkv".into(),
                    at_ms,
                    exact_frame,
                    sid,
                    aid,
                    play,
                    force_pause,
                    same_file,
                ),
                PlayerCommand::from(player::tool_preview_open(
                    "/m/Tool.mkv".into(),
                    at_ms,
                    exact_frame,
                    sid.map(narrow),
                    aid.map(narrow),
                    play,
                    force_pause,
                    same_file,
                ))
            );
        }
    }

    /// Each of core's actions, with a value of its own where it carries one, and its mirror.
    #[allow(clippy::too_many_lines)] // one pair per Action variant
    fn every_action() -> Vec<(Action, update::Action)> {
        vec![
            (Action::Quit, update::Action::Quit),
            (Action::Interrupt, update::Action::Interrupt),
            (
                Action::Select {
                    key: EntryKey::Member(7),
                },
                update::Action::Select(model::EntryKey::Member(7)),
            ),
            (Action::Move { by: -3 }, update::Action::Move(-3)),
            (Action::Toggle, update::Action::Toggle),
            (
                Action::SetFilter {
                    filter: Filter::Rejected,
                },
                update::Action::SetFilter(list::Filter::Only(store::State::Rejected)),
            ),
            (Action::NextFile, update::Action::NextFile),
            (Action::PreviousFile, update::Action::PreviousFile),
            (Action::Accept, update::Action::Accept),
            (Action::Reject, update::Action::Reject),
            (Action::Clear, update::Action::Clear),
            (Action::Undo, update::Action::Undo),
            (Action::Edit, update::Action::Edit),
            (
                Action::Reword {
                    wording: "Fixed, 字幕.".into(),
                },
                update::Action::Reword("Fixed, 字幕.".into()),
            ),
            (Action::CancelEdit, update::Action::CancelEdit),
            (
                Action::ShowPane { pane: Pane::Files },
                update::Action::ShowPane(model::Pane::Files),
            ),
            (Action::SwitchView, update::Action::SwitchView),
            (
                Action::OpenView {
                    selector: vec!["r".into(), "/m/E01.mkv".into()],
                },
                update::Action::OpenView(vec!["r".into(), "/m/E01.mkv".into()]),
            ),
            (
                Action::OpenFolder {
                    folder: "/m/Yuru Camp".into(),
                },
                update::Action::OpenFolder("/m/Yuru Camp".into()),
            ),
            (
                Action::Apply { dry_run: true },
                update::Action::Apply { dry_run: true },
            ),
            (
                Action::RunApply {
                    request: ApplyRequest {
                        target: ApplyTarget::Current,
                        mode: ApplyMode::Apply {
                            backup: true,
                            full: false,
                        },
                        karaoke: false,
                    },
                },
                update::Action::RunApply(update::ApplyRequest {
                    target: update::ApplyTarget::Current,
                    mode: apply::Mode::Apply {
                        backup: true,
                        full: false,
                    },
                    karaoke: false,
                }),
            ),
            (
                Action::StartScan {
                    request: ScanRequest {
                        paths: vec!["/m/Show".into(), "/m/E01 字幕.mkv".into()],
                        llm: Some("local".into()),
                        langs: vec!["eng".into(), "jpn".into()],
                        force: true,
                        asr_enabled: true,
                        asr_only: false,
                    },
                },
                update::Action::StartScan(update::ScanRequest {
                    paths: vec![PathBuf::from("/m/Show"), PathBuf::from("/m/E01 字幕.mkv")],
                    llm: Some("local".into()),
                    langs: vec!["eng".into(), "jpn".into()],
                    force: true,
                    asr_enabled: true,
                    asr_only: false,
                }),
            ),
            (Action::CancelJob, update::Action::CancelJob),
            (Action::Play, update::Action::Play),
            (
                Action::PlayRetimeCue { cue_index: 4 },
                update::Action::PlayRetimeCue { cue_index: 4 },
            ),
            (
                Action::ToggleRetimeSkip { cue_index: 9 },
                update::Action::ToggleRetimeSkip { cue_index: 9 },
            ),
            (
                Action::SetFollowing { on: true },
                update::Action::SetFollowing(true),
            ),
            (Action::ToggleFollowing, update::Action::ToggleFollowing),
            (Action::Wake, update::Action::Wake),
            (Action::ClosePlayer, update::Action::ClosePlayer),
            (
                Action::PlayPause {
                    shows_play: Some(true),
                    may_open: true,
                },
                update::Action::PlayPause {
                    shows_play: Some(true),
                    may_open: true,
                },
            ),
            (
                Action::Playback {
                    playback: Playback::Seek(5),
                },
                update::Action::Playback(player::Playback::Seek(5)),
            ),
            (Action::Answer { yes: true }, update::Action::Answer(true)),
            (
                Action::SelectFile {
                    path: "/m/E02.mkv".into(),
                },
                update::Action::SelectFile("/m/E02.mkv".into()),
            ),
            (Action::ShowFileFindings, update::Action::ShowFileFindings),
            (Action::Recheck, update::Action::Recheck),
            (
                Action::RecheckFile {
                    path: "/m/E02.mkv".into(),
                },
                update::Action::RecheckFile("/m/E02.mkv".into()),
            ),
            (
                Action::ToggleEntry {
                    key: EntryKey::Member(8),
                },
                update::Action::ToggleEntry(model::EntryKey::Member(8)),
            ),
            (
                Action::Find {
                    query: "trough".into(),
                    back: false,
                },
                update::Action::Find {
                    query: "trough".into(),
                    back: false,
                },
            ),
            (Action::Dismiss, update::Action::Dismiss),
        ]
    }

    #[test]
    fn every_action_crosses_both_ways() {
        let cases = every_action();
        assert_eq!(cases.len(), 40, "core's actions");
        for (ffi, core) in cases {
            assert_eq!(update::Action::from(ffi.clone()), core);
            assert_eq!(Action::from(core), ffi);
        }
        // The other values of each action that takes a flag or a pane.
        for (ffi, core) in [
            (
                Action::Find {
                    query: "trough".into(),
                    back: true,
                },
                update::Action::Find {
                    query: "trough".into(),
                    back: true,
                },
            ),
            (
                Action::ToggleEntry {
                    key: EntryKey::Row(vec![1, 2]),
                },
                update::Action::ToggleEntry(model::EntryKey::Row(vec![1, 2])),
            ),
            (
                Action::Apply { dry_run: false },
                update::Action::Apply { dry_run: false },
            ),
            (
                Action::StartScan {
                    request: ScanRequest {
                        paths: vec!["/m/Show".into()],
                        llm: None,
                        langs: vec![],
                        force: false,
                        asr_enabled: false,
                        asr_only: true,
                    },
                },
                update::Action::StartScan(update::ScanRequest {
                    paths: vec![PathBuf::from("/m/Show")],
                    llm: None,
                    langs: vec![],
                    force: false,
                    asr_enabled: false,
                    asr_only: true,
                }),
            ),
            (Action::Answer { yes: false }, update::Action::Answer(false)),
            (
                Action::SetFollowing { on: false },
                update::Action::SetFollowing(false),
            ),
            (
                Action::PlayPause {
                    shows_play: Some(false),
                    may_open: false,
                },
                update::Action::PlayPause {
                    shows_play: Some(false),
                    may_open: false,
                },
            ),
            (
                Action::PlayPause {
                    shows_play: None,
                    may_open: true,
                },
                update::Action::PlayPause {
                    shows_play: None,
                    may_open: true,
                },
            ),
            (
                Action::ShowPane {
                    pane: Pane::Findings,
                },
                update::Action::ShowPane(model::Pane::Findings),
            ),
        ] {
            assert_eq!(update::Action::from(ffi.clone()), core);
            assert_eq!(Action::from(core), ffi);
        }
    }

    #[test]
    fn each_filter_crosses_both_ways() {
        for (ffi, core) in [
            (Filter::All, list::Filter::All),
            (Filter::Pending, list::Filter::Only(store::State::Pending)),
            (Filter::Accepted, list::Filter::Only(store::State::Accepted)),
            (Filter::Rejected, list::Filter::Only(store::State::Rejected)),
        ] {
            assert_eq!(list::Filter::from(ffi), core);
            assert_eq!(Filter::from(core), ffi);
        }
    }

    #[test]
    fn each_report_is_cores_and_a_failed_play_a_played_error() {
        let state = PlayState {
            paused: true,
            at_ms: 171_060,
        };
        let cases = [
            (
                PlayerReport::Opened { paused: true },
                session::PlayerReport::Opened(Ok(player::Opened { paused: true })),
            ),
            (
                PlayerReport::Opened { paused: false },
                session::PlayerReport::Opened(Ok(player::Opened { paused: false })),
            ),
            (
                PlayerReport::OpenFailed {
                    error: PlayerError::NoVideo,
                },
                session::PlayerReport::Opened(Err(player::PlayerError::NoVideo)),
            ),
            (
                PlayerReport::Played { state },
                session::PlayerReport::Played(Ok(player::PlayState {
                    paused: true,
                    at_ms: 171_060,
                })),
            ),
            (
                PlayerReport::PlayFailed {
                    error: PlayerError::StillOpening,
                },
                session::PlayerReport::Played(Err(player::PlayerError::StillOpening)),
            ),
            (
                PlayerReport::Closed { error: None },
                session::PlayerReport::Closed(Ok(())),
            ),
            (
                PlayerReport::Closed {
                    error: Some(PlayerError::NotOpen),
                },
                session::PlayerReport::Closed(Err(player::PlayerError::NotOpen)),
            ),
            (
                PlayerReport::Failed {
                    error: PlayerError::NoAnswer,
                },
                session::PlayerReport::Failed(player::PlayerError::NoAnswer),
            ),
        ];
        for (ffi, core) in cases {
            assert_eq!(session::PlayerReport::from(ffi), core);
        }
    }

    // Each message, each reason and each failure, with values unlike each other within each.
    #[test]
    #[allow(clippy::too_many_lines)] // one pair per variant
    fn each_message_crosses() {
        let core = |status: status::Status| Status::from(status);
        let label = |s: &str| s.to_string();
        for (from, to) in [
            (
                status::Status::Decided {
                    state: store::State::Accepted,
                    findings: 9,
                    replaced: 8,
                    kept: Some(status::Kept {
                        findings: 4,
                        state: store::State::Rejected,
                    }),
                },
                Status::Decided {
                    state: State::Accepted,
                    findings: 9,
                    replaced: 8,
                    kept: Some(Kept {
                        findings: 4,
                        state: State::Rejected,
                    }),
                },
            ),
            (
                status::Status::Decided {
                    state: store::State::Rejected,
                    findings: 1,
                    replaced: 0,
                    kept: None,
                },
                Status::Decided {
                    state: State::Rejected,
                    findings: 1,
                    replaced: 0,
                    kept: None,
                },
            ),
            (
                status::Status::Cleared { findings: 7 },
                Status::Cleared { findings: 7 },
            ),
            (
                status::Status::RetimeSkip {
                    cue_index: 3,
                    skipped: true,
                },
                Status::RetimeSkip {
                    cue_index: 3,
                    skipped: true,
                },
            ),
            (
                status::Status::RetimeSkip {
                    cue_index: 3,
                    skipped: false,
                },
                Status::RetimeSkip {
                    cue_index: 3,
                    skipped: false,
                },
            ),
            (
                status::Status::Undone {
                    findings: 5,
                    labels: vec![label("E01"), label("E02")],
                },
                Status::Undone {
                    findings: 5,
                    labels: vec![label("E01"), label("E02")],
                },
            ),
            (
                status::Status::Inherited {
                    label: label("E03"),
                    findings: 2,
                    state: store::State::Rejected,
                },
                Status::Inherited {
                    label: label("E03"),
                    findings: 2,
                    state: State::Rejected,
                },
            ),
            (
                status::Status::Replaced {
                    label: label("E04"),
                    gone: true,
                },
                Status::Replaced {
                    label: label("E04"),
                    gone: true,
                },
            ),
            (
                status::Status::Replaced {
                    label: label("E16"),
                    gone: false,
                },
                Status::Replaced {
                    label: label("E16"),
                    gone: false,
                },
            ),
            (
                status::Status::EditEnded {
                    label: label("E05"),
                },
                Status::EditEnded {
                    label: label("E05"),
                },
            ),
            (
                status::Status::QueuedAgain {
                    label: label("E06"),
                },
                Status::QueuedAgain {
                    label: label("E06"),
                },
            ),
            (
                status::Status::CheckingAgain {
                    label: label("E10"),
                },
                Status::CheckingAgain {
                    label: label("E10"),
                },
            ),
            (
                status::Status::NoSuchFile {
                    label: label("E07"),
                },
                Status::NoSuchFile {
                    label: label("E07"),
                },
            ),
            (status::Status::OpeningView, Status::OpeningView),
            (
                status::Status::ScanNothing {
                    files: 12,
                    cached: 7,
                },
                Status::ScanNothing {
                    files: 12,
                    cached: 7,
                },
            ),
            (status::Status::ScanCancelled, Status::ScanCancelled),
            (status::Status::ApplyCancelled, Status::ApplyCancelled),
            (
                status::Status::Opening {
                    label: label("E08"),
                    at_ms: 165_060,
                    play: false,
                },
                Status::Opening {
                    label: label("E08"),
                    at_ms: 165_060,
                    play: false,
                },
            ),
            (
                status::Status::Opening {
                    label: label("E08"),
                    at_ms: 165_060,
                    play: true,
                },
                Status::Opening {
                    label: label("E08"),
                    at_ms: 165_060,
                    play: true,
                },
            ),
            (
                status::Status::NotAnswering {
                    label: label("E10"),
                },
                Status::NotAnswering {
                    label: label("E10"),
                },
            ),
            (
                status::Status::StoppedWaiting {
                    label: label("E11"),
                },
                Status::StoppedWaiting {
                    label: label("E11"),
                },
            ),
            (
                status::Status::Opened { paused: true },
                Status::Opened { paused: true },
            ),
            (
                status::Status::Opened { paused: false },
                Status::Opened { paused: false },
            ),
            (
                status::Status::Played(player::PlayState {
                    paused: true,
                    at_ms: 171_060,
                }),
                Status::Played {
                    state: PlayState {
                        paused: true,
                        at_ms: 171_060,
                    },
                },
            ),
            (
                status::Status::Played(player::PlayState {
                    paused: false,
                    at_ms: 3_723_004,
                }),
                Status::Played {
                    state: PlayState {
                        paused: false,
                        at_ms: 3_723_004,
                    },
                },
            ),
            (status::Status::Closed, Status::Closed),
            (
                status::Status::Following { on: true },
                Status::Following { on: true },
            ),
            (
                status::Status::Following { on: false },
                Status::Following { on: false },
            ),
            (status::Status::NoFile, Status::NoFile),
            (status::Status::StillOpening, Status::StillOpening),
            (
                status::Status::CouldNotOpen {
                    label: label("E09"),
                },
                Status::CouldNotOpen {
                    label: label("E09"),
                },
            ),
            (status::Status::NoAnswer, Status::NoAnswer),
            (status::Status::HungUp, Status::HungUp),
            (status::Status::NoVideo, Status::NoVideo),
            (
                status::Status::Warned {
                    first: label("warning: /m/locked: skipped"),
                    more: 6,
                },
                Status::Warned {
                    first: label("warning: /m/locked: skipped"),
                    more: 6,
                },
            ),
        ] {
            assert_eq!(core(from), to);
        }
        for (from, to) in [
            (status::Asked::Open, Asked::Open),
            (status::Asked::Playback, Asked::Playback),
            (status::Asked::Close, Asked::Close),
        ] {
            assert_eq!(
                core(status::Status::NotOpen { asked: from }),
                Status::NotOpen { asked: to }
            );
        }
        for (from, to) in [
            (status::Refusal::SelectionStays, Refusal::SelectionStays),
            (
                status::Refusal::NotInView {
                    label: label("E10"),
                },
                Refusal::NotInView {
                    label: label("E10"),
                },
            ),
            (status::Refusal::TimingFix, Refusal::TimingFix),
            (status::Refusal::RetimeApplied, Refusal::RetimeApplied),
            (
                status::Refusal::RetimeSkipConflict {
                    reason: label("cue 2 overlaps cue 3"),
                },
                Refusal::RetimeSkipConflict {
                    reason: label("cue 2 overlaps cue 3"),
                },
            ),
            (status::Refusal::EmptyWording, Refusal::EmptyWording),
            (status::Refusal::EditOutOfDate, Refusal::EditOutOfDate),
            (
                status::Refusal::Already {
                    state: store::State::Accepted,
                },
                Refusal::Already {
                    state: State::Accepted,
                },
            ),
            (
                status::Refusal::Already {
                    state: store::State::Rejected,
                },
                Refusal::Already {
                    state: State::Rejected,
                },
            ),
            (status::Refusal::NothingToClear, Refusal::NothingToClear),
            (status::Refusal::NothingToUndo, Refusal::NothingToUndo),
            (status::Refusal::LastFile, Refusal::LastFile),
            (status::Refusal::FirstFile, Refusal::FirstFile),
            (
                status::Refusal::FileMissing {
                    path: label("/m/s1/E11.mkv"),
                },
                Refusal::FileMissing {
                    path: label("/m/s1/E11.mkv"),
                },
            ),
            (status::Refusal::NothingToOpen, Refusal::NothingToOpen),
            (status::Refusal::ScanRunning, Refusal::ScanRunning),
            (status::Refusal::ApplyRunning, Refusal::ApplyRunning),
            (status::Refusal::AlreadyApplying, Refusal::AlreadyApplying),
            (status::Refusal::NoAcceptedFixes, Refusal::NoAcceptedFixes),
            (
                status::Refusal::BeingChecked {
                    label: label("E12"),
                },
                Refusal::BeingChecked {
                    label: label("E12"),
                },
            ),
            (
                status::Refusal::NoFindingsShown {
                    label: label("E13"),
                },
                Refusal::NoFindingsShown {
                    label: label("E13"),
                },
            ),
        ] {
            assert_eq!(
                core(status::Status::Refused(from)),
                Status::Refused { why: to }
            );
        }
        for (from, to) in [
            (status::Failure::Save, Failure::Save),
            (status::Failure::Switch, Failure::Switch),
            (
                status::Failure::ReadBack {
                    label: label("E14"),
                },
                Failure::ReadBack {
                    label: label("E14"),
                },
            ),
            (status::Failure::Recheck, Failure::Recheck),
            (status::Failure::Scan, Failure::Scan),
            (status::Failure::Apply, Failure::Apply),
            (status::Failure::Mpv, Failure::Mpv),
            (status::Failure::Player, Failure::Player),
        ] {
            assert_eq!(
                core(status::Status::Failed {
                    what: from,
                    error: label("database is locked"),
                }),
                Status::Failed {
                    what: to,
                    error: label("database is locked"),
                }
            );
        }
    }

    #[test]
    fn each_player_error_is_cores() {
        for (ffi, core) in [
            (PlayerError::NotOpen, player::PlayerError::NotOpen),
            (PlayerError::NoFile, player::PlayerError::NoFile),
            (PlayerError::StillOpening, player::PlayerError::StillOpening),
            (
                PlayerError::CouldNotOpen {
                    file: "/m/E01.mkv".into(),
                },
                player::PlayerError::CouldNotOpen {
                    file: "/m/E01.mkv".into(),
                },
            ),
            (PlayerError::NoAnswer, player::PlayerError::NoAnswer),
            (PlayerError::HungUp, player::PlayerError::HungUp),
            (PlayerError::NoVideo, player::PlayerError::NoVideo),
            (
                PlayerError::Mpv("invalid parameter".into()),
                player::PlayerError::Mpv("invalid parameter".into()),
            ),
            (
                PlayerError::Failed("mpv not found".into()),
                player::PlayerError::Failed("mpv not found".into()),
            ),
        ] {
            assert_eq!(player::PlayerError::from(ffi), core);
        }
    }

    const CHILD: &str = "tests::child_that_opens_a_session";

    /// How long the child may take: a session that hangs fails the test, and does not hang the run.
    const LIMIT: Duration = Duration::from_secs(30);

    /// One of review's sample paths, which are absolute, under `dir` instead of the root.
    fn under(dir: &Path, path: &str) -> String {
        dir.join(path.trim_start_matches('/'))
            .to_string_lossy()
            .into_owned()
    }

    /// A database in `dir` holding review's sample run (four findings in two rows, the first of
    /// three members, in files under `dir` not on disk) and a fifth finding, accepted, in a FIFO
    /// under `dir` that nothing writes to, where a dry run waits for good; and the run's name.
    /// Review's rows are ordered by their files' paths (`review::model::group`), so these paths
    /// alone fix the rows' order: the FIFO's folder sorts before the sample's (`m`), and its row
    /// is first wherever `dir` is.
    fn seeded(dir: &Path) -> String {
        let held = dir.join("fifo");
        std::fs::create_dir(&held).unwrap();
        let fifo = held.join("stalled.mkv");
        let made = Command::new("mkfifo").arg(&fifo).status().unwrap();
        assert!(made.success());
        let stalled = fifo.to_string_lossy().into_owned();
        let mut sample = tests_support::run();
        for file in &mut sample.files {
            file.path = under(dir, &file.path);
        }
        for finding in &mut sample.findings {
            finding.file = under(dir, &finding.file);
        }
        sample.files.push(store::FileRecord {
            path: stalled.clone(),
            ..tests_support::file(4)
        });
        sample.findings.push(store::Finding {
            file: stalled,
            ..tests_support::finding(5, 4, "A line no one reads.", "A line nobody reads.", 1000)
        });
        let mut store = Store::open_at(&dir.join("subcheck.db")).unwrap();
        let paths: Vec<PathBuf> = sample
            .files
            .iter()
            .map(|f| PathBuf::from(&f.path))
            .collect();
        let header = RunHeader {
            started: jiff::Timestamp::UNIX_EPOCH,
            backend: "claude".into(),
            command: vec![],
            prompt_version: 1,
            version: "0".into(),
            langs: vec!["eng".into()],
            asr_backend: None,
        };
        let scan = store.begin_scan(&header, &paths).unwrap();
        for record in &sample.files {
            let attempt = Attempt {
                scan: scan.id,
                path: &record.path,
                size: record.size,
                mtime: record.mtime,
                tracks: &record.tracks,
                truncated: None,
                at: jiff::Timestamp::UNIX_EPOCH,
            };
            let findings = sample
                .findings
                .iter()
                .filter(|f| f.file == record.path)
                .cloned()
                .collect();
            let made = Made {
                with: CheckedWith::new("claude", &["eng".into()], 1),
                lines: 1,
                findings,
            };
            store.save(&attempt, vec![made]).unwrap();
        }
        let accepted = store::Decision {
            finding: 5,
            state: store::State::Accepted,
            edited: None,
            layout: None,
            at: jiff::Timestamp::UNIX_EPOCH,
            retime_skipped: Vec::new(),
        };
        store.decide(&[accepted]).unwrap();
        scan.name
    }

    /// What a UI keeps of a session: each list, each splice applied to it as it comes, the last
    /// summary, the detail, the logs and the folders as last sent, and the player's commands.
    #[derive(Default)]
    struct Ui {
        rows: Vec<EntryView>,
        files: Vec<FileView>,
        summary: Option<Summary>,
        detail: Option<Detail>,
        logs: Option<FileLogs>,
        folders: Vec<FolderView>,
        played: Vec<PlayerCommand>,
    }

    impl Ui {
        /// Take events until `done` holds, after `what`; none may be the end.
        fn until(&mut self, s: &Session, what: &str, done: impl Fn(&Ui) -> bool) {
            let deadline = Instant::now() + LIMIT;
            while !done(self) {
                assert!(Instant::now() < deadline, "never came, after {what}");
                match s.next_event() {
                    Some(Event::Changed {
                        rows,
                        summary,
                        detail,
                        files,
                        logs,
                        folders,
                    }) => {
                        let span = |at: u64, removed: u64| {
                            let at = usize::try_from(at).unwrap();
                            at..at + usize::try_from(removed).unwrap()
                        };
                        if let Some(s) = rows {
                            self.rows.splice(span(s.at, s.removed), s.inserted);
                        }
                        if let Some(s) = files {
                            self.files.splice(span(s.at, s.removed), s.inserted);
                        }
                        if let Some(now) = detail {
                            self.detail = now.detail;
                        }
                        if let Some(now) = logs {
                            self.logs = now.logs;
                        }
                        if let Some(now) = folders {
                            self.folders = now;
                        }
                        self.summary = Some(summary);
                    }
                    Some(Event::Answered { answered }) => {
                        self.summary.as_mut().unwrap().answered = answered;
                    }
                    Some(Event::Player(command)) => self.played.push(command),
                    other => panic!("after {what}: {other:?}"),
                }
            }
        }

        fn summary(&self) -> &Summary {
            self.summary.as_ref().unwrap()
        }

        /// Each folder held: its name, how many to review, and whether it is open.
        fn folders(&self) -> Vec<(&str, u64, bool)> {
            self.folders
                .iter()
                .map(|f| (f.name.as_str(), f.to_review, f.open))
                .collect()
        }

        /// The selected entry, as the rows held say it.
        fn selected(&self) -> &EntryView {
            &self.rows[usize::try_from(self.summary().selected.unwrap()).unwrap()]
        }
    }

    /// Run by `a_session_crosses_and_comes_back`. `Session::open` finds the store through the
    /// environment, which `Command::env` sets for the child alone: set in the test process, it
    /// would reach every test running beside this one. Every action crosses, each with what it
    /// changes, and each splice is applied to the rows held, as a UI applies them.
    #[test]
    #[ignore = "the child of the round trip"]
    #[allow(clippy::too_many_lines)] // every action in turn, each with what it changes
    fn child_that_opens_a_session() {
        let Some(dir) = std::env::var_os("SUBCHECK_FFI_TEST_DIR") else {
            return;
        };
        let name = std::env::var("SUBCHECK_FFI_TEST_RUN").unwrap();
        // A second session in one process, which `Session`'s doc rules out, is safe here: it stops
        // no job, so it ends no groups. What was queued before `close` may still come out, then
        // `close`'s end, with nothing to say of a job, and then nothing. First, as the session
        // below stops one.
        let closed = Session::open(vec![name.clone()], false);
        closed.close();
        let mut last = None;
        while let Some(event) = closed.next_event() {
            last = Some(event);
        }
        let quiet = Event::Ended {
            fatal: None,
            outro: vec![],
        };
        assert_eq!(last, Some(quiet));
        assert_eq!(closed.next_event(), None);

        let s = Session::open(vec![name.clone()], true);
        let mut ui = Ui::default();
        ui.until(&s, "opening", |ui| ui.summary.is_some());
        let keys: Vec<EntryKey> = ui.rows.iter().map(|v| v.key.clone()).collect();
        assert_eq!(
            keys,
            [
                EntryKey::Row(vec![5]),
                EntryKey::Row(vec![1, 2, 4]),
                EntryKey::Row(vec![3])
            ]
        );
        assert_eq!(ui.summary().title, format!("run {name}"));
        assert!(ui.summary().has_review);
        assert!(!ui.summary().of_paths);
        assert_eq!((ui.summary().selected, ui.summary().pending), (Some(1), 4));
        // The rows come before their files are checked, the notes once they are: the FIFO is on
        // disk, but not as it was scanned; the sample's files are not.
        assert_eq!((ui.rows[0].note, ui.rows[1].note), (None, None));
        ui.until(&s, "the notes", |ui| ui.rows[1].note.is_some());
        assert_eq!(ui.rows[0].note, Some(FileNote::Changed));
        assert_eq!(ui.rows[1].note, Some(FileNote::Missing));
        // The files in the order the run named them, the first selected; the selected row's
        // detail, a row of three.
        let labels =
            |ui: &Ui| -> Vec<String> { ui.files.iter().map(|f| f.label.clone()).collect() };
        assert_eq!(labels(&ui), ["E01", "E02", "E03", "stalled"]);
        assert_eq!(ui.summary().file_selected, Some(0));
        assert_eq!(ui.logs.as_ref().unwrap().log[0], "1 lines, 1 finding");
        let detail = ui.detail.clone().unwrap();
        assert_eq!(
            (detail.label.as_str(), detail.state),
            ("E01", State::Pending)
        );
        assert_eq!(detail.group.map(|g| g.members.len()), Some(3));
        // The run's folders, in the order it named their files; a run's view is no folder's.
        assert_eq!(ui.folders(), [("K-On!", 4, false), ("fifo", 0, false)]);
        let fifo = Path::new(&dir).join("fifo").to_string_lossy().into_owned();
        assert_eq!(ui.folders[1].path, fifo);

        s.send(Action::Toggle);
        ui.until(&s, "Toggle", |ui| ui.rows.len() == 6);
        s.send(Action::Move { by: 2 });
        ui.until(&s, "Move", |ui| ui.summary().selected == Some(3));
        s.send(Action::Select {
            key: EntryKey::Member(4),
        });
        ui.until(&s, "Select", |ui| ui.summary().selected == Some(4));
        assert_eq!(ui.detail.as_ref().map(|d| d.label.as_str()), Some("E03"));
        s.send(Action::Accept);
        ui.until(&s, "Accept", |ui| ui.summary().accepted == 2);
        assert!(
            ui.rows[1].mixed,
            "the row's members are decided differently"
        );
        // Read again once the decision is written, in the change that shows it.
        assert_eq!(ui.folders(), [("K-On!", 3, false), ("fifo", 0, false)]);
        s.send(Action::Reject);
        ui.until(&s, "Reject", |ui| ui.summary().rejected == 1);
        s.send(Action::Undo);
        ui.until(&s, "Undo", |ui| ui.summary().rejected == 0);
        s.send(Action::Select {
            key: EntryKey::Member(4),
        });
        ui.until(&s, "Select", |ui| ui.summary().selected == Some(4));
        s.send(Action::Clear);
        ui.until(&s, "Clear", |ui| ui.summary().accepted == 1);
        s.send(Action::SetFilter {
            filter: Filter::Accepted,
        });
        ui.until(&s, "SetFilter", |ui| ui.rows.len() == 1);
        assert_eq!(ui.summary().filter, Filter::Accepted);
        s.send(Action::SetFilter {
            filter: Filter::All,
        });
        ui.until(&s, "SetFilter", |ui| ui.rows.len() == 6);
        s.send(Action::NextFile);
        ui.until(&s, "NextFile", |ui| ui.selected().label == "E01");
        s.send(Action::PreviousFile);
        ui.until(&s, "PreviousFile", |ui| ui.selected().label == "stalled");
        s.send(Action::Edit);
        ui.until(&s, "Edit", |ui| ui.summary().edit.is_some());
        s.send(Action::CancelEdit);
        ui.until(&s, "CancelEdit", |ui| ui.summary().edit.is_none());
        s.send(Action::Edit);
        ui.until(&s, "Edit", |ui| ui.summary().edit.is_some());
        let Some(Editing { entry, wording }) = ui.summary().edit.clone() else {
            unreachable!();
        };
        assert_eq!(
            (&entry, &wording),
            (&ui.selected().key, &ui.selected().wording)
        );
        s.send(Action::Reword {
            wording: "Fixed, by hand.".into(),
        });
        ui.until(&s, "Reword", |ui| ui.rows[0].wording == "Fixed, by hand.");
        assert_eq!(ui.summary().edit, None);

        s.send(Action::ShowPane { pane: Pane::Files });
        ui.until(&s, "ShowPane", |ui| ui.summary().pane == Pane::Files);
        s.send(Action::SelectFile {
            path: under(Path::new(&dir), &tests_support::path(2)),
        });
        s.send(Action::Recheck);
        ui.until(&s, "Recheck", |ui| ui.summary().question.is_some());
        assert_eq!(ui.summary().file_selected, Some(1));
        assert_eq!(ui.logs.as_ref().unwrap().log[0], "1 lines, 2 findings");
        assert_eq!(
            ui.summary().question,
            Some(Question::Recheck {
                label: "E02".into(),
                backend: "claude".into(),
            })
        );
        s.send(Action::Answer { yes: false });
        ui.until(&s, "Answer", |ui| ui.summary().question.is_none());
        s.send(Action::ShowFileFindings);
        ui.until(&s, "ShowFileFindings", |ui| {
            ui.summary().pane == Pane::Findings && ui.summary().selected == Some(1)
        });

        // The run's folders, then the run again.
        s.send(Action::SwitchView);
        ui.until(&s, "SwitchView", |ui| {
            !ui.summary().title.starts_with("run ")
        });
        // A paths view lists its files by path: the FIFO's folder first.
        assert_eq!(labels(&ui), ["stalled", "E01", "E02", "E03"]);
        assert_eq!(ui.folders(), [("K-On!", 4, true), ("fifo", 0, true)]);
        assert!(ui.summary().of_paths);
        s.send(Action::OpenFolder {
            folder: fifo.clone(),
        });
        ui.until(&s, "OpenFolder", |ui| ui.summary().title == "fifo");
        assert!(ui.summary().of_paths);
        assert_eq!(labels(&ui), ["stalled"]);
        assert_eq!(ui.folders(), [("K-On!", 4, false), ("fifo", 0, true)]);
        s.send(Action::OpenView {
            selector: vec![name.clone()],
        });
        ui.until(&s, "OpenView", |ui| {
            ui.summary().title == format!("run {name}")
        });
        assert!(!ui.summary().of_paths);

        // The FIFO's finding opens: it is on disk.
        s.send(Action::Select {
            key: EntryKey::Row(vec![5]),
        });
        ui.until(&s, "Select", |ui| {
            ui.selected().key == EntryKey::Row(vec![5])
        });
        // The Space goes before the close: with no video open, it would open the finding again.
        s.send(Action::Play);
        ui.until(&s, "Play", |ui| !ui.played.is_empty());
        s.send(Action::Playback {
            playback: Playback::Pause,
        });
        s.send(Action::ClosePlayer);
        ui.until(&s, "Playback and ClosePlayer", |ui| ui.played.len() == 3);
        assert!(matches!(
            ui.played.as_slice(),
            [
                PlayerCommand::Open { how: How::Load, .. },
                PlayerCommand::Playback(Playback::Pause),
                PlayerCommand::Close
            ]
        ));
        s.report(PlayerReport::Played {
            state: PlayState {
                paused: true,
                at_ms: 171_060,
            },
        });
        ui.until(&s, "Played", |ui| {
            ui.summary().status
                == Some(Status::Played {
                    state: PlayState {
                        paused: true,
                        at_ms: 171_060,
                    },
                })
        });
        s.report(PlayerReport::PlayFailed {
            error: PlayerError::NoFile,
        });
        ui.until(&s, "PlayFailed", |ui| {
            ui.summary().status == Some(Status::NoFile)
        });
        s.send(Action::Dismiss);
        ui.until(&s, "Dismiss", |ui| ui.summary().status.is_none());

        // A dry run of the one accepted fix, which waits on the FIFO.
        s.send(Action::Apply { dry_run: true });
        ui.until(&s, "Apply", |ui| {
            matches!(
                &ui.summary().job,
                Some(Job::Applying {
                    at: ApplyAt::On {
                        stage: ApplyStage::Plan,
                        file,
                    },
                    ..
                }) if file == "stalled"
            )
        });
        assert_eq!(
            ui.files[3].applying,
            Some(FileApply::At {
                kind: ApplyKind::DryRun,
                stage: ApplyStage::Plan,
            })
        );
        s.send(Action::Interrupt);
        ui.until(&s, "Interrupt", |ui| ui.summary().question.is_some());
        assert!(matches!(
            ui.summary().question,
            Some(Question::Quit {
                stopping: Stopping::Apply {
                    kind: ApplyKind::DryRun,
                    ..
                }
            })
        ));
        // Under the question, `Quit` only lets it go; a second `Interrupt` with it open quits.
        s.send(Action::Quit);
        ui.until(&s, "Quit", |ui| ui.summary().question.is_none());
        s.send(Action::Interrupt);
        ui.until(&s, "Interrupt", |ui| ui.summary().question.is_some());
        s.send(Action::Interrupt);
        let mut end = None;
        while let Some(event) = s.next_event() {
            end = Some(event);
        }
        // Opened with karaoke, so the command that finishes the dry run asks for it too.
        let Some(Event::Ended { fatal: None, outro }) = end else {
            panic!("{end:?}");
        };
        assert_eq!(
            outro.last(),
            Some(&format!(
                "Finish it with: subcheck apply {name} --dry-run --karaoke"
            ))
        );
        // What the parent checks: a `CHILD` that names no test would pass with nothing run.
        std::fs::write(PathBuf::from(dir).join("ran"), "").unwrap();
    }

    /// The round trip, in a child of this test binary (`child_that_opens_a_session`).
    #[test]
    fn a_session_crosses_and_comes_back() {
        let dir = tempfile::tempdir().unwrap();
        let name = seeded(dir.path());
        let log = dir.path().join("child.log");
        let out = std::fs::File::create(&log).unwrap();
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", CHILD, "--ignored", "--nocapture"])
            .env("SUBCHECK_DB", dir.path().join("subcheck.db"))
            .env("XDG_STATE_HOME", dir.path().join("state"))
            .env("SUBCHECK_FFI_TEST_DIR", dir.path())
            .env("SUBCHECK_FFI_TEST_RUN", &name)
            .stdout(Stdio::from(out.try_clone().unwrap()))
            .stderr(Stdio::from(out))
            .spawn()
            .unwrap();
        let deadline = Instant::now() + LIMIT;
        let status = loop {
            if let Some(status) = child.try_wait().unwrap() {
                break Some(status);
            }
            if Instant::now() > deadline {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
            std::thread::sleep(Duration::from_millis(10));
        };
        let said = std::fs::read_to_string(&log).unwrap();
        assert!(status.is_some_and(|s| s.success()), "{status:?}\n{said}");
        assert!(
            dir.path().join("ran").exists(),
            "the child ran nothing: {said}"
        );
    }

    /// Off macOS nothing is read, whatever started the process.
    #[cfg(not(target_os = "macos"))]
    #[test]
    fn import_login_environment_is_none_off_macos() {
        assert_eq!(import_login_environment(), None);
    }

    #[test]
    fn scan_config_crosses_and_smoke_checks() {
        let ok = scan::ScanConfig {
            entries: vec!["local".into(), "work".into()],
            default_llm: "local".into(),
            presets: vec!["claude".into(), "gpt".into()],
            config_error: None,
            asr_configured: true,
            asr_enabled: true,
        };
        assert_eq!(
            ScanConfig::from(ok),
            ScanConfig {
                entries: vec!["local".into(), "work".into()],
                default_llm: "local".into(),
                presets: vec!["claude".into(), "gpt".into()],
                config_error: None,
                asr_configured: true,
                asr_enabled: true,
            }
        );

        let err = scan::ScanConfig {
            entries: vec![],
            default_llm: "claude".into(),
            presets: vec!["claude".into(), "gpt".into()],
            config_error: Some("bad toml".into()),
            asr_configured: false,
            asr_enabled: false,
        };
        assert_eq!(
            ScanConfig::from(err),
            ScanConfig {
                entries: vec![],
                default_llm: "claude".into(),
                presets: vec!["claude".into(), "gpt".into()],
                config_error: Some("bad toml".into()),
                asr_configured: false,
                asr_enabled: false,
            }
        );

        let live = scan_config();
        assert_eq!(live.presets, vec!["claude", "gpt"]);
        assert_ne!(live.default_llm, "");
    }

    #[test]
    #[allow(clippy::too_many_lines)] // every retime type, variant, and field in turn
    fn retime_detail_actions_and_statuses_convert_across_ffi() {
        for (ffi, core) in [
            (
                Action::PlayRetimeCue { cue_index: 17 },
                update::Action::PlayRetimeCue { cue_index: 17 },
            ),
            (
                Action::ToggleRetimeSkip { cue_index: 42 },
                update::Action::ToggleRetimeSkip { cue_index: 42 },
            ),
            (
                Action::StartScan {
                    request: ScanRequest {
                        paths: vec!["/m/Show".into()],
                        llm: Some("local".into()),
                        langs: vec!["eng".into()],
                        force: true,
                        asr_enabled: true,
                        asr_only: false,
                    },
                },
                update::Action::StartScan(update::ScanRequest {
                    paths: vec![PathBuf::from("/m/Show")],
                    llm: Some("local".into()),
                    langs: vec!["eng".into()],
                    force: true,
                    asr_enabled: true,
                    asr_only: false,
                }),
            ),
            (
                Action::StartScan {
                    request: ScanRequest {
                        paths: vec!["/m/Show/E01.mkv".into()],
                        llm: None,
                        langs: vec![],
                        force: false,
                        asr_enabled: false,
                        asr_only: true,
                    },
                },
                update::Action::StartScan(update::ScanRequest {
                    paths: vec![PathBuf::from("/m/Show/E01.mkv")],
                    llm: None,
                    langs: vec![],
                    force: false,
                    asr_enabled: false,
                    asr_only: true,
                }),
            ),
        ] {
            assert_eq!(update::Action::from(ffi.clone()), core);
            assert_eq!(Action::from(core), ffi);
        }

        assert_eq!(
            ScanConfig::from(scan::ScanConfig {
                entries: vec!["local".into()],
                default_llm: "local".into(),
                presets: vec!["claude".into(), "gpt".into()],
                config_error: None,
                asr_configured: true,
                asr_enabled: true,
            }),
            ScanConfig {
                entries: vec!["local".into()],
                default_llm: "local".into(),
                presets: vec!["claude".into(), "gpt".into()],
                config_error: None,
                asr_configured: true,
                asr_enabled: true,
            }
        );
        assert_eq!(
            ScanConfig::from(scan::ScanConfig {
                entries: vec![],
                default_llm: "claude".into(),
                presets: vec!["claude".into(), "gpt".into()],
                config_error: Some("bad config".into()),
                asr_configured: true,
                asr_enabled: false,
            }),
            ScanConfig {
                entries: vec![],
                default_llm: "claude".into(),
                presets: vec!["claude".into(), "gpt".into()],
                config_error: Some("bad config".into()),
                asr_configured: true,
                asr_enabled: false,
            }
        );

        for (core, ffi) in [
            (
                asr::place::PlacementClass::VadConfirmed,
                PlacementClass::VadConfirmed,
            ),
            (
                asr::place::PlacementClass::WordOnly,
                PlacementClass::WordOnly,
            ),
            (
                asr::place::PlacementClass::GapFilled,
                PlacementClass::GapFilled,
            ),
            (asr::place::PlacementClass::Shifted, PlacementClass::Shifted),
            (asr::place::PlacementClass::Sound, PlacementClass::Sound),
        ] {
            assert_eq!(PlacementClass::from(core), ffi);
        }

        let core_kind = detail::Kind::Retime(Box::new(detail::RetimeDetail {
            track_name: "English Dialogue".into(),
            paired_tracks: vec!["English Signs".into(), "English SDH".into()],
            audio_track: 1,
            audio_name: "English 5.1".into(),
            audio_language: "eng".into(),
            total_cues: 312,
            word_match_pct: 94,
            has_vad: false,
            median_move_ms: -420,
            p90_move_ms: 890,
            max_move_ms: 2150,
            vad_confirmed: 240,
            word_only: 35,
            gap_filled: 18,
            shifted: 12,
            sound: 7,
            skipped_count: 2,
            untouched_blocks: 14,
            locked: true,
            flagged: vec![
                detail::FlaggedCue {
                    cue_index: 14,
                    old_start_ms: 61_000,
                    new_start_ms: 63_150,
                    move_ms: 2_150,
                    duration_ms: 1_850,
                    class: asr::place::PlacementClass::GapFilled,
                    reason: "gap-filled, large move".into(),
                    text: "Wait for me!".into(),
                    skipped: false,
                    skip_conflict: Some("overlaps cue 16".into()),
                },
                detail::FlaggedCue {
                    cue_index: 98,
                    old_start_ms: 412_500,
                    new_start_ms: 411_900,
                    move_ms: -600,
                    duration_ms: 900,
                    class: asr::place::PlacementClass::WordOnly,
                    reason: "low-confidence word match".into(),
                    text: "Hold on.".into(),
                    skipped: true,
                    skip_conflict: None,
                },
            ],
            opens: Some(detail::RetimeMoment {
                cue_index: 14,
                at_ms: 63_150,
                sid: Some(2),
            }),
        }));
        assert_eq!(
            Kind::from(core_kind),
            Kind::Retime {
                detail: RetimeDetail {
                    track_name: "English Dialogue".into(),
                    paired_tracks: vec!["English Signs".into(), "English SDH".into()],
                    audio_track: 1,
                    audio_name: "English 5.1".into(),
                    audio_language: "eng".into(),
                    total_cues: 312,
                    word_match_pct: 94,
                    has_vad: false,
                    median_move_ms: -420,
                    p90_move_ms: 890,
                    max_move_ms: 2150,
                    vad_confirmed: 240,
                    word_only: 35,
                    gap_filled: 18,
                    shifted: 12,
                    sound: 7,
                    skipped_count: 2,
                    untouched_blocks: 14,
                    locked: true,
                    flagged: vec![
                        FlaggedCue {
                            cue_index: 14,
                            old_start_ms: 61_000,
                            new_start_ms: 63_150,
                            move_ms: 2_150,
                            duration_ms: 1_850,
                            class: PlacementClass::GapFilled,
                            reason: "gap-filled, large move".into(),
                            text: "Wait for me!".into(),
                            skipped: false,
                            skip_conflict: Some("overlaps cue 16".into()),
                        },
                        FlaggedCue {
                            cue_index: 98,
                            old_start_ms: 412_500,
                            new_start_ms: 411_900,
                            move_ms: -600,
                            duration_ms: 900,
                            class: PlacementClass::WordOnly,
                            reason: "low-confidence word match".into(),
                            text: "Hold on.".into(),
                            skipped: true,
                            skip_conflict: None,
                        },
                    ],
                    opens: Some(RetimeMoment {
                        cue_index: 14,
                        at_ms: 63_150,
                        sid: Some(2),
                    }),
                },
            }
        );
        assert_eq!(
            RetimeMoment::from(detail::RetimeMoment {
                cue_index: 0,
                at_ms: 1_500,
                sid: None,
            }),
            RetimeMoment {
                cue_index: 0,
                at_ms: 1_500,
                sid: None,
            }
        );

        assert_eq!(
            Status::from(status::Status::RetimeSkip {
                cue_index: 14,
                skipped: true,
            }),
            Status::RetimeSkip {
                cue_index: 14,
                skipped: true,
            }
        );
        assert_eq!(
            Status::from(status::Status::RetimeSkip {
                cue_index: 14,
                skipped: false,
            }),
            Status::RetimeSkip {
                cue_index: 14,
                skipped: false,
            }
        );
        assert_eq!(
            Status::from(status::Status::Refused(status::Refusal::RetimeApplied)),
            Status::Refused {
                why: Refusal::RetimeApplied,
            }
        );
        assert_eq!(
            Status::from(status::Status::Refused(
                status::Refusal::RetimeSkipConflict {
                    reason: "cue 15 would overlap cue 16".into(),
                }
            )),
            Status::Refused {
                why: Refusal::RetimeSkipConflict {
                    reason: "cue 15 would overlap cue 16".into(),
                },
            }
        );
    }

    const EMPTY_CHILD: &str = "tests::child_that_opens_an_empty_session";

    #[test]
    #[ignore = "the child of the empty-store session test"]
    fn child_that_opens_an_empty_session() {
        let Some(dir) = std::env::var_os("SUBCHECK_FFI_EMPTY_TEST_DIR") else {
            return;
        };
        let s = Session::open(vec![], false);
        let mut ui = Ui::default();
        ui.until(&s, "opening empty store", |ui| ui.summary.is_some());
        assert!(!ui.summary().has_review);
        assert_eq!(ui.rows, []);
        assert_eq!(ui.files, []);
        assert_eq!(ui.folders, []);
        s.close();
        let mut last = None;
        while let Some(event) = s.next_event() {
            last = Some(event);
        }
        assert_eq!(
            last,
            Some(Event::Ended {
                fatal: None,
                outro: vec![],
            })
        );
        std::fs::write(PathBuf::from(dir).join("ran"), "").unwrap();
    }

    #[test]
    fn empty_store_session_emits_has_review_false() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("child.log");
        let out = std::fs::File::create(&log).unwrap();
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", EMPTY_CHILD, "--ignored", "--nocapture"])
            .env("SUBCHECK_DB", dir.path().join("subcheck.db"))
            .env("XDG_STATE_HOME", dir.path().join("state"))
            .env("SUBCHECK_FFI_EMPTY_TEST_DIR", dir.path())
            .stdout(Stdio::from(out.try_clone().unwrap()))
            .stderr(Stdio::from(out))
            .spawn()
            .unwrap();
        let deadline = Instant::now() + LIMIT;
        let status = loop {
            if let Some(status) = child.try_wait().unwrap() {
                break Some(status);
            }
            if Instant::now() > deadline {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
            std::thread::sleep(Duration::from_millis(10));
        };
        let said = std::fs::read_to_string(&log).unwrap();
        assert!(status.is_some_and(|s| s.success()), "{status:?}\n{said}");
        assert!(
            dir.path().join("ran").exists(),
            "the child ran nothing: {said}"
        );
    }

    #[test]
    fn summary_view_paths_crosses_ffi() {
        let converted = Summary::from(session::Summary {
            of_paths: true,
            view_paths: vec!["/m/Show".into(), "/m/Other/E01.mkv".into()],
            ..core_summary_with_nothing_set()
        });
        assert_eq!(
            converted.view_paths,
            vec!["/m/Show".to_string(), "/m/Other/E01.mkv".to_string()]
        );
    }

    #[test]
    #[allow(clippy::too_many_lines)] // exhaustive round-trip assertions for all tool types
    fn tool_types_convert_round_trip_across_ffi() {
        use subcheck_core::tools;

        for (core, ffi) in [
            (
                tools::timing::TimingVerdictKind::InSync,
                TimingVerdictKind::InSync,
            ),
            (
                tools::timing::TimingVerdictKind::Shifted,
                TimingVerdictKind::Shifted,
            ),
            (
                tools::timing::TimingVerdictKind::Partial,
                TimingVerdictKind::Partial,
            ),
            (
                tools::timing::TimingVerdictKind::Conflict,
                TimingVerdictKind::Conflict,
            ),
            (
                tools::timing::TimingVerdictKind::TooFew,
                TimingVerdictKind::TooFew,
            ),
            (
                tools::timing::TimingVerdictKind::Unclear,
                TimingVerdictKind::Unclear,
            ),
            (
                tools::timing::TimingVerdictKind::Unsupported,
                TimingVerdictKind::Unsupported,
            ),
            (
                tools::timing::TimingVerdictKind::ReadError,
                TimingVerdictKind::ReadError,
            ),
        ] {
            assert_eq!(TimingVerdictKind::from(core), ffi);
            assert_eq!(tools::timing::TimingVerdictKind::from(ffi), core);
        }

        let core_range = tools::timing::TimingRangeRow {
            label: "2 frames late".into(),
            from: "0:01:00.00".into(),
            to: "0:02:00.00".into(),
            start_ms: Some(60_000),
            sample_ms: Some(61_250),
            sample_exact_frame: true,
        };
        let ffi_range = TimingRangeRow {
            label: "2 frames late".into(),
            from: "0:01:00.00".into(),
            to: "0:02:00.00".into(),
            start_ms: Some(60_000),
            sample_ms: Some(61_250),
            sample_exact_frame: true,
        };
        assert_eq!(TimingRangeRow::from(core_range.clone()), ffi_range);
        assert_eq!(
            tools::timing::TimingRangeRow::from(ffi_range.clone()),
            core_range
        );

        let core_style = tools::timing::TimingStyleRow {
            style: "Default".into(),
            counts: vec![0, 1, 100, 2, 0, 0, 0],
            used: true,
        };
        let ffi_style = TimingStyleRow {
            style: "Default".into(),
            counts: vec![0, 1, 100, 2, 0, 0, 0],
            used: true,
        };
        assert_eq!(TimingStyleRow::from(core_style.clone()), ffi_style);
        assert_eq!(
            tools::timing::TimingStyleRow::from(ffi_style.clone()),
            core_style
        );

        let core_track = tools::timing::TrackTimingItem {
            track_id: 4,
            track_name: "English Signs".into(),
            sid: Some(2),
            verdict_kind: tools::timing::TimingVerdictKind::Shifted,
            verdict_label: "12 frames early".into(),
            own_verdict_label: Some("too few lines".into()),
            is_issue: true,
            detail: Some("detail note".into()),
            sync_command: Some("mkvmerge --sync 4:-500".into()),
            stretches: vec![core_range.clone()],
            sample_ms: Some(61_250),
            sample_exact_frame: true,
            rival_note: Some("rival note".into()),
            shared_note: Some("shared note".into()),
            mixed_note: Some("mixed note".into()),
            offset_headers: vec![
                "-15".into(),
                "-14".into(),
                "-13".into(),
                "-12".into(),
                "-11".into(),
                "-10".into(),
                "-9".into(),
            ],
            style_rows: vec![core_style.clone()],
            wide_peaks: vec!["-12 (40)".into()],
        };
        let ffi_track = TimingTrackReport {
            track_id: 4,
            track_name: "English Signs".into(),
            sid: Some(2),
            verdict_kind: TimingVerdictKind::Shifted,
            verdict_label: "12 frames early".into(),
            own_verdict_label: Some("too few lines".into()),
            is_issue: true,
            detail: Some("detail note".into()),
            sync_command: Some("mkvmerge --sync 4:-500".into()),
            stretches: vec![ffi_range.clone()],
            sample_ms: Some(61_250),
            sample_exact_frame: true,
            rival_note: Some("rival note".into()),
            shared_note: Some("shared note".into()),
            mixed_note: Some("mixed note".into()),
            offset_headers: vec![
                "-15".into(),
                "-14".into(),
                "-13".into(),
                "-12".into(),
                "-11".into(),
                "-10".into(),
                "-9".into(),
            ],
            style_rows: vec![ffi_style.clone()],
            wide_peaks: vec!["-12 (40)".into()],
        };
        assert_eq!(TimingTrackReport::from(core_track.clone()), ffi_track);
        assert_eq!(
            tools::timing::TrackTimingItem::from(ffi_track.clone()),
            core_track
        );

        let core_file = tools::timing::FileTimingReport {
            path: "/m/Show/E01.mkv".into(),
            label: "E01.mkv".into(),
            truncated_warning: Some("truncated".into()),
            video_fps: Some("23.976 fps".into()),
            cuts_summary: Some("120 cuts".into()),
            error: Some("partial read".into()),
            tracks: vec![core_track.clone()],
            rendered_text: "plain".into(),
            rendered_verbose_text: "verbose".into(),
        };
        let ffi_file = TimingFileReport {
            path: "/m/Show/E01.mkv".into(),
            label: "E01.mkv".into(),
            truncated_warning: Some("truncated".into()),
            video_fps: Some("23.976 fps".into()),
            cuts_summary: Some("120 cuts".into()),
            error: Some("partial read".into()),
            tracks: vec![ffi_track.clone()],
            rendered_text: "plain".into(),
            rendered_verbose_text: "verbose".into(),
        };
        assert_eq!(TimingFileReport::from(core_file.clone()), ffi_file);
        assert_eq!(
            tools::timing::FileTimingReport::from(ffi_file.clone()),
            core_file
        );

        let req_ffi = ToolRequest::Timing {
            paths: vec!["/m/Show".into(), "/m/E02.mkv".into()],
            langs: vec!["eng".into(), "jpn".into()],
        };
        let req_core = tools::ToolRequest::Timing {
            paths: vec![PathBuf::from("/m/Show"), PathBuf::from("/m/E02.mkv")],
            langs: vec!["eng".into(), "jpn".into()],
        };
        assert_eq!(tools::ToolRequest::from(req_ffi.clone()), req_core);
        assert_eq!(ToolRequest::from(req_core), req_ffi);

        for (core_ev, ffi_ev) in [
            (
                tools::ToolEvent::Started {
                    total: 3,
                    warnings: vec!["warn".into()],
                    errors: vec!["err".into()],
                },
                ToolEvent::Started {
                    total: 3,
                    warnings: vec!["warn".into()],
                    errors: vec!["err".into()],
                },
            ),
            (
                tools::ToolEvent::TimingFile {
                    done: 1,
                    total: 3,
                    report: core_file.clone(),
                },
                ToolEvent::TimingFile {
                    done: 1,
                    total: 3,
                    report: ffi_file.clone(),
                },
            ),
            (
                tools::ToolEvent::Finished {
                    cancelled: true,
                    failed: 2,
                },
                ToolEvent::Finished {
                    cancelled: true,
                    failed: 2,
                },
            ),
        ] {
            assert_eq!(ToolEvent::from(core_ev.clone()), ffi_ev);
            assert_eq!(tools::ToolEvent::from(ffi_ev), core_ev);
        }

        let core_track_info = tools::extract::SubtitleTrackInfo {
            id: 2,
            format: "ASS".into(),
            extension: "ass".into(),
            language: "eng".into(),
            name: Some("English Signs".into()),
            default_output_path: "/m/E01.track2.ass".into(),
        };
        let ffi_track_info = SubtitleTrackInfo {
            id: 2,
            format: "ASS".into(),
            extension: "ass".into(),
            language: "eng".into(),
            name: Some("English Signs".into()),
            default_output_path: "/m/E01.track2.ass".into(),
        };
        assert_eq!(
            SubtitleTrackInfo::from(core_track_info.clone()),
            ffi_track_info
        );
        assert_eq!(
            tools::extract::SubtitleTrackInfo::from(ffi_track_info.clone()),
            core_track_info
        );

        let core_inspect = tools::extract::InspectTracksResult {
            path: "/m/E01.mkv".into(),
            truncated_warning: Some("truncated".into()),
            tracks: vec![core_track_info],
        };
        let ffi_inspect = InspectTracksResult {
            path: "/m/E01.mkv".into(),
            truncated_warning: Some("truncated".into()),
            tracks: vec![ffi_track_info],
        };
        assert_eq!(InspectTracksResult::from(core_inspect.clone()), ffi_inspect);
        assert_eq!(
            tools::extract::InspectTracksResult::from(ffi_inspect),
            core_inspect
        );

        let core_request = tools::extract::ExtractRequest {
            file: PathBuf::from("/m/E01.mkv"),
            track_id: 2,
            output: PathBuf::from("/tmp/out.ass"),
            overwrite: true,
        };
        let ffi_request = ExtractRequest {
            file: "/m/E01.mkv".into(),
            track_id: 2,
            output: "/tmp/out.ass".into(),
            overwrite: true,
        };
        assert_eq!(
            tools::extract::ExtractRequest::from(ffi_request.clone()),
            core_request
        );
        assert_eq!(ExtractRequest::from(core_request), ffi_request);

        let core_outcome = tools::extract::ExtractResult {
            track_id: 2,
            events: 42,
            output: "/tmp/out.ass".into(),
            truncated_warning: Some("truncated".into()),
        };
        let ffi_outcome = ExtractResult {
            track_id: 2,
            events: 42,
            output: "/tmp/out.ass".into(),
            truncated_warning: Some("truncated".into()),
        };
        assert_eq!(ExtractResult::from(core_outcome.clone()), ffi_outcome);
        assert_eq!(
            tools::extract::ExtractResult::from(ffi_outcome),
            core_outcome
        );
    }

    #[test]
    fn tool_run_streams_timing_fixture_and_close_unblocks() {
        let timing_mkv = subcheck_core::test_support::fixture("timing.mkv");
        let run = ToolRun::start(ToolRequest::Timing {
            paths: vec![timing_mkv.to_string_lossy().into_owned()],
            langs: Vec::new(),
        });

        assert_eq!(
            run.next_event(),
            Some(ToolEvent::Started {
                total: 1,
                warnings: Vec::new(),
                errors: Vec::new(),
            })
        );
        let Some(ToolEvent::TimingFile {
            done,
            total,
            report,
        }) = run.next_event()
        else {
            panic!("expected TimingFile event");
        };
        assert_eq!((done, total), (1, 1));
        assert_eq!(report.label, "timing.mkv");
        assert_eq!(report.error, None);
        assert_eq!(report.tracks.len(), 4);
        assert_eq!(
            run.next_event(),
            Some(ToolEvent::Finished {
                cancelled: false,
                failed: 0,
            })
        );
        assert_eq!(run.next_event(), None);

        // close() immediately unblocks / terminates waiting stream.
        let dir = tempfile::tempdir().unwrap();
        let src = subcheck_core::test_support::fixture("timing.mkv");
        let mut many = Vec::new();
        for i in 0..100 {
            let p = dir.path().join(format!("ep_{i:03}.mkv"));
            std::os::unix::fs::symlink(&src, &p).unwrap();
            many.push(p.to_string_lossy().into_owned());
        }
        let close_run = ToolRun::start(ToolRequest::Timing {
            paths: many.clone(),
            langs: Vec::new(),
        });
        assert!(matches!(
            close_run.next_event(),
            Some(ToolEvent::Started { total: 100, .. })
        ));
        close_run.close();
        assert_eq!(close_run.next_event(), None);

        // cancel() stops before all remaining files and emits Finished { cancelled: true, .. }.
        let cancel_run = ToolRun::start(ToolRequest::Timing {
            paths: many,
            langs: Vec::new(),
        });
        assert!(matches!(
            cancel_run.next_event(),
            Some(ToolEvent::Started { total: 100, .. })
        ));
        cancel_run.cancel();
        let mut saw_finished = None;
        while let Some(ev) = cancel_run.next_event() {
            if let ToolEvent::Finished { cancelled, failed } = ev {
                saw_finished = Some((cancelled, failed));
            }
        }
        assert_eq!(saw_finished, Some((true, 0)));
    }

    #[test]
    fn extract_free_functions_work_across_ffi() {
        let multi = subcheck_core::test_support::fixture("multi.mkv");
        let InspectTracksOutcome::Ok { result } =
            inspect_subtitle_tracks(multi.to_string_lossy().into_owned())
        else {
            panic!("expected Ok on multi.mkv");
        };
        assert_eq!(result.tracks.len(), 3);
        assert_eq!(result.tracks[0].id, 1);
        assert_eq!(result.tracks[0].format, "ASS");
        assert_eq!(result.tracks[0].language, "en");
        assert_eq!(result.tracks[0].name.as_deref(), Some("English Full"));

        let missing = subcheck_core::test_support::fixture("no-such-file.mkv");
        assert!(matches!(
            inspect_subtitle_tracks(missing.to_string_lossy().into_owned()),
            InspectTracksOutcome::Err { .. }
        ));

        let dir = tempfile::tempdir().unwrap();
        let out_path = dir.path().join("extracted.ass");
        let out_str = out_path.to_string_lossy().into_owned();
        let ass_plain = subcheck_core::test_support::fixture("ass-plain.mkv");
        let ExtractOutcome::Ok { result: extracted } = extract_subtitle_track(ExtractRequest {
            file: ass_plain.to_string_lossy().into_owned(),
            track_id: 0,
            output: out_str.clone(),
            overwrite: false,
        }) else {
            panic!("expected Ok extraction");
        };
        assert_eq!(extracted.track_id, 0);
        assert!(extracted.events > 0);
        assert_eq!(extracted.output, out_str);
        assert_eq!(
            std::fs::read(&out_path).unwrap(),
            std::fs::read(subcheck_core::test_support::fixture(
                "expected/ass-plain.track0.ass"
            ))
            .unwrap()
        );

        std::fs::write(&out_path, b"keep").unwrap();
        assert!(matches!(
            extract_subtitle_track(ExtractRequest {
                file: ass_plain.to_string_lossy().into_owned(),
                track_id: 0,
                output: out_str,
                overwrite: false,
            }),
            ExtractOutcome::Err { .. }
        ));
        assert_eq!(std::fs::read(&out_path).unwrap(), b"keep");
    }

    #[test]
    fn timing_free_functions_work_across_ffi() {
        assert_eq!(
            parse_tool_langs("eng, jpn  spa".into()),
            vec!["eng", "jpn", "spa"]
        );
        assert_eq!(parse_tool_langs("  , ".into()), Vec::<String>::new());

        let files = vec![
            TimingFileReport {
                path: "/m/E01.mkv".into(),
                label: "E01.mkv".into(),
                truncated_warning: None,
                video_fps: None,
                cuts_summary: None,
                error: None,
                tracks: vec![
                    TimingTrackReport {
                        track_id: 1,
                        track_name: "Dialogue".into(),
                        sid: Some(1),
                        verdict_kind: TimingVerdictKind::InSync,
                        verdict_label: "in sync".into(),
                        own_verdict_label: None,
                        is_issue: false,
                        detail: None,
                        sync_command: None,
                        stretches: Vec::new(),
                        sample_ms: Some(1_000),
                        sample_exact_frame: false,
                        rival_note: None,
                        shared_note: None,
                        mixed_note: None,
                        offset_headers: Vec::new(),
                        style_rows: Vec::new(),
                        wide_peaks: Vec::new(),
                    },
                    TimingTrackReport {
                        track_id: 2,
                        track_name: "Signs".into(),
                        sid: Some(2),
                        verdict_kind: TimingVerdictKind::Shifted,
                        verdict_label: "1 frame late".into(),
                        own_verdict_label: None,
                        is_issue: true,
                        detail: None,
                        sync_command: Some("mkvmerge --sync 2:-42".into()),
                        stretches: Vec::new(),
                        sample_ms: Some(2_500),
                        sample_exact_frame: true,
                        rival_note: None,
                        shared_note: None,
                        mixed_note: None,
                        offset_headers: Vec::new(),
                        style_rows: Vec::new(),
                        wide_peaks: Vec::new(),
                    },
                ],
                rendered_text: String::new(),
                rendered_verbose_text: String::new(),
            },
            TimingFileReport {
                path: "/m/E02.mkv".into(),
                label: "E02.mkv".into(),
                truncated_warning: None,
                video_fps: None,
                cuts_summary: None,
                error: None,
                tracks: Vec::new(),
                rendered_text: String::new(),
                rendered_verbose_text: String::new(),
            },
        ];
        assert_eq!(
            format_timing_sync_commands(files),
            "# E01.mkv\nmkvmerge --sync 2:-42"
        );
    }

    #[test]
    #[allow(clippy::too_many_lines)] // exhaustive round-trip assertions for all audio tool types
    fn audio_tool_types_convert_round_trip_across_ffi() {
        use subcheck_core::tools;

        for (core, ffi) in [
            (
                tools::audio::AudioVerdictKind::Reference,
                AudioVerdictKind::Reference,
            ),
            (
                tools::audio::AudioVerdictKind::InSync,
                AudioVerdictKind::InSync,
            ),
            (
                tools::audio::AudioVerdictKind::FollowsOff,
                AudioVerdictKind::FollowsOff,
            ),
            (tools::audio::AudioVerdictKind::Off, AudioVerdictKind::Off),
            (
                tools::audio::AudioVerdictKind::Drifts,
                AudioVerdictKind::Drifts,
            ),
            (
                tools::audio::AudioVerdictKind::Matched,
                AudioVerdictKind::Matched,
            ),
            (
                tools::audio::AudioVerdictKind::Alone,
                AudioVerdictKind::Alone,
            ),
            (
                tools::audio::AudioVerdictKind::TooQuiet,
                AudioVerdictKind::TooQuiet,
            ),
        ] {
            assert_eq!(AudioVerdictKind::from(core), ffi);
            assert_eq!(tools::audio::AudioVerdictKind::from(ffi), core);
        }

        let core_lag_match = tools::audio::AudioWindowLag {
            time: "0:30".into(),
            start_ms: 30_000,
            lag_ms: Some("+26.70 ms".into()),
            score: Some("0.96".into()),
            status: "match".into(),
        };
        let ffi_lag_match = AudioWindowLag {
            time: "0:30".into(),
            start_ms: 30_000,
            lag_ms: Some("+26.70 ms".into()),
            score: Some("0.96".into()),
            status: "match".into(),
        };
        let core_lag_quiet = tools::audio::AudioWindowLag {
            time: "0:40".into(),
            start_ms: 40_000,
            lag_ms: None,
            score: None,
            status: "quiet".into(),
        };
        let ffi_lag_quiet = AudioWindowLag {
            time: "0:40".into(),
            start_ms: 40_000,
            lag_ms: None,
            score: None,
            status: "quiet".into(),
        };
        assert_eq!(AudioWindowLag::from(core_lag_match.clone()), ffi_lag_match);
        assert_eq!(
            tools::audio::AudioWindowLag::from(ffi_lag_match.clone()),
            core_lag_match
        );
        assert_eq!(AudioWindowLag::from(core_lag_quiet.clone()), ffi_lag_quiet);
        assert_eq!(
            tools::audio::AudioWindowLag::from(ffi_lag_quiet.clone()),
            core_lag_quiet
        );

        let core_pair = tools::audio::AudioPairWindows {
            track_a: 1,
            track_b: 3,
            aid_a: 1,
            aid_b: 2,
            label_a: "Track 1 (TrueHD)".into(),
            label_b: "Track 3 (AC-3 Commentary)".into(),
            heading: "Against Track 1 (TrueHD)".into(),
            windows: vec![core_lag_match, core_lag_quiet],
        };
        let ffi_pair = AudioPairWindows {
            track_a: 1,
            track_b: 3,
            aid_a: 1,
            aid_b: 2,
            label_a: "Track 1 (TrueHD)".into(),
            label_b: "Track 3 (AC-3 Commentary)".into(),
            heading: "Against Track 1 (TrueHD)".into(),
            windows: vec![ffi_lag_match, ffi_lag_quiet],
        };
        assert_eq!(AudioPairWindows::from(core_pair.clone()), ffi_pair);
        assert_eq!(
            tools::audio::AudioPairWindows::from(ffi_pair.clone()),
            core_pair
        );

        let core_track = tools::audio::TrackAudioItem {
            track_id: 3,
            aid: 2,
            track_name: "AC-3 Commentary".into(),
            verdict_kind: tools::audio::AudioVerdictKind::FollowsOff,
            verdict_label: "+27 ms vs track 1".into(),
            is_issue: true,
            reference_track_id: Some(1),
            sync_command: Some("mkvmerge --sync 3:-27".into()),
            alt_sync_command: Some("mkvmerge --sync 1:27".into()),
            advice_note: Some("the same move as track 2's".into()),
            unclear_windows: vec!["0:50 (score 0.20)".into()],
            language_note: Some("tagged jpn, track 1 eng".into()),
            pair_windows: vec![core_pair],
        };
        let ffi_track = AudioTrackReport {
            track_id: 3,
            aid: 2,
            track_name: "AC-3 Commentary".into(),
            verdict_kind: AudioVerdictKind::FollowsOff,
            verdict_label: "+27 ms vs track 1".into(),
            is_issue: true,
            reference_track_id: Some(1),
            sync_command: Some("mkvmerge --sync 3:-27".into()),
            alt_sync_command: Some("mkvmerge --sync 1:27".into()),
            advice_note: Some("the same move as track 2's".into()),
            unclear_windows: vec!["0:50 (score 0.20)".into()],
            language_note: Some("tagged jpn, track 1 eng".into()),
            pair_windows: vec![ffi_pair],
        };
        assert_eq!(AudioTrackReport::from(core_track.clone()), ffi_track);
        assert_eq!(
            tools::audio::TrackAudioItem::from(ffi_track.clone()),
            core_track
        );

        let core_file = tools::audio::FileAudioReport {
            path: "/m/Show/E01.mkv".into(),
            label: "E01.mkv".into(),
            truncated_warning: Some("truncated".into()),
            error: Some("decode failed".into()),
            empty_reason: Some("no audio tracks".into()),
            tracks: vec![core_track],
            rendered_text: "plain audio".into(),
            rendered_verbose_text: "verbose audio".into(),
        };
        let ffi_file = AudioFileReport {
            path: "/m/Show/E01.mkv".into(),
            label: "E01.mkv".into(),
            truncated_warning: Some("truncated".into()),
            error: Some("decode failed".into()),
            empty_reason: Some("no audio tracks".into()),
            tracks: vec![ffi_track],
            rendered_text: "plain audio".into(),
            rendered_verbose_text: "verbose audio".into(),
        };
        assert_eq!(AudioFileReport::from(core_file.clone()), ffi_file);
        assert_eq!(
            tools::audio::FileAudioReport::from(ffi_file.clone()),
            core_file
        );

        let req_ffi = ToolRequest::Audio {
            paths: vec!["/m/Show".into(), "/m/E02.mkv".into()],
        };
        let req_core = tools::ToolRequest::Audio {
            paths: vec![PathBuf::from("/m/Show"), PathBuf::from("/m/E02.mkv")],
        };
        assert_eq!(tools::ToolRequest::from(req_ffi.clone()), req_core);
        assert_eq!(ToolRequest::from(req_core), req_ffi);

        let core_ev = tools::ToolEvent::AudioFile {
            done: 2,
            total: 5,
            report: core_file,
        };
        let ffi_ev = ToolEvent::AudioFile {
            done: 2,
            total: 5,
            report: ffi_file,
        };
        assert_eq!(ToolEvent::from(core_ev.clone()), ffi_ev);
        assert_eq!(tools::ToolEvent::from(ffi_ev), core_ev);
    }

    #[test]
    #[allow(clippy::too_many_lines)] // exhaustive round-trip assertions for all retime tool types
    fn retime_tool_types_convert_round_trip_across_ffi() {
        use subcheck_core::tools;

        for (core, ffi) in [
            (
                tools::retime::RetimePreflight {
                    ready: true,
                    backend_label: Some("cmd:fake".into()),
                    error: None,
                },
                RetimePreflight {
                    ready: true,
                    backend_label: Some("cmd:fake".into()),
                    error: None,
                },
            ),
            (
                tools::retime::RetimePreflight {
                    ready: false,
                    backend_label: None,
                    error: Some("missing [asr]".into()),
                },
                RetimePreflight {
                    ready: false,
                    backend_label: None,
                    error: Some("missing [asr]".into()),
                },
            ),
        ] {
            assert_eq!(RetimePreflight::from(core.clone()), ffi);
            assert_eq!(tools::retime::RetimePreflight::from(ffi), core);
        }

        for (core, ffi) in [
            (
                tools::retime::RetimeVerdictKind::Retimed,
                RetimeVerdictKind::Retimed,
            ),
            (
                tools::retime::RetimeVerdictKind::AlreadyAligned,
                RetimeVerdictKind::AlreadyAligned,
            ),
            (
                tools::retime::RetimeVerdictKind::Skipped,
                RetimeVerdictKind::Skipped,
            ),
            (
                tools::retime::RetimeVerdictKind::UnsupportedFormat,
                RetimeVerdictKind::UnsupportedFormat,
            ),
            (
                tools::retime::RetimeVerdictKind::NoDialogue,
                RetimeVerdictKind::NoDialogue,
            ),
            (
                tools::retime::RetimeVerdictKind::NoMatchingAudio,
                RetimeVerdictKind::NoMatchingAudio,
            ),
            (
                tools::retime::RetimeVerdictKind::ReadError,
                RetimeVerdictKind::ReadError,
            ),
        ] {
            assert_eq!(RetimeVerdictKind::from(core), ffi);
            assert_eq!(tools::retime::RetimeVerdictKind::from(ffi), core);
        }

        let core_paired = tools::retime::RetimePairedTrack {
            track_id: 2,
            track_name: "English Signs".into(),
        };
        let ffi_paired = RetimePairedTrack {
            track_id: 2,
            track_name: "English Signs".into(),
        };
        assert_eq!(RetimePairedTrack::from(core_paired.clone()), ffi_paired);
        assert_eq!(
            tools::retime::RetimePairedTrack::from(ffi_paired.clone()),
            core_paired
        );

        let core_cue = tools::retime::RetimeCueItem {
            cue_number: 6,
            old_range: "0:00:12.00–0:00:13.50".into(),
            new_range: "0:00:11.60–0:00:13.10".into(),
            old_start_ms: 12_000,
            new_start_ms: 11_600,
            move_ms: -400,
            reason: "shifted (unanchored)".into(),
            text_preview: "Wait for me!".into(),
        };
        let ffi_cue = RetimeCueItem {
            cue_number: 6,
            old_range: "0:00:12.00–0:00:13.50".into(),
            new_range: "0:00:11.60–0:00:13.10".into(),
            old_start_ms: 12_000,
            new_start_ms: 11_600,
            move_ms: -400,
            reason: "shifted (unanchored)".into(),
            text_preview: "Wait for me!".into(),
        };
        assert_eq!(RetimeCueItem::from(core_cue.clone()), ffi_cue);
        assert_eq!(
            tools::retime::RetimeCueItem::from(ffi_cue.clone()),
            core_cue
        );

        let core_retimed = tools::retime::TrackRetimeItem {
            track_id: 3,
            track_name: "English Full".into(),
            sid: Some(3),
            verdict_kind: tools::retime::RetimeVerdictKind::Retimed,
            verdict_label: "retimed".into(),
            is_issue: true,
            detail: Some("96% word match, VAD · median -400 ms · 1 flagged".into()),
            paired_tracks: vec![core_paired],
            audio_track_id: Some(0),
            audio_aid: Some(1),
            audio_name: Some("English Audio".into()),
            word_match_pct: Some(96),
            matched_words: Some(48),
            total_words: Some(50),
            has_vad: Some(true),
            total_cues: Some(10),
            untouched_blocks: 4,
            median_move_ms: Some(-400),
            p90_move_ms: Some(420),
            max_move_ms: Some(450),
            vad_confirmed: Some(7),
            word_only: Some(1),
            gap_filled: Some(2),
            shifted: Some(3),
            sound: Some(4),
            flagged_count: 1,
            sample_ms: Some(11_600),
            skip_reason: Some("retained for round-trip check".into()),
            flagged_cues: vec![core_cue],
        };
        let ffi_retimed = RetimeTrackReport {
            track_id: 3,
            track_name: "English Full".into(),
            sid: Some(3),
            verdict_kind: RetimeVerdictKind::Retimed,
            verdict_label: "retimed".into(),
            is_issue: true,
            detail: Some("96% word match, VAD · median -400 ms · 1 flagged".into()),
            paired_tracks: vec![ffi_paired],
            audio_track_id: Some(0),
            audio_aid: Some(1),
            audio_name: Some("English Audio".into()),
            word_match_pct: Some(96),
            matched_words: Some(48),
            total_words: Some(50),
            has_vad: Some(true),
            total_cues: Some(10),
            untouched_blocks: 4,
            median_move_ms: Some(-400),
            p90_move_ms: Some(420),
            max_move_ms: Some(450),
            vad_confirmed: Some(7),
            word_only: Some(1),
            gap_filled: Some(2),
            shifted: Some(3),
            sound: Some(4),
            flagged_count: 1,
            sample_ms: Some(11_600),
            skip_reason: Some("retained for round-trip check".into()),
            flagged_cues: vec![ffi_cue],
        };
        assert_eq!(RetimeTrackReport::from(core_retimed.clone()), ffi_retimed);
        assert_eq!(
            tools::retime::TrackRetimeItem::from(ffi_retimed.clone()),
            core_retimed
        );

        let core_skipped = tools::retime::TrackRetimeItem {
            track_id: 4,
            track_name: "Dub mismatch".into(),
            sid: Some(4),
            verdict_kind: tools::retime::RetimeVerdictKind::Skipped,
            verdict_label: "skipped".into(),
            is_issue: true,
            detail: None,
            paired_tracks: Vec::new(),
            audio_track_id: None,
            audio_aid: None,
            audio_name: None,
            word_match_pct: None,
            matched_words: None,
            total_words: None,
            has_vad: None,
            total_cues: None,
            untouched_blocks: 0,
            median_move_ms: None,
            p90_move_ms: None,
            max_move_ms: None,
            vad_confirmed: None,
            word_only: None,
            gap_filled: None,
            shifted: None,
            sound: None,
            flagged_count: 0,
            sample_ms: Some(8_000),
            skip_reason: Some("48% word match".into()),
            flagged_cues: Vec::new(),
        };
        let ffi_skipped = RetimeTrackReport {
            track_id: 4,
            track_name: "Dub mismatch".into(),
            sid: Some(4),
            verdict_kind: RetimeVerdictKind::Skipped,
            verdict_label: "skipped".into(),
            is_issue: true,
            detail: None,
            paired_tracks: Vec::new(),
            audio_track_id: None,
            audio_aid: None,
            audio_name: None,
            word_match_pct: None,
            matched_words: None,
            total_words: None,
            has_vad: None,
            total_cues: None,
            untouched_blocks: 0,
            median_move_ms: None,
            p90_move_ms: None,
            max_move_ms: None,
            vad_confirmed: None,
            word_only: None,
            gap_filled: None,
            shifted: None,
            sound: None,
            flagged_count: 0,
            sample_ms: Some(8_000),
            skip_reason: Some("48% word match".into()),
            flagged_cues: Vec::new(),
        };
        assert_eq!(RetimeTrackReport::from(core_skipped.clone()), ffi_skipped);
        assert_eq!(
            tools::retime::TrackRetimeItem::from(ffi_skipped.clone()),
            core_skipped
        );

        let core_file = tools::retime::FileRetimeReport {
            path: "/m/Show/E01.mkv".into(),
            label: "E01.mkv".into(),
            truncated_warning: Some("truncated".into()),
            error: Some("read failed".into()),
            tracks: vec![core_retimed, core_skipped],
            rendered_text: "plain retime".into(),
            rendered_verbose_text: "verbose retime".into(),
        };
        let ffi_file = RetimeFileReport {
            path: "/m/Show/E01.mkv".into(),
            label: "E01.mkv".into(),
            truncated_warning: Some("truncated".into()),
            error: Some("read failed".into()),
            tracks: vec![ffi_retimed, ffi_skipped],
            rendered_text: "plain retime".into(),
            rendered_verbose_text: "verbose retime".into(),
        };
        assert_eq!(RetimeFileReport::from(core_file.clone()), ffi_file);
        assert_eq!(
            tools::retime::FileRetimeReport::from(ffi_file.clone()),
            core_file
        );

        let req_ffi = ToolRequest::Retime {
            paths: vec!["/m/Show".into(), "/m/E02.mkv".into()],
            langs: vec!["eng".into(), "jpn".into()],
        };
        let req_core = tools::ToolRequest::Retime {
            paths: vec![PathBuf::from("/m/Show"), PathBuf::from("/m/E02.mkv")],
            langs: vec!["eng".into(), "jpn".into()],
        };
        assert_eq!(tools::ToolRequest::from(req_ffi.clone()), req_core);
        assert_eq!(ToolRequest::from(req_core), req_ffi);

        let core_ev = tools::ToolEvent::RetimeFile {
            done: 1,
            total: 4,
            report: core_file,
        };
        let ffi_ev = ToolEvent::RetimeFile {
            done: 1,
            total: 4,
            report: ffi_file,
        };
        assert_eq!(ToolEvent::from(core_ev.clone()), ffi_ev);
        assert_eq!(tools::ToolEvent::from(ffi_ev), core_ev);
    }

    #[test]
    fn audio_free_functions_work_across_ffi() {
        assert_eq!(format_audio_sync_commands(Vec::new()), "");

        let empty_track = AudioTrackReport {
            track_id: 1,
            aid: 1,
            track_name: "Main".into(),
            verdict_kind: AudioVerdictKind::Reference,
            verdict_label: "reference".into(),
            is_issue: false,
            reference_track_id: None,
            sync_command: None,
            alt_sync_command: None,
            advice_note: None,
            unclear_windows: Vec::new(),
            language_note: None,
            pair_windows: Vec::new(),
        };
        let off_track = AudioTrackReport {
            track_id: 2,
            aid: 2,
            track_name: "AC-3".into(),
            verdict_kind: AudioVerdictKind::Off,
            verdict_label: "+27 ms vs track 1".into(),
            is_issue: true,
            reference_track_id: Some(1),
            sync_command: Some("mkvmerge --sync 2:-27".into()),
            alt_sync_command: Some("mkvmerge --sync 1:27".into()),
            advice_note: Some("or --sync 1:27 if track 1 is the one off".into()),
            unclear_windows: Vec::new(),
            language_note: None,
            pair_windows: Vec::new(),
        };
        let files = vec![
            AudioFileReport {
                path: "/m/E01.mkv".into(),
                label: "E01.mkv".into(),
                truncated_warning: None,
                error: None,
                empty_reason: None,
                tracks: vec![empty_track],
                rendered_text: String::new(),
                rendered_verbose_text: String::new(),
            },
            AudioFileReport {
                path: "/m/E02.mkv".into(),
                label: "E02.mkv".into(),
                truncated_warning: None,
                error: None,
                empty_reason: None,
                tracks: vec![off_track],
                rendered_text: String::new(),
                rendered_verbose_text: String::new(),
            },
        ];
        assert_eq!(
            format_audio_sync_commands(files),
            "# E02.mkv\nmkvmerge --sync 2:-27"
        );
    }

    const AUDIO_RETIME_CHILD: &str = "tests::child_runs_audio_and_retime_across_ffi";

    fn assert_tool_setup_error(request: ToolRequest, expected_fragment: &str) {
        let run = ToolRun::start(request);
        let Some(ToolEvent::Started {
            total,
            warnings,
            errors,
        }) = run.next_event()
        else {
            panic!("expected Started");
        };
        assert_eq!(total, 0);
        assert_eq!(warnings, [] as [String; 0]);
        assert_eq!(errors.len(), 1);
        assert!(errors[0].contains(expected_fragment), "{errors:?}");
        assert_eq!(
            run.next_event(),
            Some(ToolEvent::Finished {
                cancelled: false,
                failed: 1,
            })
        );
        assert_eq!(run.next_event(), None);
    }

    fn assert_unconfigured_tools(empty_mkv: String) {
        let pre = retime_preflight();
        assert!(!pre.ready, "{pre:?}");
        assert_eq!(pre.backend_label, None);
        let err = pre.error.expect("expected preflight error");
        assert!(err.contains("[asr]"), "{err}");

        assert_tool_setup_error(
            ToolRequest::Retime {
                paths: vec![empty_mkv.clone()],
                langs: Vec::new(),
            },
            "[asr]",
        );
        assert_tool_setup_error(
            ToolRequest::Audio {
                paths: vec![empty_mkv],
            },
            "--ffmpeg",
        );
    }

    fn assert_configured_tools(empty_mkv: String) {
        let pre = retime_preflight();
        assert_eq!(
            pre,
            RetimePreflight {
                ready: true,
                backend_label: Some("cmd:true".into()),
                error: None,
            }
        );

        let audio_run = ToolRun::start(ToolRequest::Audio {
            paths: vec![empty_mkv.clone()],
        });
        assert_eq!(
            audio_run.next_event(),
            Some(ToolEvent::Started {
                total: 1,
                warnings: Vec::new(),
                errors: Vec::new(),
            })
        );
        let Some(ToolEvent::AudioFile {
            done,
            total,
            report: audio_report,
        }) = audio_run.next_event()
        else {
            panic!("expected AudioFile");
        };
        assert_eq!((done, total), (1, 1));
        assert_eq!(audio_report.label, "empty.mkv");
        assert_eq!(audio_report.error, None);
        assert_eq!(
            audio_report.empty_reason.as_deref(),
            Some("no audio tracks")
        );
        assert_eq!(audio_report.tracks, [] as [AudioTrackReport; 0]);
        assert_eq!(
            audio_run.next_event(),
            Some(ToolEvent::Finished {
                cancelled: false,
                failed: 0,
            })
        );
        assert_eq!(audio_run.next_event(), None);

        let retime_run = ToolRun::start(ToolRequest::Retime {
            paths: vec![empty_mkv],
            langs: Vec::new(),
        });
        assert_eq!(
            retime_run.next_event(),
            Some(ToolEvent::Started {
                total: 1,
                warnings: Vec::new(),
                errors: Vec::new(),
            })
        );
        let Some(ToolEvent::RetimeFile {
            done,
            total,
            report: retime_report,
        }) = retime_run.next_event()
        else {
            panic!("expected RetimeFile");
        };
        assert_eq!((done, total), (1, 1));
        assert_eq!(retime_report.label, "empty.mkv");
        assert_eq!(retime_report.error, None);
        assert_eq!(retime_report.tracks.len(), 1);
        assert_eq!(retime_report.tracks[0].track_id, 1);
        assert_eq!(
            retime_report.tracks[0].verdict_kind,
            RetimeVerdictKind::NoDialogue
        );
        assert!(!retime_report.tracks[0].is_issue);
        assert_eq!(
            retime_run.next_event(),
            Some(ToolEvent::Finished {
                cancelled: false,
                failed: 0,
            })
        );
        assert_eq!(retime_run.next_event(), None);
    }

    #[test]
    #[ignore = "the child of the audio/retime FFI env test"]
    fn child_runs_audio_and_retime_across_ffi() {
        let Some(mode) = std::env::var_os("SUBCHECK_FFI_TOOLS_MODE") else {
            return;
        };
        let empty_mkv = subcheck_core::test_support::fixture("empty.mkv")
            .to_string_lossy()
            .into_owned();
        match mode.to_string_lossy().as_ref() {
            "unconfigured" => assert_unconfigured_tools(empty_mkv),
            "configured" => assert_configured_tools(empty_mkv),
            "invalid" => {
                let pre = retime_preflight();
                assert!(!pre.ready, "{pre:?}");
                assert_eq!(pre.backend_label, None);
                assert!(pre.error.is_some());
            }
            other => panic!("unexpected mode {other}"),
        }
        let ran = std::env::var_os("SUBCHECK_FFI_TOOLS_RAN").unwrap();
        std::fs::write(ran, "").unwrap();
    }

    #[test]
    fn audio_and_retime_tool_runs_and_preflight_work_across_ffi() {
        let dir = tempfile::tempdir().unwrap();
        let fake_bin = dir.path().join("bin");
        std::fs::create_dir_all(&fake_bin).unwrap();
        let fake_ffmpeg = subcheck_core::test_support::script(&fake_bin, "ffmpeg", "exit 0\n");
        let empty_bin = dir.path().join("empty-bin");
        std::fs::create_dir_all(&empty_bin).unwrap();

        let missing_cfg = dir.path().join("missing.toml");
        let invalid_cfg = dir.path().join("invalid.toml");
        std::fs::write(&invalid_cfg, "[asr\n").unwrap();
        let valid_cfg = dir.path().join("valid.toml");
        std::fs::write(
            &valid_cfg,
            format!(
                "[asr]\ncommand = \"true\"\nffmpeg = \"{}\"\n",
                fake_ffmpeg.display()
            ),
        )
        .unwrap();

        for (mode, cfg, path_env) in [
            ("unconfigured", &missing_cfg, &empty_bin),
            ("invalid", &invalid_cfg, &empty_bin),
            ("configured", &valid_cfg, &fake_bin),
        ] {
            let ran = dir.path().join(format!("ran-{mode}"));
            let output = Command::new(std::env::current_exe().unwrap())
                .args(["--exact", AUDIO_RETIME_CHILD, "--ignored", "--nocapture"])
                .env("SUBCHECK_CONFIG", cfg)
                .env("PATH", path_env)
                .env("SUBCHECK_FFI_TOOLS_MODE", mode)
                .env("SUBCHECK_FFI_TOOLS_RAN", &ran)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{mode} failed: {:?}\nstdout:\n{}\nstderr:\n{}",
                output.status,
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            assert!(ran.exists(), "{mode} child did not run");
        }

        if subcheck_core::test_support::have_ffmpeg() {
            let empty_mkv = subcheck_core::test_support::fixture("empty.mkv")
                .to_string_lossy()
                .into_owned();
            let run = ToolRun::start(ToolRequest::Audio {
                paths: vec![empty_mkv],
            });
            assert!(matches!(
                run.next_event(),
                Some(ToolEvent::Started { total: 1, .. })
            ));
            let Some(ToolEvent::AudioFile { report, .. }) = run.next_event() else {
                panic!("expected AudioFile");
            };
            assert_eq!(report.empty_reason.as_deref(), Some("no audio tracks"));
            assert_eq!(
                run.next_event(),
                Some(ToolEvent::Finished {
                    cancelled: false,
                    failed: 0,
                })
            );
            assert_eq!(run.next_event(), None);
        }
    }

    #[test]
    fn asr_models_round_trips_defaults_requests_and_events() {
        let live_defaults = asr_models_defaults();
        assert_eq!(
            live_defaults.whisper_filename,
            asr::models::WHISPER_SMALL_EN.filename
        );
        assert_eq!(live_defaults.vad_filename, asr::models::SILERO_VAD.filename);
        assert_eq!(live_defaults.has_asr_feature, cfg!(feature = "asr"));

        let core_defaults = asr::models::AsrModelsDefaults {
            default_dir: "/models".into(),
            config_path: Some("/etc/subcheck/config.toml".into()),
            has_asr_feature: true,
            whisper_filename: "w.bin".into(),
            vad_filename: "v.bin".into(),
        };
        let ffi_defaults = AsrModelsDefaults::from(core_defaults.clone());
        assert_eq!(
            asr::models::AsrModelsDefaults::from(ffi_defaults),
            core_defaults
        );

        for (ffi_req, core_req) in [
            (
                AsrModelsRequest {
                    dest_dir: Some("/tmp/models".into()),
                    vad_only: false,
                    force: true,
                },
                asr::models::AsrModelsRequest {
                    dest_dir: Some(PathBuf::from("/tmp/models")),
                    vad_only: false,
                    force: true,
                },
            ),
            (
                AsrModelsRequest {
                    dest_dir: None,
                    vad_only: true,
                    force: false,
                },
                asr::models::AsrModelsRequest {
                    dest_dir: None,
                    vad_only: true,
                    force: false,
                },
            ),
        ] {
            assert_eq!(
                asr::models::AsrModelsRequest::from(ffi_req.clone()),
                core_req
            );
            assert_eq!(AsrModelsRequest::from(core_req), ffi_req);
        }
    }

    #[test]
    fn asr_models_round_trips_events() {
        let events = [
            (
                asr::models::AsrModelsEvent::Progress {
                    model_index: 0,
                    total_models: 2,
                    filename: "w.bin".into(),
                    downloaded: 1024,
                    total: Some(4096),
                },
                AsrModelsEvent::Progress {
                    model_index: 0,
                    total_models: 2,
                    filename: "w.bin".into(),
                    downloaded: 1024,
                    total: Some(4096),
                },
            ),
            (
                asr::models::AsrModelsEvent::Progress {
                    model_index: 1,
                    total_models: 2,
                    filename: "v.bin".into(),
                    downloaded: 512,
                    total: None,
                },
                AsrModelsEvent::Progress {
                    model_index: 1,
                    total_models: 2,
                    filename: "v.bin".into(),
                    downloaded: 512,
                    total: None,
                },
            ),
            (
                asr::models::AsrModelsEvent::ModelDone {
                    model_index: 1,
                    total_models: 2,
                    filename: "v.bin".into(),
                    up_to_date: true,
                    bytes: 4096,
                },
                AsrModelsEvent::ModelDone {
                    model_index: 1,
                    total_models: 2,
                    filename: "v.bin".into(),
                    up_to_date: true,
                    bytes: 4096,
                },
            ),
            (
                asr::models::AsrModelsEvent::Finished {
                    cancelled: false,
                    error: None,
                    dest_dir: Some("/tmp/models".into()),
                    snippet: Some("[asr]\n".into()),
                    config_path: Some("/etc/subcheck/config.toml".into()),
                    has_asr_feature: true,
                },
                AsrModelsEvent::Finished {
                    cancelled: false,
                    error: None,
                    dest_dir: Some("/tmp/models".into()),
                    snippet: Some("[asr]\n".into()),
                    config_path: Some("/etc/subcheck/config.toml".into()),
                    has_asr_feature: true,
                },
            ),
        ];
        for (core_ev, ffi_ev) in events {
            assert_eq!(AsrModelsEvent::from(core_ev.clone()), ffi_ev);
            assert_eq!(asr::models::AsrModelsEvent::from(ffi_ev), core_ev);
        }
    }

    #[test]
    fn asr_models_run_reports_dest_error_and_handles_cancel_close() {
        // Offline AsrModelsRun check: regular-file destination fails cleanly before any network I/O.
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("not-a-dir");
        std::fs::write(&file, b"hello").unwrap();
        let run = AsrModelsRun::start(AsrModelsRequest {
            dest_dir: Some(file.to_string_lossy().into_owned()),
            vad_only: true,
            force: false,
        });
        let Some(AsrModelsEvent::Finished {
            cancelled,
            error,
            snippet,
            ..
        }) = run.next_event()
        else {
            panic!("expected Finished");
        };
        assert!(!cancelled);
        assert!(error.as_deref().is_some_and(|e| e.contains("regular file")));
        assert_eq!(snippet, None);
        assert_eq!(run.next_event(), None);

        // Exercise cancel() and close() on a run with an invalid empty destination.
        let cancel_run = AsrModelsRun::start(AsrModelsRequest {
            dest_dir: Some(String::new()),
            vad_only: true,
            force: false,
        });
        cancel_run.cancel();
        cancel_run.close();
        assert_eq!(cancel_run.next_event(), None);
    }
}
