//! The person's settings as the library takes them: what a computer reads from `config.toml`.

pub mod merge;

use std::path::PathBuf;

use serde_json::Map;
use subcheck_core::llm::Key;
use subcheck_core::settings::{self, Api, Entry, EntryKind, KeySource, ServerEntry, Thinking};

use crate::msg::{Access, Llm, Palette, Service, Services, Settings};

/// The first model of each service to be tried: Claude's, since the others name theirs.
pub const CLAUDE_MODEL: &str = "claude-opus-5-6";

impl Default for Settings {
    fn default() -> Settings {
        Settings {
            services: Services::default(),
            chosen: Llm::default(),
            langs: "eng".into(),
            jobs: None,
            lines: None,
            palette: Palette::default(),
        }
    }
}

impl Default for Services {
    fn default() -> Services {
        Services {
            claude: Access {
                model: CLAUDE_MODEL.into(),
                ..Access::default()
            },
            openai: Access::default(),
            openrouter: Access::default(),
            ollama: Access::default(),
            other: Access::default(),
        }
    }
}

impl Services {
    pub fn get(&self, which: Llm) -> &Access {
        match which {
            Llm::Claude => &self.claude,
            Llm::OpenAi => &self.openai,
            Llm::OpenRouter => &self.openrouter,
            Llm::Ollama => &self.ollama,
            Llm::Other => &self.other,
        }
    }

    pub fn get_mut(&mut self, which: Llm) -> &mut Access {
        match which {
            Llm::Claude => &mut self.claude,
            Llm::OpenAi => &mut self.openai,
            Llm::OpenRouter => &mut self.openrouter,
            Llm::Ollama => &mut self.ollama,
            Llm::Other => &mut self.other,
        }
    }
}

impl Llm {
    pub const ALL: [Llm; 5] = [
        Llm::Claude,
        Llm::OpenAi,
        Llm::OpenRouter,
        Llm::Ollama,
        Llm::Other,
    ];

    pub fn words(self) -> &'static str {
        match self {
            Llm::Claude => "Claude",
            Llm::OpenAi => "OpenAI",
            Llm::OpenRouter => "OpenRouter",
            Llm::Ollama => "Ollama on this computer",
            Llm::Other => "Another server",
        }
    }

    /// Its entry's name, which a run's record starts with.
    fn name(self) -> &'static str {
        match self {
            Llm::Claude => "anthropic",
            Llm::OpenAi => "openai",
            Llm::OpenRouter => "openrouter",
            Llm::Ollama => "ollama",
            Llm::Other => "server",
        }
    }

    /// Whether it answers nobody without a key.
    pub fn needs_key(self) -> bool {
        matches!(self, Llm::Claude | Llm::OpenAi | Llm::OpenRouter)
    }
}

impl Palette {
    pub const ALL: [Palette; 5] = [
        Palette::Default,
        Palette::Deuteran,
        Palette::Protan,
        Palette::Tritan,
        Palette::Monochrome,
    ];

    /// Its name in the kept settings and in the style sheet, which never changes.
    pub fn key(self) -> &'static str {
        match self {
            Palette::Default => "default",
            Palette::Deuteran => "deuteran",
            Palette::Protan => "protan",
            Palette::Tritan => "tritan",
            Palette::Monochrome => "monochrome",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Palette::Default => "Default",
            Palette::Deuteran => "Deuteranomaly/deuteranopia",
            Palette::Protan => "Protanomaly/protanopia",
            Palette::Tritan => "Tritanomaly/tritanopia",
            Palette::Monochrome => "Little or no color vision",
        }
    }
}

impl From<Palette> for &'static str {
    fn from(palette: Palette) -> &'static str {
        palette.key()
    }
}

/// A key that no palette has is the default's: refused, it would take the rest of the kept
/// settings with it, the API keys among them.
impl From<String> for Palette {
    fn from(key: String) -> Palette {
        let named = Palette::ALL.into_iter().find(|p| p.key() == key);
        named.unwrap_or_default()
    }
}

impl Settings {
    pub fn service(&self) -> Service {
        Service {
            which: self.chosen,
            access: self.services.get(self.chosen).clone(),
        }
    }

    /// The languages to check, each by its code.
    pub fn languages(&self) -> Vec<String> {
        self.langs
            .split(|c: char| c == ',' || c.is_whitespace())
            .filter(|code| !code.is_empty())
            .map(str::to_lowercase)
            .collect()
    }

    /// Why no request could carry the key of the chosen service, in words without the key.
    pub fn key_fault(&self) -> Option<String> {
        let key = self.services.get(self.chosen).key.trim();
        if key.is_empty() {
            return None;
        }
        Key::new(key).err()
    }

    /// What is still to be set before a scan, if anything is.
    pub fn missing(&self) -> Option<&'static str> {
        let access = self.services.get(self.chosen);
        let no_key = self.chosen.needs_key() && access.key.trim().is_empty();
        if no_key || self.key_fault().is_some() {
            Some("an API key")
        } else if self.chosen == Llm::Other && access.url.trim().is_empty() {
            Some("the server's address")
        } else if self.chosen != Llm::Other && access.model.trim().is_empty() {
            Some("a model")
        } else {
            None
        }
    }

    /// What `scan` takes to name the LLM.
    pub fn llm(&self) -> String {
        match self.chosen {
            Llm::Ollama => format!("ollama:{}", self.services.ollama.model.trim()),
            chosen => chosen.name().to_string(),
        }
    }

    /// The settings the library reads: an entry for each service that has what it needs, so that a
    /// file is checked again with the one that checked it.
    pub fn core(&self) -> settings::Settings {
        let entries = Llm::ALL
            .into_iter()
            .filter_map(|which| {
                let access = self.services.get(which).clone();
                let service = Service { which, access };
                let entry = Entry {
                    jobs: self.jobs,
                    chunk_lines: self.lines,
                    ..entry(&service).ok().flatten()?
                };
                Some((which.name().to_string(), entry))
            })
            .collect();
        settings::Settings {
            path: PathBuf::from("this page's settings"),
            default: Some(self.llm()),
            entries,
            asr: None,
        }
    }
}

/// The settings with `service` alone, to ask it what models it has; an error when it cannot be
/// asked as it is.
pub fn alone(service: &Service) -> Result<ServerEntry, String> {
    let mut service = service.clone();
    if service.which == Llm::Ollama {
        service.which = Llm::Other;
        service.access.url = "http://localhost:11434/v1".into();
    }
    match entry(&service)? {
        Some(Entry {
            kind: EntryKind::Server(server),
            ..
        }) => Ok(server),
        _ => Err("it has no address yet".into()),
    }
}

/// `service` as an entry of the settings file would have it; `None` for one with no address, and
/// for Ollama, which the library knows by itself.
fn entry(service: &Service) -> Result<Option<Entry>, String> {
    let access = &service.access;
    let url = match service.which {
        Llm::Claude => "https://api.anthropic.com/v1",
        Llm::OpenAi => "https://api.openai.com/v1",
        Llm::OpenRouter => "https://openrouter.ai/api/v1",
        Llm::Ollama => return Ok(None),
        Llm::Other => access.url.trim().trim_end_matches('/'),
    };
    if url.is_empty() {
        return Ok(None);
    }
    let key = match access.key.trim() {
        "" => KeySource::None,
        key => KeySource::Held(Key::new(key)?),
    };
    let api = if service.which == Llm::Claude {
        Api::Anthropic
    } else {
        Api::OpenAi
    };
    let model = access.model.trim();
    Ok(Some(Entry {
        kind: EntryKind::Server(ServerEntry {
            url: url.to_string(),
            model: (!model.is_empty()).then(|| model.to_string()),
            key,
            api,
            // A service refuses the field that turns thinking off, and a server of one's own is
            // left as it was started.
            thinking: Thinking::Server,
            request: Map::new(),
            shared_context: service.which == Llm::Other,
        }),
        jobs: None,
        chunk_lines: None,
        timeout: None,
    }))
}

#[cfg(test)]
mod tests {
    use subcheck_core::llm::Backend;

    use super::*;

    fn with(which: Llm, key: &str, model: &str) -> Settings {
        let mut settings = Settings {
            chosen: which,
            ..Settings::default()
        };
        *settings.services.get_mut(which) = Access {
            key: key.into(),
            model: model.into(),
            url: String::new(),
        };
        settings
    }

    #[test]
    fn each_service_is_a_backend_the_library_finds_by_name_and_by_its_record() {
        for (which, model) in [
            (Llm::Claude, CLAUDE_MODEL),
            (Llm::OpenAi, "m"),
            (Llm::OpenRouter, "a/m"),
            (Llm::Ollama, "m:8b"),
        ] {
            let settings = with(which, "sk-1", model);
            assert_eq!(settings.missing(), None);
            let core = settings.core();
            let backend = Backend::named(&settings.llm(), &core).unwrap();
            assert!(backend.label.contains(model), "{}", backend.label);
            let again = Backend::from_label(&backend.label, &core).unwrap();
            assert_eq!(again.label, backend.label);
        }
    }

    #[test]
    fn what_is_missing_is_said() {
        assert_eq!(Settings::default().missing(), Some("an API key"));
        assert_eq!(with(Llm::OpenAi, "k", " ").missing(), Some("a model"));
        assert_eq!(with(Llm::Ollama, "", "").missing(), Some("a model"));
        // A key that no request can carry is none.
        for key in ["sk made up", "sk-madé-up"] {
            assert_eq!(with(Llm::Claude, key, "m").missing(), Some("an API key"));
        }
        assert_eq!(with(Llm::Claude, " sk-1 ", "m").missing(), None);
        let other = with(Llm::Other, "", "");
        assert_eq!(other.missing(), Some("the server's address"));
        assert!(!other.core().entries.contains_key("server"));
    }

    #[test]
    fn languages_are_split_however_they_are_written() {
        let settings = Settings {
            langs: " eng, JPN  und".into(),
            ..Settings::default()
        };
        assert_eq!(settings.languages(), ["eng", "jpn", "und"]);
    }

    #[test]
    fn settings_from_an_older_page_still_read() {
        let old: Settings = serde_json::from_str(r#"{"langs": "jpn"}"#).unwrap();
        assert_eq!(old.langs, "jpn");
        assert_eq!(old.services.claude.model, CLAUDE_MODEL);
        assert_eq!(old.palette, Palette::Default);
    }

    #[test]
    fn a_palette_this_page_does_not_know_is_the_default_one() {
        let kept =
            r#"{"services": {"claude": {"key": "sk-1"}}, "langs": "jpn", "palette": "sepia"}"#;
        let settings: Settings = serde_json::from_str(kept).unwrap();
        assert_eq!(settings.palette, Palette::Default);
        assert_eq!(settings.services.claude.key, "sk-1");
        assert_eq!(settings.langs, "jpn");
    }

    #[test]
    fn a_palette_is_kept_by_its_key() {
        for palette in Palette::ALL {
            let settings = Settings {
                palette,
                ..Settings::default()
            };
            let kept = serde_json::to_value(&settings).unwrap();
            assert_eq!(kept["palette"], palette.key());
            assert_eq!(serde_json::from_value::<Settings>(kept).unwrap(), settings);
        }
    }
}
