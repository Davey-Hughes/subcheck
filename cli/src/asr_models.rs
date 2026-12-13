//! Terminal progress and snippet formatting wrapper for `subcheck asr fetch-models`.

use std::io::{self, Write};
use std::path::Path;
use std::time::{Duration, Instant};

pub use subcheck_core::asr::models::{
    FetchOutcome, ModelSpec, Progress, SILERO_VAD, WHISPER_SMALL_EN, default_models_dir,
    default_models_dir_from, fetch_model, format_asr_snippet, format_bytes, resolve_dest_dir,
    selected_models,
};

const PROGRESS_INTERVAL: Duration = Duration::from_millis(100);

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
    use std::path::Path;
    use std::thread::{self, JoinHandle};

    use sha2::{Digest, Sha256};
    use tempfile::TempDir;

    use super::*;

    struct TestServer {
        base_url: String,
        handle: Option<JoinHandle<()>>,
    }

    impl TestServer {
        fn start(bodies: Vec<Vec<u8>>) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback test server");
            let addr = listener.local_addr().expect("local addr");
            let base_url = format!("http://{addr}");
            let handle = thread::spawn(move || {
                for body in bodies {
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
                    let len = body.len();
                    write!(
                        stream,
                        "HTTP/1.1 200 OK\r\nContent-Length: {len}\r\nConnection: close\r\n\r\n"
                    )
                    .expect("write headers");
                    stream.write_all(&body).expect("write body");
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

    #[test]
    fn run_fetch_models_writes_progress_config_hint_and_snippet() {
        let model_a = b"whisper model bytes".to_vec();
        let model_b = b"vad model bytes".to_vec();
        let server = TestServer::start(vec![model_a.clone(), model_b.clone(), model_b.clone()]);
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

        let server = TestServer::start(vec![b"wrong payload".to_vec()]);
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
