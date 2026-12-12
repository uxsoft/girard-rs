//! What Codex is told about models it doesn't know, such as Claude behind
//! Girard's gateway.
//!
//! Without metadata for a model Codex falls back to a generic one, which has
//! no `apply_patch` tool and a context window of 272K tokens whatever the
//! model's is. A `model_catalog_json` describes the models instead. It
//! *replaces* the catalog bundled with Codex, so only sessions on models that
//! one lacks get it (see [`Bundled`]).

use std::{collections::HashSet, path::PathBuf};

use agent_core::{Binding, ModelInfo, SpawnRequest, WireApi, models::claude_family};
use serde_json::{Value, json};

use super::bundled::Bundled;

/// The prompt Codex gives models it doesn't know, which a catalog has to
/// spell out (see `assets/NOTICE`).
const PROMPT: &str = include_str!("../assets/codex_prompt.md");

/// The context window Codex assumes for models it doesn't know.
const UNKNOWN_CONTEXT: u64 = 272_000;
/// The smallest window of the Claude models still served.
const CLAUDE_CONTEXT: u64 = 200_000;

/// A catalog written for one process, removed when dropped. Codex reads it
/// again for every thread it opens, and fails without it, so it has to last
/// as long as the process.
#[derive(Debug)]
pub(super) struct CatalogFile(pub PathBuf);

impl Drop for CatalogFile {
    fn drop(&mut self) {
        std::fs::remove_file(&self.0).ok();
    }
}

/// The models a process can switch to in place. It reads its catalog only as
/// it starts, so others need a restart.
#[derive(Debug)]
pub(super) enum Switches {
    /// Any: a restart wouldn't tell Codex more.
    Any,
    /// Those Codex knows: it runs on its own catalog.
    Bundled(Bundled),
    /// Those in the catalog it was given.
    Described(HashSet<String>),
}

impl Switches {
    pub fn allow(&self, model: &str) -> bool {
        match self {
            Self::Any => true,
            Self::Bundled(bundled) => bundled.knows(model),
            Self::Described(models) => models.contains(model),
        }
    }
}

/// Writes the catalog for `req`'s process, if its model needs one, and says
/// which models the process can switch to. `bundled` finds out what Codex
/// knows; it isn't called on Codex's own sign-in.
pub(super) fn prepare(
    req: &SpawnRequest,
    bundled: impl FnOnce() -> Bundled,
) -> (Option<CatalogFile>, Switches) {
    if !matches!(req.binding, Binding::Endpoint { .. }) {
        return (None, Switches::Any);
    }
    let bundled = bundled();
    let Some(model) = req.model.as_ref().filter(|m| !bundled.knows(m)) else {
        return (None, Switches::Bundled(bundled));
    };
    // The provider's others too, so switching to them needs no restart.
    let mut models: Vec<ModelInfo> = req
        .models
        .iter()
        .filter(|m| !bundled.knows(&m.id))
        .cloned()
        .collect();
    if !models.iter().any(|m| &m.id == model) {
        models.push(ModelInfo::new(model, model));
    }
    let catalog = json!({"models": models.iter().map(entry).collect::<Vec<_>>()});
    match agent_core::write_private_file(&req.runtime_dir, "codex-models", &catalog) {
        Ok(path) => (
            Some(CatalogFile(path)),
            Switches::Described(models.into_iter().map(|m| m.id).collect()),
        ),
        Err(e) => {
            tracing::warn!("Codex gets no metadata for its model: {e:#}");
            (None, Switches::Any)
        }
    }
}

/// Whether `model` can be offered `apply_patch`, a freeform (`custom`) tool.
/// OpenAI's models before GPT-5 don't take those; the gateway makes it a
/// function when it translates, but not for an upstream that speaks Responses
/// like Codex.
fn takes_apply_patch(model: &ModelInfo) -> bool {
    let name = model.id.rsplit('/').next().unwrap_or(&model.id);
    let before_gpt_5 = ["gpt-3", "gpt-4", "chatgpt-4", "o1", "o3", "o4"]
        .iter()
        .any(|family| name.starts_with(family));
    let translated = !model.wires.is_empty() && !model.wires.contains(&WireApi::Responses);
    !before_gpt_5 || translated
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
        "apply_patch_tool_type": takes_apply_patch(model).then_some("freeform"),
        "truncation_policy": {"mode": "bytes", "limit": 10_000},
        "context_window": context,
        "max_context_window": context,
        "experimental_supported_tools": [],
    })
}

#[cfg(test)]
mod tests {
    use agent_core::EffortCapabilities;

    use super::{super::tests::TestDir, *};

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

    fn request(dir: &TestDir, binding: Binding, model: Option<&str>) -> SpawnRequest {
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

    fn prepared(
        dir: &TestDir,
        binding: Binding,
        model: Option<&str>,
    ) -> (Option<CatalogFile>, Switches) {
        prepare(&request(dir, binding, model), Bundled::assumed)
    }

    #[test]
    fn the_catalog_says_what_the_provider_does() {
        let dir = TestDir::new("catalog");
        let (file, _) = prepared(&dir, gateway(), Some("claude-haiku-4.5"));
        let file = file.unwrap();
        let body: Value = serde_json::from_slice(&std::fs::read(&file.0).unwrap()).unwrap();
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

        // A model the provider doesn't list is described all the same.
        let (_unlisted, switches) = prepared(&dir, gateway(), Some("claude-new"));
        assert!(switches.allow("claude-new"));
    }

    #[test]
    fn the_catalog_goes_with_its_process() {
        let dir = TestDir::new("catalog-files");
        let files = || std::fs::read_dir(&dir.0).unwrap().count();
        let (one, _) = prepared(&dir, gateway(), Some("claude-haiku-4.5"));
        let (two, _) = prepared(&dir, gateway(), Some("claude-haiku-4.5"));
        assert_eq!(files(), 2);
        drop(one);
        assert!(two.as_ref().unwrap().0.exists());
        drop(two);
        assert_eq!(files(), 0);
    }

    #[test]
    fn openai_models_codex_lacks_are_described_too() {
        let dir = TestDir::new("older-openai");
        for model in ["o3", "gpt-4.1", "gpt-5-mini"] {
            let (file, _) = prepared(&dir, gateway(), Some(model));
            assert!(file.is_some(), "{model}");
        }
    }

    #[test]
    fn models_before_gpt_5_get_apply_patch_only_when_translated() {
        let model = |id: &str, wires: &[WireApi]| {
            let mut model = ModelInfo::new(id, id);
            model.wires = wires.to_vec();
            takes_apply_patch(&model)
        };
        let both = [WireApi::Responses, WireApi::ChatCompletions];
        for id in ["o3", "o4-mini", "gpt-4.1", "openai/gpt-4o"] {
            assert!(model(id, &[WireApi::ChatCompletions]), "{id}");
            assert!(!model(id, &both), "{id}");
            assert!(!model(id, &[]), "{id}");
        }
        for id in ["gpt-5-mini", "claude-haiku-4.5", "gpt-oss:20b"] {
            assert!(model(id, &both), "{id}");
        }
    }

    #[test]
    fn models_codex_knows_keep_its_own_catalog() {
        let dir = TestDir::new("no-catalog");
        for model in [Some("gpt-6-sol"), None] {
            let (file, switches) = prepared(&dir, gateway(), model);
            assert!(file.is_none(), "{model:?}");
            assert!(switches.allow("gpt-6-luna"));
            assert!(!switches.allow("claude-haiku-4.5"));
        }
        // On its own sign-in Codex isn't even asked.
        let req = request(&dir, Binding::Native, Some("claude-haiku-4.5"));
        let (file, switches) = prepare(&req, || panic!("asked"));
        assert!(file.is_none() && switches.allow("anything"));
    }

    #[test]
    fn a_switch_restarts_only_when_the_catalog_does_not_fit() {
        let dir = TestDir::new("switch");
        let (_file, switches) = prepared(&dir, gateway(), Some("claude-haiku-4.5"));
        assert!(switches.allow("claude-sonnet-4.5"));
        assert!(!switches.allow("gpt-6-sol"));
    }

    #[test]
    fn a_catalog_that_cannot_be_written_stops_neither_launch_nor_switches() {
        let dir = TestDir::new("unwritable");
        std::fs::create_dir_all(&dir.0).unwrap();
        let mut req = request(&dir, gateway(), Some("claude-haiku-4.5"));
        req.runtime_dir = dir.0.join("a file");
        std::fs::write(&req.runtime_dir, "").unwrap();
        let (file, switches) = prepare(&req, Bundled::assumed);
        assert!(file.is_none());
        // The restart would start Codex without a catalog again.
        assert!(switches.allow("claude-sonnet-4.5") && switches.allow("gpt-6-sol"));
    }
}
