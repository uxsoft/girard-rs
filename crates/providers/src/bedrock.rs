//! Claude models on Amazon Bedrock, reached with an AWS profile.
//!
//! Unlike the other providers, Bedrock is not an HTTP endpoint a harness
//! could be pointed at: every request is signed with AWS credentials and
//! answered in AWS's own stream framing. So the whole provider is served
//! through Girard's gateway, which hands requests to [`BedrockUpstream::send`]
//! in Anthropic form — as Claude Code sends them, and translated by the
//! gateway for Codex and Copilot CLI.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex, PoisonError},
    time::{Duration, Instant},
};

use agent_core::{
    ModelInfo, ProviderKind, WireApi,
    models::{ClaudeFamily, newest_of},
};
use anyhow::Result;
use bytes::Bytes;
use futures::{StreamExt as _, future::BoxFuture, stream::Stream};
use model_gateway::{
    ClientBetas, MESSAGES_PATH, Upstream, UpstreamCredentials, UpstreamError, UpstreamModel,
    UpstreamReply,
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
    Bytes::from(agent_core::sse::frame(event, data))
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
            let kind = status_of(&err).map_or("api_error", model_gateway::error_type);
            sse(
                "error",
                &json!({"type": "error", "error": {"type": kind, "message": format!("{err:#}")}}),
            )
        }
    })
}

/// [`Upstream`] backed by one AWS profile: it answers the Anthropic path
/// itself rather than being proxied to.
pub(crate) struct BedrockUpstream {
    session: Arc<bedrock::Session>,
    models: Vec<UpstreamModel>,
    safeguard_refusals: SafeguardRefusals,
}

/// How long a model Bedrock refused `safeguards` for goes without them. Which
/// models it takes them on depends on its rollout, so a refusal doesn't last.
const SAFEGUARD_REFUSAL_TTL: Duration = Duration::from_secs(60 * 60);

/// The models Bedrock recently refused `safeguards` for. Until a refusal runs
/// out the gateway leaves the field off and new sessions don't ask (see
/// [`crate::launch`]). A session that asked when the refusal came gets a reply
/// with no `safeguard_results`, on which Claude Code warns once and makes its
/// own, billed, classifier requests from then on.
#[derive(Default)]
struct SafeguardRefusals(Mutex<HashMap<String, Instant>>);

impl SafeguardRefusals {
    fn record(&self, model: &str, now: Instant) {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(model.to_string(), now);
    }

    fn active(&self, model: &str, now: Instant) -> bool {
        let mut refusals = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(at) = refusals.get(model) else {
            return false;
        };
        let active = now.saturating_duration_since(*at) < SAFEGUARD_REFUSAL_TTL;
        if !active {
            tracing::info!("asking Bedrock again for safeguards on {model}");
            refusals.remove(model);
        }
        active
    }
}

/// Bedrock answered 400 and blamed `safeguards` or their beta. Reads what
/// Bedrock said rather than the whole error, whose context names the model.
fn rejects_safeguards(err: &anyhow::Error) -> bool {
    err.chain()
        .filter_map(|cause| cause.downcast_ref::<bedrock::ServiceError>())
        .any(|e| e.status == Some(400) && bedrock::refuses_safeguards(&e.message))
}

/// Calls `invoke`, whose argument says whether to send `safeguards` (`sends`
/// says whether there are any to send), and again without them if Bedrock
/// blames them. A model counts as refusing them only once it answers without:
/// if the retry fails too, they weren't the cause. Bedrock answers
/// `ValidationException` before any of a stream, so there is never output to
/// take back.
async fn invoke_or_refuse_safeguards<T, F>(
    refusals: &SafeguardRefusals,
    model: &str,
    sends: bool,
    invoke: impl Fn(bool) -> F,
) -> Result<T>
where
    F: Future<Output = Result<T>>,
{
    if !sends {
        return invoke(false).await;
    }
    match invoke(true).await {
        Err(err) if rejects_safeguards(&err) => {
            let retried = invoke(false).await;
            if retried.is_ok() {
                tracing::info!("Bedrock refused safeguards for {model}: {err:#}");
                refusals.record(model, Instant::now());
            }
            retried
        }
        result => result,
    }
}

impl BedrockUpstream {
    pub fn new(session: Arc<bedrock::Session>, models: &[bedrock::Model]) -> Self {
        Self {
            session,
            // Only Messages is served here; the gateway translates requests
            // in the other formats before they arrive.
            models: models
                .iter()
                .map(|m| UpstreamModel {
                    vendor: "anthropic".into(),
                    name: m.name.clone(),
                    ..UpstreamModel::new(&m.id, &[MESSAGES_PATH])
                })
                .collect(),
            safeguard_refusals: SafeguardRefusals::default(),
        }
    }

    /// An Anthropic Messages request, which Bedrock takes almost as it is.
    async fn messages(
        &self,
        req: Value,
        streaming: bool,
        safeguard_betas: Vec<String>,
    ) -> Result<UpstreamReply> {
        let model = req["model"].as_str().unwrap_or_default().to_string();
        let asks = req.get("safeguards").is_some();
        if asks && safeguard_betas.is_empty() {
            tracing::warn!(
                "a request for {model} has safeguards but not their beta, so they are dropped \
                 and its session's classifier requests are billed"
            );
        }
        let sends = asks && !safeguard_betas.is_empty();
        invoke_or_refuse_safeguards(&self.safeguard_refusals, &model, sends, |with_safeguards| {
            // `bedrock_body` keeps `safeguards` only along with their beta.
            let betas = if with_safeguards {
                safeguard_betas.as_slice()
            } else {
                &[]
            };
            self.invoke(&model, &req, streaming, betas)
        })
        .await
        .map_err(upstream_error)
    }

    async fn invoke(
        &self,
        model: &str,
        req: &Value,
        streaming: bool,
        safeguard_betas: &[String],
    ) -> Result<UpstreamReply> {
        let body = bedrock::bedrock_body(req, safeguard_betas);
        if streaming {
            let events = self.session.invoke_stream(model, &body).await?;
            Ok(UpstreamReply::Sse(
                anthropic_sse(events, model.to_string()).boxed(),
            ))
        } else {
            let mut message = self.session.invoke(model, &body).await?;
            message["model"] = Value::String(model.to_string());
            Ok(UpstreamReply::Json(message))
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
        model_gateway::resolve_claude_model(requested, models)
    }

    /// Bedrock answers for any model id itself — with a clear error when it
    /// doesn't serve it — so an unlisted model is sent as it is rather than
    /// to an HTTP endpoint this upstream doesn't have.
    fn serves_unlisted(&self, path: &str) -> bool {
        path == MESSAGES_PATH
    }

    fn send(
        &self,
        path: &str,
        body: &Value,
        streaming: bool,
        client_betas: ClientBetas<'_>,
    ) -> Option<BoxFuture<'_, Result<UpstreamReply>>> {
        (path == MESSAGES_PATH).then(|| {
            let betas = bedrock::safeguard_betas(client_betas.iter());
            Box::pin(self.messages(body.clone(), streaming, betas))
                as BoxFuture<'_, Result<UpstreamReply>>
        })
    }

    fn answers_safeguards(&self, model: &str) -> bool {
        !self.safeguard_refusals.active(model, Instant::now())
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
            // credential processes are renewed outside Girard.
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
/// is known: they are served on the path [`BedrockUpstream`] answers.
fn model_infos(models: &[bedrock::Model]) -> Vec<ModelInfo> {
    let mut infos: Vec<ModelInfo> = models
        .iter()
        .map(|m| {
            let mut info = ModelInfo::new(&m.id, display_name(&m.name));
            info.wires = vec![WireApi::Messages];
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
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    fn service_error(status: u16, message: &str) -> anyhow::Error {
        anyhow::Error::new(bedrock::ServiceError {
            status: Some(status),
            message: message.into(),
        })
        .context("Bedrock rejected a request")
    }

    #[test]
    fn tells_a_refusal_of_safeguards_from_other_failures() {
        for message in [
            "safeguards: Extra inputs are not permitted",
            "invalid beta flag",
        ] {
            assert!(
                rejects_safeguards(&service_error(400, message)),
                "{message}"
            );
        }
        for (status, message) in [
            (400, "Input is too long for requested model."),
            (400, "context_management requires a beta flag"),
            (429, "safeguards are throttled"),
        ] {
            assert!(!rejects_safeguards(&service_error(status, message)));
        }
        // The context around Bedrock's answer doesn't count, such as a model
        // id that happens to contain the word.
        let err = anyhow::Error::new(bedrock::ServiceError {
            status: Some(400),
            message: "Input is too long for requested model.".into(),
        })
        .context("Bedrock rejected a request for claude-safeguards-invalid-beta-flag");
        assert!(!rejects_safeguards(&err));
    }

    /// What each attempt sent, with Bedrock blaming `safeguards` for the first
    /// and answering the retry with `retry`.
    async fn attempts(
        refusals: &SafeguardRefusals,
        sends: bool,
        retry: fn() -> Result<u8>,
    ) -> (Result<u8>, Vec<bool>) {
        let sent = Mutex::new(Vec::new());
        let result = invoke_or_refuse_safeguards(refusals, "m", sends, |with_safeguards| {
            sent.lock().unwrap().push(with_safeguards);
            async move {
                if with_safeguards {
                    Err(service_error(
                        400,
                        "safeguards: Extra inputs are not permitted",
                    ))
                } else {
                    retry()
                }
            }
        })
        .await;
        (result, sent.into_inner().unwrap())
    }

    #[tokio::test]
    async fn retries_a_refusal_of_safeguards_once_and_records_it() {
        let refusals = SafeguardRefusals::default();
        let (result, sent) = attempts(&refusals, true, || Ok(1)).await;
        assert_eq!(result.unwrap(), 1);
        assert_eq!(sent, [true, false]);
        assert!(refusals.active("m", Instant::now()));
    }

    /// The same failure without them shows they weren't the cause.
    #[tokio::test]
    async fn a_retry_that_also_fails_records_nothing() {
        let refusals = SafeguardRefusals::default();
        let (result, sent) = attempts(&refusals, true, || {
            Err(service_error(400, "safeguards: still wrong"))
        })
        .await;
        assert!(result.is_err());
        assert_eq!(sent, [true, false]);
        assert!(!refusals.active("m", Instant::now()));
    }

    /// Nothing was sent to refuse: the field alone, without its beta, never
    /// reaches Bedrock.
    #[tokio::test]
    async fn does_not_retry_a_request_not_sending_safeguards() {
        let refusals = SafeguardRefusals::default();
        let (result, sent) = attempts(&refusals, false, || {
            Err(service_error(400, "safeguards: still wrong"))
        })
        .await;
        assert!(result.is_err());
        assert_eq!(sent, [false]);
        assert!(!refusals.active("m", Instant::now()));
    }

    #[tokio::test]
    async fn other_failures_are_not_retried() {
        let refusals = SafeguardRefusals::default();
        let calls = AtomicUsize::new(0);
        let result: Result<u8> = invoke_or_refuse_safeguards(&refusals, "m", true, |_| {
            calls.fetch_add(1, Ordering::SeqCst);
            async { Err(service_error(400, "Input is too long for requested model.")) }
        })
        .await;
        assert!(result.is_err());
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert!(!refusals.active("m", Instant::now()));
    }

    /// Bedrock's rollout can reach a model while the app runs.
    #[test]
    fn a_refusal_runs_out() {
        let refusals = SafeguardRefusals::default();
        let at = Instant::now();
        refusals.record("m", at);
        assert!(refusals.active("m", at + SAFEGUARD_REFUSAL_TTL - Duration::from_secs(1)));
        assert!(!refusals.active("other", at));
        assert!(!refusals.active("m", at + SAFEGUARD_REFUSAL_TTL));
        assert!(!refusals.active("m", at), "the entry is gone");
    }

    #[test]
    fn answers_safeguards_until_a_model_refuses_them() {
        let session = Arc::new(bedrock::Session::new("p", "us-east-1"));
        let upstream = BedrockUpstream::new(session, &[]);
        assert!(upstream.answers_safeguards("m"));
        upstream.safeguard_refusals.record("m", Instant::now());
        assert!(!upstream.answers_safeguards("m"));
        assert!(upstream.answers_safeguards("other"));
    }

    #[tokio::test]
    async fn streams_keep_safeguard_results() {
        let delta = json!({"type": "message_delta",
            "delta": {"stop_reason": "tool_use", "safeguard_results": [
                {"type": "dangerous_tool_use", "status": {"type": "available",
                 "tool_uses": {"t1": {"type": "evaluated", "outcome": "not_flagged"}}}}]},
            "amazon-bedrock-invocationMetrics": {"inputTokenCount": 1}});
        let events = futures::stream::iter([Ok(delta)]);
        let frames: Vec<Bytes> = anthropic_sse(events, "m".into()).collect().await;
        let frame = String::from_utf8(frames[0].to_vec()).unwrap();
        assert!(frame.contains(r#""safeguard_results""#), "{frame}");
        assert!(frame.contains(r#""outcome":"not_flagged""#), "{frame}");
        assert!(!frame.contains("invocationMetrics"), "{frame}");
    }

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
    fn serves_messages_and_maps_aliases() {
        let upstream =
            BedrockUpstream::new(Arc::new(bedrock::Session::new("p", "us-east-1")), &models());
        assert_eq!(upstream.models[0].endpoints, [MESSAGES_PATH]);
        assert_eq!(
            upstream.map_model("claude-sonnet-4-5-20250929", &upstream.models),
            Some("us.anthropic.claude-sonnet-4-5".into())
        );
        // An alias still means the newest of its family.
        assert_eq!(
            upstream.map_model("sonnet", &upstream.models),
            Some("us.anthropic.claude-sonnet-5-5".into())
        );
        assert!(
            upstream
                .send("/v1/responses", &json!({}), true, ClientBetas::default())
                .is_none()
        );
        assert!(
            upstream
                .send(
                    model_gateway::CHAT_PATH,
                    &json!({}),
                    true,
                    ClientBetas::default()
                )
                .is_none()
        );
        assert!(upstream.serves_unlisted(MESSAGES_PATH));
        assert!(!upstream.serves_unlisted(model_gateway::RESPONSES_PATH));
        assert!(!upstream.serves_unlisted(model_gateway::CHAT_PATH));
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
