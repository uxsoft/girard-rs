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
    CHAT_PATH, MESSAGES_PATH, Upstream, UpstreamCredentials, UpstreamModel, UpstreamReply,
    translate,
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
        Err(err) => sse(
            "error",
            &json!({"type": "error", "error": {"type": "api_error", "message": format!("{err:#}")}}),
        ),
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
            let events = self.session.invoke_stream(&model, &body).await?;
            Ok(UpstreamReply::Sse(anthropic_sse(events, model).boxed()))
        } else {
            let mut message = self.session.invoke(&model, &body).await?;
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
            let events = self.session.invoke_stream(&model, &body).await?;
            Ok(UpstreamReply::Sse(
                translate::stream_anthropic_to_openai(events, model).boxed(),
            ))
        } else {
            let message = self.session.invoke(&model, &body).await?;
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
                upstream: Some(Arc::new(BedrockUpstream::new(self.session.clone(), &models))),
                direct: None,
                env: Vec::new(),
            }))
        })
    }

    fn login(&self, prompt: PromptFn) -> BoxFuture<'_, Result<()>> {
        Box::pin(async move {
            bedrock::sso::login(&self.config.profile, move |url| {
                // The AWS CLI opens the browser itself.
                prompt(LoginPrompt::Browser { url, opened: true });
            })
            .await
        })
    }

    fn logout(&self) -> BoxFuture<'_, Result<()>> {
        Box::pin(async move { bedrock::sso::logout(&self.config.profile).await })
    }

    fn removable(&self) -> bool {
        true
    }
}

/// Bedrock names an inference profile after its region and vendor
/// ("US Anthropic Claude Sonnet 4.5"); the composer only needs the model.
fn display_name(name: &str) -> String {
    let mut rest = name;
    for prefix in ["US ", "EU ", "APAC ", "US-GOV "] {
        rest = rest.strip_prefix(prefix).unwrap_or(rest);
    }
    rest.strip_prefix("Anthropic ").unwrap_or(rest).to_string()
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
            ("us.anthropic.claude-opus-4-5", "US Anthropic Claude Opus 4.5"),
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
        let upstream = BedrockUpstream::new(
            Arc::new(bedrock::Session::new("p", "us-east-1")),
            &models(),
        );
        assert!(upstream.models[0].endpoints.iter().any(|e| e == MESSAGES_PATH));
        assert!(upstream.models[0].endpoints.iter().any(|e| e == CHAT_PATH));
        assert_eq!(
            upstream.map_model("claude-sonnet-4-5-20250929", &upstream.models),
            Some("us.anthropic.claude-sonnet-5-5".into())
        );
        assert!(upstream.send("/v1/responses", &json!({}), true).is_none());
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
