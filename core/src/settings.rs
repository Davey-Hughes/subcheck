//! The settings file: the LLMs a user defines for `--llm` to pick by name, each a command run as
//! `--llm-cmd`'s is or a server subcheck calls itself, and which LLM `--llm` means when it is left
//! out. It is `config.toml` in subcheck's config directory, unless `SUBCHECK_CONFIG` names another
//! file ([`config_path`]). No file is the same as an empty one.

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::Deserialize;

use crate::asr::PlaceConfig;
use crate::llm::{Backend, Key, Output};

/// Where the settings file is, from explicit inputs: `SUBCHECK_CONFIG` (`config`) when it is set
/// and not empty, which must be absolute, as a relative one would resolve against the cwd; else
/// `subcheck/config.toml` in the config directory: `XDG_CONFIG_HOME` when it is absolute (empty
/// or relative is ignored, as the XDG spec says), else `~/Library/Application Support` on macOS,
/// beside the store, else `~/.config`. `HOME` is needed only for those last two.
///
/// An absolute `XDG_CONFIG_HOME` wins on macOS too, as `XDG_STATE_HOME` does for the store
/// ([`crate::store::state_dir_from`]): macOS has no such convention, so one that is set was set
/// on purpose.
pub fn config_path_from(
    config: Option<&Path>,
    home: Option<&Path>,
    xdg_config: Option<&Path>,
    macos: bool,
) -> Result<PathBuf, String> {
    if let Some(config) = config.filter(|p| !p.as_os_str().is_empty()) {
        if !config.is_absolute() {
            return Err("SUBCHECK_CONFIG must be an absolute path".into());
        }
        return Ok(config.to_path_buf());
    }
    let home = home.filter(|h| h.is_absolute());
    let dir = match (xdg_config.filter(|p| p.is_absolute()), home) {
        (Some(xdg), _) => xdg.to_path_buf(),
        (None, Some(home)) if macos => home.join("Library/Application Support"),
        (None, Some(home)) => home.join(".config"),
        (None, None) => return Err("HOME is not set to an absolute path".into()),
    };
    Ok(dir.join("subcheck/config.toml"))
}

/// Where this process's settings file is.
pub fn config_path() -> Result<PathBuf, String> {
    let var = |name| std::env::var_os(name).map(PathBuf::from);
    config_path_from(
        var("SUBCHECK_CONFIG").as_deref(),
        var("HOME").as_deref(),
        var("XDG_CONFIG_HOME").as_deref(),
        cfg!(target_os = "macos"),
    )
}

/// The most minutes a call's limit may be, in an entry's `timeout_minutes` and in
/// `--llm-timeout`: a day. The limit is added to the clock when a call starts, so it needs a
/// bound, and no call is worth waiting longer for.
pub const MAX_TIMEOUT_MINUTES: u64 = 1440;

/// Whisper DTW preset names accepted by `[asr]`'s `dtw_preset`.
pub const KNOWN_DTW_PRESETS: &[&str] = &[
    "tiny.en",
    "tiny",
    "base.en",
    "base",
    "small.en",
    "small",
    "medium.en",
    "medium",
    "large-v1",
    "large-v2",
    "large-v3",
    "large-v3-turbo",
    "top-most",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settings {
    /// Where the file is, or would be when there is none: what a message about it names.
    pub path: PathBuf,
    /// What `--llm` is when it is left out. Anything `--llm` takes, a preset as well as an entry,
    /// so it is not checked against `entries` here.
    pub default: Option<String>,
    /// The `[llm.<name>]` tables, by name.
    pub entries: BTreeMap<String, Entry>,
    /// The `[asr]` table, when configured.
    pub asr: Option<AsrSettings>,
}

/// The `[asr]` table: local whisper.cpp, an external command, or an HTTP transcription server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AsrSettings {
    pub enabled: bool,
    pub backend: AsrBackend,
    pub lead_ms: Option<i64>,
    pub min_match_percent: Option<u8>,
    pub ffmpeg: Option<PathBuf>,
}

impl AsrSettings {
    /// Build a [`PlaceConfig`] applying any `[asr]` overrides over the defaults.
    pub fn place_config(&self) -> PlaceConfig {
        let mut cfg = PlaceConfig::default();
        if let Some(lead_ms) = self.lead_ms {
            cfg.lead_ms = lead_ms;
        }
        if let Some(min_match_percent) = self.min_match_percent {
            cfg.min_match_percent = min_match_percent;
        }
        cfg
    }

    /// Stable label identifying the ASR backend, model, and optional VAD configuration.
    pub fn backend_label(&self) -> String {
        let (mut label, vad_model, vad_command) = match &self.backend {
            AsrBackend::Whisper(w) => (
                format!("whisper:{}", path_stem(&w.model)),
                w.vad_model.as_deref(),
                None,
            ),
            AsrBackend::Command(c) => (
                format!("cmd:{}", c.command),
                c.vad_model.as_deref(),
                c.vad_command.as_deref(),
            ),
            AsrBackend::Server(srv) => (
                format!("server:{}@{}", srv.model, without_secrets(&srv.url)),
                srv.vad_model.as_deref(),
                srv.vad_command.as_deref(),
            ),
        };
        if let Some(vad) = vad_model {
            label.push('+');
            label.push_str(&path_stem(vad));
        } else if let Some(cmd) = vad_command {
            label.push_str("+vad:");
            label.push_str(cmd);
        }
        label
    }
}

/// `url` as a label or an error shows it: without its userinfo (`user:password@`) and without a query or
/// fragment. A label is stored with each scan and printed, and a key is never in the file's output
/// (see `validate_key_source`). The url itself is used as written: its userinfo still signs the
/// requests in. One with neither comes back as it is, so the labels already stored stay the same.
pub(crate) fn without_secrets(url: &str) -> String {
    let Some((scheme, rest)) = url.split_once("://") else {
        return url.to_string();
    };
    // The authority runs to the path, and the userinfo in it to its last `@`.
    let (authority, path) = rest.split_at(rest.find(['/', '?', '#']).unwrap_or(rest.len()));
    let host = authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host);
    let path = path.split(['?', '#']).next().unwrap_or_default();
    format!("{scheme}://{host}{path}")
}

/// Which transcription backend `[asr]` runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AsrBackend {
    Whisper(WhisperAsrEntry),
    Command(CommandAsrEntry),
    Server(ServerAsrEntry),
}

/// Local whisper.cpp configuration under `[asr]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WhisperAsrEntry {
    pub model: PathBuf,
    pub vad_model: Option<PathBuf>,
    pub threads: Option<usize>,
    pub dtw_preset: Option<String>,
    pub use_gpu: Option<bool>,
    pub gpu_device: Option<u32>,
}

/// External command ASR configuration under `[asr]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandAsrEntry {
    pub command: String,
    pub vad_model: Option<PathBuf>,
    pub vad_command: Option<String>,
}

/// Remote HTTP transcription server configuration under `[asr]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerAsrEntry {
    pub url: String,
    pub model: String,
    pub key: KeySource,
    pub vad_model: Option<PathBuf>,
    pub vad_command: Option<String>,
    pub timeout: Option<Duration>,
}

fn path_stem(path: &Path) -> String {
    path.file_stem()
        .unwrap_or(path.as_os_str())
        .to_string_lossy()
        .into_owned()
}

/// An `[llm.<name>]` table: a command that reads the prompt on stdin and prints the reply on
/// stdout, or a server subcheck calls over HTTP.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub kind: EntryKind,
    /// Calls in flight to this LLM at once; `None`, when the file does not say, leaves the default
    /// to the caller.
    pub jobs: Option<usize>,
    /// Lines per call; `None` as for `jobs`.
    pub chunk_lines: Option<usize>,
    /// Each call's limit; `None` as for `jobs`.
    pub timeout: Option<Duration>,
}

/// What an entry runs: it has a `command` or a `url`, never both.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EntryKind {
    Command {
        command: String,
        /// `Text` when the file does not say.
        output: Output,
    },
    Server(ServerEntry),
}

/// An entry with a `url`: an OpenAI-style chat completions server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerEntry {
    /// The server's `/v1` root, never ending in `/`, so a path joins to it with one.
    pub url: String,
    /// `None` when the file does not say: the server's only model, when it has one.
    pub model: Option<String>,
    pub key: KeySource,
    pub api: Api,
    /// `Off` when the file does not say.
    pub thinking: Thinking,
    /// Fields added to every request body: sampling settings and the like.
    pub request: serde_json::Map<String, serde_json::Value>,
    /// Whether the calls in flight share the server's context, so that each chunk fits its share
    /// ([`Backend::budget`]). `true` when the file does not say: a server that shares it fails
    /// calls that together outgrow it, where dividing a context that is not shared costs only
    /// smaller chunks.
    pub shared_context: bool,
}

/// Which API an entry's server speaks.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Api {
    /// `<url>/chat/completions`, as every server the file names does.
    #[default]
    OpenAi,
    /// Claude's `<url>/messages`, which the web app calls: it has no `claude` command to run.
    Anthropic,
}

/// Where a server's API key comes from. The key itself is never in the file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeySource {
    None,
    /// The key itself, as the web app has it, which keeps its settings in the browser and has
    /// neither variables nor commands.
    Held(Key),
    /// An environment variable's name.
    Env(String),
    /// A command that prints the key.
    Command(String),
}

/// Whether the model reasons before it answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Thinking {
    Off,
    /// Left to the server's own default.
    Server,
}

/// The file as written. Unknown keys are refused here and in [`EntryShape`], so a misspelt key is
/// an error rather than a setting that silently does nothing.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FileShape {
    default: Option<String>,
    /// Values, read into entries one at a time, so that a mistake in one is reported with its
    /// name, and a name subcheck refuses is reported as that before anything about its keys.
    #[serde(default)]
    llm: BTreeMap<String, toml::Value>,
    asr: Option<toml::Value>,
}

/// `[asr]` as written.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AsrShape {
    enabled: Option<bool>,
    model: Option<String>,
    vad_model: Option<String>,
    vad_command: Option<String>,
    threads: Option<usize>,
    dtw_preset: Option<String>,
    use_gpu: Option<bool>,
    gpu_device: Option<u32>,
    command: Option<String>,
    url: Option<String>,
    api_key_env: Option<String>,
    api_key_cmd: Option<String>,
    /// Read only to be refused, so a key written here is never echoed back.
    api_key: Option<toml::Value>,
    timeout_minutes: Option<u64>,
    lead_ms: Option<i64>,
    min_match_percent: Option<u8>,
    ffmpeg: Option<String>,
}

/// An entry as written.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EntryShape {
    command: Option<String>,
    output: Option<OutputShape>,
    url: Option<String>,
    model: Option<String>,
    api_key_env: Option<String>,
    api_key_cmd: Option<String>,
    /// Read only to be refused, so a key written here is never echoed back.
    api_key: Option<toml::Value>,
    thinking: Option<ThinkingShape>,
    request: Option<toml::Table>,
    shared_context: Option<bool>,
    jobs: Option<usize>,
    chunk_lines: Option<usize>,
    timeout_minutes: Option<u64>,
}

/// `thinking`'s values, as the file spells them.
#[derive(Deserialize, Clone, Copy)]
#[serde(rename_all = "lowercase")]
enum ThinkingShape {
    Off,
    Server,
}

/// `output`'s values, as the file spells them.
#[derive(Deserialize, Default, Clone, Copy)]
#[serde(rename_all = "lowercase")]
enum OutputShape {
    #[default]
    Text,
    OpenAi,
    Claude,
    Codex,
}

impl From<OutputShape> for Output {
    fn from(output: OutputShape) -> Output {
        match output {
            OutputShape::Text => Output::Text,
            OutputShape::OpenAi => Output::OpenAi,
            OutputShape::Claude => Output::Claude,
            OutputShape::Codex => Output::Codex,
        }
    }
}

impl Settings {
    /// This process's settings file ([`config_path`]), read.
    pub fn load() -> Result<Settings, String> {
        Settings::read(&config_path()?)
    }

    /// The settings file at `path`; no file there reads as an empty one.
    pub fn read(path: &Path) -> Result<Settings, String> {
        match std::fs::read_to_string(path) {
            Ok(text) => Settings::parse(path, &text),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Settings::parse(path, ""),
            Err(e) => Err(format!("cannot read {}: {e}", path.display())),
        }
    }

    /// The settings in `text`, the contents of the file at `path`. Each error is one line, as the
    /// review screen's status line is one row: `path`, then the entry when the mistake is in one,
    /// else the line it is on when toml says.
    pub fn parse(path: &Path, text: &str) -> Result<Settings, String> {
        let file: FileShape = toml::from_str(text).map_err(|e| match e.span() {
            // The span is a byte offset into `text`.
            Some(span) => {
                let before = text.bytes().take(span.start);
                let line = before.filter(|&b| b == b'\n').count() + 1;
                format!("{}: line {line}: {}", path.display(), one_line(e))
            }
            None => format!("{}: {}", path.display(), one_line(e)),
        })?;
        let mut entries = BTreeMap::new();
        for (name, value) in file.llm {
            // A name is what `--llm` takes and a run records. TOML's bare-key characters, so every
            // entry is written `[llm.<name>]` without quotes; with no `:` or `@`, a name never
            // reads as `ollama:<model>`, `cmd:<command>` or another recorded label. Debug-quoted
            // in the message, since a name refused here can be empty or hold a space.
            let allowed = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_';
            if name.is_empty() || !name.chars().all(allowed) {
                return Err(format!(
                    "{}: [llm.{name:?}]: an entry's name is letters, digits, - and _",
                    path.display()
                ));
            }
            let at = |e: &str| format!("{}: [llm.{name}]: {e}", path.display());
            // `--llm` looks up the presets before the file's entries, so an entry with a preset's
            // name could never be picked.
            if Backend::preset(&name).is_ok() {
                return Err(at(&format!(
                    "{name} is subcheck's own; name the entry something else"
                )));
            }
            // serde's derived structs read an array too, as the keys in their order; and
            // `[[llm.<name>]]` is an array of tables.
            if !value.is_table() {
                return Err(at(&format!(
                    "an entry is a table: [llm.{name}] then its keys"
                )));
            }
            let shape: EntryShape = value.try_into().map_err(|e| at(&one_line(e)))?;
            let kind = entry_kind(&shape).map_err(|e| at(&e))?;
            if shape.jobs == Some(0) {
                return Err(at("jobs must be at least 1"));
            }
            if shape.chunk_lines == Some(0) {
                return Err(at("chunk_lines must be at least 1"));
            }
            let timeout = validate_timeout_minutes(shape.timeout_minutes).map_err(|e| at(&e))?;
            let entry = Entry {
                kind,
                jobs: shape.jobs,
                chunk_lines: shape.chunk_lines,
                timeout,
            };
            entries.insert(name, entry);
        }
        let asr = match file.asr {
            Some(value) => {
                let at = |e: &str| format!("{}: [asr]: {e}", path.display());
                Some(parse_asr(value, &at)?)
            }
            None => None,
        };
        Ok(Settings {
            path: path.to_path_buf(),
            default: file.default,
            entries,
            asr,
        })
    }
}

fn validate_timeout_minutes(timeout_minutes: Option<u64>) -> Result<Option<Duration>, String> {
    let minutes = 1..=MAX_TIMEOUT_MINUTES;
    if timeout_minutes.is_some_and(|m| !minutes.contains(&m)) {
        return Err(format!(
            "timeout_minutes must be between 1 and {MAX_TIMEOUT_MINUTES}"
        ));
    }
    Ok(timeout_minutes.map(Duration::from_mins))
}

fn reject_empty(key: &str, value: Option<&str>) -> Result<(), String> {
    if value.is_some_and(|v| v.trim().is_empty()) {
        return Err(format!("{key} is empty"));
    }
    Ok(())
}

fn reject_disallowed(fields: &[(&str, bool)], context: &str) -> Result<(), String> {
    if let Some((key, _)) = fields.iter().find(|(_, present)| *present) {
        return Err(format!("{key} is not valid {context}"));
    }
    Ok(())
}

/// Validate `api_key`, `api_key_env`, and `api_key_cmd` consistently across `[llm.<name>]` and
/// `[asr]` without echoing any secret value in error messages.
fn validate_key_source(
    api_key: Option<&toml::Value>,
    api_key_env: Option<&str>,
    api_key_cmd: Option<&str>,
) -> Result<KeySource, String> {
    if api_key.is_some() {
        return Err(
            "api_key does not go in this file: name a variable with api_key_env, or a \
             command that prints the key with api_key_cmd"
                .into(),
        );
    }
    if api_key_env.is_some() && api_key_cmd.is_some() {
        return Err("api_key_env and api_key_cmd both name a key: keep one".into());
    }
    reject_empty("api_key_env", api_key_env)?;
    reject_empty("api_key_cmd", api_key_cmd)?;
    // Each message about the key names its variable, so a key written in the variable's place
    // would be shown. A name any shell can set has only these characters, and the refusal does not
    // echo the value.
    let var_name = |v: &str| {
        v.starts_with(|c: char| !c.is_ascii_digit())
            && v.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    };
    if api_key_env.is_some_and(|v| !var_name(v)) {
        return Err(
            "api_key_env must name an environment variable (letters, digits and _), not \
             hold the key"
                .into(),
        );
    }
    Ok(match (api_key_env, api_key_cmd) {
        (Some(env), _) => KeySource::Env(env.to_string()),
        (None, Some(cmd)) => KeySource::Command(cmd.to_string()),
        (None, None) => KeySource::None,
    })
}

fn parse_asr(value: toml::Value, at: &dyn Fn(&str) -> String) -> Result<AsrSettings, String> {
    if !value.is_table() {
        return Err(at("asr is a table: [asr] then its keys"));
    }
    let shape: AsrShape = value.try_into().map_err(|e| at(&one_line(e)))?;
    parse_asr_shape(&shape).map_err(|e| at(&e))
}

fn parse_asr_shape(shape: &AsrShape) -> Result<AsrSettings, String> {
    if shape.api_key.is_some() {
        validate_key_source(shape.api_key.as_ref(), None, None)?;
    }
    for (key, value) in [
        ("model", shape.model.as_deref()),
        ("vad_model", shape.vad_model.as_deref()),
        ("command", shape.command.as_deref()),
        ("vad_command", shape.vad_command.as_deref()),
        ("ffmpeg", shape.ffmpeg.as_deref()),
    ] {
        reject_empty(key, value)?;
    }
    if shape.lead_ms.is_some_and(|v| !(0..=500).contains(&v)) {
        return Err("lead_ms must be between 0 and 500".into());
    }
    if shape
        .min_match_percent
        .is_some_and(|v| !(1..=100).contains(&v))
    {
        return Err("min_match_percent must be between 1 and 100".into());
    }
    if shape.vad_model.is_some() && shape.vad_command.is_some() {
        return Err("vad_model and vad_command cannot both be set".into());
    }
    let backend = match (&shape.url, &shape.command, &shape.model) {
        (Some(_), Some(_), _) => return Err("asr has a url or a command, not both".into()),
        (Some(url), None, Some(model)) => AsrBackend::Server(asr_server_entry(shape, url, model)?),
        (Some(_), None, None) => return Err("url requires model".into()),
        (None, Some(_), Some(_)) => return Err("model cannot be used with command".into()),
        (None, Some(command), None) => AsrBackend::Command(asr_command_entry(shape, command)?),
        (None, None, Some(model)) => AsrBackend::Whisper(asr_whisper_entry(shape, model)?),
        (None, None, None) => return Err("asr needs model, command, or url".into()),
    };
    Ok(AsrSettings {
        enabled: shape.enabled.unwrap_or(true),
        backend,
        lead_ms: shape.lead_ms,
        min_match_percent: shape.min_match_percent,
        ffmpeg: shape.ffmpeg.as_deref().map(PathBuf::from),
    })
}

fn asr_whisper_entry(shape: &AsrShape, model: &str) -> Result<WhisperAsrEntry, String> {
    reject_disallowed(
        &[
            ("vad_command", shape.vad_command.is_some()),
            ("api_key_env", shape.api_key_env.is_some()),
            ("api_key_cmd", shape.api_key_cmd.is_some()),
            ("timeout_minutes", shape.timeout_minutes.is_some()),
        ],
        "for local whisper [asr]",
    )?;
    if shape.threads == Some(0) {
        return Err("threads must be at least 1".into());
    }
    if shape.use_gpu == Some(false) && shape.gpu_device.is_some() {
        return Err("gpu_device cannot be set when use_gpu is false".into());
    }
    if shape.gpu_device.is_some_and(|d| i32::try_from(d).is_err()) {
        return Err("gpu_device exceeds maximum device index".into());
    }
    let dtw_preset = match shape.dtw_preset.as_deref() {
        Some(preset) => {
            let lower = preset.to_ascii_lowercase();
            if !KNOWN_DTW_PRESETS.contains(&lower.as_str()) {
                return Err(format!(
                    "unknown dtw_preset {preset:?}; expected one of: {}",
                    KNOWN_DTW_PRESETS.join(", ")
                ));
            }
            Some(lower)
        }
        None => None,
    };
    Ok(WhisperAsrEntry {
        model: PathBuf::from(model),
        vad_model: shape.vad_model.as_deref().map(PathBuf::from),
        threads: shape.threads,
        dtw_preset,
        use_gpu: shape.use_gpu,
        gpu_device: shape.gpu_device,
    })
}

fn asr_command_entry(shape: &AsrShape, command: &str) -> Result<CommandAsrEntry, String> {
    reject_disallowed(
        &[
            ("threads", shape.threads.is_some()),
            ("dtw_preset", shape.dtw_preset.is_some()),
            ("use_gpu", shape.use_gpu.is_some()),
            ("gpu_device", shape.gpu_device.is_some()),
            ("api_key_env", shape.api_key_env.is_some()),
            ("api_key_cmd", shape.api_key_cmd.is_some()),
            ("timeout_minutes", shape.timeout_minutes.is_some()),
        ],
        "for a command [asr]",
    )?;
    Ok(CommandAsrEntry {
        command: command.to_string(),
        vad_model: shape.vad_model.as_deref().map(PathBuf::from),
        vad_command: shape.vad_command.clone(),
    })
}

fn asr_server_entry(shape: &AsrShape, url: &str, model: &str) -> Result<ServerAsrEntry, String> {
    reject_disallowed(
        &[
            ("threads", shape.threads.is_some()),
            ("dtw_preset", shape.dtw_preset.is_some()),
            ("use_gpu", shape.use_gpu.is_some()),
            ("gpu_device", shape.gpu_device.is_some()),
        ],
        "for a server [asr]",
    )?;
    if !url.starts_with("http://") && !url.starts_with("https://") {
        return Err("url must start with http:// or https://".into());
    }
    let key = validate_key_source(
        shape.api_key.as_ref(),
        shape.api_key_env.as_deref(),
        shape.api_key_cmd.as_deref(),
    )?;
    let timeout = validate_timeout_minutes(shape.timeout_minutes)?;
    Ok(ServerAsrEntry {
        url: url.trim_end_matches('/').to_string(),
        model: model.to_string(),
        key,
        vad_model: shape.vad_model.as_deref().map(PathBuf::from),
        vad_command: shape.vad_command.clone(),
        timeout,
    })
}

/// What `shape` runs, or why it cannot: keys that belong to the other kind are refused rather than
/// ignored, as a misspelt key is, so no setting silently does nothing.
fn entry_kind(shape: &EntryShape) -> Result<EntryKind, String> {
    if shape.api_key.is_some() {
        validate_key_source(shape.api_key.as_ref(), None, None)?;
    }
    match (&shape.url, &shape.command) {
        (Some(_), Some(_)) => Err("an entry has a url or a command, not both".into()),
        (None, None) => Err("an entry needs a url (a server) or a command".into()),
        (None, Some(command)) => {
            // As `[asr]`'s: an empty command would fail only at the first call, mid-scan.
            reject_empty("command", Some(command))?;
            let only_for_url = [
                ("model", shape.model.is_some()),
                ("api_key_env", shape.api_key_env.is_some()),
                ("api_key_cmd", shape.api_key_cmd.is_some()),
                ("thinking", shape.thinking.is_some()),
                ("request", shape.request.is_some()),
                ("shared_context", shape.shared_context.is_some()),
            ];
            if let Some((key, _)) = only_for_url.iter().find(|(_, present)| *present) {
                return Err(format!("{key} is for an entry with a url"));
            }
            Ok(EntryKind::Command {
                command: command.clone(),
                output: shape.output.map_or(Output::Text, Into::into),
            })
        }
        (Some(url), None) => server_entry(shape, url).map(EntryKind::Server),
    }
}

fn server_entry(shape: &EntryShape, url: &str) -> Result<ServerEntry, String> {
    if shape.output.is_some() {
        return Err("output is for an entry with a command".into());
    }
    if !url.starts_with("http://") && !url.starts_with("https://") {
        return Err("url must start with http:// or https://".into());
    }
    reject_empty("model", shape.model.as_deref())?;
    let key = validate_key_source(
        shape.api_key.as_ref(),
        shape.api_key_env.as_deref(),
        shape.api_key_cmd.as_deref(),
    )?;
    let request = match &shape.request {
        Some(table) => match serde_json::to_value(table).map_err(|e| e.to_string())? {
            serde_json::Value::Object(map) => map,
            _ => unreachable!("a toml table is a json object"),
        },
        None => serde_json::Map::new(),
    };
    // subcheck sends these itself; a request field of the same name would fight it.
    for key in ["model", "messages", "stream"] {
        if request.contains_key(key) {
            return Err(format!("request cannot set {key}: subcheck sends it"));
        }
    }
    let thinking = match shape.thinking {
        Some(ThinkingShape::Server) => Thinking::Server,
        Some(ThinkingShape::Off) | None => Thinking::Off,
    };
    Ok(ServerEntry {
        url: url.trim_end_matches('/').to_string(),
        model: shape.model.clone(),
        key,
        api: Api::OpenAi,
        thinking,
        request,
        shared_context: shape.shared_context.unwrap_or(true),
    })
}

/// toml's error as one line. Given the input, toml writes the line the mistake is on and a diagram
/// of it above the message, where [`Settings::parse`] names the line itself; without it, toml
/// writes the message, then the key the mistake is in, when it knows it, on a line of its own.
fn one_line(mut e: toml::de::Error) -> String {
    e.set_input(None);
    e.to_string().trim_end().replace('\n', ", ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(text: &str) -> Result<Settings, String> {
        Settings::parse(Path::new("/c/config.toml"), text)
    }

    #[test]
    fn the_file_is_where_subcheck_config_or_xdg_config_home_says_else_under_home() {
        let (home, x) = (Some(Path::new("/h")), Some(Path::new("/x")));
        let p = |s: &str| Ok(PathBuf::from(s));
        assert_eq!(
            config_path_from(Some(Path::new("/s/c.toml")), home, x, false),
            p("/s/c.toml")
        );
        assert_eq!(
            config_path_from(Some(Path::new("c.toml")), home, x, false),
            Err("SUBCHECK_CONFIG must be an absolute path".into())
        );
        assert_eq!(
            config_path_from(Some(Path::new("")), home, x, false),
            p("/x/subcheck/config.toml")
        );
        assert_eq!(
            config_path_from(None, home, x, true),
            p("/x/subcheck/config.toml")
        );
        for ignored in ["", "rel"] {
            assert_eq!(
                config_path_from(None, home, Some(Path::new(ignored)), false),
                p("/h/.config/subcheck/config.toml")
            );
        }
        assert_eq!(
            config_path_from(None, home, None, true),
            p("/h/Library/Application Support/subcheck/config.toml")
        );
        assert_eq!(
            config_path_from(None, None, None, false),
            Err("HOME is not set to an absolute path".into())
        );
        assert_eq!(
            config_path_from(None, Some(Path::new("h")), None, false),
            Err("HOME is not set to an absolute path".into())
        );
    }

    #[test]
    fn no_file_or_one_with_nothing_in_it_has_no_entries_and_no_default() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("config.toml");
        let s = Settings::read(&missing).unwrap();
        assert_eq!((s.path, s.default, s.entries.len()), (missing, None, 0));
        for text in ["", "# nothing yet\n", "[llm]\n"] {
            let s = at(text).unwrap();
            assert_eq!((s.default, s.entries.len()), (None, 0), "{text:?}");
        }
        assert!(
            Settings::read(dir.path())
                .unwrap_err()
                .starts_with("cannot read ")
        );
    }

    #[test]
    fn a_command_entry_reads_every_key_and_defaults_the_rest() {
        let s = at("default = \"mine\"\n[llm.mine]\ncommand = \"my-llm --fast\"\noutput = \"openai\"\njobs = 4\nchunk_lines = 200\ntimeout_minutes = 30\n").unwrap();
        assert_eq!(s.default.as_deref(), Some("mine"));
        assert_eq!(
            s.entries["mine"],
            Entry {
                kind: EntryKind::Command {
                    command: "my-llm --fast".into(),
                    output: Output::OpenAi
                },
                jobs: Some(4),
                chunk_lines: Some(200),
                timeout: Some(Duration::from_mins(30))
            }
        );
        assert_eq!(
            at("[llm.e]\ncommand = \"x\"\n").unwrap().entries["e"],
            Entry {
                kind: EntryKind::Command {
                    command: "x".into(),
                    output: Output::Text
                },
                jobs: None,
                chunk_lines: None,
                timeout: None
            }
        );
        for (name, output) in [
            ("text", Output::Text),
            ("openai", Output::OpenAi),
            ("claude", Output::Claude),
            ("codex", Output::Codex),
        ] {
            let s = at(&format!("[llm.e]\ncommand = \"x\"\noutput = \"{name}\"\n")).unwrap();
            let EntryKind::Command { output: got, .. } = s.entries["e"].kind else {
                panic!("{name}: not a command")
            };
            assert_eq!(got, output, "{name}");
        }
        // Names: letters, digits, - and _; `ollama` alone is an entry, `ollama:<model>` the preset.
        assert!(at("[llm.My_llm-2]\ncommand = \"x\"\n[llm.ollama]\ncommand = \"x\"\n").is_ok());
    }

    #[test]
    fn a_server_entry_reads_every_key_and_defaults_the_rest() {
        let s = at("[llm.vllm]\nurl = \"http://127.0.0.1:8000/v1/\"\nmodel = \"gemma4\"\napi_key_cmd = \"pass show x\"\nthinking = \"server\"\nshared_context = false\njobs = 4\nchunk_lines = 150\ntimeout_minutes = 30\n[llm.vllm.request]\ntemperature = 1.0\ntop_k = 64\n").unwrap();
        let request = serde_json::json!({"temperature": 1.0, "top_k": 64});
        assert_eq!(
            s.entries["vllm"],
            Entry {
                kind: EntryKind::Server(ServerEntry {
                    url: "http://127.0.0.1:8000/v1".into(),
                    model: Some("gemma4".into()),
                    key: KeySource::Command("pass show x".into()),
                    api: Api::OpenAi,
                    thinking: Thinking::Server,
                    request: request.as_object().unwrap().clone(),
                    shared_context: false,
                }),
                jobs: Some(4),
                chunk_lines: Some(150),
                timeout: Some(Duration::from_mins(30)),
            }
        );
        let s = at("[llm.or]\nurl = \"https://openrouter.ai/api/v1\"\napi_key_env = \"OPENROUTER_KEY\"\n[llm.bare]\nurl = \"http://h/v1\"\n").unwrap();
        let server = |url: &str, key| {
            EntryKind::Server(ServerEntry {
                url: url.into(),
                model: None,
                key,
                api: Api::OpenAi,
                thinking: Thinking::Off,
                request: serde_json::Map::new(),
                shared_context: true,
            })
        };
        assert_eq!(
            s.entries["or"].kind,
            server(
                "https://openrouter.ai/api/v1",
                KeySource::Env("OPENROUTER_KEY".into())
            )
        );
        assert_eq!(
            s.entries["bare"].kind,
            server("http://h/v1", KeySource::None)
        );
        let bare = &s.entries["bare"];
        assert_eq!(
            (bare.jobs, bare.chunk_lines, bare.timeout),
            (None, None, None)
        );
    }

    #[test]
    fn a_server_entry_refuses_what_it_cannot_use() {
        let p = "/c/config.toml: [llm.s]: ";
        for (body, said) in [
            (
                "url = \"http://h/v1\"\napi_key = \"sk-1\"\n",
                "api_key does not go in this file: name a variable with api_key_env, or a command that prints the key with api_key_cmd",
            ),
            (
                "url = \"http://h/v1\"\ncommand = \"x\"\n",
                "an entry has a url or a command, not both",
            ),
            ("jobs = 2\n", "an entry needs a url (a server) or a command"),
            ("command = \"\"\n", "command is empty"),
            ("command = \" \"\noutput = \"text\"\n", "command is empty"),
            (
                "command = \"x\"\nmodel = \"m\"\n",
                "model is for an entry with a url",
            ),
            (
                "command = \"x\"\napi_key_env = \"K\"\n",
                "api_key_env is for an entry with a url",
            ),
            (
                "command = \"x\"\nrequest = { top_k = 1 }\n",
                "request is for an entry with a url",
            ),
            (
                "command = \"x\"\nshared_context = false\n",
                "shared_context is for an entry with a url",
            ),
            (
                "url = \"http://h/v1\"\noutput = \"text\"\n",
                "output is for an entry with a command",
            ),
            (
                "url = \"ftp://h/v1\"\n",
                "url must start with http:// or https://",
            ),
            (
                "url = \"http://h/v1\"\napi_key_env = \"K\"\napi_key_cmd = \"x\"\n",
                "api_key_env and api_key_cmd both name a key: keep one",
            ),
            ("url = \"http://h/v1\"\nmodel = \"\"\n", "model is empty"),
            (
                "url = \"http://h/v1\"\napi_key_cmd = \" \"\n",
                "api_key_cmd is empty",
            ),
            (
                "url = \"http://h/v1\"\napi_key_env = \"sk-or-v1-0a1b\"\n",
                "api_key_env must name an environment variable (letters, digits and _), not hold the key",
            ),
            (
                "url = \"http://h/v1\"\napi_key_env = \"1KEY\"\n",
                "api_key_env must name an environment variable (letters, digits and _), not hold the key",
            ),
            (
                "url = \"http://h/v1\"\nrequest = { model = \"m\" }\n",
                "request cannot set model: subcheck sends it",
            ),
            (
                "url = \"http://h/v1\"\nrequest = { messages = [] }\n",
                "request cannot set messages: subcheck sends it",
            ),
            (
                "url = \"http://h/v1\"\nrequest = { stream = true }\n",
                "request cannot set stream: subcheck sends it",
            ),
        ] {
            assert_eq!(
                at(&format!("[llm.s]\n{body}")).unwrap_err(),
                format!("{p}{said}"),
                "{body:?}"
            );
        }
        let e = at("[llm.s]\nurl = \"http://h/v1\"\nthinking = \"on\"\n").unwrap_err();
        assert!(
            e.starts_with(p) && e.contains("on") && !e.contains('\n'),
            "{e}"
        );
    }

    #[test]
    fn every_mistake_is_one_line_naming_the_file_then_the_entry_or_the_line() {
        let err = |text: &str| at(text).unwrap_err();
        let has = |text: &str, start: &str, word: &str| {
            let e = err(text);
            assert!(
                e.starts_with(start) && e.contains(word) && !e.contains('\n'),
                "{text:?} gave {e:?}"
            );
        };
        has(
            "[llm.mine]\ncomand = \"x\"\n",
            "/c/config.toml: [llm.mine]: ",
            "comand",
        );
        has(
            "[llm.mine]\noutput = \"text\"\n",
            "/c/config.toml: [llm.mine]: ",
            "command",
        );
        has(
            "[llm.mine]\ncommand = \"x\"\noutput = \"json\"\n",
            "/c/config.toml: [llm.mine]: ",
            "json",
        );
        has(
            "[llm.mine]\ncommand = \"x\"\njobs = \"x\"\n",
            "/c/config.toml: [llm.mine]: ",
            "`jobs`",
        );
        has(
            "[llm.a.b]\ncommand = \"x\"\n",
            "/c/config.toml: [llm.a]: ",
            "`b`",
        );
        for text in [
            "[llm]\nmine = \"x\"\n",
            "[llm]\nmine = ['cmd', \"text\", 2, 400]\n",
            "[[llm.mine]]\ncommand = \"x\"\n",
        ] {
            assert_eq!(
                err(text),
                "/c/config.toml: [llm.mine]: an entry is a table: [llm.mine] then its keys",
                "{text:?}"
            );
        }
        // A mistake outside an entry: the line it is on, counted from the file's start.
        has("defualt = \"x\"\n", "/c/config.toml: line 1: ", "`defualt`");
        has("default = 2\n", "/c/config.toml: line 1: ", "`default`");
        has(
            "default = \"x\"\n\nllm = \"x\"\n",
            "/c/config.toml: line 3: ",
            "`llm`",
        );
        has("# settings\n[llm\n", "/c/config.toml: line 2: ", "");
        assert_eq!(
            err("[llm.mine]\ncommand = \"x\"\njobs = 0\n"),
            "/c/config.toml: [llm.mine]: jobs must be at least 1"
        );
        assert_eq!(
            err("[llm.mine]\ncommand = \"x\"\nchunk_lines = 0\n"),
            "/c/config.toml: [llm.mine]: chunk_lines must be at least 1"
        );
        for minutes in [0, 1441] {
            assert_eq!(
                err(&format!(
                    "[llm.mine]\ncommand = \"x\"\ntimeout_minutes = {minutes}\n"
                )),
                "/c/config.toml: [llm.mine]: timeout_minutes must be between 1 and 1440",
                "{minutes}"
            );
        }
        for minutes in ["-1", "1.5"] {
            has(
                &format!("[llm.mine]\ncommand = \"x\"\ntimeout_minutes = {minutes}\n"),
                "/c/config.toml: [llm.mine]: ",
                minutes,
            );
        }
        for name in ["my llm", "a.b", ""] {
            assert_eq!(
                err(&format!("[llm.\"{name}\"]\ncommand = \"x\"\n")),
                format!(
                    "/c/config.toml: [llm.{name:?}]: an entry's name is letters, digits, - and _"
                )
            );
        }
        for name in ["claude", "gpt"] {
            assert_eq!(
                err(&format!("[llm.{name}]\ncommand = \"x\"\n")),
                format!(
                    "/c/config.toml: [llm.{name}]: {name} is subcheck's own; name the entry something else"
                )
            );
        }
    }

    #[test]
    fn asr_absent_leaves_settings_asr_none() {
        for text in [
            "",
            "# empty\n",
            "default = \"claude\"\n[llm.m]\ncommand = \"x\"\n",
        ] {
            let s = at(text).unwrap();
            assert_eq!(s.asr, None, "{text:?}");
        }
    }

    #[test]
    fn asr_whisper_reads_every_key_and_defaults_the_rest() {
        let full = at(
            "[asr]\nenabled = false\nmodel = \"/models/ggml-small.en-q5_1.bin\"\n\
             vad_model = \"/models/ggml-silero-v6.2.0.bin\"\nthreads = 6\n\
             dtw_preset = \"Small.EN\"\nuse_gpu = true\ngpu_device = 1\nlead_ms = 120\n\
             min_match_percent = 85\nffmpeg = \"/opt/ffmpeg\"\n",
        )
        .unwrap();
        let asr = full.asr.expect("full [asr]");
        assert_eq!(
            asr,
            AsrSettings {
                enabled: false,
                backend: AsrBackend::Whisper(WhisperAsrEntry {
                    model: PathBuf::from("/models/ggml-small.en-q5_1.bin"),
                    vad_model: Some(PathBuf::from("/models/ggml-silero-v6.2.0.bin")),
                    threads: Some(6),
                    dtw_preset: Some("small.en".into()),
                    use_gpu: Some(true),
                    gpu_device: Some(1),
                }),
                lead_ms: Some(120),
                min_match_percent: Some(85),
                ffmpeg: Some(PathBuf::from("/opt/ffmpeg")),
            }
        );
        assert_eq!(
            asr.backend_label(),
            "whisper:ggml-small.en-q5_1+ggml-silero-v6.2.0"
        );
        let expected_place = PlaceConfig {
            lead_ms: 120,
            min_match_percent: 85,
            ..PlaceConfig::default()
        };
        assert_eq!(asr.place_config(), expected_place);

        let minimal = at("[asr]\nmodel = \"/models/ggml-small.en-q5_1.bin\"\n")
            .unwrap()
            .asr
            .expect("minimal [asr]");
        assert_eq!(
            minimal,
            AsrSettings {
                enabled: true,
                backend: AsrBackend::Whisper(WhisperAsrEntry {
                    model: PathBuf::from("/models/ggml-small.en-q5_1.bin"),
                    vad_model: None,
                    threads: None,
                    dtw_preset: None,
                    use_gpu: None,
                    gpu_device: None,
                }),
                lead_ms: None,
                min_match_percent: None,
                ffmpeg: None,
            }
        );
        assert_eq!(minimal.backend_label(), "whisper:ggml-small.en-q5_1");
        assert_eq!(minimal.place_config(), crate::asr::PlaceConfig::default());

        let gpu_off = at("[asr]\nmodel = \"/m.bin\"\nuse_gpu = false\n")
            .unwrap()
            .asr
            .expect("gpu_off [asr]");
        assert_eq!(
            gpu_off.backend,
            AsrBackend::Whisper(WhisperAsrEntry {
                model: PathBuf::from("/m.bin"),
                vad_model: None,
                threads: None,
                dtw_preset: None,
                use_gpu: Some(false),
                gpu_device: None,
            })
        );

        let device_zero = at("[asr]\nmodel = \"/m.bin\"\ngpu_device = 0\n")
            .unwrap()
            .asr
            .expect("device_zero [asr]");
        assert_eq!(
            device_zero.backend,
            AsrBackend::Whisper(WhisperAsrEntry {
                model: PathBuf::from("/m.bin"),
                vad_model: None,
                threads: None,
                dtw_preset: None,
                use_gpu: None,
                gpu_device: Some(0),
            })
        );

        for preset in KNOWN_DTW_PRESETS {
            assert!(
                at(&format!(
                    "[asr]\nmodel = \"/m.bin\"\ndtw_preset = \"{preset}\"\n"
                ))
                .is_ok(),
                "{preset}"
            );
        }
    }

    #[test]
    fn asr_command_reads_every_key_and_defaults_the_rest() {
        let with_vad_model =
            at("[asr]\ncommand = \"my-whisper --json\"\nvad_model = \"/models/silero.bin\"\n")
                .unwrap()
                .asr
                .unwrap();
        assert_eq!(
            with_vad_model,
            AsrSettings {
                enabled: true,
                backend: AsrBackend::Command(CommandAsrEntry {
                    command: "my-whisper --json".into(),
                    vad_model: Some(PathBuf::from("/models/silero.bin")),
                    vad_command: None,
                }),
                lead_ms: None,
                min_match_percent: None,
                ffmpeg: None,
            }
        );
        assert_eq!(
            with_vad_model.backend_label(),
            "cmd:my-whisper --json+silero"
        );

        let with_vad_cmd = at(
            "[asr]\nenabled = false\ncommand = \"my-whisper\"\nvad_command = \"my-vad\"\n\
             lead_ms = 0\nmin_match_percent = 100\n",
        )
        .unwrap()
        .asr
        .unwrap();
        assert_eq!(
            with_vad_cmd,
            AsrSettings {
                enabled: false,
                backend: AsrBackend::Command(CommandAsrEntry {
                    command: "my-whisper".into(),
                    vad_model: None,
                    vad_command: Some("my-vad".into()),
                }),
                lead_ms: Some(0),
                min_match_percent: Some(100),
                ffmpeg: None,
            }
        );
        assert_eq!(with_vad_cmd.backend_label(), "cmd:my-whisper+vad:my-vad");

        let bare = at("[asr]\ncommand = \"my-whisper\"\n")
            .unwrap()
            .asr
            .unwrap();
        assert_eq!(bare.backend_label(), "cmd:my-whisper");
    }

    #[test]
    fn asr_server_reads_every_key_and_defaults_the_rest() {
        let full = at("[asr]\nurl = \"http://127.0.0.1:8000/v1/\"\n\
             model = \"Systran/faster-whisper-small.en\"\n\
             api_key_cmd = \"pass show asr\"\nvad_command = \"my-vad\"\n\
             timeout_minutes = 15\n")
        .unwrap()
        .asr
        .unwrap();
        assert_eq!(
            full,
            AsrSettings {
                enabled: true,
                backend: AsrBackend::Server(ServerAsrEntry {
                    url: "http://127.0.0.1:8000/v1".into(),
                    model: "Systran/faster-whisper-small.en".into(),
                    key: KeySource::Command("pass show asr".into()),
                    vad_model: None,
                    vad_command: Some("my-vad".into()),
                    timeout: Some(Duration::from_mins(15)),
                }),
                lead_ms: None,
                min_match_percent: None,
                ffmpeg: None,
            }
        );
        assert_eq!(
            full.backend_label(),
            "server:Systran/faster-whisper-small.en@http://127.0.0.1:8000/v1+vad:my-vad"
        );

        let with_env = at(
            "[asr]\nurl = \"https://api.example.com/v1\"\nmodel = \"whisper-1\"\n\
             api_key_env = \"ASR_KEY\"\nvad_model = \"/m/silero.bin\"\n",
        )
        .unwrap()
        .asr
        .unwrap();
        assert_eq!(
            with_env.backend,
            AsrBackend::Server(ServerAsrEntry {
                url: "https://api.example.com/v1".into(),
                model: "whisper-1".into(),
                key: KeySource::Env("ASR_KEY".into()),
                vad_model: Some(PathBuf::from("/m/silero.bin")),
                vad_command: None,
                timeout: None,
            })
        );
        assert_eq!(
            with_env.backend_label(),
            "server:whisper-1@https://api.example.com/v1+silero"
        );

        let bare = at("[asr]\nurl = \"http://127.0.0.1:8000/v1\"\nmodel = \"m\"\n")
            .unwrap()
            .asr
            .unwrap();
        assert_eq!(
            bare.backend,
            AsrBackend::Server(ServerAsrEntry {
                url: "http://127.0.0.1:8000/v1".into(),
                model: "m".into(),
                key: KeySource::None,
                vad_model: None,
                vad_command: None,
                timeout: None,
            })
        );
        assert_eq!(bare.backend_label(), "server:m@http://127.0.0.1:8000/v1");
    }

    #[test]
    fn an_asr_servers_label_leaves_out_what_its_url_may_hold_of_a_key() {
        let label = |url: &str| {
            let text = format!("[asr]\nurl = \"{url}\"\nmodel = \"m\"\n");
            let asr = Settings::parse(Path::new("/c/config.toml"), &text)
                .unwrap()
                .asr
                .unwrap();
            // The url the requests go to is the one written.
            let AsrBackend::Server(server) = &asr.backend else {
                panic!("not a server");
            };
            assert_eq!(server.url, url.trim_end_matches('/'));
            asr.backend_label()
        };
        for url in [
            "https://user:sk-secret@api.example.com/v1",
            "https://sk-secret@api.example.com/v1",
            "https://api.example.com/v1?key=sk-secret",
            "https://user:sk@secret@api.example.com/v1?key=sk-secret#sk-secret",
        ] {
            assert_eq!(label(url), "server:m@https://api.example.com/v1", "{url}");
        }
        assert_eq!(
            label("http://u:p@127.0.0.1:8000?k=v"),
            "server:m@http://127.0.0.1:8000"
        );
        // A url with nothing to leave out is labelled as it always was, an `@` in its path too.
        for url in [
            "http://127.0.0.1:8000/v1",
            "https://api.example.com",
            "http://[::1]:8000/v1",
            "https://api.example.com/users/a@b/v1",
        ] {
            assert_eq!(label(url), format!("server:m@{url}"), "{url}");
        }
    }

    #[test]
    fn asr_refuses_invalid_combinations_keys_and_values() {
        let p = "/c/config.toml: [asr]: ";
        let refuse = |body: &str| {
            let e = at(body).unwrap_err();
            assert!(e.starts_with(p) && !e.contains('\n'), "{body:?} gave {e:?}");
            e
        };

        // [asr] not a table
        for text in ["asr = \"x\"\n", "[[asr]]\nmodel = \"/m.bin\"\n"] {
            refuse(text);
        }

        // Unknown key
        let e = refuse("[asr]\nmodel = \"/m.bin\"\nmode = \"fast\"\n");
        assert!(e.contains("mode"), "{e}");

        // Plaintext api_key must never echo the secret
        for body in [
            "[asr]\nurl = \"http://h/v1\"\nmodel = \"m\"\napi_key = \"sk-secret\"\n",
            "[asr]\nmodel = \"/m.bin\"\napi_key = \"sk-secret\"\n",
            "[asr]\ncommand = \"x\"\napi_key = \"sk-secret\"\n",
        ] {
            let e = refuse(body);
            assert_eq!(
                e,
                format!(
                    "{p}api_key does not go in this file: name a variable with api_key_env, \
                     or a command that prints the key with api_key_cmd"
                )
            );
            assert!(!e.contains("sk-secret"), "{e}");
        }

        // Invalid api_key_env must never echo the value
        for bad in ["sk-123", "1KEY"] {
            let e = refuse(&format!(
                "[asr]\nurl = \"http://h/v1\"\nmodel = \"m\"\napi_key_env = \"{bad}\"\n"
            ));
            assert!(!e.contains(bad), "{e}");
        }

        // Invalid backend combinations & required/forbidden keys
        for body in [
            "[asr]\n",
            "[asr]\nenabled = true\n",
            "[asr]\nurl = \"http://h/v1\"\ncommand = \"x\"\n",
            "[asr]\ncommand = \"x\"\nmodel = \"/m.bin\"\n",
            "[asr]\nurl = \"http://h/v1\"\n",
            "[asr]\nurl = \"ftp://h/v1\"\nmodel = \"m\"\n",
            "[asr]\nmodel = \"/m.bin\"\nvad_model = \"/v.bin\"\nvad_command = \"v\"\n",
            "[asr]\nmodel = \"/m.bin\"\nvad_command = \"v\"\n",
            "[asr]\ncommand = \"x\"\nvad_model = \"/v.bin\"\nvad_command = \"v\"\n",
            "[asr]\nurl = \"http://h/v1\"\nmodel = \"m\"\napi_key_env = \"K\"\napi_key_cmd = \"x\"\n",
            // Server-only keys on whisper/command
            "[asr]\nmodel = \"/m.bin\"\napi_key_env = \"K\"\n",
            "[asr]\nmodel = \"/m.bin\"\napi_key_cmd = \"x\"\n",
            "[asr]\nmodel = \"/m.bin\"\ntimeout_minutes = 5\n",
            "[asr]\ncommand = \"x\"\napi_key_env = \"K\"\n",
            "[asr]\ncommand = \"x\"\napi_key_cmd = \"x\"\n",
            "[asr]\ncommand = \"x\"\ntimeout_minutes = 5\n",
            // Whisper-only keys on server/command
            "[asr]\nurl = \"http://h/v1\"\nmodel = \"m\"\ndtw_preset = \"small.en\"\n",
            "[asr]\nurl = \"http://h/v1\"\nmodel = \"m\"\nthreads = 4\n",
            "[asr]\nurl = \"http://h/v1\"\nmodel = \"m\"\nuse_gpu = true\n",
            "[asr]\nurl = \"http://h/v1\"\nmodel = \"m\"\ngpu_device = 0\n",
            "[asr]\ncommand = \"x\"\ndtw_preset = \"small.en\"\n",
            "[asr]\ncommand = \"x\"\nthreads = 4\n",
            "[asr]\ncommand = \"x\"\nuse_gpu = true\n",
            "[asr]\ncommand = \"x\"\ngpu_device = 0\n",
            // Out-of-range / invalid values
            "[asr]\nmodel = \"/m.bin\"\nthreads = 0\n",
            "[asr]\nmodel = \"/m.bin\"\ndtw_preset = \"bogus\"\n",
            "[asr]\nmodel = \"/m.bin\"\nuse_gpu = false\ngpu_device = 0\n",
            "[asr]\nmodel = \"/m.bin\"\ngpu_device = -1\n",
            "[asr]\nmodel = \"/m.bin\"\ngpu_device = 2147483648\n",
            "[asr]\nmodel = \"/m.bin\"\nlead_ms = -1\n",
            "[asr]\nmodel = \"/m.bin\"\nlead_ms = 501\n",
            "[asr]\nmodel = \"/m.bin\"\nmin_match_percent = 0\n",
            "[asr]\nmodel = \"/m.bin\"\nmin_match_percent = 101\n",
            "[asr]\nurl = \"http://h/v1\"\nmodel = \"m\"\ntimeout_minutes = 0\n",
            "[asr]\nurl = \"http://h/v1\"\nmodel = \"m\"\ntimeout_minutes = 1441\n",
            // Empty strings
            "[asr]\nmodel = \"\"\n",
            "[asr]\nmodel = \"   \"\n",
            "[asr]\nmodel = \"/m.bin\"\nvad_model = \"\"\n",
            "[asr]\ncommand = \"\"\n",
            "[asr]\ncommand = \"x\"\nvad_command = \" \"\n",
            "[asr]\nmodel = \"/m.bin\"\nffmpeg = \"\"\n",
        ] {
            refuse(body);
        }
    }
}
