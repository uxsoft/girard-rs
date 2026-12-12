//! GitHub Copilot, signed in with the GitHub device flow.

use std::sync::Arc;

use agent_core::{ModelInfo, ProviderKind};
use anyhow::{Context as _, Result};
use copilot_auth::CopilotSession;
use futures::future::BoxFuture;
use model_gateway::{CHAT_PATH, Upstream, UpstreamCredentials, UpstreamModel};

use crate::{
    COPILOT_ID, Connection, ListedModel, LoginPrompt, PromptFn, Provider, USAGE_TIMEOUT, Usage,
    catalog_effort, usage,
};

/// [`Upstream`] backed by a signed-in Copilot session: Copilot's headers
/// for premium-request billing, and its own ids for Claude models. Caches
/// the model list.
pub struct CopilotUpstream {
    session: Arc<CopilotSession>,
    models: tokio::sync::Mutex<Option<Vec<UpstreamModel>>>,
}

impl CopilotUpstream {
    pub fn new(session: Arc<CopilotSession>) -> Self {
        Self {
            session,
            models: Default::default(),
        }
    }
}

impl Upstream for CopilotUpstream {
    fn credentials(&self) -> BoxFuture<'_, Result<UpstreamCredentials>> {
        Box::pin(async move {
            let tok = self.session.token().await?;
            Ok(UpstreamCredentials {
                api_base: tok.api_base(),
                headers: copilot_auth::consts::copilot_api_headers(&tok.token)
                    .into_iter()
                    .map(|(k, v)| (k.to_string(), v))
                    .collect(),
            })
        })
    }

    fn models(&self) -> BoxFuture<'_, Result<Vec<UpstreamModel>>> {
        Box::pin(async move {
            let mut guard = self.models.lock().await;
            if let Some(models) = guard.as_ref() {
                return Ok(models.clone());
            }
            let tok = self.session.token().await?;
            let models: Vec<UpstreamModel> = copilot_auth::list_models(self.session.http(), &tok)
                .await?
                .iter()
                .map(|m| ListedModel::from(m).upstream_model())
                .collect();
            *guard = Some(models.clone());
            Ok(models)
        })
    }

    /// `x-initiator` decides whether a request counts as a premium request.
    fn request_headers(&self, initiator: &str) -> Vec<(String, String)> {
        vec![
            ("x-initiator".into(), initiator.into()),
            ("openai-intent".into(), "conversation-agent".into()),
            ("x-request-id".into(), uuid::Uuid::new_v4().to_string()),
        ]
    }

    fn map_model(&self, requested: &str, models: &[UpstreamModel]) -> Option<String> {
        model_gateway::resolve_claude_model(requested, models)
    }

    /// Copilot lists endpoints for every model it can route; one it doesn't
    /// list is served natively.
    fn serves_unlisted(&self, path: &str) -> bool {
        path != CHAT_PATH
    }
}

#[derive(Default)]
pub struct CopilotProvider;

impl Provider for CopilotProvider {
    fn id(&self) -> &str {
        COPILOT_ID
    }

    fn kind(&self) -> ProviderKind {
        ProviderKind::Copilot
    }

    fn name(&self) -> String {
        "GitHub Copilot".into()
    }

    fn connect(&self) -> BoxFuture<'_, Result<Option<Connection>>> {
        Box::pin(async move {
            let Some(oauth) = crate::blocking(copilot_auth::store::load_oauth_token).await? else {
                return Ok(None);
            };
            let http = copilot_auth::http_client();
            let user = copilot_auth::fetch_user(&http, &oauth)
                .await
                .context("GitHub sign-in is no longer valid")?;
            let session = Arc::new(CopilotSession::new(http.clone(), oauth.clone()));
            let token = session.token().await.context(
                "Could not get a Copilot token — does this account have a Copilot subscription?",
            )?;
            let all = copilot_auth::list_models(&http, &token)
                .await
                .context("Could not list Copilot models")?;
            let env = vec![("COPILOT_GITHUB_TOKEN".into(), oauth)];
            let mut models = picker_models(&all);
            // The CLI catalog exposes account-specific effort levels missing from some /models responses.
            if let Ok(efforts) = copilot_harness::model_efforts(&env).await {
                for model in &mut models {
                    if model.effort.is_none() {
                        model.effort = efforts.get(&model.id).cloned();
                    }
                }
            }
            Ok(Some(Connection {
                account: user.login,
                detail: token.sku.clone().map(|s| plan_label(&s)),
                models,
                upstream: Some(Arc::new(CopilotUpstream::new(session))),
                direct: None,
                // Copilot CLI uses the same account as Girard.
                env,
            }))
        })
    }

    fn usage(&self) -> BoxFuture<'_, Result<Option<Usage>>> {
        Box::pin(async move {
            let Some(oauth) = crate::blocking(copilot_auth::store::load_oauth_token).await? else {
                return Ok(None);
            };
            let http = copilot_auth::http_client();
            let request = copilot_auth::fetch_quota(&http, &oauth);
            let quota = tokio::time::timeout(USAGE_TIMEOUT, request)
                .await
                .context("GitHub took too long to answer")?
                .context("Could not read Copilot usage")?;
            let mut result = Usage::new(None, None);
            usage::parse_copilot_quota(&quota, &mut result);
            Ok(Some(result))
        })
    }

    fn login(&self, prompt: PromptFn) -> BoxFuture<'_, Result<()>> {
        Box::pin(async move {
            let http = copilot_auth::http_client();
            let code = copilot_auth::start_device_flow(&http).await?;
            prompt(LoginPrompt::DeviceCode {
                url: code.verification_uri.clone(),
                code: code.user_code.clone(),
            });
            let token = copilot_auth::poll_device_flow(&http, &code).await?;
            crate::blocking(move || copilot_auth::store::save_oauth_token(&token)).await
        })
    }

    fn logout(&self) -> BoxFuture<'_, Result<()>> {
        Box::pin(crate::blocking(copilot_auth::store::clear_oauth_token))
    }
}

impl From<&copilot_auth::Model> for ListedModel {
    fn from(m: &copilot_auth::Model) -> Self {
        Self {
            id: m.id.clone(),
            name: m.display_name().to_string(),
            vendor: m.vendor.clone(),
            endpoints: m.supported_endpoints.clone(),
            enabled: m.is_enabled(),
            listed: m.model_picker_enabled,
            multiplier: m.multiplier(),
            effort: catalog_effort(
                m.reasoning_levels(),
                m.default_reasoning_effort.as_deref(),
                m.reasoning_effort_unsupported(),
            ),
            context_window: m.context_window(),
        }
    }
}

fn picker_models(all: &[copilot_auth::Model]) -> Vec<ModelInfo> {
    let mut models: Vec<ModelInfo> = all
        .iter()
        .filter(|m| m.is_enabled() && m.model_picker_enabled)
        .map(|m| ListedModel::from(m).model_info())
        .collect();
    let mut seen = std::collections::HashSet::new();
    models.retain(|m| seen.insert(m.id.clone()));
    models.sort_by(|a, b| a.name.cmp(&b.name));
    let default = agent_core::models::newest_of(&models, agent_core::models::ClaudeFamily::Sonnet)
        .map(|m| m.id.clone());
    for m in &mut models {
        m.is_default = Some(&m.id) == default.as_ref();
    }
    models
}

/// `copilot_for_business_seat` → `Copilot for business seat`.
fn plan_label(sku: &str) -> String {
    let s = sku.replace('_', " ");
    let mut chars = s.chars();
    match chars.next() {
        Some(c) => c.to_uppercase().chain(chars).collect(),
        None => s,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_enabled_models_and_default() {
        let all: Vec<copilot_auth::Model> = serde_json::from_value(serde_json::json!([
            {"id": "claude-sonnet-5", "name": "Claude Sonnet 5", "model_picker_enabled": true,
             "supported_endpoints": ["/v1/messages", "/chat/completions"]},
            {"id": "claude-sonnet-4.5", "name": "Claude Sonnet 4.5", "model_picker_enabled": true},
            {"id": "gpt-5", "name": "GPT-5", "model_picker_enabled": true,
             "policy": {"state": "disabled"}},
            {"id": "hidden", "model_picker_enabled": false},
        ]))
        .unwrap();
        let models = picker_models(&all);
        assert_eq!(models.len(), 2);
        assert!(
            models
                .iter()
                .find(|m| m.id == "claude-sonnet-5")
                .unwrap()
                .is_default
        );
        assert_eq!(plan_label("free_limited_copilot"), "Free limited copilot");
    }

    #[test]
    fn drops_duplicate_ids_wherever_they_sort() {
        let all: Vec<copilot_auth::Model> = serde_json::from_value(serde_json::json!([
            {"id": "claude-sonnet-5", "name": "A", "model_picker_enabled": true},
            {"id": "gpt-5", "name": "B", "model_picker_enabled": true},
            {"id": "claude-sonnet-5", "name": "C", "model_picker_enabled": true},
        ]))
        .unwrap();
        let ids: Vec<String> = picker_models(&all).into_iter().map(|m| m.id).collect();
        assert_eq!(ids, ["claude-sonnet-5", "gpt-5"]);
    }

    #[test]
    fn effort_capabilities_are_provider_data_not_model_names() {
        let info = |json| {
            let m: copilot_auth::Model = serde_json::from_value(json).unwrap();
            ListedModel::from(&m).model_info()
        };
        let known = info(serde_json::json!({
            "id":"same-model", "supportedReasoningEfforts":["low","high"], "defaultReasoningEffort":"low"
        }));
        let unknown = info(serde_json::json!({"id":"same-model"}));
        let unsupported = info(
            serde_json::json!({"id":"same-model", "capabilities":{"supports":{"reasoning_effort":false}}}),
        );
        assert!(known.effort.unwrap().supports("high"));
        assert!(unknown.effort.is_none());
        assert!(unsupported.effort.unwrap().levels.is_empty());
        let listed = info(
            serde_json::json!({"id":"same-model", "capabilities":{"supports":{"reasoning_effort":["low","xhigh"]}}}),
        );
        let listed = listed.effort.unwrap();
        assert!(listed.supports("xhigh"));
        assert!(!listed.supports("max"));
    }
}
