//! Download and SHA-256 verification of local whisper.cpp and Silero VAD GGML models, shared by
//! the CLI (`subcheck asr fetch-models`) and GUI.

use std::collections::VecDeque;
use std::fmt::Write as _;
use std::fs::{self, File};
use std::io::{self, BufWriter, Read, Write};
use std::net::IpAddr;
use std::panic::{self, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};
use ureq::Agent;
use ureq::http::Uri;
use ureq::tls::{RootCerts, TlsConfig};

const IO_BUF_SIZE: usize = 64 * 1024;
/// What a download's temporary file is named after, in the directory its model goes to.
const TEMP_PREFIX: &str = ".subcheck-download-";
/// How long a temporary file must have lain untouched before it can be one a download left behind.
const STALE_AFTER: Duration = Duration::from_secs(60);
const EVENT_PROGRESS_INTERVAL: Duration = Duration::from_millis(75);

/// A pinned upstream GGML model artifact with its expected SHA-256 digest.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModelSpec {
    pub filename: &'static str,
    pub url: &'static str,
    pub sha256: &'static str,
}

pub const WHISPER_SMALL_EN: ModelSpec = ModelSpec {
    filename: "ggml-small.en-q5_1.bin",
    url: "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-small.en-q5_1.bin",
    sha256: "bfdff4894dcb76bbf647d56263ea2a96645423f1669176f4844a1bf8e478ad30",
};

pub const SILERO_VAD: ModelSpec = ModelSpec {
    filename: "ggml-silero-v6.2.0.bin",
    url: "https://huggingface.co/ggml-org/whisper-vad/resolve/main/ggml-silero-v6.2.0.bin",
    sha256: "2aa269b785eeb53a82983a20501ddf7c1d9c48e33ab63a41391ac6c9f7fb6987",
};

const ALL_MODELS: &[ModelSpec] = &[WHISPER_SMALL_EN, SILERO_VAD];
const VAD_MODELS: &[ModelSpec] = &[SILERO_VAD];

/// Models to fetch for local ASR or Silero VAD alone.
pub fn selected_models(vad_only: bool) -> &'static [ModelSpec] {
    if vad_only { VAD_MODELS } else { ALL_MODELS }
}

/// Default model directory from explicit environment inputs.
///
/// Empty or relative `XDG_DATA_HOME` is ignored per the XDG Base Directory Specification.
/// An absolute `XDG_DATA_HOME` wins on macOS as well as Linux so tests and custom setups can
/// override the destination uniformly.
pub fn default_models_dir_from(
    home: Option<&Path>,
    xdg_data: Option<&Path>,
    macos: bool,
) -> Result<PathBuf, String> {
    let home = home.filter(|h| h.is_absolute());
    let base = match (xdg_data.filter(|p| p.is_absolute()), home) {
        (Some(xdg), _) => xdg.to_path_buf(),
        (None, Some(home)) if macos => home.join("Library/Application Support"),
        (None, Some(home)) => home.join(".local/share"),
        (None, None) => return Err("HOME is not set to an absolute path".into()),
    };
    Ok(base.join("subcheck/models"))
}

/// Default model directory for this process.
pub fn default_models_dir() -> Result<PathBuf, String> {
    let var = |name| std::env::var_os(name).map(PathBuf::from);
    default_models_dir_from(
        var("HOME").as_deref(),
        var("XDG_DATA_HOME").as_deref(),
        cfg!(target_os = "macos"),
    )
}

fn lexical_absolute(path: &Path) -> io::Result<PathBuf> {
    use std::path::Component;
    let mut out = PathBuf::new();
    for c in std::path::absolute(path)?.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                if matches!(out.components().next_back(), Some(Component::Normal(_))) {
                    out.pop();
                }
            }
            other => out.push(other),
        }
    }
    Ok(out)
}

/// Resolve the destination directory from an optional user path, or fall back to
/// [`default_models_dir`].
pub fn resolve_dest_dir(dir: Option<&Path>) -> Result<PathBuf, String> {
    let resolved = match dir {
        None => default_models_dir()?,
        Some(dir) => {
            if dir.as_os_str().is_empty() {
                return Err("destination directory path is empty".into());
            }
            lexical_absolute(dir).map_err(|e| format!("cannot resolve {}: {e}", dir.display()))?
        }
    };
    if resolved.to_str().is_none() {
        return Err(format!(
            "destination {} is not valid UTF-8; config.toml requires valid UTF-8 paths",
            resolved.display()
        ));
    }
    if resolved.is_file() {
        return Err(format!(
            "destination {} is a regular file, not a directory",
            resolved.display()
        ));
    }
    Ok(resolved)
}

/// Byte progress reported while downloading a model file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Progress {
    pub downloaded: u64,
    pub total: Option<u64>,
}

/// Result of fetching a single model file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FetchOutcome {
    Downloaded { bytes: u64 },
    UpToDate { bytes: u64 },
}

/// Failure or cooperative cancellation from [`fetch_model_cancellable`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FetchError {
    Cancelled,
    Failed(String),
}

fn on_this_machine(url: &str) -> bool {
    let Ok(uri) = url.parse::<Uri>() else {
        return false;
    };
    let Some(host) = uri.host() else {
        return false;
    };
    // An IPv6 address keeps its brackets in a URI's host.
    let host = host
        .strip_prefix('[')
        .and_then(|h| h.strip_suffix(']'))
        .unwrap_or(host);
    host.eq_ignore_ascii_case("localhost")
        || host
            .parse::<IpAddr>()
            .is_ok_and(|ip| ip.is_loopback() || ip.is_unspecified())
}

fn build_agent(url: &str) -> Agent {
    let tls = TlsConfig::builder()
        .root_certs(RootCerts::PlatformVerifier)
        .build();
    // Loopback targets bypass environment proxies so local servers work even when HTTP_PROXY is set.
    let config = Agent::config_builder()
        .http_status_as_error(false)
        .https_only(url.starts_with("https://"))
        .tls_config(tls)
        .timeout_connect(Some(Duration::from_secs(30)))
        .timeout_recv_response(Some(Duration::from_secs(60)))
        .timeout_per_read(Some(Duration::from_secs(60)))
        .timeout_per_write(Some(Duration::from_secs(30)));
    let config = if on_this_machine(url) {
        config.proxy(None)
    } else {
        config
    };
    config.build().new_agent()
}

fn read_retry(reader: &mut dyn Read, buf: &mut [u8]) -> io::Result<usize> {
    loop {
        match reader.read(buf) {
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            other => return other,
        }
    }
}

fn digest_to_hex(hasher: Sha256) -> String {
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(64);
    for byte in digest {
        let _ = write!(hex, "{byte:02x}");
    }
    hex
}

fn sha256_file_cancellable(path: &Path, cancel: &AtomicBool) -> Result<(String, u64), FetchError> {
    let mut file = File::open(path)
        .map_err(|e| FetchError::Failed(format!("cannot open {}: {e}", path.display())))?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; IO_BUF_SIZE];
    let mut total = 0u64;
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(FetchError::Cancelled);
        }
        let n = read_retry(&mut file, &mut buf)
            .map_err(|e| FetchError::Failed(format!("cannot read {}: {e}", path.display())))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        total += u64::try_from(n).unwrap_or(u64::MAX);
    }
    Ok((digest_to_hex(hasher), total))
}

/// Remove from `dest_dir` the temporary files of downloads that died (a kill, a power cut): each
/// is up to a model's size, and nothing else ever removes one. A running download holds a lock on
/// its file for as long as it lives, here or in another process, so a file that can be locked is
/// nobody's; its age covers the moment between a download creating its file and locking it. A
/// file that cannot be looked at or locked is left where it is.
fn sweep_stale_downloads(dest_dir: &Path) {
    let Ok(entries) = fs::read_dir(dest_dir) else {
        return;
    };
    for entry in entries.flatten() {
        if !entry.file_name().to_string_lossy().starts_with(TEMP_PREFIX)
            || !entry.file_type().is_ok_and(|kind| kind.is_file())
        {
            continue;
        }
        let path = entry.path();
        let Ok(file) = File::open(&path) else {
            continue;
        };
        let untouched = file
            .metadata()
            .and_then(|meta| meta.modified())
            .is_ok_and(|at| at.elapsed().is_ok_and(|age| age >= STALE_AFTER));
        if untouched && file.try_lock().is_ok() {
            let _ = fs::remove_file(&path);
        }
    }
}

fn stream_response_to_temp(
    spec: &ModelSpec,
    dest_dir: &Path,
    mut response: ureq::http::Response<ureq::Body>,
    cancel: &AtomicBool,
    on_progress: &mut dyn FnMut(Progress),
) -> Result<(tempfile::NamedTempFile, u64), FetchError> {
    let total = response.body().content_length();
    // Create the temp file in `dest_dir` so `persist` is an atomic same-filesystem rename.
    let temp = tempfile::Builder::new()
        .prefix(TEMP_PREFIX)
        .tempfile_in(dest_dir)
        .map_err(|e| {
            FetchError::Failed(format!(
                "cannot create temporary file in {}: {e}",
                dest_dir.display()
            ))
        })?;
    // Held until the file is renamed or dropped, so that another download starting meanwhile does
    // not take it for a dead one's ([`sweep_stale_downloads`]). Where the filesystem has no locks
    // nothing can take that lock either, and nothing is swept.
    let _ = temp.as_file().try_lock();
    let mut writer = BufWriter::new(temp);

    let mut hasher = Sha256::new();
    let mut downloaded = 0u64;
    let mut buf = vec![0u8; IO_BUF_SIZE];
    on_progress(Progress {
        downloaded: 0,
        total,
    });

    {
        let mut reader = response.body_mut().as_reader();
        loop {
            if cancel.load(Ordering::Relaxed) {
                return Err(FetchError::Cancelled);
            }
            let n = read_retry(&mut reader, &mut buf)
                .map_err(|e| FetchError::Failed(format!("failed reading {}: {e}", spec.url)))?;
            if cancel.load(Ordering::Relaxed) {
                return Err(FetchError::Cancelled);
            }
            if n == 0 {
                break;
            }
            writer
                .write_all(&buf[..n])
                .map_err(|e| FetchError::Failed(format!("failed writing temporary file: {e}")))?;
            hasher.update(&buf[..n]);
            downloaded += u64::try_from(n).unwrap_or(u64::MAX);
            on_progress(Progress { downloaded, total });
        }
    }

    if let Some(expected_len) = total
        && downloaded != expected_len
    {
        return Err(FetchError::Failed(format!(
            "truncated download from {}: received {downloaded} of {expected_len} bytes",
            spec.url
        )));
    }

    writer
        .flush()
        .map_err(|e| FetchError::Failed(format!("failed flushing temporary file: {e}")))?;
    let temp = writer.into_inner().map_err(|e| {
        FetchError::Failed(format!("failed finalizing temporary file: {}", e.error()))
    })?;

    let actual = digest_to_hex(hasher);
    if !actual.eq_ignore_ascii_case(spec.sha256) {
        return Err(FetchError::Failed(format!(
            "SHA-256 mismatch for {}: expected {}, got {actual}",
            spec.filename, spec.sha256
        )));
    }

    // On disk before it takes the model's name: a file by that name is trusted without being
    // hashed again, and after a crash the rename can have lasted where the data did not.
    temp.as_file()
        .sync_all()
        .map_err(|e| FetchError::Failed(format!("failed syncing temporary file: {e}")))?;

    Ok((temp, downloaded))
}

/// Download and verify `spec` into `dest_dir`, replacing an existing file only when `force` is
/// set and only after the replacement passes SHA-256 verification. Checks `cancel` before
/// starting, before opening the network request, and on every read chunk; on cancellation the
/// temporary file is dropped cleanly without touching the destination.
pub fn fetch_model_cancellable(
    spec: &ModelSpec,
    dest_dir: &Path,
    force: bool,
    cancel: &AtomicBool,
    on_progress: &mut dyn FnMut(Progress),
) -> Result<FetchOutcome, FetchError> {
    if cancel.load(Ordering::Relaxed) {
        return Err(FetchError::Cancelled);
    }

    let dest_path = dest_dir.join(spec.filename);
    if dest_path.is_dir() {
        return Err(FetchError::Failed(format!(
            "target {} is a directory, not a model file",
            dest_path.display()
        )));
    }

    if !force && dest_path.exists() {
        let (actual, bytes) = sha256_file_cancellable(&dest_path, cancel)?;
        if actual.eq_ignore_ascii_case(spec.sha256) {
            return Ok(FetchOutcome::UpToDate { bytes });
        }
        return Err(FetchError::Failed(format!(
            "existing file {} has SHA-256 {actual}, expected {}; download again with --force \
             (Re-download and overwrite existing files, in the app) to replace it",
            dest_path.display(),
            spec.sha256
        )));
    }

    if cancel.load(Ordering::Relaxed) {
        return Err(FetchError::Cancelled);
    }

    fs::create_dir_all(dest_dir).map_err(|e| {
        FetchError::Failed(format!(
            "cannot create directory {}: {e}",
            dest_dir.display()
        ))
    })?;

    sweep_stale_downloads(dest_dir);

    if cancel.load(Ordering::Relaxed) {
        return Err(FetchError::Cancelled);
    }

    let response = build_agent(spec.url)
        .get(spec.url)
        .call()
        .map_err(|e| FetchError::Failed(format!("GET {} failed: {e}", spec.url)))?;
    let status = response.status().as_u16();
    if status != 200 {
        return Err(FetchError::Failed(format!(
            "GET {} returned HTTP {status}",
            spec.url
        )));
    }

    if cancel.load(Ordering::Relaxed) {
        return Err(FetchError::Cancelled);
    }

    let (temp, downloaded) =
        stream_response_to_temp(spec, dest_dir, response, cancel, on_progress)?;

    if cancel.load(Ordering::Relaxed) {
        return Err(FetchError::Cancelled);
    }

    temp.persist(&dest_path).map_err(|e| {
        FetchError::Failed(format!(
            "cannot move download into {}: {}",
            dest_path.display(),
            e.error
        ))
    })?;

    Ok(FetchOutcome::Downloaded { bytes: downloaded })
}

/// Download and verify `spec` into `dest_dir` without cancellation support.
pub fn fetch_model(
    spec: &ModelSpec,
    dest_dir: &Path,
    force: bool,
    on_progress: &mut dyn FnMut(Progress),
) -> Result<FetchOutcome, String> {
    let never = AtomicBool::new(false);
    match fetch_model_cancellable(spec, dest_dir, force, &never, on_progress) {
        Ok(outcome) => Ok(outcome),
        Err(FetchError::Failed(msg)) => Err(msg),
        Err(FetchError::Cancelled) => unreachable!("cancel flag is never set"),
    }
}

fn escape_toml_basic_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str(r"\\"),
            '"' => out.push_str(r#"\""#),
            '\u{0008}' => out.push_str(r"\b"),
            '\t' => out.push_str(r"\t"),
            '\n' => out.push_str(r"\n"),
            '\u{000C}' => out.push_str(r"\f"),
            '\r' => out.push_str(r"\r"),
            c if c.is_control() => {
                let _ = write!(out, "\\u{:04x}", u32::from(c));
            }
            c => out.push(c),
        }
    }
    out
}

/// Format the `[asr]` TOML configuration snippet pointing at the models inside `dir`.
pub fn format_asr_snippet(dir: &Path, vad_only: bool) -> String {
    let vad_path = escape_toml_basic_string(&dir.join(SILERO_VAD.filename).to_string_lossy());
    if vad_only {
        format!("# Add under [asr]\nvad_model = \"{vad_path}\"\n")
    } else {
        let model_path =
            escape_toml_basic_string(&dir.join(WHISPER_SMALL_EN.filename).to_string_lossy());
        format!("[asr]\nenabled = true\nmodel = \"{model_path}\"\nvad_model = \"{vad_path}\"\n")
    }
}

/// Format a byte count using binary units (`B`, `KiB`, `MiB`, `GiB`).
pub fn format_bytes(bytes: u64) -> String {
    const KIB: u64 = 1024;
    const MIB: u64 = 1024 * 1024;
    const GIB: u64 = 1024 * 1024 * 1024;
    let unit = if bytes >= GIB {
        Some((GIB, "GiB"))
    } else if bytes >= MIB {
        Some((MIB, "MiB"))
    } else if bytes >= KIB {
        Some((KIB, "KiB"))
    } else {
        None
    };
    match unit {
        Some((div, label)) => {
            let tenths = u128::from(bytes) * 10 / u128::from(div);
            format!("{}.{} {label}", tenths / 10, tenths % 10)
        }
        None => format!("{bytes} B"),
    }
}

/// Default paths, filenames, and compile-time feature flag for ASR model downloads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AsrModelsDefaults {
    pub default_dir: String,
    pub config_path: Option<String>,
    pub has_asr_feature: bool,
    pub whisper_filename: String,
    pub vad_filename: String,
}

/// Query default destination directory, `config.toml` path, and compiled ASR support.
pub fn defaults() -> AsrModelsDefaults {
    let default_dir = default_models_dir()
        .ok()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default();
    let config_path = crate::settings::config_path()
        .ok()
        .map(|p| p.to_string_lossy().into_owned());
    AsrModelsDefaults {
        default_dir,
        config_path,
        has_asr_feature: cfg!(feature = "asr"),
        whisper_filename: WHISPER_SMALL_EN.filename.to_string(),
        vad_filename: SILERO_VAD.filename.to_string(),
    }
}

/// Options for a streaming [`AsrModelsRun`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AsrModelsRequest {
    pub dest_dir: Option<PathBuf>,
    pub vad_only: bool,
    pub force: bool,
}

/// Events emitted in order by [`AsrModelsRun::next_event`].
#[derive(Debug, Clone, PartialEq, Eq)]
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

struct EventQueue {
    events: VecDeque<AsrModelsEvent>,
    worker_done: bool,
    closed: bool,
}

/// Cancellable streaming runner for downloading and verifying ASR GGML models.
pub struct AsrModelsRun {
    state: Arc<(Mutex<EventQueue>, Condvar)>,
    cancel: Arc<AtomicBool>,
}

impl AsrModelsRun {
    /// Start executing `req` on a detached background worker thread.
    pub fn start(req: AsrModelsRequest) -> Self {
        let models = selected_models(req.vad_only).to_vec();
        let cfg = crate::settings::config_path().ok();
        let has_asr_feature = cfg!(feature = "asr");
        Self::start_with_models(req, models, cfg, has_asr_feature)
    }

    pub(crate) fn start_with_models(
        req: AsrModelsRequest,
        models: Vec<ModelSpec>,
        config_path: Option<PathBuf>,
        has_asr_feature: bool,
    ) -> Self {
        let config_str = config_path.map(|p| p.to_string_lossy().into_owned());
        let config_for_panic = config_str.clone();
        Self::start_with(config_for_panic, has_asr_feature, move |cancel, state| {
            run_models(&req, &models, config_str, has_asr_feature, &cancel, &state);
        })
    }

    fn start_with(
        config_path: Option<String>,
        has_asr_feature: bool,
        worker: impl FnOnce(Arc<AtomicBool>, Arc<(Mutex<EventQueue>, Condvar)>) + Send + 'static,
    ) -> Self {
        let state = Arc::new((
            Mutex::new(EventQueue {
                events: VecDeque::new(),
                worker_done: false,
                closed: false,
            }),
            Condvar::new(),
        ));
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_state = Arc::clone(&state);
        let worker_cancel = Arc::clone(&cancel);
        let panic_config = config_path.clone();

        // Detached on purpose: a blocked DNS lookup or socket read cannot be interrupted
        // mid-syscall, so close() / Drop must never join the worker thread.
        let spawned = std::thread::Builder::new()
            .name("subcheck-asr-models".into())
            .spawn(move || {
                let state_for_panic = Arc::clone(&worker_state);
                let panicked = panic::catch_unwind(AssertUnwindSafe(move || {
                    worker(worker_cancel, worker_state);
                }))
                .is_err();
                if panicked {
                    push_event(
                        &state_for_panic,
                        AsrModelsEvent::Finished {
                            cancelled: false,
                            error: Some("model download worker panicked".into()),
                            dest_dir: None,
                            snippet: None,
                            config_path: panic_config,
                            has_asr_feature,
                        },
                    );
                }
                finish_queue(&state_for_panic);
            });

        if let Err(e) = spawned {
            push_event(
                &state,
                AsrModelsEvent::Finished {
                    cancelled: false,
                    error: Some(format!("starting download thread: {e}")),
                    dest_dir: None,
                    snippet: None,
                    config_path,
                    has_asr_feature,
                },
            );
            finish_queue(&state);
        }

        Self { state, cancel }
    }

    /// Block until the next event is ready, returning `None` once finished or closed.
    pub fn next_event(&self) -> Option<AsrModelsEvent> {
        let (lock, cv) = &*self.state;
        let mut guard = lock.lock().unwrap_or_else(PoisonError::into_inner);
        loop {
            if guard.closed {
                return None;
            }
            if let Some(event) = guard.events.pop_front() {
                return Some(event);
            }
            if guard.worker_done {
                return None;
            }
            guard = cv.wait(guard).unwrap_or_else(PoisonError::into_inner);
        }
    }

    /// Request cooperative cancellation of the in-flight download.
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }

    /// Cancel and unblock any waiting `next_event()` immediately without joining the worker.
    pub fn close(&self) {
        self.cancel.store(true, Ordering::Relaxed);
        let (lock, cv) = &*self.state;
        let mut guard = lock.lock().unwrap_or_else(PoisonError::into_inner);
        guard.closed = true;
        cv.notify_all();
    }
}

impl Drop for AsrModelsRun {
    fn drop(&mut self) {
        self.close();
    }
}

fn push_event(state: &(Mutex<EventQueue>, Condvar), event: AsrModelsEvent) {
    let (lock, cv) = state;
    let mut guard = lock.lock().unwrap_or_else(PoisonError::into_inner);
    if guard.closed {
        return;
    }
    guard.events.push_back(event);
    cv.notify_all();
}

fn finish_queue(state: &(Mutex<EventQueue>, Condvar)) {
    let (lock, cv) = state;
    let mut guard = lock.lock().unwrap_or_else(PoisonError::into_inner);
    guard.worker_done = true;
    cv.notify_all();
}

fn push_finished_cancelled(
    state: &(Mutex<EventQueue>, Condvar),
    config_path: Option<String>,
    has_asr_feature: bool,
) {
    push_event(
        state,
        AsrModelsEvent::Finished {
            cancelled: true,
            error: None,
            dest_dir: None,
            snippet: None,
            config_path,
            has_asr_feature,
        },
    );
}

fn push_finished_error(
    state: &(Mutex<EventQueue>, Condvar),
    error: String,
    config_path: Option<String>,
    has_asr_feature: bool,
) {
    push_event(
        state,
        AsrModelsEvent::Finished {
            cancelled: false,
            error: Some(error),
            dest_dir: None,
            snippet: None,
            config_path,
            has_asr_feature,
        },
    );
}

fn run_models(
    req: &AsrModelsRequest,
    models: &[ModelSpec],
    config_path: Option<String>,
    has_asr_feature: bool,
    cancel: &AtomicBool,
    state: &(Mutex<EventQueue>, Condvar),
) {
    if cancel.load(Ordering::Relaxed) {
        push_finished_cancelled(state, config_path, has_asr_feature);
        return;
    }

    let dest_dir = match resolve_dest_dir(req.dest_dir.as_deref()) {
        Ok(dir) => dir,
        Err(err) => {
            push_finished_error(state, err, config_path, has_asr_feature);
            return;
        }
    };

    let total_models = u64::try_from(models.len()).unwrap_or(u64::MAX);
    for (idx, spec) in models.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            push_finished_cancelled(state, config_path, has_asr_feature);
            return;
        }

        let model_index = u64::try_from(idx).unwrap_or(u64::MAX);
        let mut last_emit: Option<Instant> = None;
        let mut last_downloaded = 0u64;
        let outcome = fetch_model_cancellable(spec, &dest_dir, req.force, cancel, &mut |p| {
            let is_start = last_emit.is_none();
            let is_complete = p.total.is_some_and(|t| p.downloaded >= t)
                && (is_start || p.downloaded != last_downloaded);
            let due = last_emit.is_none_or(|t| t.elapsed() >= EVENT_PROGRESS_INTERVAL);
            if !is_start && !is_complete && !due {
                return;
            }
            last_emit = Some(Instant::now());
            last_downloaded = p.downloaded;
            push_event(
                state,
                AsrModelsEvent::Progress {
                    model_index,
                    total_models,
                    filename: spec.filename.to_string(),
                    downloaded: p.downloaded,
                    total: p.total,
                },
            );
        });

        match outcome {
            Ok(FetchOutcome::Downloaded { bytes }) => push_event(
                state,
                AsrModelsEvent::ModelDone {
                    model_index,
                    total_models,
                    filename: spec.filename.to_string(),
                    up_to_date: false,
                    bytes,
                },
            ),
            Ok(FetchOutcome::UpToDate { bytes }) => push_event(
                state,
                AsrModelsEvent::ModelDone {
                    model_index,
                    total_models,
                    filename: spec.filename.to_string(),
                    up_to_date: true,
                    bytes,
                },
            ),
            Err(FetchError::Cancelled) => {
                push_finished_cancelled(state, config_path, has_asr_feature);
                return;
            }
            Err(FetchError::Failed(err)) => {
                push_finished_error(state, err, config_path, has_asr_feature);
                return;
            }
        }
    }

    let snippet = format_asr_snippet(&dest_dir, req.vad_only);
    push_event(
        state,
        AsrModelsEvent::Finished {
            cancelled: false,
            error: None,
            dest_dir: Some(dest_dir.to_string_lossy().into_owned()),
            snippet: Some(snippet),
            config_path,
            has_asr_feature,
        },
    );
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader};
    use std::net::TcpListener;
    use std::path::{Path, PathBuf};
    use std::sync::mpsc;
    use std::thread::{self, JoinHandle};

    use sha2::{Digest, Sha256};
    use tempfile::TempDir;

    use super::*;
    use crate::settings::{AsrBackend, Settings};

    struct MockResponse {
        status: u16,
        reason: &'static str,
        http_1_0: bool,
        headers: Vec<(String, String)>,
        declared_content_length: Option<u64>,
        body: Vec<u8>,
        chunk_delay: Option<(usize, Duration)>,
    }

    impl MockResponse {
        fn ok(body: Vec<u8>) -> Self {
            let len = u64::try_from(body.len()).expect("test body length fits in u64");
            Self {
                status: 200,
                reason: "OK",
                http_1_0: false,
                headers: Vec::new(),
                declared_content_length: Some(len),
                body,
                chunk_delay: None,
            }
        }

        fn redirect(location: String) -> Self {
            Self {
                status: 302,
                reason: "Found",
                http_1_0: false,
                headers: vec![("Location".to_string(), location)],
                declared_content_length: Some(0),
                body: Vec::new(),
                chunk_delay: None,
            }
        }

        fn error(status: u16, reason: &'static str, body: Vec<u8>) -> Self {
            let len = u64::try_from(body.len()).expect("test body length fits in u64");
            Self {
                status,
                reason,
                http_1_0: false,
                headers: Vec::new(),
                declared_content_length: Some(len),
                body,
                chunk_delay: None,
            }
        }
    }

    struct TestServer {
        base_url: String,
        handle: Option<JoinHandle<()>>,
    }

    impl TestServer {
        fn start(responses: Vec<MockResponse>) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback test server");
            let addr = listener.local_addr().expect("local addr");
            let base_url = format!("http://{addr}");
            let handle = thread::spawn(move || {
                for resp in responses {
                    let Ok((mut stream, _)) = listener.accept() else {
                        break;
                    };
                    let mut reader = BufReader::new(stream.try_clone().expect("clone stream"));
                    let mut line = String::new();
                    loop {
                        line.clear();
                        let n = reader.read_line(&mut line).unwrap_or(0);
                        if n == 0 || line == "\r\n" {
                            break;
                        }
                    }
                    let version = if resp.http_1_0 {
                        "HTTP/1.0"
                    } else {
                        "HTTP/1.1"
                    };
                    if write!(stream, "{version} {} {}\r\n", resp.status, resp.reason).is_err() {
                        continue;
                    }
                    for (name, val) in &resp.headers {
                        let _ = write!(stream, "{name}: {val}\r\n");
                    }
                    if let Some(len) = resp.declared_content_length {
                        let _ = write!(stream, "Content-Length: {len}\r\n");
                    }
                    if write!(stream, "Connection: close\r\n\r\n").is_err() {
                        continue;
                    }
                    if let Some((chunk_size, delay)) = resp.chunk_delay {
                        for chunk in resp.body.chunks(chunk_size) {
                            if stream.write_all(chunk).is_err() || stream.flush().is_err() {
                                break;
                            }
                            thread::sleep(delay);
                        }
                    } else {
                        let _ = stream.write_all(&resp.body);
                        let _ = stream.flush();
                    }
                }
            });
            Self {
                base_url,
                handle: Some(handle),
            }
        }

        fn url(&self, path: &str) -> &'static str {
            Box::leak(format!("{}{}", self.base_url, path).into_boxed_str())
        }
    }

    impl Drop for TestServer {
        fn drop(&mut self) {
            if let Some(handle) = self.handle.take()
                && !thread::panicking()
            {
                handle.join().expect("test server thread panicked");
            }
        }
    }

    fn sha256_hex(bytes: &[u8]) -> &'static str {
        let digest = Sha256::digest(bytes);
        let hex: String = digest.iter().fold(String::with_capacity(64), |mut s, b| {
            use std::fmt::Write as _;
            let _ = write!(s, "{b:02x}");
            s
        });
        Box::leak(hex.into_boxed_str())
    }

    fn spec_for(filename: &'static str, url: &'static str, payload: &[u8]) -> ModelSpec {
        ModelSpec {
            filename,
            url,
            sha256: sha256_hex(payload),
        }
    }

    fn temp_dir_entries(dir: &Path) -> Vec<String> {
        std::fs::read_dir(dir)
            .expect("read dir")
            .map(|e| e.expect("entry").file_name().to_string_lossy().into_owned())
            .collect()
    }

    #[test]
    fn default_models_dir_linux_and_macos() {
        let home = Path::new("/home/alice");
        let xdg = Path::new("/data/xdg");

        assert_eq!(
            default_models_dir_from(Some(home), Some(xdg), false).unwrap(),
            PathBuf::from("/data/xdg/subcheck/models")
        );
        assert_eq!(
            default_models_dir_from(Some(home), Some(xdg), true).unwrap(),
            PathBuf::from("/data/xdg/subcheck/models")
        );

        for ignored in [Path::new(""), Path::new("relative/data")] {
            assert_eq!(
                default_models_dir_from(Some(home), Some(ignored), false).unwrap(),
                PathBuf::from("/home/alice/.local/share/subcheck/models")
            );
            assert_eq!(
                default_models_dir_from(Some(home), Some(ignored), true).unwrap(),
                PathBuf::from("/home/alice/Library/Application Support/subcheck/models")
            );
        }

        let err_missing = default_models_dir_from(None, None, false).unwrap_err();
        assert!(err_missing.contains("HOME"), "got: {err_missing}");

        let err_rel = default_models_dir_from(Some(Path::new("alice")), None, false).unwrap_err();
        assert!(err_rel.contains("HOME"), "got: {err_rel}");
    }

    #[test]
    fn defaults_reports_filenames_and_feature_flag() {
        let d = defaults();
        assert_eq!(d.whisper_filename, WHISPER_SMALL_EN.filename);
        assert_eq!(d.vad_filename, SILERO_VAD.filename);
        assert_eq!(d.has_asr_feature, cfg!(feature = "asr"));
        if std::env::var_os("HOME").is_some() {
            assert!(d.default_dir.ends_with("subcheck/models"), "{d:?}");
        }
    }

    #[test]
    fn resolve_dest_dir_handles_relative_empty_and_rejects_regular_file() {
        let tmp = TempDir::new().unwrap();
        let file_path = tmp.path().join("not-a-dir");
        std::fs::write(&file_path, b"hello").unwrap();

        let err = resolve_dest_dir(Some(&file_path)).unwrap_err();
        assert!(err.contains(&file_path.display().to_string()), "got: {err}");

        let err_empty = resolve_dest_dir(Some(Path::new(""))).unwrap_err();
        assert!(err_empty.contains("empty"), "got: {err_empty}");

        let cwd = std::env::current_dir().unwrap();
        let resolved = resolve_dest_dir(Some(Path::new("./models"))).unwrap();
        assert_eq!(resolved, cwd.join("models"));

        let resolved_parent = resolve_dest_dir(Some(Path::new("a/../models"))).unwrap();
        assert_eq!(resolved_parent, cwd.join("models"));
    }

    #[cfg(unix)]
    #[test]
    fn resolve_dest_dir_rejects_non_utf8_path() {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;

        let non_utf8 = Path::new(OsStr::from_bytes(b"models-\xff-dir"));
        let err = resolve_dest_dir(Some(non_utf8)).unwrap_err();
        assert!(err.contains("UTF-8"), "got: {err}");
        assert!(err.contains("config.toml"), "got: {err}");
    }

    #[test]
    fn selected_models_returns_pair_or_vad_only() {
        let pair = selected_models(false);
        assert_eq!(pair, &[WHISPER_SMALL_EN, SILERO_VAD]);
        for spec in pair {
            assert_eq!(
                spec.sha256.len(),
                64,
                "bad sha256 len for {}",
                spec.filename
            );
            assert!(
                spec.sha256
                    .bytes()
                    .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')),
                "non-lowercase-hex sha256 for {}",
                spec.filename
            );
            assert!(
                spec.url.starts_with("https://huggingface.co/"),
                "unexpected url for {}: {}",
                spec.filename,
                spec.url
            );
        }

        assert_eq!(selected_models(true), &[SILERO_VAD]);
    }

    #[test]
    fn format_asr_snippet_full_and_vad_only_and_escapes() {
        let dir = PathBuf::from(r#"/tmp/subcheck "models" \ dir"#);
        let full = format_asr_snippet(&dir, false);
        let settings = Settings::parse(Path::new("config.toml"), &full)
            .unwrap_or_else(|e| panic!("snippet failed to parse: {e}\n{full}"));
        let asr = settings.asr.expect("expected [asr] section");
        assert!(asr.enabled);
        match asr.backend {
            AsrBackend::Whisper(w) => {
                assert_eq!(w.model, dir.join(WHISPER_SMALL_EN.filename));
                assert_eq!(w.vad_model, Some(dir.join(SILERO_VAD.filename)));
            }
            other => panic!("expected Whisper backend, got {other:?}"),
        }

        let vad_only = format_asr_snippet(&dir, true);
        assert!(vad_only.contains("# Add under [asr]"), "got:\n{vad_only}");
        assert!(vad_only.contains("vad_model = \""), "got:\n{vad_only}");
        assert!(!vad_only.contains("\nmodel = "), "got:\n{vad_only}");
        assert!(!vad_only.starts_with("model = "), "got:\n{vad_only}");
    }

    #[test]
    fn fetch_model_downloads_verifies_and_reports_progress() {
        let payload = vec![b'x'; 150_000];
        let server = TestServer::start(vec![MockResponse::ok(payload.clone())]);
        let spec = spec_for("model.bin", server.url("/model.bin"), &payload);
        let tmp = TempDir::new().unwrap();

        let mut progress_events = Vec::new();
        let outcome = fetch_model(&spec, tmp.path(), false, &mut |p| {
            progress_events.push(p);
        })
        .unwrap();

        let expected_len = u64::try_from(payload.len()).unwrap();
        assert_eq!(
            outcome,
            FetchOutcome::Downloaded {
                bytes: expected_len
            }
        );
        assert_eq!(
            std::fs::read(tmp.path().join("model.bin")).unwrap(),
            payload
        );
        assert_eq!(
            progress_events.last().copied(),
            Some(Progress {
                downloaded: expected_len,
                total: Some(expected_len),
            })
        );
        let entries = temp_dir_entries(tmp.path());
        assert_eq!(entries, vec!["model.bin".to_string()]);
    }

    #[test]
    fn fetch_model_follows_redirect_and_handles_unknown_content_length() {
        let payload = b"hello close-delimited model".to_vec();
        let target_server = TestServer::start(vec![MockResponse {
            status: 200,
            reason: "OK",
            http_1_0: true,
            headers: Vec::new(),
            declared_content_length: None,
            body: payload.clone(),
            chunk_delay: None,
        }]);
        let redirect_server = TestServer::start(vec![MockResponse::redirect(
            target_server.url("/final.bin").to_string(),
        )]);
        let spec = spec_for("vad.bin", redirect_server.url("/start.bin"), &payload);
        let tmp = TempDir::new().unwrap();

        let mut progress_events = Vec::new();
        let outcome = fetch_model(&spec, tmp.path(), false, &mut |p| {
            progress_events.push(p);
        })
        .unwrap();

        let expected_len = u64::try_from(payload.len()).unwrap();
        assert_eq!(
            outcome,
            FetchOutcome::Downloaded {
                bytes: expected_len
            }
        );
        assert_eq!(std::fs::read(tmp.path().join("vad.bin")).unwrap(), payload);
        assert!(
            progress_events.iter().all(|p| p.total.is_none()),
            "expected total == None for close-delimited body, got {progress_events:?}"
        );
        assert_eq!(
            progress_events.last().copied(),
            Some(Progress {
                downloaded: expected_len,
                total: None,
            })
        );
    }

    #[test]
    fn fetch_model_skips_existing_valid_file_without_network() {
        let payload = b"already here and valid".to_vec();
        let spec = spec_for("model.bin", "http://127.0.0.1:1/unreachable", &payload);
        let tmp = TempDir::new().unwrap();
        std::fs::write(tmp.path().join("model.bin"), &payload).unwrap();

        let outcome = fetch_model(&spec, tmp.path(), false, &mut |_| {}).unwrap();
        assert_eq!(
            outcome,
            FetchOutcome::UpToDate {
                bytes: u64::try_from(payload.len()).unwrap(),
            }
        );
    }

    #[test]
    fn fetch_model_rejects_corrupt_existing_file_without_force() {
        let valid = b"expected bytes".to_vec();
        let corrupt = b"corrupt bytes".to_vec();
        let spec = spec_for("model.bin", "http://127.0.0.1:1/unreachable", &valid);
        let tmp = TempDir::new().unwrap();
        let target = tmp.path().join("model.bin");
        std::fs::write(&target, &corrupt).unwrap();

        let err = fetch_model(&spec, tmp.path(), false, &mut |_| {}).unwrap_err();
        assert!(err.contains(&target.display().to_string()), "got: {err}");
        assert!(
            err.ends_with(
                "; download again with --force (Re-download and overwrite existing files, in \
                 the app) to replace it"
            ),
            "got: {err}"
        );
        assert_eq!(std::fs::read(&target).unwrap(), corrupt);
    }

    #[test]
    fn fetch_model_force_replaces_corrupt_existing_file() {
        let valid = b"replacement valid bytes".to_vec();
        let server = TestServer::start(vec![MockResponse::ok(valid.clone())]);
        let spec = spec_for("model.bin", server.url("/model.bin"), &valid);
        let tmp = TempDir::new().unwrap();
        let target = tmp.path().join("model.bin");
        std::fs::write(&target, b"corrupt").unwrap();

        let outcome = fetch_model(&spec, tmp.path(), true, &mut |_| {}).unwrap();
        assert_eq!(
            outcome,
            FetchOutcome::Downloaded {
                bytes: u64::try_from(valid.len()).unwrap(),
            }
        );
        assert_eq!(std::fs::read(&target).unwrap(), valid);
    }

    #[test]
    fn fetch_model_force_failure_preserves_existing_valid_file() {
        let valid = b"known good file".to_vec();
        let tmp = TempDir::new().unwrap();
        let target = tmp.path().join("model.bin");
        std::fs::write(&target, &valid).unwrap();

        let bad_body_server = TestServer::start(vec![MockResponse::ok(b"wrong bytes".to_vec())]);
        let spec_bad = spec_for("model.bin", bad_body_server.url("/model.bin"), &valid);
        let err_bad = fetch_model(&spec_bad, tmp.path(), true, &mut |_| {}).unwrap_err();
        assert!(
            err_bad.contains("SHA-256 mismatch"),
            "expected SHA-256 mismatch, got: {err_bad}"
        );
        assert!(
            err_bad.contains(spec_bad.sha256),
            "missing expected digest in: {err_bad}"
        );
        assert!(
            err_bad.contains(sha256_hex(b"wrong bytes")),
            "missing actual digest in: {err_bad}"
        );
        assert_eq!(std::fs::read(&target).unwrap(), valid);
        assert_eq!(temp_dir_entries(tmp.path()), vec!["model.bin".to_string()]);

        let err_server = TestServer::start(vec![MockResponse::error(
            500,
            "Internal Server Error",
            b"oops".to_vec(),
        )]);
        let spec_500 = spec_for("model.bin", err_server.url("/model.bin"), &valid);
        let err_http = fetch_model(&spec_500, tmp.path(), true, &mut |_| {}).unwrap_err();
        assert!(err_http.contains("500"), "got: {err_http}");
        assert_eq!(std::fs::read(&target).unwrap(), valid);
        assert_eq!(temp_dir_entries(tmp.path()), vec!["model.bin".to_string()]);
    }

    #[test]
    fn fetch_model_sha256_mismatch_removes_temp_and_leaves_no_target() {
        let expected_payload = b"expected".to_vec();
        let actual_payload = b"actual-wrong".to_vec();
        let server = TestServer::start(vec![MockResponse::ok(actual_payload.clone())]);
        let spec = spec_for("model.bin", server.url("/model.bin"), &expected_payload);
        let tmp = TempDir::new().unwrap();

        let err = fetch_model(&spec, tmp.path(), false, &mut |_| {}).unwrap_err();
        assert!(
            err.contains(spec.sha256),
            "missing expected digest in: {err}"
        );
        assert!(
            err.contains(sha256_hex(&actual_payload)),
            "missing actual digest in: {err}"
        );
        assert!(!tmp.path().join("model.bin").exists());
        assert_eq!(temp_dir_entries(tmp.path()), Vec::<String>::new());
    }

    #[test]
    fn fetch_model_http_error_status_and_truncated_body() {
        let valid = b"full 100 bytes...".to_vec();
        let server_404 = TestServer::start(vec![MockResponse::error(
            404,
            "Not Found",
            b"missing".to_vec(),
        )]);
        let url_404 = server_404.url("/missing.bin");
        let spec_404 = spec_for("model.bin", url_404, &valid);
        let tmp = TempDir::new().unwrap();

        let err_404 = fetch_model(&spec_404, tmp.path(), false, &mut |_| {}).unwrap_err();
        assert!(err_404.contains("404"), "got: {err_404}");
        assert!(err_404.contains(url_404), "got: {err_404}");
        assert_eq!(temp_dir_entries(tmp.path()), Vec::<String>::new());

        let server_trunc = TestServer::start(vec![MockResponse {
            status: 200,
            reason: "OK",
            http_1_0: false,
            headers: Vec::new(),
            declared_content_length: Some(100),
            body: vec![b'a'; 20],
            chunk_delay: None,
        }]);
        let url_trunc = server_trunc.url("/trunc.bin");
        let spec_trunc = spec_for("model.bin", url_trunc, &[b'a'; 100]);
        let err_trunc = fetch_model(&spec_trunc, tmp.path(), false, &mut |_| {}).unwrap_err();
        assert!(err_trunc.contains(url_trunc), "missing URL in: {err_trunc}");
        assert!(
            err_trunc.contains("truncated download") || err_trunc.contains("failed reading"),
            "expected read/truncation diagnostic, got: {err_trunc}"
        );
        assert!(
            !err_trunc.contains("SHA-256 mismatch"),
            "unexpected SHA-256 error on truncated body: {err_trunc}"
        );
        assert!(!tmp.path().join("model.bin").exists());
        assert_eq!(temp_dir_entries(tmp.path()), Vec::<String>::new());
    }

    #[test]
    fn fetch_model_rejects_target_directory_collision() {
        let payload = b"model".to_vec();
        let spec = spec_for("model.bin", "http://127.0.0.1:1/unreachable", &payload);
        let tmp = TempDir::new().unwrap();
        std::fs::create_dir(tmp.path().join("model.bin")).unwrap();

        let err = fetch_model(&spec, tmp.path(), false, &mut |_| {}).unwrap_err();
        assert!(err.contains("directory"), "got: {err}");
    }

    #[test]
    fn fetch_model_cancellable_stops_before_and_during_download_leaving_no_temp_files() {
        let payload = vec![b'z'; 256 * 1024];
        let tmp = TempDir::new().unwrap();

        // Pre-cancelled never touches the network.
        let unreachable_spec = spec_for("model.bin", "http://127.0.0.1:1/unreachable", &payload);
        let pre_cancel = AtomicBool::new(true);
        assert_eq!(
            fetch_model_cancellable(
                &unreachable_spec,
                tmp.path(),
                false,
                &pre_cancel,
                &mut |_| {}
            ),
            Err(FetchError::Cancelled)
        );
        assert_eq!(temp_dir_entries(tmp.path()), Vec::<String>::new());

        // Mid-download cancellation cleans up the temporary file and leaves no target behind.
        let mut resp = MockResponse::ok(payload.clone());
        resp.chunk_delay = Some((16 * 1024, Duration::from_millis(5)));
        let server = TestServer::start(vec![resp]);
        let spec = spec_for("model.bin", server.url("/model.bin"), &payload);
        let cancel = AtomicBool::new(false);

        let err = fetch_model_cancellable(&spec, tmp.path(), false, &cancel, &mut |p| {
            if p.downloaded > 0 {
                cancel.store(true, Ordering::Relaxed);
            }
        });
        assert_eq!(err, Err(FetchError::Cancelled));
        assert!(!tmp.path().join("model.bin").exists());
        assert_eq!(temp_dir_entries(tmp.path()), Vec::<String>::new());
    }

    #[test]
    fn fetch_model_sweeps_dead_downloads_temp_files_and_leaves_a_live_ones() {
        let payload = vec![b'y'; 150_000];
        let mut resp = MockResponse::ok(payload.clone());
        resp.chunk_delay = Some((16 * 1024, Duration::from_millis(1)));
        let server = TestServer::start(vec![resp]);
        let spec = spec_for("model.bin", server.url("/model.bin"), &payload);
        let tmp = TempDir::new().unwrap();
        let hour_old = |name: &str| {
            let path = tmp.path().join(name);
            std::fs::write(&path, b"partial").unwrap();
            File::options()
                .write(true)
                .open(&path)
                .unwrap()
                .set_modified(std::time::SystemTime::now() - Duration::from_secs(3_600))
                .unwrap();
            path
        };

        hour_old(".subcheck-download-dead");
        // Another download's file: old, as one on a stalled connection could be, but locked.
        let live = File::open(hour_old(".subcheck-download-live")).unwrap();
        live.try_lock().unwrap();
        // One created a moment ago, which its download may not have locked yet.
        std::fs::write(tmp.path().join(".subcheck-download-new"), b"").unwrap();
        hour_old("other-model.bin");
        std::fs::create_dir(tmp.path().join(".subcheck-download-dir")).unwrap();

        // While this download runs, its own file is locked against a sweep too.
        let mut own_locked = None;
        fetch_model(&spec, tmp.path(), false, &mut |p| {
            if p.downloaded > 0 && own_locked.is_none() {
                let own = temp_dir_entries(tmp.path())
                    .into_iter()
                    .find(|name| {
                        name.starts_with(TEMP_PREFIX)
                            && ![
                                ".subcheck-download-live",
                                ".subcheck-download-new",
                                ".subcheck-download-dir",
                            ]
                            .contains(&name.as_str())
                    })
                    .expect("the download's temporary file");
                let file = File::open(tmp.path().join(own)).unwrap();
                own_locked = Some(matches!(
                    file.try_lock(),
                    Err(std::fs::TryLockError::WouldBlock)
                ));
            }
        })
        .unwrap();
        assert_eq!(own_locked, Some(true));

        let mut entries = temp_dir_entries(tmp.path());
        entries.sort();
        assert_eq!(
            entries,
            vec![
                ".subcheck-download-dir",
                ".subcheck-download-live",
                ".subcheck-download-new",
                "model.bin",
                "other-model.bin",
            ]
        );

        // Once the other download is gone its file goes with the next sweep. A test that starts
        // a process at this moment holds a copy of the lock until the process is its program, so
        // the sweep is given a few tries.
        drop(live);
        for _ in 0..100 {
            sweep_stale_downloads(tmp.path());
            if !tmp.path().join(".subcheck-download-live").exists() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert!(!tmp.path().join(".subcheck-download-live").exists());
        sweep_stale_downloads(&tmp.path().join("no-such-directory"));
    }

    #[test]
    fn asr_models_run_streams_two_models_and_emits_snippet() {
        let whisper_bytes = vec![b'w'; 128 * 1024];
        let vad_bytes = vec![b'v'; 32 * 1024];
        let server = TestServer::start(vec![
            MockResponse::ok(whisper_bytes.clone()),
            MockResponse::ok(vad_bytes.clone()),
        ]);
        let models = vec![
            spec_for(
                WHISPER_SMALL_EN.filename,
                server.url("/whisper.bin"),
                &whisper_bytes,
            ),
            spec_for(SILERO_VAD.filename, server.url("/vad.bin"), &vad_bytes),
        ];

        let tmp = TempDir::new().unwrap();
        let cfg = PathBuf::from("/etc/subcheck/config.toml");
        let run = AsrModelsRun::start_with_models(
            AsrModelsRequest {
                dest_dir: Some(tmp.path().to_path_buf()),
                vad_only: false,
                force: false,
            },
            models,
            Some(cfg.clone()),
            true,
        );

        let mut progress_count = 0usize;
        let mut model_dones = Vec::new();
        let mut finished = None;
        while let Some(ev) = run.next_event() {
            match ev {
                AsrModelsEvent::Progress {
                    model_index,
                    total_models,
                    ..
                } => {
                    assert_eq!(total_models, 2);
                    assert!(model_index < 2);
                    progress_count += 1;
                }
                AsrModelsEvent::ModelDone {
                    model_index,
                    total_models,
                    filename,
                    up_to_date,
                    bytes,
                } => {
                    model_dones.push((model_index, total_models, filename, up_to_date, bytes));
                }
                AsrModelsEvent::Finished {
                    cancelled,
                    error,
                    dest_dir,
                    snippet,
                    config_path,
                    has_asr_feature,
                } => {
                    finished = Some((
                        cancelled,
                        error,
                        dest_dir,
                        snippet,
                        config_path,
                        has_asr_feature,
                    ));
                }
            }
        }
        assert_eq!(run.next_event(), None);
        assert!(progress_count >= 2, "expected progress for both models");
        assert_eq!(
            model_dones,
            vec![
                (
                    0,
                    2,
                    WHISPER_SMALL_EN.filename.to_string(),
                    false,
                    u64::try_from(whisper_bytes.len()).unwrap()
                ),
                (
                    1,
                    2,
                    SILERO_VAD.filename.to_string(),
                    false,
                    u64::try_from(vad_bytes.len()).unwrap()
                ),
            ]
        );
        assert_eq!(
            finished,
            Some((
                false,
                None,
                Some(tmp.path().to_string_lossy().into_owned()),
                Some(format_asr_snippet(tmp.path(), false)),
                Some(cfg.to_string_lossy().into_owned()),
                true,
            ))
        );
    }

    #[test]
    fn asr_models_run_handles_up_to_date_errors_and_cancel() {
        let vad_bytes = b"already cached vad".to_vec();
        let tmp = TempDir::new().unwrap();
        std::fs::write(tmp.path().join(SILERO_VAD.filename), &vad_bytes).unwrap();
        let vad_spec = spec_for(
            SILERO_VAD.filename,
            "http://127.0.0.1:1/unreachable",
            &vad_bytes,
        );

        let up_to_date_run = AsrModelsRun::start_with_models(
            AsrModelsRequest {
                dest_dir: Some(tmp.path().to_path_buf()),
                vad_only: true,
                force: false,
            },
            vec![vad_spec],
            None,
            false,
        );
        assert_eq!(
            up_to_date_run.next_event(),
            Some(AsrModelsEvent::ModelDone {
                model_index: 0,
                total_models: 1,
                filename: SILERO_VAD.filename.to_string(),
                up_to_date: true,
                bytes: u64::try_from(vad_bytes.len()).unwrap(),
            })
        );
        assert_eq!(
            up_to_date_run.next_event(),
            Some(AsrModelsEvent::Finished {
                cancelled: false,
                error: None,
                dest_dir: Some(tmp.path().to_string_lossy().into_owned()),
                snippet: Some(format_asr_snippet(tmp.path(), true)),
                config_path: None,
                has_asr_feature: false,
            })
        );
        assert_eq!(up_to_date_run.next_event(), None);

        // Invalid destination (regular file) fails before any network call.
        let file_path = tmp.path().join("not-a-dir");
        std::fs::write(&file_path, b"file").unwrap();
        let bad_dir_run = AsrModelsRun::start(AsrModelsRequest {
            dest_dir: Some(file_path),
            vad_only: true,
            force: false,
        });
        let Some(AsrModelsEvent::Finished {
            cancelled,
            error,
            snippet,
            ..
        }) = bad_dir_run.next_event()
        else {
            panic!("expected Finished");
        };
        assert!(!cancelled);
        assert!(error.as_deref().is_some_and(|e| e.contains("regular file")));
        assert_eq!(snippet, None);
        assert_eq!(bad_dir_run.next_event(), None);

        // HTTP error surfaces cleanly in Finished.
        let err_server = TestServer::start(vec![MockResponse::error(
            404,
            "Not Found",
            b"missing".to_vec(),
        )]);
        let err_spec = spec_for(SILERO_VAD.filename, err_server.url("/vad.bin"), &vad_bytes);
        let err_dir = TempDir::new().unwrap();
        let err_run = AsrModelsRun::start_with_models(
            AsrModelsRequest {
                dest_dir: Some(err_dir.path().to_path_buf()),
                vad_only: true,
                force: false,
            },
            vec![err_spec],
            None,
            true,
        );
        let Some(AsrModelsEvent::Finished {
            cancelled,
            error,
            snippet,
            ..
        }) = err_run.next_event()
        else {
            panic!("expected Finished");
        };
        assert!(!cancelled);
        assert!(error.as_deref().is_some_and(|e| e.contains("404")));
        assert_eq!(snippet, None);
    }

    #[test]
    fn asr_models_run_cancels_mid_download_and_removes_temp_files() {
        let slow_payload = vec![b's'; 512 * 1024];
        let mut slow_resp = MockResponse::ok(slow_payload.clone());
        slow_resp.chunk_delay = Some((16 * 1024, Duration::from_millis(10)));
        let slow_server = TestServer::start(vec![slow_resp]);
        let slow_spec = spec_for(
            WHISPER_SMALL_EN.filename,
            slow_server.url("/slow.bin"),
            &slow_payload,
        );
        let cancel_dir = TempDir::new().unwrap();
        let cancel_run = AsrModelsRun::start_with_models(
            AsrModelsRequest {
                dest_dir: Some(cancel_dir.path().to_path_buf()),
                vad_only: false,
                force: false,
            },
            vec![slow_spec],
            None,
            true,
        );
        let first = cancel_run.next_event().expect("first progress");
        assert!(matches!(first, AsrModelsEvent::Progress { .. }));
        cancel_run.cancel();
        let mut finished = None;
        while let Some(ev) = cancel_run.next_event() {
            if let AsrModelsEvent::Finished {
                cancelled,
                error,
                snippet,
                ..
            } = ev
            {
                finished = Some((cancelled, error, snippet));
            }
        }
        assert_eq!(finished, Some((true, None, None)));
        assert_eq!(temp_dir_entries(cancel_dir.path()), Vec::<String>::new());
    }

    #[test]
    fn asr_models_run_close_unblocks_and_catches_worker_panic() {
        let barrier = Arc::new((Mutex::new(false), Condvar::new()));
        let worker_barrier = Arc::clone(&barrier);
        let (entered_tx, entered_rx) = mpsc::channel();
        let (released_tx, released_rx) = mpsc::channel();

        let run = Arc::new(AsrModelsRun::start_with(
            None,
            true,
            move |_cancel, _state| {
                let _ = entered_tx.send(());
                let (lock, cv) = &*worker_barrier;
                let mut held = lock.lock().unwrap();
                while !*held {
                    held = cv.wait(held).unwrap();
                }
                let _ = released_tx.send(());
            },
        ));
        entered_rx.recv_timeout(Duration::from_secs(2)).unwrap();

        let consumer = Arc::clone(&run);
        let (ev_tx, ev_rx) = mpsc::channel();
        let consumer_thread = thread::spawn(move || {
            let _ = ev_tx.send(consumer.next_event());
        });
        thread::sleep(Duration::from_millis(20));

        let start = Instant::now();
        run.close();
        assert_eq!(
            ev_rx.recv_timeout(Duration::from_millis(200)).unwrap(),
            None
        );
        assert!(start.elapsed() < Duration::from_millis(200));

        consumer_thread.join().unwrap();
        drop(run);
        assert!(released_rx.try_recv().is_err());

        let (lock, cv) = &*barrier;
        *lock.lock().unwrap() = true;
        cv.notify_all();
        released_rx.recv_timeout(Duration::from_secs(2)).unwrap();

        // Worker panic produces a Finished error event cleanly.
        let panic_run = AsrModelsRun::start_with(None, false, |_cancel, _state| {
            panic!("simulated download panic");
        });
        let Some(AsrModelsEvent::Finished {
            cancelled,
            error,
            snippet,
            has_asr_feature,
            ..
        }) = panic_run.next_event()
        else {
            panic!("expected Finished");
        };
        assert!(!cancelled);
        assert!(error.as_deref().is_some_and(|e| e.contains("panicked")));
        assert_eq!(snippet, None);
        assert!(!has_asr_feature);
        assert_eq!(panic_run.next_event(), None);
    }

    #[test]
    fn format_bytes_covers_all_units() {
        assert_eq!(format_bytes(0), "0 B");
        assert_eq!(format_bytes(1023), "1023 B");
        assert_eq!(format_bytes(1024), "1.0 KiB");
        assert_eq!(format_bytes(1536), "1.5 KiB");
        assert_eq!(format_bytes(1024 * 1024), "1.0 MiB");
        assert_eq!(format_bytes(1024 * 1024 * 1024), "1.0 GiB");
        assert_eq!(format_bytes(3 * 1024 * 1024 * 1024 / 2), "1.5 GiB");
    }

    #[test]
    fn escape_toml_basic_string_and_on_this_machine_cover_edge_cases() {
        assert_eq!(
            escape_toml_basic_string("a\\b\"c\n\r\t\u{0008}\u{000c}\u{0001}"),
            r#"a\\b\"c\n\r\t\b\f\u0001"#
        );

        assert!(on_this_machine("http://[::1]:8080/model.bin"));
        assert!(on_this_machine("http://127.0.0.1:8080/model.bin"));
        assert!(on_this_machine("http://localhost:8080/model.bin"));
        assert!(!on_this_machine("https://huggingface.co/model.bin"));
        assert!(!on_this_machine("not a valid uri"));
    }
}
