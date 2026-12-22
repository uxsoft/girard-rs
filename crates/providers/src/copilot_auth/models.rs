use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};

use crate::copilot_auth::consts::copilot_api_headers;
use crate::copilot_auth::session::CopilotToken;

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
pub struct Model {
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub vendor: String,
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
    pub supports: Option<Supports>,
    /// Token limits, read by [`Model::context_window`]: kept as they come, so
    /// an odd value can't drop the whole listing.
    #[serde(default)]
    pub limits: serde_json::Value,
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
pub struct Policy {
    pub state: String,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
pub struct Billing {
    #[serde(default)]
    pub multiplier: Option<f64>,
}

impl Model {
    pub fn is_chat(&self) -> bool {
        self.capabilities
            .as_ref()
            .is_none_or(|c| c.kind.is_empty() || c.kind == "chat")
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

    /// The most input the model takes, in tokens: Copilot refuses a prompt
    /// over `max_prompt_tokens`, which is often below the context window.
    pub fn context_window(&self) -> Option<u64> {
        let limits = &self.capabilities.as_ref()?.limits;
        ["max_prompt_tokens", "max_context_window_tokens"]
            .into_iter()
            .filter_map(|key| limits[key].as_u64().filter(|n| *n > 0))
            .min()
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

#[cfg(test)]
mod tests {
    use super::*;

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

    #[test]
    fn the_context_window_is_what_a_prompt_may_take() {
        let window = |capabilities: serde_json::Value| {
            let model: Model = serde_json::from_value(
                serde_json::json!({"id": "m", "capabilities": capabilities}),
            )
            .unwrap();
            model.context_window()
        };
        let limits = serde_json::json!({"limits": {
            "max_context_window_tokens": 200_000, "max_prompt_tokens": 128_000,
            "max_output_tokens": 64_000
        }});
        assert_eq!(window(limits), Some(128_000));
        let total = serde_json::json!({"limits": {"max_context_window_tokens": 200_000}});
        assert_eq!(window(total), Some(200_000));
        assert_eq!(window(serde_json::json!({"limits": "none"})), None);
        assert_eq!(window(serde_json::json!({})), None);
    }
}
