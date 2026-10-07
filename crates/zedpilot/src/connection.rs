//! Signing in to GitHub Copilot and bringing up the local Anthropic proxy.

use std::{collections::BTreeMap, sync::Arc};

use anyhow::{Context as _, Result};
use claude_harness::ProxyEndpoint;
use copilot_auth::{CopilotSession, GithubUser, Model};
use copilot_proxy::{CopilotUpstream, ProxyHandle};

/// A live, signed-in Copilot connection. Dropping it stops the proxy.
pub struct Connection {
    pub user: GithubUser,
    pub sku: Option<String>,
    /// Claude models available through the subscription, in picker order.
    pub models: Vec<Model>,
    pub proxy: ProxyEndpoint,
    _handle: Option<ProxyHandle>,
}

/// Development/testing hook: `ZEDPILOT_DEV_UPSTREAM=<anthropic-compatible base url>`
/// skips GitHub sign-in and points Claude Code straight at that server.
pub fn dev_connection() -> Option<Connection> {
    let base_url = std::env::var("ZEDPILOT_DEV_UPSTREAM").ok()?;
    let models = ["claude-sonnet-4.5", "claude-opus-4.1", "claude-haiku-4.5"]
        .iter()
        .filter_map(|id| {
            serde_json::from_value(serde_json::json!({
                "id": id, "name": id, "vendor": "Anthropic", "model_picker_enabled": true,
            }))
            .ok()
        })
        .collect();
    Some(Connection {
        user: serde_json::from_value(serde_json::json!({"login": "dev"})).ok()?,
        sku: Some("dev upstream".into()),
        models,
        proxy: ProxyEndpoint {
            base_url,
            secret: "dev".into(),
        },
        _handle: None,
    })
}

/// Must run on the tokio runtime.
pub async fn connect(oauth_token: String) -> Result<Connection> {
    let http = copilot_auth::http_client();
    let user = copilot_auth::fetch_user(&http, &oauth_token)
        .await
        .context("GitHub sign-in is no longer valid")?;
    let session = Arc::new(CopilotSession::new(http.clone(), oauth_token));
    let token = session.token().await.context(
        "Could not get a Copilot token — does this account have a Copilot subscription?",
    )?;
    let all = copilot_auth::list_models(&http, &token)
        .await
        .context("Could not list Copilot models")?;
    let models = copilot_auth::claude_models(&all);
    let handle = copilot_proxy::start(Arc::new(CopilotUpstream::new(session))).await?;
    tracing::info!(
        "signed in as {} ({} Claude models); proxy at {}",
        user.login,
        models.len(),
        handle.base_url
    );
    Ok(Connection {
        user,
        sku: token.sku.clone(),
        models,
        proxy: ProxyEndpoint {
            base_url: handle.base_url.clone(),
            secret: handle.secret.clone(),
        },
        _handle: Some(handle),
    })
}

pub fn family_best<'a>(models: &'a [Model], family: &str) -> Option<&'a Model> {
    models
        .iter()
        .filter(|m| m.id.contains(family))
        .max_by(|a, b| a.id.cmp(&b.id))
}

impl Connection {
    /// The model new sessions default to: the newest Sonnet, else the first.
    pub fn default_model(&self) -> Option<&Model> {
        family_best(&self.models, "sonnet").or(self.models.first())
    }

    pub fn has_model(&self, id: &str) -> bool {
        self.models.iter().any(|m| m.id == id)
    }

    /// Settings env that makes Claude Code's built-in aliases (and its
    /// background "small/fast" model) resolve to models Copilot serves.
    pub fn model_env(&self) -> BTreeMap<String, String> {
        let sonnet = family_best(&self.models, "sonnet").or(self.models.first());
        let opus = family_best(&self.models, "opus").or(sonnet);
        let haiku = family_best(&self.models, "haiku").or(sonnet);
        let mut env = BTreeMap::new();
        for (key, model) in [
            ("ANTHROPIC_DEFAULT_SONNET_MODEL", sonnet),
            ("ANTHROPIC_DEFAULT_OPUS_MODEL", opus),
            ("ANTHROPIC_DEFAULT_HAIKU_MODEL", haiku),
            ("ANTHROPIC_SMALL_FAST_MODEL", haiku),
        ] {
            if let Some(m) = model {
                env.insert(key.to_string(), m.id.clone());
            }
        }
        env
    }
}
