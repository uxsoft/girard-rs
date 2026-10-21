//! Claude models on Amazon Bedrock, reached with an AWS profile.
//!
//! Unlike the other providers, Bedrock is not an HTTP endpoint a harness
//! could be pointed at: every request is signed with AWS credentials and
//! answered in AWS's own stream framing. So the whole provider is served
//! through Wisp's gateway, which hands requests to [`BedrockUpstream::send`]
//! — in Anthropic form for Claude Code, and translated from Chat Completions
//! for Codex and Copilot CLI.

use std::sync::Arc;

use agent_core::{
    ModelInfo, ProviderKind, WireApi,
    models::{ClaudeFamily, newest_of},
};
use anyhow::Result;
use bytes::Bytes;
use futures::{StreamExt as _, future::BoxFuture, stream::Stream};
use gateway::{
    CHAT_PATH, MESSAGES_PATH, Upstream, UpstreamCredentials, UpstreamError, UpstreamModel,
    UpstreamReply, translate,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{Connection, LoginPrompt, PromptFn, Provider};

/// A Bedrock connection as it is stored in `providers.json`. No secret: the
/// AWS CLI owns the credentials this profile resolves to.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BedrockConfig {
    pub id: String,
    pub name: String,
    /// The profile in `~/.aws/config`.
    pub profile: String,
    pub region: String,
}

/// The HTTP status a failed Bedrock call stands for, when it got an answer.
fn status_of(err: &anyhow::Error) -> Option<u16> {
    err.chain()
        .find_map(|cause| cause.downcast_ref::<bedrock::ServiceError>())
        .and_then(|e| e.status)
}

/// A failed Bedrock call as the gateway reports it: with the status Bedrock
/// answered, so a harness doesn't retry a request that can never succeed.
fn upstream_error(err: anyhow::Error) -> anyhow::Error {
    match status_of(&err) {
        Some(status) => anyhow::Error::new(UpstreamError {
            status,
            message: format!("{err:#}"),
        }),
        None => err,
    }
}

/// One Anthropic SSE event, as Claude Code expects to read it.
fn sse(event: &str, data: &Value) -> Bytes {
    Bytes::from(format!("event: {event}\ndata: {data}\n\n"))
}

/// Bedrock's chunks are Anthropic events with the model left out (it was in
/// the URL) and its own billing metrics added; put one back and drop the
/// other, so clients see exactly what Anthropic would have sent.
fn anthropic_sse(
    events: impl Stream<Item = Result<Value>> + Send + 'static,
    model: String,
) -> impl Stream<Item = Bytes> + Send + 'static {
    events.map(move |event| match event {
        Ok(mut event) => {
            if event["type"] == "message_start" {
                event["message"]["model"] = Value::String(model.clone());
            }
            if let Some(object) = event.as_object_mut() {
                object.remove("amazon-bedrock-invocationMetrics");
            }
            let kind = event["type"].as_str().unwrap_or("message").to_string();
            sse(&kind, &event)
        }
        Err(err) => {
            let kind = status_of(&err).map_or("api_error", gateway::error_type);
            sse(
                "error",
                &json!({"type": "error", "error": {"type": kind, "message": format!("{err:#}")}}),
            )
        }
    })
}

/// [`Upstream`] backed by one AWS profile: it answers both the Anthropic and
/// the Chat Completions path itself rather than being proxied to.
pub struct BedrockUpstream {
    session: Arc<bedrock::Session>,
    models: Vec<UpstreamModel>,
}

impl BedrockUpstream {
    pub fn new(session: Arc<bedrock::Session>, models: &[bedrock::Model]) -> Self {
        Self {
            session,
            // Both paths are served here; `/responses` is not, so Codex's
            // requests are translated to Chat Completions before they arrive.
            models: models
                .iter()
                .map(|m| UpstreamModel {
                    vendor: "anthropic".into(),
                    name: m.name.clone(),
                    ..UpstreamModel::new(&m.id, &[MESSAGES_PATH, CHAT_PATH])
                })
                .collect(),
        }
    }

    /// An Anthropic Messages request, which Bedrock takes almost as it is.
    async fn messages(&self, req: Value, streaming: bool) -> Result<UpstreamReply> {
        let model = req["model"].as_str().unwrap_or_default().to_string();
        let body = bedrock::bedrock_body(&req);
        if streaming {
            let events = self
                .session
                .invoke_stream(&model, &body)
                .await
                .map_err(upstream_error)?;
            Ok(UpstreamReply::Sse(anthropic_sse(events, model).boxed()))
        } else {
            let mut message = self
                .session
                .invoke(&model, &body)
                .await
                .map_err(upstream_error)?;
            message["model"] = Value::String(model);
            Ok(UpstreamReply::Json(message))
        }
    }

    /// A Chat Completions request from Codex or Copilot CLI, translated both
    /// ways around the same call.
    async fn chat(&self, req: Value, streaming: bool) -> Result<UpstreamReply> {
        let model = req["model"].as_str().unwrap_or_default().to_string();
        let body = bedrock::bedrock_body(&translate::request_from_openai(&req));
        if streaming {
            let events = self
                .session
                .invoke_stream(&model, &body)
                .await
                .map_err(upstream_error)?;
            Ok(UpstreamReply::Sse(
                translate::stream_anthropic_to_openai(events, model).boxed(),
            ))
        } else {
            let message = self
                .session
                .invoke(&model, &body)
                .await
                .map_err(upstream_error)?;
            Ok(UpstreamReply::Json(translate::response_to_openai(
                &message, &model,
            )))
        }
    }
}

impl Upstream for BedrockUpstream {
    /// Nothing is proxied, so there is no base URL or header to hand out —
    /// but failing here is how an expired sign-in reaches the client as an
    /// authentication error rather than as a failed turn.
    fn credentials(&self) -> BoxFuture<'_, Result<UpstreamCredentials>> {
        Box::pin(async move {
            anyhow::ensure!(
                self.session.signed_in().await,
                "AWS credentials have expired; run `aws sso login --profile {}`",
                self.session.profile(),
            );
            Ok(UpstreamCredentials {
                api_base: String::new(),
                headers: Vec::new(),
            })
        })
    }

    fn models(&self) -> BoxFuture<'_, Result<Vec<UpstreamModel>>> {
        Box::pin(async move { Ok(self.models.clone()) })
    }

    /// Claude Code asks for Anthropic ids and aliases; Bedrock names the same
    /// models with a region prefix and a version suffix.
    fn map_model(&self, requested: &str, models: &[UpstreamModel]) -> Option<String> {
        gateway::resolve_claude_model(requested, models)
    }

    /// Bedrock answers for any model id itself — with a clear error when it
    /// doesn't serve it — so an unlisted model is sent as it is rather than
    /// to an HTTP endpoint this upstream doesn't have.
    fn serves_unlisted(&self, path: &str) -> bool {
        path == MESSAGES_PATH || path == CHAT_PATH
    }

    fn send(
        &self,
        path: &str,
        body: &Value,
        streaming: bool,
    ) -> Option<BoxFuture<'_, Result<UpstreamReply>>> {
        let body = body.clone();
        match path {
            MESSAGES_PATH => Some(Box::pin(self.messages(body, streaming))),
            CHAT_PATH => Some(Box::pin(self.chat(body, streaming))),
            _ => None,
        }
    }
}

pub struct BedrockProvider {
    config: BedrockConfig,
    session: Arc<bedrock::Session>,
}

impl BedrockProvider {
    pub fn new(config: BedrockConfig) -> Self {
        let session = Arc::new(bedrock::Session::new(&config.profile, &config.region));
        Self { config, session }
    }

    pub fn config(&self) -> &BedrockConfig {
        &self.config
    }
}

impl Provider for BedrockProvider {
    fn id(&self) -> &str {
        &self.config.id
    }

    fn kind(&self) -> ProviderKind {
        ProviderKind::Bedrock
    }

    fn name(&self) -> String {
        self.config.name.clone()
    }

    fn connect(&self) -> BoxFuture<'_, Result<Option<Connection>>> {
        Box::pin(async move {
            let Some(identity) = self.session.identity().await? else {
                return Ok(None);
            };
            let models = self.session.models().await?;
            Ok(Some(Connection {
                account: identity.account,
                detail: identity.detail,
                models: model_infos(&models),
                upstream: Some(Arc::new(BedrockUpstream::new(
                    self.session.clone(),
                    &models,
                ))),
                direct: None,
                env: Vec::new(),
            }))
        })
    }

    fn login(&self, prompt: PromptFn) -> BoxFuture<'_, Result<()>> {
        Box::pin(async move {
            let profile = &self.config.profile;
            // `aws sso login` can only refresh an SSO profile; keys and
            // credential processes are renewed outside Wisp.
            if bedrock::profiles()
                .iter()
                .any(|p| &p.name == profile && !p.sso)
            {
                anyhow::bail!(
                    "Profile `{profile}` doesn't use AWS SSO; refresh its credentials with the AWS CLI"
                );
            }
            let result = bedrock::sso::login(profile, move |url| {
                // The AWS CLI opens the browser itself.
                prompt(LoginPrompt::Browser { url, opened: true });
            })
            .await;
            self.session.forget_credentials();
            result
        })
    }

    fn logout(&self) -> BoxFuture<'_, Result<()>> {
        Box::pin(async move {
            let result = bedrock::sso::logout(&self.config.profile).await;
            self.session.forget_credentials();
            result
        })
    }

    fn removable(&self) -> bool {
        true
    }
}

/// Bedrock names an inference profile after its region and vendor
/// ("US Anthropic Claude Sonnet 4.5", "Global Anthropic Claude Opus 4.5");
/// the composer only needs the model.
fn display_name(name: &str) -> String {
    name.split_once("Anthropic ")
        .map_or(name, |(_, model)| model)
        .to_string()
}

/// Bedrock reports no effort levels or wire formats, so models say only what
/// is known: they are served on both paths [`BedrockUpstream`] answers.
fn model_infos(models: &[bedrock::Model]) -> Vec<ModelInfo> {
    let mut infos: Vec<ModelInfo> = models
        .iter()
        .map(|m| {
            let mut info = ModelInfo::new(&m.id, display_name(&m.name));
            info.wires = vec![WireApi::Messages, WireApi::ChatCompletions];
            info
        })
        .collect();
    let default = newest_of(&infos, ClaudeFamily::Sonnet).map(|m| m.id.clone());
    for info in &mut infos {
        info.is_default = Some(&info.id) == default.as_ref();
    }
    infos
}

#[cfg(test)]
mod tests {
    use super::*;

    fn models() -> Vec<bedrock::Model> {
        [
            (
                "us.anthropic.claude-opus-4-5",
                "US Anthropic Claude Opus 4.5",
            ),
            (
                "us.anthropic.claude-sonnet-4-5",
                "US Anthropic Claude Sonnet 4.5",
            ),
            (
                "us.anthropic.claude-sonnet-5-5",
                "US Anthropic Claude Sonnet 5.5",
            ),
        ]
        .into_iter()
        .map(|(id, name)| bedrock::Model {
            id: id.into(),
            name: name.into(),
        })
        .collect()
    }

    #[test]
    fn names_models_and_defaults_to_the_newest_sonnet() {
        let infos = model_infos(&models());
        assert_eq!(infos[0].name, "Claude Opus 4.5");
        let default = infos.iter().find(|m| m.is_default).unwrap();
        assert_eq!(default.id, "us.anthropic.claude-sonnet-5-5");
        assert!(infos.iter().all(|m| m.wires.contains(&WireApi::Messages)));
    }

    #[test]
    fn serves_both_wire_formats_and_maps_aliases() {
        let upstream =
            BedrockUpstream::new(Arc::new(bedrock::Session::new("p", "us-east-1")), &models());
        assert!(
            upstream.models[0]
                .endpoints
                .iter()
                .any(|e| e == MESSAGES_PATH)
        );
        assert!(upstream.models[0].endpoints.iter().any(|e| e == CHAT_PATH));
        assert_eq!(
            upstream.map_model("claude-sonnet-4-5-20250929", &upstream.models),
            Some("us.anthropic.claude-sonnet-4-5".into())
        );
        // An alias still means the newest of its family.
        assert_eq!(
            upstream.map_model("sonnet", &upstream.models),
            Some("us.anthropic.claude-sonnet-5-5".into())
        );
        assert!(upstream.send("/v1/responses", &json!({}), true).is_none());
        assert!(upstream.serves_unlisted(MESSAGES_PATH));
        assert!(!upstream.serves_unlisted(gateway::RESPONSES_PATH));
    }

    #[test]
    fn maps_bedrock_revision_ids_exactly() {
        let models = [
            "us.anthropic.claude-sonnet-4-5-20250929-v1:0",
            "us.anthropic.claude-sonnet-4-20250514-v1:0",
        ]
        .map(|id| bedrock::Model {
            id: id.into(),
            name: id.into(),
        });
        let upstream =
            BedrockUpstream::new(Arc::new(bedrock::Session::new("p", "us-east-1")), &models);
        assert_eq!(
            upstream.map_model("claude-sonnet-4-20250514", &upstream.models),
            Some("us.anthropic.claude-sonnet-4-20250514-v1:0".into())
        );
    }

    #[test]
    fn names_models_without_their_profile_prefix() {
        assert_eq!(
            display_name("US Anthropic Claude Sonnet 4.5"),
            "Claude Sonnet 4.5"
        );
        assert_eq!(
            display_name("Global Anthropic Claude Opus 4.5"),
            "Claude Opus 4.5"
        );
        assert_eq!(
            display_name("JP Anthropic Claude Haiku 4.5"),
            "Claude Haiku 4.5"
        );
        assert_eq!(display_name("Claude Sonnet 4.5"), "Claude Sonnet 4.5");
    }

    #[test]
    fn keeps_the_status_bedrock_answered() {
        let err = anyhow::Error::new(bedrock::ServiceError {
            status: Some(429),
            code: Some("ThrottlingException".into()),
            message: "slow down".into(),
        })
        .context("Bedrock rejected a request");
        let mapped = upstream_error(err);
        assert_eq!(mapped.downcast_ref::<UpstreamError>().unwrap().status, 429);
        assert!(mapped.to_string().contains("slow down"));
    }

    #[tokio::test]
    async fn frames_bedrock_chunks_as_anthropic_events() {
        let events = futures::stream::iter([
            Ok(json!({"type": "message_start", "message": {"id": "m"}})),
            Ok(json!({"type": "message_stop", "amazon-bedrock-invocationMetrics": {"x": 1}})),
            Err(anyhow::anyhow!("boom")),
        ]);
        let out: Vec<Bytes> = anthropic_sse(events, "us.anthropic.claude-opus-5-5".into())
            .collect()
            .await;
        let text: String = out
            .iter()
            .map(|b| String::from_utf8_lossy(b).to_string())
            .collect();
        assert!(text.starts_with("event: message_start"));
        assert!(text.contains(r#""model":"us.anthropic.claude-opus-5-5""#));
        assert!(!text.contains("invocationMetrics"));
        assert!(text.contains("event: error"));
        assert!(text.contains("boom"));
    }
}
