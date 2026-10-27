use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};

use crate::consts::copilot_api_headers;
use crate::session::CopilotToken;

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
pub struct Model {
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub vendor: String,
    #[serde(default)]
    pub preview: bool,
    #[serde(default)]
    pub model_picker_enabled: bool,
    #[serde(default)]
    pub supported_endpoints: Vec<String>,
    #[serde(default)]
    pub capabilities: Option<Capabilities>,
    #[serde(default)]
    pub policy: Option<Policy>,
    #[serde(default)]
    pub billing: Option<Billing>,
    #[serde(default, alias = "supportedReasoningEfforts")]
    pub supported_reasoning_efforts: Option<Vec<String>>,
    #[serde(default, alias = "defaultReasoningEffort")]
    pub default_reasoning_effort: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
pub struct Capabilities {
    #[serde(rename = "type", default)]
    pub kind: String,
    #[serde(default)]
    pub family: String,
    #[serde(default)]
    pub limits: Option<Limits>,
    #[serde(default)]
    pub supports: Option<Supports>,
    #[serde(default, alias = "supportedReasoningEfforts")]
    pub supported_reasoning_efforts: Option<Vec<String>>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize, PartialEq)]
pub struct Supports {
    #[serde(default)]
    pub reasoning_effort: Option<ReasoningEffortSupport>,
}

/// `/models` reports `supports.reasoning_effort` either as a flag or as the
/// list of accepted levels.
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
#[serde(untagged)]
pub enum ReasoningEffortSupport {
    Flag(bool),
    Levels(Vec<String>),
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
pub struct Limits {
    pub max_context_window_tokens: Option<u64>,
    pub max_output_tokens: Option<u64>,
    pub max_prompt_tokens: Option<u64>,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
pub struct Policy {
    pub state: String,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
pub struct Billing {
    #[serde(default)]
    pub multiplier: Option<f64>,
}

impl Model {
    pub fn is_claude(&self) -> bool {
        self.vendor.eq_ignore_ascii_case("anthropic")
            || agent_core::models::claude_family(&self.id).is_some()
    }

    pub fn is_chat(&self) -> bool {
        self.capabilities
            .as_ref()
            .is_none_or(|c| c.kind.is_empty() || c.kind == "chat")
    }

    pub fn supports_messages_api(&self) -> bool {
        self.supported_endpoints.iter().any(|e| e == "/v1/messages")
    }

    pub fn is_enabled(&self) -> bool {
        self.policy.as_ref().is_none_or(|p| p.state == "enabled")
    }

    pub fn display_name(&self) -> &str {
        if self.name.is_empty() {
            &self.id
        } else {
            &self.name
        }
    }

    pub fn multiplier(&self) -> Option<f64> {
        self.billing.as_ref().and_then(|b| b.multiplier)
    }

    fn reasoning_effort_support(&self) -> Option<&ReasoningEffortSupport> {
        self.capabilities
            .as_ref()
            .and_then(|c| c.supports.as_ref())
            .and_then(|s| s.reasoning_effort.as_ref())
    }

    /// Reasoning levels the model accepts, if the catalog lists them.
    pub fn reasoning_levels(&self) -> Option<&[String]> {
        self.supported_reasoning_efforts
            .as_deref()
            .or_else(|| {
                self.capabilities
                    .as_ref()
                    .and_then(|c| c.supported_reasoning_efforts.as_deref())
            })
            .or(match self.reasoning_effort_support() {
                Some(ReasoningEffortSupport::Levels(levels)) => Some(levels.as_slice()),
                _ => None,
            })
    }

    /// Whether the catalog explicitly says the model takes no reasoning effort.
    pub fn reasoning_effort_unsupported(&self) -> bool {
        matches!(
            self.reasoning_effort_support(),
            Some(ReasoningEffortSupport::Flag(false))
        )
    }
}

#[derive(Deserialize)]
struct ModelsResponse {
    data: Vec<Model>,
}

/// All chat models the account can use.
pub async fn list_models(http: &reqwest::Client, token: &CopilotToken) -> Result<Vec<Model>> {
    let mut req = http.get(format!("{}/models", token.api_base()));
    for (k, v) in copilot_api_headers(&token.token) {
        req = req.header(k, v);
    }
    let resp = req.send().await?;
    if !resp.status().is_success() {
        let status = resp.status();
        bail!("listing models failed ({status}): {}", resp.text().await?);
    }
    let parsed: ModelsResponse = resp.json().await?;
    Ok(parsed.data.into_iter().filter(Model::is_chat).collect())
}

/// Claude chat models usable through the Anthropic Messages API, deduplicated
/// and sorted for a model picker.
pub fn claude_models(models: &[Model]) -> Vec<Model> {
    let mut out: Vec<Model> = models
        .iter()
        .filter(|m| m.is_claude() && m.is_enabled() && m.model_picker_enabled)
        .cloned()
        .collect();
    let mut seen = std::collections::HashSet::new();
    out.retain(|m| seen.insert(m.id.clone()));
    out.sort_by(|a, b| a.display_name().cmp(b.display_name()));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claude_models_drop_duplicates_wherever_they_sort() {
        let listed: Vec<Model> = serde_json::from_value(serde_json::json!([
            {"id": "claude-sonnet-5", "name": "A", "vendor": "Anthropic", "model_picker_enabled": true},
            {"id": "claude-haiku-4.5", "name": "B", "vendor": "Anthropic", "model_picker_enabled": true},
            {"id": "claude-sonnet-5", "name": "C", "vendor": "Anthropic", "model_picker_enabled": true},
        ]))
        .unwrap();
        let ids: Vec<String> = claude_models(&listed).into_iter().map(|m| m.id).collect();
        assert_eq!(ids, ["claude-sonnet-5", "claude-haiku-4.5"]);
    }

    #[test]
    fn parses_reasoning_effort_as_flag_or_levels() {
        let listed: Model = serde_json::from_value(serde_json::json!({
            "id": "m", "capabilities": {"supports": {"reasoning_effort": ["low", "high"], "streaming": true}}
        }))
        .unwrap();
        assert_eq!(
            listed.reasoning_levels(),
            Some(&["low".to_string(), "high".to_string()][..])
        );
        let flagged: Model = serde_json::from_value(serde_json::json!({
            "id": "m", "capabilities": {"supports": {"reasoning_effort": false}}
        }))
        .unwrap();
        assert!(flagged.reasoning_effort_unsupported());
        assert!(flagged.reasoning_levels().is_none());
    }
}
