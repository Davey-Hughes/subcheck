//! Caching and energy-recording [`AsrProvider`] wrapper for repeatable evaluation runs.

use std::collections::HashMap;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use subcheck_core::asr::AsrOutput;
use subcheck_core::asr::audio::DecodedAudio;
use subcheck_core::asr::provider::AsrProvider;
use tempfile::Builder;

use crate::energy::{EnergyEnvelope, compute_speech_envelope};

const FNV_OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0100_0000_01b3;
const PREFIX_MAX_CHARS: usize = 40;

/// Metadata identifying a media file version for cache invalidation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileFingerprint {
    pub file_name: String,
    pub byte_len: u64,
    pub mtime_secs: i64,
}

/// Derive a deterministic, filesystem-safe cache JSON path for one `(file, language, provider)` key.
pub fn cache_file_path(
    cache_dir: &Path,
    fp: &FileFingerprint,
    language: Option<&str>,
    provider_label: &str,
) -> PathBuf {
    let mut hash = FNV_OFFSET_BASIS;
    fnv1a_str(&mut hash, &fp.file_name);
    fnv1a_bytes(&mut hash, &fp.byte_len.to_le_bytes());
    fnv1a_bytes(&mut hash, &fp.mtime_secs.to_le_bytes());
    match language {
        None => fnv1a_bytes(&mut hash, &[0]),
        Some(lang) => {
            fnv1a_bytes(&mut hash, &[1]);
            fnv1a_str(&mut hash, lang);
        }
    }
    fnv1a_str(&mut hash, provider_label);

    let prefix = sanitize_prefix(&fp.file_name);
    cache_dir.join(format!("{prefix}-{hash:016x}.json"))
}

/// Wraps an [`AsrProvider`] to record per-language speech envelopes and optionally cache [`AsrOutput`].
pub struct RecordingCachingProvider<'a> {
    inner: &'a dyn AsrProvider,
    cache_dir: Option<&'a Path>,
    fingerprint: FileFingerprint,
    record_energy: bool,
    envelopes: Mutex<HashMap<Option<String>, EnergyEnvelope>>,
    hits: AtomicUsize,
    misses: AtomicUsize,
}

impl<'a> RecordingCachingProvider<'a> {
    /// Wrap `inner`, optionally caching JSON outputs in `cache_dir` and recording speech envelopes.
    pub fn new(
        inner: &'a dyn AsrProvider,
        cache_dir: Option<&'a Path>,
        fingerprint: FileFingerprint,
        record_energy: bool,
    ) -> Self {
        Self {
            inner,
            cache_dir,
            fingerprint,
            record_energy,
            envelopes: Mutex::new(HashMap::new()),
            hits: AtomicUsize::new(0),
            misses: AtomicUsize::new(0),
        }
    }

    /// Take all speech envelopes recorded since construction or the last call.
    pub fn take_envelopes(&self) -> HashMap<Option<String>, EnergyEnvelope> {
        let mut guard = self
            .envelopes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        std::mem::take(&mut *guard)
    }

    /// Number of cache hits observed by this wrapper.
    pub fn cache_hits(&self) -> usize {
        self.hits.load(Ordering::Relaxed)
    }

    /// Number of cache misses observed by this wrapper.
    pub fn cache_misses(&self) -> usize {
        self.misses.load(Ordering::Relaxed)
    }

    fn record_envelope_if_needed(&self, audio: &DecodedAudio, language: Option<&str>) {
        if !self.record_energy {
            return;
        }
        let key = language.map(str::to_owned);
        let already_present = self
            .envelopes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains_key(&key);
        if already_present {
            return;
        }
        let env = compute_speech_envelope(audio);
        self.envelopes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .entry(key)
            .or_insert(env);
    }
}

impl AsrProvider for RecordingCachingProvider<'_> {
    fn label(&self) -> String {
        self.inner.label()
    }

    fn ready(&self) -> Result<(), String> {
        self.inner.ready()
    }

    fn transcribe(
        &self,
        audio: &DecodedAudio,
        language: Option<&str>,
    ) -> Result<AsrOutput, String> {
        let output = match self.cache_dir {
            None => self.inner.transcribe(audio, language)?,
            Some(cache_dir) => {
                let cache_path =
                    cache_file_path(cache_dir, &self.fingerprint, language, &self.inner.label());
                match fs::read(&cache_path) {
                    Ok(bytes) => {
                        let output: AsrOutput = serde_json::from_slice(&bytes).map_err(|err| {
                            format!("corrupt ASR cache file {}: {err}", cache_path.display())
                        })?;
                        self.hits.fetch_add(1, Ordering::Relaxed);
                        output
                    }
                    Err(err) if err.kind() == io::ErrorKind::NotFound => {
                        self.misses.fetch_add(1, Ordering::Relaxed);
                        let output = self.inner.transcribe(audio, language)?;
                        write_cache_atomic(cache_dir, &cache_path, &output)?;
                        output
                    }
                    Err(err) => {
                        return Err(format!(
                            "failed to read ASR cache file {}: {err}",
                            cache_path.display()
                        ));
                    }
                }
            }
        };

        self.record_envelope_if_needed(audio, language);
        Ok(output)
    }
}

fn write_cache_atomic(
    cache_dir: &Path,
    cache_path: &Path,
    output: &AsrOutput,
) -> Result<(), String> {
    fs::create_dir_all(cache_dir).map_err(|err| {
        format!(
            "failed to create ASR cache directory {}: {err}",
            cache_dir.display()
        )
    })?;

    let mut tmp = Builder::new()
        .prefix(".asr-eval-cache-")
        .tempfile_in(cache_dir)
        .map_err(|err| {
            format!(
                "failed to create temp cache file in {}: {err}",
                cache_dir.display()
            )
        })?;

    {
        let mut writer = io::BufWriter::new(&mut tmp);
        serde_json::to_writer(&mut writer, output).map_err(|err| {
            format!(
                "failed to serialize ASR cache for {}: {err}",
                cache_path.display()
            )
        })?;
        writer.flush().map_err(|err| {
            format!(
                "failed to flush ASR cache for {}: {err}",
                cache_path.display()
            )
        })?;
    }

    tmp.persist(cache_path).map_err(|err| {
        format!(
            "failed to persist ASR cache {}: {}",
            cache_path.display(),
            err.error
        )
    })?;

    Ok(())
}

fn fnv1a_bytes(hash: &mut u64, bytes: &[u8]) {
    for &b in bytes {
        *hash ^= u64::from(b);
        *hash = hash.wrapping_mul(FNV_PRIME);
    }
}

fn fnv1a_str(hash: &mut u64, s: &str) {
    // Length prefix prevents boundary collisions between adjacent string fields.
    fnv1a_bytes(hash, &(s.len() as u64).to_le_bytes());
    fnv1a_bytes(hash, s.as_bytes());
}

fn sanitize_prefix(file_name: &str) -> String {
    let sanitized: String = file_name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .take(PREFIX_MAX_CHARS)
        .collect();
    let trimmed = sanitized.trim_matches('_');
    if trimmed.is_empty() {
        "track".to_owned()
    } else {
        trimmed.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::sync::atomic::Ordering;

    use subcheck_core::asr::{AsrWord, SpeechSegment};

    use super::*;

    struct FakeProvider {
        label: String,
        calls: AtomicUsize,
        output: AsrOutput,
    }

    impl FakeProvider {
        fn new(label: &str, output: AsrOutput) -> Self {
            Self {
                label: label.to_string(),
                calls: AtomicUsize::new(0),
                output,
            }
        }

        fn calls(&self) -> usize {
            self.calls.load(Ordering::SeqCst)
        }
    }

    impl AsrProvider for FakeProvider {
        fn label(&self) -> String {
            self.label.clone()
        }

        fn ready(&self) -> Result<(), String> {
            Ok(())
        }

        fn transcribe(
            &self,
            _audio: &DecodedAudio,
            _language: Option<&str>,
        ) -> Result<AsrOutput, String> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Ok(self.output.clone())
        }
    }

    fn sample_output() -> AsrOutput {
        AsrOutput {
            words: vec![AsrWord {
                start_ms: 1000,
                end_ms: 1200,
                text: "hello".to_string(),
                prob: 0.95,
            }],
            speech: vec![SpeechSegment {
                start_ms: 950,
                end_ms: 1250,
            }],
        }
    }

    fn sample_audio() -> DecodedAudio {
        DecodedAudio {
            samples: vec![0.1; 16_000],
            offset_ms: 50,
        }
    }

    fn sample_fp() -> FileFingerprint {
        FileFingerprint {
            file_name: "Episode 01 [1080p].mkv".to_string(),
            byte_len: 123_456_789,
            mtime_secs: 1_700_000_000,
        }
    }

    #[test]
    fn caching_provider_writes_atomically_reuses_cache_and_records_energy() {
        let dir = tempfile::tempdir().unwrap();
        let expected = sample_output();
        let fake = FakeProvider::new("whisper:ggml-base.bin", expected.clone());
        let fp = sample_fp();
        let audio = sample_audio();

        let p1 = RecordingCachingProvider::new(&fake, Some(dir.path()), fp.clone(), true);
        let out1 = p1.transcribe(&audio, Some("en")).expect("first transcribe");
        assert_eq!(out1, expected);
        assert_eq!(fake.calls(), 1);
        assert_eq!(p1.cache_misses(), 1);
        assert_eq!(p1.cache_hits(), 0);

        let envs = p1.take_envelopes();
        assert_eq!(envs.len(), 1);
        assert!(envs.contains_key(&Some("en".to_string())));

        let leftovers: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .filter_map(Result::ok)
            .filter(|e| {
                e.file_name()
                    .to_string_lossy()
                    .starts_with(".asr-eval-cache-")
            })
            .collect();
        assert!(leftovers.is_empty(), "temp leftovers found: {leftovers:?}");

        let p2 = RecordingCachingProvider::new(&fake, Some(dir.path()), fp.clone(), true);
        let out2 = p2
            .transcribe(&audio, Some("en"))
            .expect("cached transcribe");
        assert_eq!(out2, expected);
        assert_eq!(fake.calls(), 1);
        assert_eq!(p2.cache_hits(), 1);
        assert_eq!(p2.cache_misses(), 0);
        let envs2 = p2.take_envelopes();
        assert_eq!(envs2.len(), 1);
        assert!(envs2.contains_key(&Some("en".to_string())));

        let p3 = RecordingCachingProvider::new(&fake, Some(dir.path()), fp, false);
        let out3 = p3
            .transcribe(&audio, Some("en"))
            .expect("cached transcribe without energy recording");
        assert_eq!(out3, expected);
        assert_eq!(fake.calls(), 1);
        assert_eq!(p3.cache_hits(), 1);
        assert!(p3.take_envelopes().is_empty());
    }

    #[test]
    fn caching_provider_surfaces_corrupt_cache_error_naming_path() {
        let dir = tempfile::tempdir().unwrap();
        let fp = sample_fp();
        let cache_path = cache_file_path(dir.path(), &fp, Some("ja"), "whisper:base");
        fs::write(&cache_path, "{not valid json").unwrap();

        let fake = FakeProvider::new("whisper:base", sample_output());
        let provider = RecordingCachingProvider::new(&fake, Some(dir.path()), fp, true);
        let err = provider
            .transcribe(&sample_audio(), Some("ja"))
            .expect_err("corrupt cache must error");

        let path_str = cache_path.display().to_string();
        assert!(
            err.contains(&path_str),
            "error {err:?} should name cache path {path_str:?}"
        );
        assert_eq!(fake.calls(), 0);
        assert!(provider.take_envelopes().is_empty());
    }

    #[test]
    fn cache_file_path_distinguishes_fingerprint_language_and_provider() {
        let dir = Path::new("/tmp/asr-eval-cache");
        let base_fp = sample_fp();
        let p_base = cache_file_path(dir, &base_fp, Some("en"), "whisper:base");

        let mut fp_size = base_fp.clone();
        fp_size.byte_len += 1;
        let p_size = cache_file_path(dir, &fp_size, Some("en"), "whisper:base");

        let mut fp_mtime = base_fp.clone();
        fp_mtime.mtime_secs += 1;
        let p_mtime = cache_file_path(dir, &fp_mtime, Some("en"), "whisper:base");

        let p_lang_none = cache_file_path(dir, &base_fp, None, "whisper:base");
        let p_lang_empty = cache_file_path(dir, &base_fp, Some(""), "whisper:base");
        let p_lang_ja = cache_file_path(dir, &base_fp, Some("ja"), "whisper:base");
        let p_prov = cache_file_path(dir, &base_fp, Some("en"), "whisper:large-v3");

        let paths = [
            &p_base,
            &p_size,
            &p_mtime,
            &p_lang_none,
            &p_lang_empty,
            &p_lang_ja,
            &p_prov,
        ];
        for (i, a) in paths.iter().enumerate() {
            let name = a.file_name().unwrap().to_str().unwrap();
            assert!(!name.contains('/') && !name.contains('\\'));
            assert!(
                a.extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
            );
            for b in &paths[i + 1..] {
                assert_ne!(a, b, "collision between {a:?} and {b:?}");
            }
        }
    }
}
