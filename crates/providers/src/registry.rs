//! The set of providers, with user-added endpoints persisted in
//! `providers.json` (API keys stay in the OS keychain).

use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use anyhow::{Context as _, Result, bail};
use serde::{Deserialize, Serialize};

use crate::{
    ChatGptProvider, ClaudeProvider, CopilotProvider, DevProvider, OpenAiCompatibleProvider,
    Provider,
    openai::{clear_key, save_key},
};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EndpointConfig {
    pub id: String,
    pub name: String,
    /// The URL API paths hang off, e.g. `https://openrouter.ai/api/v1`.
    pub base_url: String,
    /// Serves the OpenAI Responses API (otherwise Chat Completions only).
    #[serde(default)]
    pub supports_responses: bool,
}

/// A well-known OpenAI-compatible service.
#[derive(Clone, Copy, Debug)]
pub struct Preset {
    pub name: &'static str,
    pub base_url: &'static str,
    pub supports_responses: bool,
}

pub const PRESETS: &[Preset] = &[
    Preset {
        name: "OpenRouter",
        base_url: "https://openrouter.ai/api/v1",
        supports_responses: false,
    },
    Preset {
        name: "OpenAI API",
        base_url: "https://api.openai.com/v1",
        supports_responses: true,
    },
    Preset {
        name: "Ollama",
        base_url: "http://localhost:11434/v1",
        supports_responses: false,
    },
];

#[derive(Default, Serialize, Deserialize)]
struct Config {
    #[serde(default)]
    endpoints: Vec<EndpointConfig>,
}

pub struct Registry {
    path: PathBuf,
    config: Config,
    providers: Vec<Arc<dyn Provider>>,
}

impl Registry {
    /// Loads user-added endpoints from `path`. With `ZEDPILOT_DEV_UPSTREAM`
    /// set, only the offline dev provider is available.
    pub fn load(path: &Path) -> Self {
        let config: Config = std::fs::read(path)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        let mut registry = Self {
            path: path.to_path_buf(),
            config,
            providers: Vec::new(),
        };
        registry.rebuild();
        registry
    }

    fn rebuild(&mut self) {
        if let Some(dev) = DevProvider::from_env() {
            self.providers = vec![Arc::new(dev)];
            return;
        }
        let mut providers: Vec<Arc<dyn Provider>> = vec![
            Arc::new(CopilotProvider),
            Arc::new(ClaudeProvider),
            Arc::new(ChatGptProvider),
        ];
        providers.extend(
            self.config
                .endpoints
                .iter()
                .map(|c| Arc::new(OpenAiCompatibleProvider::new(c.clone())) as Arc<dyn Provider>),
        );
        self.providers = providers;
    }

    pub fn providers(&self) -> &[Arc<dyn Provider>] {
        &self.providers
    }

    pub fn get(&self, id: &str) -> Option<Arc<dyn Provider>> {
        self.providers.iter().find(|p| p.id() == id).cloned()
    }

    pub fn endpoint(&self, id: &str) -> Option<&EndpointConfig> {
        self.config.endpoints.iter().find(|e| e.id == id)
    }

    /// Adds (or, when `id` is given, updates) an OpenAI-compatible endpoint.
    /// An empty `api_key` on update keeps the stored key.
    pub fn save_endpoint(
        &mut self,
        id: Option<&str>,
        name: &str,
        base_url: &str,
        api_key: &str,
        supports_responses: bool,
    ) -> Result<Arc<dyn Provider>> {
        let name = name.trim();
        let base_url = base_url.trim().trim_end_matches('/');
        if name.is_empty() {
            bail!("Enter a name");
        }
        if !(base_url.starts_with("http://") || base_url.starts_with("https://")) {
            bail!("The base URL must start with http:// or https://");
        }
        let id = match id {
            Some(id) => id.to_string(),
            None => new_id(name, |id| self.get(id).is_some()),
        };
        if !api_key.is_empty() || self.endpoint(&id).is_none() {
            save_key(&id, api_key.trim()).context("Could not store the API key")?;
        }
        let config = EndpointConfig {
            id: id.clone(),
            name: name.to_string(),
            base_url: base_url.to_string(),
            supports_responses,
        };
        match self.config.endpoints.iter_mut().find(|e| e.id == id) {
            Some(e) => *e = config,
            None => self.config.endpoints.push(config),
        }
        self.save()?;
        self.rebuild();
        self.get(&id).context("endpoint vanished")
    }

    pub fn remove_endpoint(&mut self, id: &str) -> Result<()> {
        self.config.endpoints.retain(|e| e.id != id);
        clear_key(id)?;
        self.save()?;
        self.rebuild();
        Ok(())
    }

    fn save(&self) -> Result<()> {
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = self.path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_vec_pretty(&self.config)?)?;
        std::fs::rename(&tmp, &self.path)?;
        Ok(())
    }
}

/// A readable, unused id derived from `name`.
fn new_id(name: &str, taken: impl Fn(&str) -> bool) -> String {
    let slug: String = name
        .to_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect::<String>()
        .split('-')
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    let slug = if slug.is_empty() {
        "endpoint".to_string()
    } else {
        slug
    };
    let builtin = [
        crate::CLAUDE_ID,
        crate::CHATGPT_ID,
        crate::COPILOT_ID,
        crate::DEV_ID,
    ];
    let free = |id: &str| !taken(id) && !builtin.contains(&id);
    if free(&slug) {
        return slug;
    }
    (2..)
        .map(|n| format!("{slug}-{n}"))
        .find(|id| free(id))
        .expect("unbounded")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn derives_ids() {
        assert_eq!(new_id("My OpenRouter!", |_| false), "my-openrouter");
        assert_eq!(new_id("Copilot", |_| false), "copilot-2");
        assert_eq!(new_id("x", |id| id == "x"), "x-2");
        assert_eq!(new_id("???", |_| false), "endpoint");
    }

    #[test]
    fn loads_endpoints() {
        let dir = std::env::temp_dir().join(format!("zedpilot-reg-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("providers.json");
        std::fs::write(
            &path,
            r#"{"endpoints":[{"id":"or","name":"OpenRouter","base_url":"https://openrouter.ai/api/v1"}]}"#,
        )
        .unwrap();
        let reg = Registry::load(&path);
        if std::env::var("ZEDPILOT_DEV_UPSTREAM").is_err() {
            assert_eq!(reg.providers().len(), 4);
            assert_eq!(reg.get("or").unwrap().name(), "OpenRouter");
            assert!(reg.get("or").unwrap().removable());
        }
        std::fs::remove_dir_all(dir).ok();
    }
}
