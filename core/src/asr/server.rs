//! OpenAI-compatible HTTP `/v1/audio/transcriptions` ASR backend.

use std::fmt::Write as _;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use serde::Deserialize;

use crate::asr::audio::{DecodedAudio, write_wav_16k_mono_to};
use crate::asr::provider::{AsrProvider, VadBackend};
use crate::asr::{AsrOutput, AsrWord};
use crate::group;
use crate::llm::TIMEOUT;
use crate::llm::key::{self, Key};
use crate::llm::server::{CHECK_KEY, agent, error_text, status_and_text, transport_error};
use crate::settings::ServerAsrEntry;

static BOUNDARY_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Key resolution state for [`ServerProvider`].
#[derive(Debug, Clone)]
enum KeyState {
    Unfetched,
    None,
    Sending(Key),
    Refused(String),
}

/// OpenAI-compatible HTTP audio transcription provider.
#[derive(Debug)]
pub struct ServerProvider {
    entry: ServerAsrEntry,
    label: String,
    vad: VadBackend,
    key: Mutex<KeyState>,
}

impl ServerProvider {
    pub fn new(entry: ServerAsrEntry, label: String) -> Result<Self, String> {
        let vad = VadBackend::from_config(entry.vad_model.clone(), entry.vad_command.clone())?;
        Ok(Self {
            entry,
            label,
            vad,
            key: Mutex::new(KeyState::Unfetched),
        })
    }

    fn refresh_key(&self) -> Result<Option<Key>, String> {
        *self.key.lock().unwrap_or_else(PoisonError::into_inner) = KeyState::Unfetched;
        let fetched = key::fetch(&self.entry.key, &|_| {})?;
        let next = match &fetched {
            Some(k) => KeyState::Sending(k.clone()),
            None => KeyState::None,
        };
        *self.key.lock().unwrap_or_else(PoisonError::into_inner) = next;
        Ok(fetched)
    }

    fn ensure_key(&self) -> Result<Option<Key>, String> {
        let current = self
            .key
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        match current {
            KeyState::Unfetched => {}
            KeyState::None => return Ok(None),
            KeyState::Sending(k) => return Ok(Some(k)),
            KeyState::Refused(why) => return Err(why),
        }
        // Release `self.key` before calling `key::fetch`, which holds its own cache lock and may run a command.
        let fetched = key::fetch(&self.entry.key, &|_| {})?;
        let mut guard = self.key.lock().unwrap_or_else(PoisonError::into_inner);
        match &*guard {
            KeyState::Unfetched => {
                *guard = match &fetched {
                    Some(k) => KeyState::Sending(k.clone()),
                    None => KeyState::None,
                };
                Ok(fetched)
            }
            KeyState::None => Ok(None),
            KeyState::Sending(k) => Ok(Some(k.clone())),
            KeyState::Refused(why) => Err(why.clone()),
        }
    }

    fn replace_key(&self, sent: &Key, next: KeyState) -> KeyState {
        let mut guard = self.key.lock().unwrap_or_else(PoisonError::into_inner);
        if matches!(&*guard, KeyState::Sending(k) if k == sent) {
            *guard = next;
        }
        guard.clone()
    }

    fn post_once(
        &self,
        boundary: &str,
        body: &[u8],
        key: Option<&Key>,
        timeout: Duration,
    ) -> Result<(u16, String), String> {
        let base = self.entry.url.trim_end_matches('/');
        let endpoint = format!("{base}/audio/transcriptions");
        let mut req = agent(&self.entry.url)
            .post(&endpoint)
            .config()
            .timeout_global(Some(timeout))
            .build()
            .header(
                "Content-Type",
                format!("multipart/form-data; boundary={boundary}"),
            );
        if let Some(k) = key {
            req = req.header("Authorization", k.bearer());
        }
        let response = req.send(body).map_err(|e| {
            let (msg, _) = transport_error(base, "audio/transcriptions", &e, timeout);
            hide(key, msg)
        })?;
        status_and_text(response).map_err(|e| {
            let (msg, _) = transport_error(base, "audio/transcriptions", &e, timeout);
            hide(key, msg)
        })
    }

    fn post_with_auth(&self, boundary: &str, body: &[u8]) -> Result<(String, Option<Key>), String> {
        let timeout = self.entry.timeout.unwrap_or(TIMEOUT);
        let initial_key = self.ensure_key()?;
        match self.attempt(boundary, body, initial_key, timeout, true)? {
            Attempt::Done(text, key) => Ok((text, key)),
            Attempt::Retry(new_key) => {
                match self.attempt(boundary, body, Some(new_key), timeout, false)? {
                    Attempt::Done(text, key) => Ok((text, key)),
                    Attempt::Retry(_) => Err("API key was refused".into()),
                }
            }
        }
    }

    fn attempt(
        &self,
        boundary: &str,
        body: &[u8],
        key: Option<Key>,
        timeout: Duration,
        allow_refetch: bool,
    ) -> Result<Attempt, String> {
        let (status, text) = self.post_once(boundary, body, key.as_ref(), timeout)?;
        if (200..300).contains(&status) {
            if let Some(sent) = &key {
                key::worked(&self.entry.key, sent);
            }
            return Ok(Attempt::Done(text, key));
        }
        let Some(sent) = key else {
            return Err(error_text(status, &text));
        };
        let mut why = sent.hide(&error_text(status, &sent.hide(&text)));
        match status {
            401 => {
                why.push_str(CHECK_KEY);
                let fetched = key::refetch(&self.entry.key, &sent, &|_| {}).unwrap_or_else(|e| {
                    let _ = write!(why, "; {e}");
                    None
                });
                let why = sent.hide(&why);
                let next = match &fetched {
                    Some(new_key) => KeyState::Sending(new_key.clone()),
                    None => KeyState::Refused(why.clone()),
                };
                if let KeyState::Refused(refusal_why) = self.replace_key(&sent, next) {
                    return Err(refusal_why);
                }
                match fetched.filter(|_| allow_refetch) {
                    Some(new_key) => Ok(Attempt::Retry(new_key)),
                    None => Err(why),
                }
            }
            403 => {
                key::forbidden(&self.entry.key, &sent);
                why.push_str(CHECK_KEY);
                Err(sent.hide(&why))
            }
            _ => Err(why),
        }
    }

    fn transcribe_inner(
        &self,
        audio: &DecodedAudio,
        language: Option<&str>,
        scope: Option<&group::CancelScope>,
    ) -> Result<Option<AsrOutput>, String> {
        if scope.is_some_and(group::CancelScope::is_cancelled) {
            return Ok(None);
        }
        let lang = language.map(str::trim).filter(|s| !s.is_empty());
        if lang.is_some_and(|l| l.contains(['\0', '\r', '\n'])) {
            return Err(format!(
                "ASR language contains a NUL or newline character ({})",
                self.label
            ));
        }
        let (boundary, body) = build_multipart(&self.entry.model, lang, &audio.samples);
        let reply = self.post_with_auth(&boundary, &body);
        if scope.is_some_and(group::CancelScope::is_cancelled) {
            return Ok(None);
        }
        let (text, key) = reply?;
        let words =
            parse_verbose_json(&text, audio.offset_ms).map_err(|err| hide(key.as_ref(), err))?;
        let Some(speech) = self.vad.detect_in(audio, None, scope)? else {
            return Ok(None);
        };
        Ok(Some(AsrOutput { words, speech }))
    }
}

enum Attempt {
    Done(String, Option<Key>),
    Retry(Key),
}

impl AsrProvider for ServerProvider {
    fn label(&self) -> String {
        self.label.clone()
    }

    fn ready(&self) -> Result<(), String> {
        self.vad.ready()?;
        self.refresh_key().map(|_| ())
    }

    fn transcribe(
        &self,
        audio: &DecodedAudio,
        language: Option<&str>,
    ) -> Result<AsrOutput, String> {
        self.transcribe_inner(audio, language, None)
            .map(|opt| opt.expect("uncancelled server ASR"))
    }

    fn transcribe_in(
        &self,
        audio: &DecodedAudio,
        language: Option<&str>,
        scope: Option<&group::CancelScope>,
    ) -> Result<Option<AsrOutput>, String> {
        self.transcribe_inner(audio, language, scope)
    }
}

fn hide(key: Option<&Key>, text: String) -> String {
    match key {
        Some(k) => k.hide(&text),
        None => text,
    }
}

/// The request body: the form's fields and `samples` as a WAV file, encoded straight into the
/// body so that the track's WAV is in memory once, not once on its own and again here.
fn build_multipart(model: &str, language: Option<&str>, samples: &[f32]) -> (String, Vec<u8>) {
    let seq = BOUNDARY_COUNTER.fetch_add(1, Ordering::Relaxed);
    let boundary = format!("----subcheck-asr-{}-{seq}", std::process::id());
    let mut body = Vec::with_capacity(44 + samples.len().saturating_mul(2) + 512);

    let push_field = |buf: &mut Vec<u8>, name: &str, val: &str| {
        let _ = write!(
            StringBuf(buf),
            "--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{val}\r\n"
        );
    };

    push_field(&mut body, "model", model);
    if let Some(lang) = language {
        push_field(&mut body, "language", lang);
    }
    push_field(&mut body, "response_format", "verbose_json");
    push_field(&mut body, "timestamp_granularities[]", "word");

    let _ = write!(
        StringBuf(&mut body),
        "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"audio.wav\"\r\nContent-Type: audio/wav\r\n\r\n"
    );
    write_wav_16k_mono_to(&mut body, samples).expect("writing to a Vec does not fail");
    body.extend_from_slice(b"\r\n");
    let _ = write!(StringBuf(&mut body), "--{boundary}--\r\n");

    (boundary, body)
}

struct StringBuf<'a>(&'a mut Vec<u8>);

impl std::fmt::Write for StringBuf<'_> {
    fn write_str(&mut self, s: &str) -> std::fmt::Result {
        self.0.extend_from_slice(s.as_bytes());
        Ok(())
    }
}

#[derive(Deserialize)]
struct VerboseJsonReply {
    words: Option<Vec<VerboseWord>>,
    segments: Option<Vec<VerboseSegment>>,
}

#[derive(Deserialize)]
struct VerboseSegment {
    words: Option<Vec<VerboseWord>>,
}

#[derive(Deserialize)]
struct VerboseWord {
    word: String,
    start: f64,
    end: f64,
    probability: Option<f64>,
}

fn parse_verbose_json(text: &str, offset_ms: i64) -> Result<Vec<AsrWord>, String> {
    let reply: VerboseJsonReply =
        serde_json::from_str(text).map_err(|e| format!("parsing ASR server response JSON: {e}"))?;

    let raw_words: Vec<VerboseWord> = if let Some(words) = reply.words {
        words
    } else if let Some(segments) = reply.segments {
        let mut saw_words_field = false;
        let mut collected = Vec::new();
        for seg in segments {
            if let Some(seg_words) = seg.words {
                saw_words_field = true;
                collected.extend(seg_words);
            }
        }
        if !saw_words_field {
            return Err("ASR server returned no word timestamps in response".to_owned());
        }
        collected
    } else {
        return Err("ASR server returned no word timestamps in response".to_owned());
    };

    let mut out = Vec::with_capacity(raw_words.len());
    for (idx, w) in raw_words.into_iter().enumerate() {
        let trimmed = w.word.trim();
        if trimmed.is_empty() {
            continue;
        }
        let start_ms = sec_to_ms(w.start, offset_ms, idx, "start")?;
        let end_ms = sec_to_ms(w.end, offset_ms, idx, "end")?.max(start_ms);
        let prob = match w.probability {
            Some(p) => {
                // Word confidence probabilities fit within f32 precision.
                #[allow(clippy::cast_possible_truncation)]
                let p = p as f32;
                if !p.is_finite() {
                    return Err(format!("ASR server word[{idx}].probability is not finite"));
                }
                p
            }
            None => 1.0,
        };
        out.push(AsrWord {
            start_ms,
            end_ms,
            text: trimmed.to_owned(),
            prob,
        });
    }
    Ok(out)
}

fn sec_to_ms(sec: f64, offset_ms: i64, idx: usize, field: &str) -> Result<i64, String> {
    if !sec.is_finite() {
        return Err(format!("ASR server word[{idx}].{field} is not finite"));
    }
    let scaled = (sec * 1000.0).round();
    let bound = 2.0_f64.powi(63);
    if scaled < -bound || scaled >= bound {
        return Err(format!("ASR server word[{idx}].{field} is out of range"));
    }
    #[allow(clippy::cast_possible_truncation)]
    let ms = scaled as i64;
    Ok(ms.saturating_add(offset_ms))
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::sync::{Arc, Mutex};

    use super::*;
    use crate::asr::audio::encode_wav_16k_mono;
    use crate::asr::{AsrWord, SpeechSegment};
    use crate::settings::KeySource;
    use crate::test_support::{closed_port_url, script};

    #[derive(Debug, Clone)]
    struct CapturedRequest {
        method: String,
        path: String,
        headers: Vec<(String, String)>,
        body: Vec<u8>,
    }

    impl CapturedRequest {
        fn header(&self, name: &str) -> Option<&str> {
            self.headers
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(name))
                .map(|(_, v)| v.as_str())
        }
    }

    struct StubServer {
        url: String,
        requests: Arc<Mutex<Vec<CapturedRequest>>>,
    }

    type ServerGate = (std::sync::mpsc::Sender<()>, std::sync::mpsc::Receiver<()>);

    impl StubServer {
        fn start(responses: Vec<(u16, String)>) -> Self {
            Self::start_with_gate(responses, None)
        }

        fn start_gated(
            responses: Vec<(u16, String)>,
        ) -> (
            Self,
            std::sync::mpsc::Receiver<()>,
            std::sync::mpsc::Sender<()>,
        ) {
            let (arrived_tx, arrived_rx) = std::sync::mpsc::channel();
            let (release_tx, release_rx) = std::sync::mpsc::channel();
            let server = Self::start_with_gate(responses, Some((arrived_tx, release_rx)));
            (server, arrived_rx, release_tx)
        }

        fn start_with_gate(responses: Vec<(u16, String)>, gate: Option<ServerGate>) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let url = format!(
                "http://127.0.0.1:{}/v1",
                listener.local_addr().unwrap().port()
            );
            let requests = Arc::new(Mutex::new(Vec::new()));
            let queue = Arc::new(Mutex::new(VecDeque::from(responses)));
            let req_log = Arc::clone(&requests);
            std::thread::spawn(move || {
                for stream in listener.incoming().flatten() {
                    let Some(req) = read_raw_request(&stream) else {
                        continue;
                    };
                    req_log.lock().unwrap().push(req);
                    if let Some((ref arrived_tx, ref release_rx)) = gate {
                        let _ = arrived_tx.send(());
                        let _ = release_rx.recv();
                    }
                    let (status, body) = queue
                        .lock()
                        .unwrap()
                        .pop_front()
                        .unwrap_or((500, r#"{"error":{"message":"unexpected request"}}"#.into()));
                    write_response(stream, status, &body);
                }
            });
            Self { url, requests }
        }
    }

    fn read_raw_request(stream: &TcpStream) -> Option<CapturedRequest> {
        let mut reader = BufReader::new(stream);
        let mut line = String::new();
        reader.read_line(&mut line).ok()?;
        let mut parts = line.split_whitespace();
        let method = parts.next()?.to_owned();
        let path = parts.next()?.to_owned();
        let mut headers = Vec::new();
        loop {
            line.clear();
            reader.read_line(&mut line).ok()?;
            let trimmed = line.trim_end_matches(['\r', '\n']);
            if trimmed.is_empty() {
                break;
            }
            let (k, v) = trimmed.split_once(':')?;
            headers.push((k.trim().to_owned(), v.trim().to_owned()));
        }
        let content_length = headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("content-length"))
            .and_then(|(_, v)| v.parse::<usize>().ok())
            .unwrap_or(0);
        let mut body = vec![0; content_length];
        reader.read_exact(&mut body).ok()?;
        Some(CapturedRequest {
            method,
            path,
            headers,
            body,
        })
    }

    fn write_response(mut stream: TcpStream, status: u16, body: &str) {
        let reason = match status {
            200 => "OK",
            401 => "Unauthorized",
            403 => "Forbidden",
            _ => "Internal Server Error",
        };
        let head = format!(
            "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        let _ = stream.write_all(head.as_bytes());
        let _ = stream.write_all(body.as_bytes());
    }

    fn split_multipart(body: &[u8], boundary: &str) -> Vec<(String, Vec<u8>)> {
        let delimiter = format!("--{boundary}").into_bytes();
        let mut parts = Vec::new();
        let mut positions = Vec::new();
        let mut i = 0;
        while i + delimiter.len() <= body.len() {
            if &body[i..i + delimiter.len()] == delimiter.as_slice() {
                positions.push(i);
                i += delimiter.len();
            } else {
                i += 1;
            }
        }
        for pair in positions.windows(2) {
            let start = pair[0] + delimiter.len();
            let end = pair[1];
            let chunk = &body[start..end];
            let chunk = chunk.strip_prefix(b"\r\n").unwrap_or(chunk);
            let chunk = chunk.strip_suffix(b"\r\n").unwrap_or(chunk);
            if let Some(sep) = chunk.windows(4).position(|w| w == b"\r\n\r\n") {
                let headers = String::from_utf8_lossy(&chunk[..sep]).into_owned();
                let data = chunk[sep + 4..].to_vec();
                parts.push((headers, data));
            }
        }
        parts
    }

    fn field_name(headers: &str) -> Option<&str> {
        let (_, rest) = headers.split_once("name=\"")?;
        let (name, _) = rest.split_once('"')?;
        Some(name)
    }

    fn test_provider(url: String, key: KeySource, vad_command: Option<String>) -> ServerProvider {
        ServerProvider::new(
            ServerAsrEntry {
                url,
                model: "whisper-1".into(),
                key,
                vad_model: None,
                vad_command,
                timeout: None,
            },
            "server:test".into(),
        )
        .unwrap()
    }

    #[test]
    fn an_error_leaves_out_the_password_in_the_url() {
        let closed = closed_port_url();
        let provider = test_provider(
            closed.replace("http://", "http://user:sk-secret@"),
            KeySource::None,
            None,
        );
        let audio = DecodedAudio {
            samples: vec![0.0; 1600],
            offset_ms: 0,
        };
        assert_eq!(
            provider.transcribe(&audio, None).unwrap_err(),
            format!("nothing answering at {closed}: is the server running?")
        );
    }

    #[test]
    fn server_provider_uploads_multipart_wav_and_parses_verbose_json() {
        let stub = StubServer::start(vec![
            (
                200,
                r#"{"words": [{"word": "Hello", "start": 1.25, "end": 1.6, "probability": 0.88}, {"word": "there", "start": 1.6, "end": 2.0}]}"#.into(),
            ),
            (200, r#"{"words": []}"#.into()),
        ]);
        let dir = tempfile::tempdir().unwrap();
        let provider = test_provider(
            stub.url.clone(),
            KeySource::Command(format!("echo sk-test-asr # {}", dir.path().display())),
            None,
        );
        assert_eq!(provider.ready(), Ok(()));

        let samples = vec![0.0, 0.5, -0.5, 1.0];
        let audio = DecodedAudio {
            samples: samples.clone(),
            offset_ms: 100,
        };
        let out = provider.transcribe(&audio, Some("en")).unwrap();
        assert_eq!(out.words.len(), 2);
        assert_eq!(out.words[0].start_ms, 1350);
        assert_eq!(out.words[0].end_ms, 1700);
        assert_eq!(out.words[0].text, "Hello");
        assert!((out.words[0].prob - 0.88).abs() < 1e-6);
        assert_eq!(
            out.words[1],
            AsrWord {
                start_ms: 1700,
                end_ms: 2100,
                text: "there".into(),
                prob: 1.0,
            }
        );
        assert_eq!(out.speech, Vec::<SpeechSegment>::new());

        let captured = stub.requests.lock().unwrap();
        assert_eq!(captured.len(), 1);
        let req = &captured[0];
        assert_eq!(req.method, "POST");
        assert_eq!(req.path, "/v1/audio/transcriptions");
        assert_eq!(req.header("authorization"), Some("Bearer sk-test-asr"));
        let ct = req.header("content-type").unwrap();
        let boundary = ct
            .strip_prefix("multipart/form-data; boundary=")
            .expect("multipart content-type with boundary");
        let parts = split_multipart(&req.body, boundary);
        let mut fields = std::collections::HashMap::new();
        let mut file_part = None;
        for (hdrs, data) in parts {
            let name = field_name(&hdrs).unwrap().to_owned();
            if name == "file" {
                file_part = Some((hdrs, data));
            } else {
                fields.insert(name, String::from_utf8(data).unwrap());
            }
        }
        assert_eq!(fields.get("model").map(String::as_str), Some("whisper-1"));
        assert_eq!(fields.get("language").map(String::as_str), Some("en"));
        assert_eq!(
            fields.get("response_format").map(String::as_str),
            Some("verbose_json")
        );
        assert_eq!(
            fields.get("timestamp_granularities[]").map(String::as_str),
            Some("word")
        );
        let (file_hdrs, wav_bytes) = file_part.expect("file part present");
        assert!(file_hdrs.contains("filename=\"audio.wav\""), "{file_hdrs}");
        assert!(wav_bytes.starts_with(b"RIFF"));
        assert_eq!(wav_bytes, encode_wav_16k_mono(&samples));
        drop(captured);

        let no_lang = provider.transcribe(&audio, None).unwrap();
        assert_eq!(no_lang.words, Vec::<AsrWord>::new());
        let captured = stub.requests.lock().unwrap();
        assert_eq!(captured.len(), 2);
        let ct2 = captured[1].header("content-type").unwrap();
        let b2 = ct2.strip_prefix("multipart/form-data; boundary=").unwrap();
        let names2: Vec<_> = split_multipart(&captured[1].body, b2)
            .into_iter()
            .filter_map(|(h, _)| field_name(&h).map(str::to_owned))
            .collect();
        assert!(!names2.iter().any(|n| n == "language"), "{names2:?}");
    }

    #[test]
    fn server_provider_falls_back_to_segments_words_and_rejects_missing_words() {
        let stub = StubServer::start(vec![
            (
                200,
                r#"{"segments": [{"words": [{"word": "Hi", "start": 0.5, "end": 0.9}]}]}"#.into(),
            ),
            (200, r#"{"words": []}"#.into()),
            (200, r#"{"text": "Hi"}"#.into()),
            (
                200,
                r#"{"segments": [{"text": "Hi", "start": 0.0, "end": 1.0}]}"#.into(),
            ),
        ]);
        let provider = test_provider(stub.url.clone(), KeySource::None, None);
        let audio = DecodedAudio {
            samples: vec![0.0; 160],
            offset_ms: 0,
        };

        let out1 = provider.transcribe(&audio, None).unwrap();
        assert_eq!(
            out1.words,
            vec![AsrWord {
                start_ms: 500,
                end_ms: 900,
                text: "Hi".into(),
                prob: 1.0,
            }]
        );

        let out2 = provider.transcribe(&audio, None).unwrap();
        assert_eq!(out2.words, Vec::<AsrWord>::new());

        let err = provider.transcribe(&audio, None).unwrap_err();
        assert!(err.contains("word"), "{err}");

        let err2 = provider.transcribe(&audio, None).unwrap_err();
        assert!(err2.contains("word"), "{err2}");
    }

    #[test]
    fn server_provider_redacts_api_key_in_http_errors() {
        let dir = tempfile::tempdir().unwrap();
        let stub_401 = StubServer::start(vec![(
            401,
            r#"{"error": {"message": "invalid key sk-secret-999"}}"#.into(),
        )]);
        let p_401 = test_provider(
            stub_401.url.clone(),
            KeySource::Command(format!("echo sk-secret-999 # 401 {}", dir.path().display())),
            None,
        );
        let audio = DecodedAudio {
            samples: vec![0.0; 160],
            offset_ms: 0,
        };
        let err_401 = p_401.transcribe(&audio, Some("en")).unwrap_err();
        assert!(err_401.contains("HTTP 401"), "{err_401}");
        assert!(err_401.contains("<key>"), "{err_401}");
        assert!(!err_401.contains("sk-secret-999"), "{err_401}");

        let stub_500 = StubServer::start(vec![(
            500,
            r#"{"error": {"message": "internal error echoing sk-secret-999"}}"#.into(),
        )]);
        let p_500 = test_provider(
            stub_500.url.clone(),
            KeySource::Command(format!("echo sk-secret-999 # 500 {}", dir.path().display())),
            None,
        );
        let err_500 = p_500.transcribe(&audio, Some("en")).unwrap_err();
        assert!(err_500.contains("HTTP 500"), "{err_500}");
        assert!(err_500.contains("<key>"), "{err_500}");
        assert!(!err_500.contains("sk-secret-999"), "{err_500}");

        let err_nul = p_500.transcribe(&audio, Some("en\0bad")).unwrap_err();
        assert!(err_nul.contains("NUL"), "{err_nul}");
        let err_cr = p_500.transcribe(&audio, Some("en\rbad")).unwrap_err();
        assert!(err_cr.contains("ASR language"), "{err_cr}");
        let err_lf = p_500.transcribe(&audio, Some("en\nbad")).unwrap_err();
        assert!(err_lf.contains("ASR language"), "{err_lf}");

        let p_closed = test_provider(
            crate::test_support::closed_port_url(),
            KeySource::None,
            None,
        );
        let err_closed = p_closed.transcribe(&audio, Some("en")).unwrap_err();
        assert!(err_closed.contains("nothing answering"), "{err_closed}");
    }

    #[test]
    fn server_provider_runs_optional_vad_command() {
        let dir = tempfile::tempdir().unwrap();
        let vad_marker = dir.path().join("vad-wav-path");
        let vad_script = script(
            dir.path(),
            "vad.sh",
            &format!(
                r#"
[ "$SUBCHECK_ASR_AUDIO" = "$1" ] || exit 2
[ "$(dd if="$1" bs=4 count=1 2>/dev/null)" = "RIFF" ] || exit 3
printf '%s' "$SUBCHECK_ASR_AUDIO" > '{}'
printf '[[950, 1450]]\n'
"#,
                vad_marker.display()
            ),
        );
        let stub = StubServer::start(vec![(
            200,
            r#"{"words": [{"word": "Hello", "start": 1.0, "end": 1.4}]}"#.into(),
        )]);
        let provider = test_provider(
            stub.url.clone(),
            KeySource::None,
            Some(format!("'{}' \"$@\"", vad_script.display())),
        );
        let audio = DecodedAudio {
            samples: vec![0.0; 160],
            offset_ms: 200,
        };
        let out = provider.transcribe(&audio, Some("en")).unwrap();
        assert_eq!(
            out.words,
            vec![AsrWord {
                start_ms: 1200,
                end_ms: 1600,
                text: "Hello".into(),
                prob: 1.0,
            }]
        );
        assert_eq!(
            out.speech,
            vec![SpeechSegment {
                start_ms: 1150,
                end_ms: 1650,
            }]
        );
        let recorded = std::fs::read_to_string(&vad_marker).unwrap();
        assert_ne!(recorded, "");
        assert!(
            !std::path::Path::new(&recorded).exists(),
            "temp VAD WAV left behind: {recorded}"
        );
    }

    #[test]
    fn server_provider_refetches_worked_key_on_401_and_marks_403_forbidden() {
        let dir = tempfile::tempdir().unwrap();
        let key_file = dir.path().join("key");
        let count_file = dir.path().join("count");
        std::fs::write(&key_file, "sk-rot-1\n").unwrap();
        let key_source = KeySource::Command(format!(
            "echo x >> '{}'; cat '{}'",
            count_file.display(),
            key_file.display()
        ));
        let runs = || {
            std::fs::read_to_string(&count_file)
                .unwrap()
                .lines()
                .count()
        };

        let stub = StubServer::start(vec![
            (
                200,
                r#"{"words": [{"word": "One", "start": 0.1, "end": 0.3}]}"#.into(),
            ),
            (401, r#"{"error": {"message": "rotated sk-rot-1"}}"#.into()),
            (
                200,
                r#"{"words": [{"word": "Two", "start": 0.2, "end": 0.5}]}"#.into(),
            ),
            (403, r#"{"error": {"message": "blocked sk-rot-2"}}"#.into()),
            (
                200,
                r#"{"words": [{"word": "Three", "start": 0.3, "end": 0.6}]}"#.into(),
            ),
        ]);

        let provider = test_provider(stub.url.clone(), key_source, None);
        assert_eq!(provider.ready(), Ok(()));
        assert_eq!(runs(), 1);

        let audio = DecodedAudio {
            samples: vec![0.0; 160],
            offset_ms: 0,
        };

        // First call succeeds and marks sk-rot-1 as having worked.
        let out1 = provider.transcribe(&audio, Some("en")).unwrap();
        assert_eq!(out1.words[0].text, "One");

        // Rotate key on disk; 401 triggers refetch once and retries with sk-rot-2.
        std::fs::write(&key_file, "sk-rot-2\n").unwrap();
        let out2 = provider.transcribe(&audio, Some("en")).unwrap();
        assert_eq!(out2.words[0].text, "Two");
        assert_eq!(runs(), 2);

        // 403 fails with redacted key and marks sk-rot-2 for re-fetch on next ready().
        let err_403 = provider.transcribe(&audio, Some("en")).unwrap_err();
        assert!(err_403.contains("HTTP 403"), "{err_403}");
        assert!(err_403.contains("<key>"), "{err_403}");
        assert!(!err_403.contains("sk-rot-2"), "{err_403}");
        assert_eq!(runs(), 2);

        std::fs::write(&key_file, "sk-rot-3\n").unwrap();
        assert_eq!(provider.ready(), Ok(()));
        assert_eq!(runs(), 3);

        let out3 = provider.transcribe(&audio, Some("en")).unwrap();
        assert_eq!(out3.words[0].text, "Three");

        let captured = stub.requests.lock().unwrap();
        let auths: Vec<_> = captured
            .iter()
            .map(|r| r.header("authorization").unwrap().to_owned())
            .collect();
        assert_eq!(
            auths,
            vec![
                "Bearer sk-rot-1",
                "Bearer sk-rot-1",
                "Bearer sk-rot-2",
                "Bearer sk-rot-2",
                "Bearer sk-rot-3",
            ]
        );
    }

    #[test]
    fn server_provider_transcribe_in_skips_vad_when_cancelled_pre_or_in_flight_http() {
        let dir = tempfile::tempdir().unwrap();
        let vad_marker = dir.path().join("vad-ran");
        let vad_script = script(
            dir.path(),
            "vad.sh",
            &format!(
                "touch '{}'\nprintf '[[950, 1450]]\\n'\n",
                vad_marker.display()
            ),
        );
        let (stub, arrived_rx, release_tx) = StubServer::start_gated(vec![(
            200,
            r#"{"words": [{"word": "Hello", "start": 1.0, "end": 1.4}]}"#.into(),
        )]);
        let provider = Arc::new(test_provider(
            stub.url.clone(),
            KeySource::None,
            Some(format!("'{}' \"$@\"", vad_script.display())),
        ));
        let audio = DecodedAudio {
            samples: vec![0.0; 160],
            offset_ms: 200,
        };

        let pre_cancelled = group::CancelScope::new();
        pre_cancelled.cancel();
        assert_eq!(
            AsrProvider::transcribe_in(provider.as_ref(), &audio, Some("en"), Some(&pre_cancelled)),
            Ok(None)
        );
        assert!(stub.requests.lock().unwrap().is_empty());
        assert!(!vad_marker.exists());

        let scope = Arc::new(group::CancelScope::new());
        let scope_bg = Arc::clone(&scope);
        let provider_bg = Arc::clone(&provider);
        let audio_bg = audio;
        let (res_tx, res_rx) = std::sync::mpsc::channel();
        let t = std::thread::spawn(move || {
            let res = AsrProvider::transcribe_in(
                provider_bg.as_ref(),
                &audio_bg,
                Some("en"),
                Some(&scope_bg),
            );
            let _ = res_tx.send(res);
        });

        arrived_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("HTTP request should arrive at stub server");
        assert!(
            res_rx.try_recv().is_err(),
            "transcribe_in returned while HTTP request was still held open"
        );
        scope.cancel();
        release_tx.send(()).unwrap();

        let res = res_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("transcribe_in should finish after HTTP response arrives");
        assert_eq!(res, Ok(None));
        assert!(
            !vad_marker.exists(),
            "cancelled HTTP run must skip vad_command"
        );
        t.join().unwrap();
    }

    #[test]
    fn server_provider_transcribe_in_kills_vad_command_and_cleans_temp_dir() {
        let dir = tempfile::tempdir().unwrap();
        let vad_marker_tmp = dir.path().join("vad-wav-path.tmp");
        let vad_marker = dir.path().join("vad-wav-path");
        let vad_script = script(
            dir.path(),
            "slow-vad.sh",
            &format!(
                "printf '%s' \"$SUBCHECK_ASR_AUDIO\" > '{}'\nmv '{}' '{}'\nexec sleep 30\n",
                vad_marker_tmp.display(),
                vad_marker_tmp.display(),
                vad_marker.display(),
            ),
        );
        let stub = StubServer::start(vec![(
            200,
            r#"{"words": [{"word": "Hello", "start": 1.0, "end": 1.4}]}"#.into(),
        )]);
        let provider = Arc::new(test_provider(
            stub.url.clone(),
            KeySource::None,
            Some(format!("'{}' \"$@\"", vad_script.display())),
        ));
        let audio = DecodedAudio {
            samples: vec![0.0; 160],
            offset_ms: 200,
        };

        let scope = Arc::new(group::CancelScope::new());
        let scope_bg = Arc::clone(&scope);
        let provider_bg = Arc::clone(&provider);
        let (res_tx, res_rx) = std::sync::mpsc::channel();
        let t = std::thread::spawn(move || {
            let res = AsrProvider::transcribe_in(
                provider_bg.as_ref(),
                &audio,
                Some("en"),
                Some(&scope_bg),
            );
            let _ = res_tx.send((res, std::time::Instant::now()));
        });

        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !vad_marker.exists() && std::time::Instant::now() < deadline {
            assert!(
                res_rx.try_recv().is_err(),
                "transcribe_in returned before vad_command started"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(vad_marker.exists(), "vad_command never started");

        let wav_path_str = std::fs::read_to_string(&vad_marker).unwrap();
        let wav_path = std::path::Path::new(&wav_path_str);
        let wav_dir = wav_path.parent().unwrap();
        assert!(wav_dir.exists(), "expected temp dir {}", wav_dir.display());
        assert!(
            wav_dir
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("subcheck-asr-")),
            "unexpected temp dir name: {}",
            wav_dir.display()
        );

        let cancel_at = std::time::Instant::now();
        scope.cancel();
        let (res, finished_at) = res_rx
            .recv_timeout(Duration::from_millis(500))
            .expect("transcribe_in should kill vad_command within 500 ms");
        assert_eq!(res, Ok(None));
        assert!(
            finished_at.saturating_duration_since(cancel_at) <= Duration::from_millis(500),
            "elapsed: {:?}",
            finished_at.saturating_duration_since(cancel_at)
        );
        assert!(
            !wav_path.exists(),
            "temp VAD WAV left behind: {}",
            wav_path.display()
        );
        assert!(
            !wav_dir.exists(),
            "temp ASR dir left behind: {}",
            wav_dir.display()
        );
        t.join().unwrap();
    }
}
