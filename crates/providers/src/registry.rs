//! The set of providers, with user-added endpoints persisted in
//! `providers.json` (API keys stay in the OS keychain).

use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use anyhow::{Context as _, Result, bail};
use serde::{Deserialize, Serialize};

use crate::{
    AnthropicProvider, BedrockConfig, BedrockProvider, ChatGptProvider, ClaudeProvider,
    CopilotProvider, DevProvider, GrokProvider, OllamaProvider, OpenAiCompatibleProvider, Provider,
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
    // Anthropic's own API, which speaks Messages: Claude models per token,
    // for every harness through the gateway and for Girard's harness.
    Preset {
        name: "Anthropic API",
        base_url: crate::ANTHROPIC_API_BASE,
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
    /// Why `path` couldn't be read; it is then never saved over.
    load_error: Option<String>,
    providers: Vec<Arc<dyn Provider>>,
}

impl Registry {
    /// Loads user-added endpoints from `path`. With `GIRARD_DEV_UPSTREAM`
    /// set, only the offline dev provider is available.
    pub fn load(path: &Path) -> Self {
        let (config, load_error) = match read_config(path) {
            Ok(config) => (config, None),
            Err(error) => (Config::default(), Some(error)),
        };
        let mut registry = Self {
            path: path.to_path_buf(),
            config,
            load_error,
            providers: Vec::new(),
        };
        registry.free_builtin_ids();
        registry.rebuild();
        registry
    }

    /// Renames user-added providers whose id is now a built-in one's: the
    /// endpoint the old Ollama preset made is `ollama`, the built-in Ollama
    /// provider's id. Its API key moves with it.
    fn free_builtin_ids(&mut self) {
        let clashing: Vec<(String, String)> = self
            .config
            .endpoints
            .iter()
            .map(|e| (e.id.clone(), e.name.clone()))
            .chain(
                self.config
                    .bedrock
                    .iter()
                    .map(|b| (b.id.clone(), b.name.clone())),
            )
            .filter(|(id, _)| BUILTIN_IDS.contains(&id.as_str()))
            .collect();
        if clashing.is_empty() {
            return;
        }
        for (old, name) in clashing {
            let taken = |id: &str| {
                self.config.endpoints.iter().any(|e| e.id == id)
                    || self.config.bedrock.iter().any(|b| b.id == id)
            };
            let new = new_id(&name, taken);
            tracing::info!("renaming provider {old} to {new}: {old} is built in now");
            if let Some(e) = self.config.endpoints.iter_mut().find(|e| e.id == old) {
                e.id = new.clone();
                match crate::openai::load_key(&old) {
                    Ok(Some(key)) => {
                        if let Err(error) = save_key(&new, &key).and_then(|()| clear_key(&old)) {
                            tracing::warn!("moving {old}'s API key: {error:#}");
                        }
                    }
                    Ok(None) => {}
                    Err(error) => tracing::warn!("reading {old}'s API key: {error:#}"),
                }
            } else if let Some(b) = self.config.bedrock.iter_mut().find(|b| b.id == old) {
                b.id = new;
            }
        }
        if self.load_error.is_none()
            && let Err(error) = self.save()
        {
            tracing::warn!("saving renamed providers: {error:#}");
        }
    }

    /// Why the file couldn't be read, if it couldn't. Until it is fixed and
    /// Girard restarts, every change fails rather than save over it.
    pub fn load_error(&self) -> Option<&str> {
        self.load_error.as_deref()
    }

    fn writable(&self) -> Result<()> {
        match &self.load_error {
            Some(error) => bail!("{error}"),
            None => Ok(()),
        }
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
            Arc::new(GrokProvider),
            Arc::new(OllamaProvider::new(&self.ollama_host())),
        ];
        providers.extend(self.config.endpoints.iter().map(|c| -> Arc<dyn Provider> {
            if crate::is_anthropic(&c.base_url) {
                Arc::new(AnthropicProvider::new(c.clone()))
            } else {
                Arc::new(OpenAiCompatibleProvider::new(c.clone()))
            }
        }));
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

    /// The Ollama server Girard uses: `OLLAMA_HOST`, as Ollama's own CLI
    /// reads it, else this computer's.
    pub fn ollama_host(&self) -> String {
        crate::ollama::resolve_host(None)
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
        self.writable()?;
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
        self.writable()?;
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
        self.writable()?;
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
        use std::io::Write as _;
        let dir = self
            .path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        std::fs::create_dir_all(dir)?;
        // A temporary file of its own, then an atomic replace.
        let mut tmp = tempfile::Builder::new()
            .prefix(".providers.json.")
            .suffix(".tmp")
            .tempfile_in(dir)?;
        tmp.write_all(&serde_json::to_vec_pretty(&self.config)?)?;
        tmp.persist(&self.path)?;
        Ok(())
    }
}

/// The config at `path`; the default when it is missing. One that can't be
/// read is logged, kept as `<name>.bad`, and gives what to tell the user.
fn read_config(path: &Path) -> std::result::Result<Config, String> {
    let read = match std::fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(|e| e.to_string()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Config::default()),
        Err(e) => Err(e.to_string()),
    };
    read.map_err(|error| {
        tracing::warn!("reading {}: {error}", path.display());
        let mut bad = path.as_os_str().to_owned();
        bad.push(".bad");
        let bad = PathBuf::from(bad);
        let copy = match std::fs::copy(path, &bad) {
            Ok(_) => format!(" A copy is in {}.", bad.display()),
            Err(e) => {
                tracing::warn!("copying {} to {}: {e}", path.display(), bad.display());
                String::new()
            }
        };
        format!(
            "Couldn't read {}: {error}.{copy} Girard won't change this file until you fix or \
             remove it and restart.",
            path.display()
        )
    })
}

/// The built-in providers' ids, which user-added ones can't take.
const BUILTIN_IDS: [&str; 6] = [
    crate::CLAUDE_ID,
    crate::CHATGPT_ID,
    crate::COPILOT_ID,
    crate::GROK_ID,
    crate::DEV_ID,
    crate::OLLAMA_ID,
];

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
    let free = |id: &str| !taken(id) && !BUILTIN_IDS.contains(&id);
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
            assert_eq!(reg.providers().len(), 6);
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

    /// The old Ollama preset saved an endpoint as `ollama`, now the
    /// built-in Ollama's id: it is renamed, once, and both are listed.
    #[test]
    fn renames_an_endpoint_that_holds_a_builtin_id() {
        if std::env::var("GIRARD_DEV_UPSTREAM").is_ok() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("providers.json");
        std::fs::write(
            &path,
            r#"{"endpoints":[{"id":"ollama","name":"Ollama","base_url":"http://localhost:11434/v1"}]}"#,
        )
        .unwrap();
        let reg = Registry::load(&path);
        let ids: Vec<&str> = reg.providers().iter().map(|p| p.id()).collect();
        assert_eq!(ids.iter().filter(|id| **id == crate::OLLAMA_ID).count(), 1);
        assert!(ids.contains(&"ollama-2"), "{ids:?}");
        assert_eq!(reg.get("ollama-2").unwrap().name(), "Ollama");
        assert_eq!(
            reg.get(crate::OLLAMA_ID).unwrap().kind(),
            agent_core::ProviderKind::Ollama
        );
        // Saved, so it happens once.
        let saved = std::fs::read_to_string(&path).unwrap();
        assert!(saved.contains("ollama-2"), "{saved}");
        assert!(Registry::load(&path).endpoint("ollama-2").is_some());
    }

    #[test]
    fn an_unreadable_file_is_kept_and_never_saved_over() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("providers.json");
        let bad = br#"{"endpoints":[{"id":"or","name":"OpenRouter"}]}"#;
        std::fs::write(&path, bad).unwrap();
        let mut reg = Registry::load(&path);
        let error = reg.load_error().unwrap().to_string();
        assert!(error.contains("providers.json.bad"), "{error}");
        assert_eq!(
            std::fs::read(dir.path().join("providers.json.bad")).unwrap(),
            bad
        );
        assert!(
            reg.save_bedrock(None, "Bedrock", "cline", "us-east-1")
                .is_err()
        );
        assert!(reg.remove_provider("or").is_err());
        assert!(reg.bedrock("bedrock").is_none());
        assert_eq!(std::fs::read(&path).unwrap(), bad);
        // A missing file is no error.
        assert!(
            Registry::load(&dir.path().join("none.json"))
                .load_error()
                .is_none()
        );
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
