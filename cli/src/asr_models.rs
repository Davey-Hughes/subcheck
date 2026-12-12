//! Download and verify local whisper.cpp and Silero VAD GGML models for `subcheck asr fetch-models`.

use std::fmt::Write as _;
use std::fs::{self, File};
use std::io::{self, BufWriter, Read, Write};
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};
use ureq::Agent;
use ureq::http::Uri;
use ureq::tls::{RootCerts, TlsConfig};

const IO_BUF_SIZE: usize = 64 * 1024;
const PROGRESS_INTERVAL: Duration = Duration::from_millis(100);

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

/// Models to fetch for `subcheck asr fetch-models`.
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

/// Resolve the destination directory from `--dir`, or fall back to [`default_models_dir`].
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

fn sha256_file(path: &Path) -> Result<(String, u64), String> {
    let mut file = File::open(path).map_err(|e| format!("cannot open {}: {e}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; IO_BUF_SIZE];
    let mut total = 0u64;
    loop {
        let n = read_retry(&mut file, &mut buf)
            .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        total += u64::try_from(n).unwrap_or(u64::MAX);
    }
    Ok((digest_to_hex(hasher), total))
}

/// Download and verify `spec` into `dest_dir`, replacing an existing file only when `force` is
/// set and only after the replacement passes SHA-256 verification.
pub fn fetch_model(
    spec: &ModelSpec,
    dest_dir: &Path,
    force: bool,
    on_progress: &mut dyn FnMut(Progress),
) -> Result<FetchOutcome, String> {
    let dest_path = dest_dir.join(spec.filename);
    if dest_path.is_dir() {
        return Err(format!(
            "target {} is a directory, not a model file",
            dest_path.display()
        ));
    }

    if !force && dest_path.exists() {
        let (actual, bytes) = sha256_file(&dest_path)?;
        if actual.eq_ignore_ascii_case(spec.sha256) {
            return Ok(FetchOutcome::UpToDate { bytes });
        }
        return Err(format!(
            "existing file {} has SHA-256 {actual}, expected {}; re-run with --force to replace it",
            dest_path.display(),
            spec.sha256
        ));
    }

    fs::create_dir_all(dest_dir)
        .map_err(|e| format!("cannot create directory {}: {e}", dest_dir.display()))?;

    let mut response = build_agent(spec.url)
        .get(spec.url)
        .call()
        .map_err(|e| format!("GET {} failed: {e}", spec.url))?;
    let status = response.status().as_u16();
    if status != 200 {
        return Err(format!("GET {} returned HTTP {status}", spec.url));
    }

    let total = response.body().content_length();
    // Create the temp file in `dest_dir` so `persist` is an atomic same-filesystem rename.
    let temp = tempfile::Builder::new()
        .prefix(".subcheck-download-")
        .tempfile_in(dest_dir)
        .map_err(|e| {
            format!(
                "cannot create temporary file in {}: {e}",
                dest_dir.display()
            )
        })?;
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
            let n = read_retry(&mut reader, &mut buf)
                .map_err(|e| format!("failed reading {}: {e}", spec.url))?;
            if n == 0 {
                break;
            }
            writer
                .write_all(&buf[..n])
                .map_err(|e| format!("failed writing temporary file: {e}"))?;
            hasher.update(&buf[..n]);
            downloaded += u64::try_from(n).unwrap_or(u64::MAX);
            on_progress(Progress { downloaded, total });
        }
    }

    if let Some(expected_len) = total
        && downloaded != expected_len
    {
        return Err(format!(
            "truncated download from {}: received {downloaded} of {expected_len} bytes",
            spec.url
        ));
    }

    writer
        .flush()
        .map_err(|e| format!("failed flushing temporary file: {e}"))?;
    let temp = writer
        .into_inner()
        .map_err(|e| format!("failed finalizing temporary file: {}", e.error()))?;

    let actual = digest_to_hex(hasher);
    if !actual.eq_ignore_ascii_case(spec.sha256) {
        return Err(format!(
            "SHA-256 mismatch for {}: expected {}, got {actual}",
            spec.filename, spec.sha256
        ));
    }

    temp.persist(&dest_path).map_err(|e| {
        format!(
            "cannot move download into {}: {}",
            dest_path.display(),
            e.error
        )
    })?;

    Ok(FetchOutcome::Downloaded { bytes: downloaded })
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

/// Options controlling [`run_fetch_models`].
#[allow(clippy::struct_excessive_bools)]
pub struct RunOptions<'a> {
    pub models: &'a [ModelSpec],
    pub dest_dir: &'a Path,
    pub vad_only: bool,
    pub force: bool,
    pub has_asr_feature: bool,
    pub config_path: Option<&'a Path>,
    pub stderr_is_tty: bool,
}

fn format_bytes(bytes: u64) -> String {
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

fn format_progress_line(filename: &str, p: Progress) -> String {
    match p.total {
        Some(total) if total > 0 => {
            let pct = (u128::from(p.downloaded) * 100 / u128::from(total)).min(100);
            format!(
                "Fetching {filename}: {} / {} ({pct}%)",
                format_bytes(p.downloaded),
                format_bytes(total)
            )
        }
        _ => format!("Fetching {filename}: {}", format_bytes(p.downloaded)),
    }
}

/// Fetch all selected models, write progress/hints to `stderr`, and emit the `[asr]` TOML snippet
/// to `stdout`.
pub fn run_fetch_models(
    opts: &RunOptions<'_>,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> Result<(), String> {
    let map_io = |e: io::Error| format!("I/O error writing output: {e}");
    for spec in opts.models {
        if !opts.stderr_is_tty {
            writeln!(stderr, "Fetching {}...", spec.filename).map_err(map_io)?;
        }
        let mut last_draw: Option<Instant> = None;
        let mut last_width = 0usize;
        let mut write_err: Option<io::Error> = None;
        let outcome = fetch_model(spec, opts.dest_dir, opts.force, &mut |p| {
            if !opts.stderr_is_tty || write_err.is_some() {
                return;
            }
            let done = p.total.is_some_and(|t| p.downloaded >= t);
            let due = last_draw.is_none_or(|t| t.elapsed() >= PROGRESS_INTERVAL);
            if !done && !due {
                return;
            }
            let line = format_progress_line(spec.filename, p);
            let pad = last_width.saturating_sub(line.len());
            if let Err(e) = write!(stderr, "\r{line}{:pad$}", "").and_then(|()| stderr.flush()) {
                write_err = Some(e);
                return;
            }
            last_width = line.len();
            last_draw = Some(Instant::now());
        });
        if let Some(e) = write_err {
            return Err(map_io(e));
        }
        let outcome = match outcome {
            Ok(outcome) => outcome,
            Err(err) => {
                if opts.stderr_is_tty && last_draw.is_some() {
                    let _ = writeln!(stderr);
                }
                return Err(err);
            }
        };
        let summary = match outcome {
            FetchOutcome::Downloaded { bytes } => {
                format!("Downloaded {} ({})", spec.filename, format_bytes(bytes))
            }
            FetchOutcome::UpToDate { bytes } => {
                format!("Up to date: {} ({})", spec.filename, format_bytes(bytes))
            }
        };
        if opts.stderr_is_tty && last_draw.is_some() {
            let pad = last_width.saturating_sub(summary.len());
            writeln!(stderr, "\r{summary}{:pad$}", "").map_err(map_io)?;
        } else {
            writeln!(stderr, "{summary}").map_err(map_io)?;
        }
    }

    if !opts.has_asr_feature {
        writeln!(
            stderr,
            "Note: this binary was built without `--features asr` (--no-default-features); rebuild with `--features asr` to use local Whisper (`model`) and Silero VAD (`vad_model`)."
        )
        .map_err(map_io)?;
    }
    if let Some(config_path) = opts.config_path {
        writeln!(
            stderr,
            "Add the [asr] snippet printed to stdout to {}:",
            config_path.display()
        )
        .map_err(map_io)?;
    }

    let snippet = format_asr_snippet(opts.dest_dir, opts.vad_only);
    write!(stdout, "{snippet}").map_err(map_io)?;
    stdout.flush().map_err(map_io)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader};
    use std::net::TcpListener;
    use std::path::{Path, PathBuf};
    use std::thread::{self, JoinHandle};

    use sha2::{Digest, Sha256};
    use subcheck_core::settings::{AsrBackend, Settings};
    use tempfile::TempDir;

    use super::*;

    struct MockResponse {
        status: u16,
        reason: &'static str,
        http_1_0: bool,
        headers: Vec<(String, String)>,
        declared_content_length: Option<u64>,
        body: Vec<u8>,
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
                    let (mut stream, _) = listener.accept().expect("accept connection");
                    let mut reader = BufReader::new(stream.try_clone().expect("clone stream"));
                    let mut line = String::new();
                    loop {
                        line.clear();
                        let n = reader.read_line(&mut line).expect("read request line");
                        if n == 0 || line == "\r\n" {
                            break;
                        }
                    }
                    let version = if resp.http_1_0 {
                        "HTTP/1.0"
                    } else {
                        "HTTP/1.1"
                    };
                    write!(stream, "{version} {} {}\r\n", resp.status, resp.reason)
                        .expect("write status");
                    for (name, val) in &resp.headers {
                        write!(stream, "{name}: {val}\r\n").expect("write header");
                    }
                    if let Some(len) = resp.declared_content_length {
                        write!(stream, "Content-Length: {len}\r\n").expect("write content-length");
                    }
                    write!(stream, "Connection: close\r\n\r\n").expect("write header end");
                    stream.write_all(&resp.body).expect("write body");
                    stream.flush().expect("flush response");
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
        assert!(err.contains("--force"), "got: {err}");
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
    fn run_fetch_models_writes_progress_config_hint_and_snippet() {
        let model_a = b"whisper model bytes".to_vec();
        let model_b = b"vad model bytes".to_vec();
        let server = TestServer::start(vec![
            MockResponse::ok(model_a.clone()),
            MockResponse::ok(model_b.clone()),
            MockResponse::ok(model_b.clone()),
        ]);
        let models = [
            spec_for(
                WHISPER_SMALL_EN.filename,
                server.url("/whisper.bin"),
                &model_a,
            ),
            spec_for(SILERO_VAD.filename, server.url("/vad.bin"), &model_b),
        ];

        let tmp_plain = TempDir::new().unwrap();
        let cfg = Path::new("/etc/subcheck/config.toml");
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        run_fetch_models(
            &RunOptions {
                models: &models,
                dest_dir: tmp_plain.path(),
                vad_only: false,
                force: false,
                has_asr_feature: false,
                config_path: Some(cfg),
                stderr_is_tty: false,
            },
            &mut stdout,
            &mut stderr,
        )
        .unwrap();

        let out_str = String::from_utf8(stdout).unwrap();
        let err_str = String::from_utf8(stderr).unwrap();
        assert_eq!(out_str, format_asr_snippet(tmp_plain.path(), false));
        assert!(err_str.contains("--features asr"), "got:\n{err_str}");
        assert!(err_str.contains("`model`"), "got:\n{err_str}");
        assert!(err_str.contains("`vad_model`"), "got:\n{err_str}");
        assert!(
            err_str.contains("/etc/subcheck/config.toml"),
            "got:\n{err_str}"
        );
        assert!(
            !err_str.contains('\r'),
            "non-tty stderr should not use \\r: {err_str:?}"
        );

        let tmp_tty = TempDir::new().unwrap();
        let mut stdout_tty = Vec::new();
        let mut stderr_tty = Vec::new();
        run_fetch_models(
            &RunOptions {
                models: &models[1..],
                dest_dir: tmp_tty.path(),
                vad_only: true,
                force: false,
                has_asr_feature: true,
                config_path: None,
                stderr_is_tty: true,
            },
            &mut stdout_tty,
            &mut stderr_tty,
        )
        .unwrap();

        let out_tty = String::from_utf8(stdout_tty).unwrap();
        let err_tty = String::from_utf8(stderr_tty).unwrap();
        assert_eq!(out_tty, format_asr_snippet(tmp_tty.path(), true));
        assert!(!err_tty.contains("--features asr"), "got:\n{err_tty}");
        assert!(!err_tty.contains("config.toml"), "got:\n{err_tty}");
        assert!(
            err_tty.contains('\r'),
            "tty stderr should emit \\r updates: {err_tty:?}"
        );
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

    #[test]
    fn run_fetch_models_handles_up_to_date_and_tty_error_cleanup() {
        let payload = b"cached model payload".to_vec();
        let spec = spec_for(
            SILERO_VAD.filename,
            "http://127.0.0.1:1/unreachable",
            &payload,
        );
        let tmp = TempDir::new().unwrap();
        std::fs::write(tmp.path().join(SILERO_VAD.filename), &payload).unwrap();

        for is_tty in [false, true] {
            let mut stdout = Vec::new();
            let mut stderr = Vec::new();
            run_fetch_models(
                &RunOptions {
                    models: std::slice::from_ref(&spec),
                    dest_dir: tmp.path(),
                    vad_only: true,
                    force: false,
                    has_asr_feature: true,
                    config_path: None,
                    stderr_is_tty: is_tty,
                },
                &mut stdout,
                &mut stderr,
            )
            .unwrap();
            let out_str = String::from_utf8(stdout).unwrap();
            let err_str = String::from_utf8(stderr).unwrap();
            assert_eq!(out_str, format_asr_snippet(tmp.path(), true));
            assert!(err_str.contains("Up to date:"), "got:\n{err_str}");
            assert!(!err_str.contains('\r'), "got:\n{err_str}");
        }

        let server = TestServer::start(vec![MockResponse::ok(b"wrong payload".to_vec())]);
        let bad_spec = spec_for(SILERO_VAD.filename, server.url("/vad.bin"), &payload);
        let tmp_err = TempDir::new().unwrap();
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let err = run_fetch_models(
            &RunOptions {
                models: &[bad_spec],
                dest_dir: tmp_err.path(),
                vad_only: true,
                force: false,
                has_asr_feature: true,
                config_path: None,
                stderr_is_tty: true,
            },
            &mut stdout,
            &mut stderr,
        )
        .unwrap_err();
        assert!(err.contains("SHA-256 mismatch"), "got: {err}");
        assert_eq!(stdout, b"");
        let err_str = String::from_utf8(stderr).unwrap();
        assert!(
            err_str.starts_with('\r'),
            "expected TTY progress before error: {err_str:?}"
        );
        assert!(
            err_str.ends_with('\n'),
            "expected newline cleanup after TTY progress error: {err_str:?}"
        );
    }
}
