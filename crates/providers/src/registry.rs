//! The set of providers, with user-added endpoints persisted in
//! `providers.json` (API keys stay in the OS keychain).

use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use anyhow::{Context as _, Result, bail};
use serde::{Deserialize, Serialize};

use crate::{
    BedrockConfig, BedrockProvider, ChatGptProvider, ClaudeProvider, CopilotProvider, DevProvider,
    OpenAiCompatibleProvider, Provider,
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
    #[serde(default)]
    bedrock: Vec<BedrockConfig>,
}

pub struct Registry {
    path: PathBuf,
    config: Config,
    providers: Vec<Arc<dyn Provider>>,
}

impl Registry {
    /// Loads user-added endpoints from `path`. With `GIRARD_DEV_UPSTREAM`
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
        providers.extend(
            self.config
                .bedrock
                .iter()
                .map(|c| Arc::new(BedrockProvider::new(c.clone())) as Arc<dyn Provider>),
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

    pub fn bedrock(&self, id: &str) -> Option<&BedrockConfig> {
        self.config.bedrock.iter().find(|b| b.id == id)
    }

    /// Adds (or, when `id` is given, updates) a Bedrock connection: one AWS
    /// profile in one region. Nothing secret is stored — the AWS CLI owns the
    /// credentials the profile resolves to.
    pub fn save_bedrock(
        &mut self,
        id: Option<&str>,
        name: &str,
        profile: &str,
        region: &str,
    ) -> Result<Arc<dyn Provider>> {
        let name = name.trim();
        let profile = profile.trim();
        let region = region.trim();
        if name.is_empty() {
            bail!("Enter a name");
        }
        if profile.is_empty() {
            bail!("Enter the AWS profile to connect with");
        }
        if region.is_empty() {
            bail!("Enter the AWS region, e.g. us-east-1");
        }
        let id = match id {
            Some(id) => id.to_string(),
            None => new_id(name, |id| self.get(id).is_some()),
        };
        let config = BedrockConfig {
            id: id.clone(),
            name: name.to_string(),
            profile: profile.to_string(),
            region: region.to_string(),
        };
        match self.config.bedrock.iter_mut().find(|b| b.id == id) {
            Some(b) => *b = config,
            None => self.config.bedrock.push(config),
        }
        self.save()?;
        self.rebuild();
        self.get(&id).context("Bedrock connection vanished")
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

    /// Removes a user-added provider: an endpoint (with its stored API key)
    /// or a Bedrock connection.
    pub fn remove_provider(&mut self, id: &str) -> Result<()> {
        if self.endpoint(id).is_some() {
            clear_key(id)?;
        }
        self.config.endpoints.retain(|e| e.id != id);
        self.config.bedrock.retain(|b| b.id != id);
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
        let dir = std::env::temp_dir().join(format!("girard-reg-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("providers.json");
        std::fs::write(
            &path,
            r#"{"endpoints":[{"id":"or","name":"OpenRouter","base_url":"https://openrouter.ai/api/v1"}]}"#,
        )
        .unwrap();
        let reg = Registry::load(&path);
        if std::env::var("GIRARD_DEV_UPSTREAM").is_err() {
            assert_eq!(reg.providers().len(), 4);
            assert_eq!(reg.get("or").unwrap().name(), "OpenRouter");
            assert!(reg.get("or").unwrap().removable());
        }
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn saves_and_removes_bedrock_connections() {
        if std::env::var("GIRARD_DEV_UPSTREAM").is_ok() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("girard-reg-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("providers.json");
        let mut reg = Registry::load(&path);
        let provider = reg
            .save_bedrock(None, "Bedrock", "cline", "us-east-1")
            .unwrap();
        let id = provider.id().to_string();
        assert_eq!(provider.kind(), agent_core::ProviderKind::Bedrock);
        assert!(provider.removable());
        assert_eq!(reg.bedrock(&id).unwrap().profile, "cline");
        // Reloading sees what was written, and nothing secret is stored.
        let written = std::fs::read_to_string(&path).unwrap();
        assert!(written.contains("us-east-1"));
        assert_eq!(
            Registry::load(&path).bedrock(&id).unwrap().region,
            "us-east-1"
        );

        reg.save_bedrock(Some(&id), "Bedrock", "cline", "eu-west-1")
            .unwrap();
        assert_eq!(reg.bedrock(&id).unwrap().region, "eu-west-1");
        assert_eq!(reg.config.bedrock.len(), 1);

        reg.remove_provider(&id).unwrap();
        assert!(reg.get(&id).is_none());
        assert!(Registry::load(&path).bedrock(&id).is_none());
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn rejects_incomplete_bedrock_connections() {
        if std::env::var("GIRARD_DEV_UPSTREAM").is_ok() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("girard-reg-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut reg = Registry::load(&dir.join("providers.json"));
        assert!(reg.save_bedrock(None, "", "cline", "us-east-1").is_err());
        assert!(reg.save_bedrock(None, "Bedrock", " ", "us-east-1").is_err());
        assert!(reg.save_bedrock(None, "Bedrock", "cline", "").is_err());
        std::fs::remove_dir_all(dir).ok();
    }
}
