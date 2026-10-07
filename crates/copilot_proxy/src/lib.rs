//! Local Anthropic-compatible proxy in front of the GitHub Copilot API.
//!
//! Claude Code is pointed at this proxy (`ANTHROPIC_BASE_URL`). Requests are
//! authenticated with a per-launch secret, then forwarded to Copilot with a
//! fresh Copilot token. Models that Copilot only serves through
//! `/chat/completions` are transparently translated (see [`translate`]).

mod server;
pub mod translate;

use std::sync::Arc;

use anyhow::Result;
use futures::future::BoxFuture;

pub use server::{ProxyHandle, start};

/// Credentials for the upstream Copilot API.
#[derive(Clone, Debug)]
pub struct UpstreamCredentials {
    pub api_base: String,
    pub token: String,
}

/// Something that can produce fresh upstream credentials and model metadata.
pub trait Upstream: Send + Sync + 'static {
    fn credentials(&self) -> BoxFuture<'_, Result<UpstreamCredentials>>;
    fn models(&self) -> BoxFuture<'_, Result<Vec<copilot_auth::Model>>>;
}

/// [`Upstream`] backed by a signed-in Copilot session. Caches the model list.
pub struct CopilotUpstream {
    session: Arc<copilot_auth::CopilotSession>,
    models: tokio::sync::Mutex<Option<Vec<copilot_auth::Model>>>,
}

impl CopilotUpstream {
    pub fn new(session: Arc<copilot_auth::CopilotSession>) -> Self {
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
                token: tok.token,
            })
        })
    }

    fn models(&self) -> BoxFuture<'_, Result<Vec<copilot_auth::Model>>> {
        Box::pin(async move {
            let mut guard = self.models.lock().await;
            if let Some(models) = guard.as_ref() {
                return Ok(models.clone());
            }
            let tok = self.session.token().await?;
            let models = copilot_auth::list_models(self.session.http(), &tok).await?;
            *guard = Some(models.clone());
            Ok(models)
        })
    }
}
