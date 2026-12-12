//! What Codex is told about models it doesn't know, such as Claude behind
//! Girard's gateway.
//!
//! Without metadata for a model Codex falls back to a generic one, which has
//! no `apply_patch` tool and a context window of 272K tokens whatever the
//! model's is. A `model_catalog_json` describes the models instead. It
//! *replaces* the catalog bundled with Codex, which OpenAI's own models need,
//! so only sessions on other models get one (see [`describes`]).

use std::{
    collections::HashSet,
    hash::{DefaultHasher, Hash as _, Hasher as _},
    path::{Path, PathBuf},
};

use agent_core::{Binding, ModelInfo, SpawnRequest, models::claude_family};
use anyhow::Result;
use serde_json::{Value, json};

/// The prompt Codex gives models it doesn't know, which a catalog has to
/// spell out (see `assets/NOTICE`).
const PROMPT: &str = include_str!("../assets/codex_prompt.md");

/// The context window Codex assumes for models it doesn't know.
const UNKNOWN_CONTEXT: u64 = 272_000;
/// The smallest window of the Claude models still served.
const CLAUDE_CONTEXT: u64 = 200_000;

/// The models a Codex process was told about.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Catalog {
    pub path: PathBuf,
    models: HashSet<String>,
}

/// Whether Girard describes the model `id` to Codex, rather than Codex
/// knowing it: any but OpenAI's hosted `gpt-…` and `codex-…` models. The
/// open-weight gpt-oss isn't in Codex's catalog.
fn describes(id: &str) -> bool {
    let name = id.rsplit('/').next().unwrap_or(id).to_ascii_lowercase();
    name.starts_with("gpt-oss") || !(name.starts_with("gpt-") || name.starts_with("codex-"))
}

/// Writes the catalog for `req`'s process. `None` when its model is one Codex
/// knows or nothing can be written: Codex then uses its own metadata.
pub(super) fn write(req: &SpawnRequest) -> Option<Catalog> {
    let models = described_models(req)?;
    match write_file(&req.runtime_dir, &models) {
        Ok(path) => Some(Catalog {
            path,
            models: models.into_iter().map(|m| m.id).collect(),
        }),
        Err(e) => {
            tracing::warn!("Codex gets no metadata for its model: {e:#}");
            None
        }
    }
}

/// Whether a process started with `catalog` behind `binding` can switch to
/// `model` in place: it reads its catalog only as it starts.
pub(super) fn switches_to(binding: &Binding, catalog: Option<&Catalog>, model: &str) -> bool {
    match (binding, catalog) {
        (Binding::Endpoint { .. }, Some(catalog)) => catalog.models.contains(model),
        (Binding::Endpoint { .. }, None) => !describes(model),
        _ => true,
    }
}

/// The session's model and the provider's others to describe, or `None` when
/// the session's isn't one of them.
fn described_models(req: &SpawnRequest) -> Option<Vec<ModelInfo>> {
    if !matches!(req.binding, Binding::Endpoint { .. }) {
        return None;
    }
    let model = req.model.as_ref().filter(|m| describes(m))?;
    let mut models: Vec<ModelInfo> = req
        .models
        .iter()
        .filter(|m| describes(&m.id))
        .cloned()
        .collect();
    if !models.iter().any(|m| &m.id == model) {
        models.push(ModelInfo::new(model, model));
    }
    Some(models)
}

/// Writes the catalog of `models` to `dir`, named for its content, so
/// sessions on the same models share the file.
fn write_file(dir: &Path, models: &[ModelInfo]) -> Result<PathBuf> {
    let body = json!({"models": models.iter().map(entry).collect::<Vec<_>>()});
    let mut hasher = DefaultHasher::new();
    body.to_string().hash(&mut hasher);
    let path = dir.join(format!("codex-models-{:016x}.json", hasher.finish()));
    if !path.exists() {
        // Renamed into place: another session may be about to read it.
        let written = agent_core::write_private_file(dir, "codex-models-new", &body)?;
        std::fs::rename(written, &path)?;
    }
    Ok(path)
}

/// `model` as Codex's catalog lists models. The values are those Codex falls
/// back to (`model_info_from_slug` in its `models-manager`) but for what the
/// provider says of the model and `apply_patch`.
fn entry(model: &ModelInfo) -> Value {
    let unknown = match claude_family(&model.id) {
        Some(_) => CLAUDE_CONTEXT,
        None => UNKNOWN_CONTEXT,
    };
    let context = model.context_window.unwrap_or(unknown);
    // No `default_reasoning_level`: Codex would send it on its own, also for
    // a model that turned out to refuse an effort. Girard sends the default
    // with each turn.
    let levels: Vec<Value> = model
        .effort
        .iter()
        .flat_map(|e| &e.levels)
        .map(|l| json!({"effort": l.id, "description": l.description}))
        .collect();
    json!({
        "slug": model.id,
        "display_name": model.display_name(),
        "description": null,
        "supported_reasoning_levels": levels,
        "shell_type": "unified_exec",
        "visibility": "none",
        "supported_in_api": true,
        "priority": 99,
        "base_instructions": PROMPT,
        "include_apps_usage_instructions": false,
        "default_reasoning_summary": "auto",
        "support_verbosity": false,
        "default_verbosity": null,
        "apply_patch_tool_type": "freeform",
        "truncation_policy": {"mode": "bytes", "limit": 10_000},
        "context_window": context,
        "max_context_window": context,
        "experimental_supported_tools": [],
    })
}

#[cfg(test)]
mod tests {
    use agent_core::{EffortCapabilities, WireApi};

    use super::*;

    fn gateway() -> Binding {
        Binding::Endpoint {
            base_url: "http://127.0.0.1:1/p/copilot/v1".into(),
            api_key: "key".into(),
            wire: WireApi::Responses,
            small_model: None,
            provider_name: "GitHub Copilot".into(),
            gateway: true,
        }
    }

    /// A folder of the test's own, removed when it ends.
    struct Dir(PathBuf);

    impl Dir {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("girard-{name}-{}", std::process::id()));
            std::fs::remove_dir_all(&dir).ok();
            Self(dir)
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            std::fs::remove_dir_all(&self.0).ok();
        }
    }

    fn request(dir: &Dir, binding: Binding, model: Option<&str>) -> SpawnRequest {
        let mut sonnet = ModelInfo::new("claude-sonnet-4.5", "Claude Sonnet 4.5");
        sonnet.context_window = Some(128_000);
        sonnet.effort = Some(EffortCapabilities::new(&["low", "high"], Some("low")));
        SpawnRequest {
            effort: None,
            default_effort: None,
            cwd: PathBuf::from("."),
            model: model.map(str::to_string),
            mode: String::new(),
            resume: None,
            binding,
            runtime_dir: dir.0.clone(),
            env: Vec::new(),
            tags: Vec::new(),
            mcp_servers: Vec::new(),
            read_dirs: Vec::new(),
            container: None,
            auto_by_girard: false,
            state_dir: std::env::temp_dir(),
            models: vec![
                sonnet,
                ModelInfo::new("claude-haiku-4.5", "Claude Haiku 4.5"),
                ModelInfo::new("gemini-3-pro", "Gemini 3 Pro"),
                ModelInfo::new("gpt-6-sol", "GPT-6-Sol"),
            ],
        }
    }

    #[test]
    fn only_models_codex_does_not_know_are_described() {
        for id in [
            "claude-haiku-4.5",
            "anthropic/claude-sonnet-5",
            "gemini-3-pro",
            "gpt-oss:20b",
            "openai/gpt-oss-120b",
            "qwen3-coder",
        ] {
            assert!(describes(id), "{id}");
        }
        for id in ["gpt-6-sol", "gpt-5.5", "openai/gpt-6-sol", "codex-mini"] {
            assert!(!describes(id), "{id}");
        }
    }

    #[test]
    fn the_catalog_says_what_the_provider_does() {
        let dir = Dir::new("catalog");
        let catalog = write(&request(&dir, gateway(), Some("claude-haiku-4.5"))).unwrap();
        let body: Value = serde_json::from_slice(&std::fs::read(&catalog.path).unwrap()).unwrap();
        let models = body["models"].as_array().unwrap();
        let slugs: Vec<&str> = models.iter().map(|m| m["slug"].as_str().unwrap()).collect();
        assert_eq!(
            slugs,
            ["claude-sonnet-4.5", "claude-haiku-4.5", "gemini-3-pro"]
        );
        for model in models {
            assert_eq!(model["apply_patch_tool_type"], "freeform");
            assert!(
                model["base_instructions"]
                    .as_str()
                    .unwrap()
                    .contains("update_plan")
            );
        }
        assert_eq!(models[0]["context_window"], 128_000);
        assert_eq!(models[0]["supported_reasoning_levels"][1]["effort"], "high");
        assert_eq!(models[1]["context_window"], 200_000);
        assert_eq!(models[1]["supported_reasoning_levels"], json!([]));
        assert_eq!(models[2]["context_window"], 272_000);

        // The next session on these models uses the same file, and nothing
        // else is left behind.
        let again = write(&request(&dir, gateway(), Some("claude-sonnet-4.5"))).unwrap();
        assert_eq!(again, catalog);
        assert_eq!(std::fs::read_dir(&dir.0).unwrap().count(), 1);

        // A model the provider doesn't list is described all the same.
        let unlisted = write(&request(&dir, gateway(), Some("claude-new"))).unwrap();
        assert!(unlisted.models.contains("claude-new"));
    }

    #[test]
    fn models_codex_knows_keep_its_own_catalog() {
        let dir = Dir::new("no-catalog");
        for (binding, model) in [
            (gateway(), Some("gpt-6-sol")),
            (gateway(), None),
            (Binding::Native, Some("claude-haiku-4.5")),
        ] {
            assert_eq!(write(&request(&dir, binding, model)), None, "{model:?}");
        }
        // Nor does a folder that can't be written stop the launch.
        std::fs::write(&dir.0, "a file").unwrap();
        assert_eq!(
            write(&request(&dir, gateway(), Some("claude-haiku-4.5"))),
            None
        );
        std::fs::remove_file(&dir.0).unwrap();
    }

    #[test]
    fn a_switch_restarts_only_when_the_catalog_does_not_fit() {
        let dir = Dir::new("switch");
        let catalog = write(&request(&dir, gateway(), Some("claude-haiku-4.5")));
        let switches = |catalog, model| switches_to(&gateway(), catalog, model);
        assert!(switches(catalog.as_ref(), "claude-sonnet-4.5"));
        assert!(!switches(catalog.as_ref(), "gpt-6-sol"));
        assert!(switches(None, "gpt-6-luna"));
        assert!(!switches(None, "claude-haiku-4.5"));
        assert!(switches_to(&Binding::Native, None, "anything"));
    }
}
