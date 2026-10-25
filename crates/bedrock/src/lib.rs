//! Claude models on Amazon Bedrock.
//!
//! A [`Session`] is one AWS profile in one region. It resolves that profile's
//! credentials through the AWS SDK (which reads and refreshes the token the
//! AWS CLI's SSO login caches), lists the Claude models the role can reach,
//! and invokes them with Bedrock's native Anthropic body — so a request
//! Claude Code wrote needs almost no translation to run here.
//!
//! Signing in is [`sso::login`]; everything else goes through the SDK.

mod body;
mod profiles;
pub mod sso;

use std::{
    sync::{Mutex, PoisonError},
    time::{Duration, SystemTime},
};

use anyhow::{Context as _, Result, anyhow};
use aws_config::BehaviorVersion;
use aws_sdk_bedrockruntime::{
    error::{DisplayErrorContext, ProvideErrorMetadata, SdkError},
    primitives::Blob,
};
use aws_types::sdk_config::SdkConfig;
use futures::Stream;
use serde_json::Value;

pub use body::{ANTHROPIC_VERSION, bedrock_body};
pub use profiles::{Profile, profiles};

/// Claude models to offer when the role may invoke them but not list them:
/// `ListFoundationModels` and `ListInferenceProfiles` are separate IAM
/// permissions from `InvokeModel`, and a locked-down role often has only the
/// last. Goes stale — it is a fallback, not the source of truth.
const FALLBACK_MODELS: &[(&str, &str)] = &[
    ("anthropic.claude-opus-4-5-20251101-v1:0", "Claude Opus 4.5"),
    (
        "anthropic.claude-sonnet-4-5-20250929-v1:0",
        "Claude Sonnet 4.5",
    ),
    (
        "anthropic.claude-haiku-4-5-20251001-v1:0",
        "Claude Haiku 4.5",
    ),
];

/// A Claude model Bedrock serves, under the id used to invoke it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Model {
    /// The id to invoke, usually a cross-region inference profile such as
    /// `us.anthropic.claude-opus-5-5`.
    pub id: String,
    pub name: String,
}

/// Who a session is connected as, for the provider row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Identity {
    pub account: String,
    pub detail: Option<String>,
}

/// How long before its credentials expire a session stops vouching for them,
/// and how long it trusts credentials that carry no expiry.
const CREDENTIALS_MARGIN: Duration = Duration::from_secs(300);

/// A failed Bedrock call, with the HTTP status its AWS error code stands
/// for, so the gateway can answer a harness with the status it would have
/// had from Anthropic rather than a blanket 502.
#[derive(Debug)]
pub struct ServiceError {
    /// `None` when the call never got an answer (a network failure).
    pub status: Option<u16>,
    pub code: Option<String>,
    pub message: String,
}

impl std::fmt::Display for ServiceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ServiceError {}

/// One AWS profile and region. Credentials are resolved lazily and cached by
/// the SDK, which refreshes them from the CLI's SSO cache as they expire.
pub struct Session {
    profile: String,
    region: String,
    config: tokio::sync::OnceCell<SdkConfig>,
    runtime: tokio::sync::OnceCell<aws_sdk_bedrockruntime::Client>,
    /// Until when the last credentials that resolved can be trusted, so the
    /// gateway's check before every request doesn't fetch them again —
    /// for an SSO profile that is a network call each time.
    valid_until: Mutex<Option<SystemTime>>,
}

impl Session {
    pub fn new(profile: impl Into<String>, region: impl Into<String>) -> Self {
        Self {
            profile: profile.into(),
            region: region.into(),
            config: tokio::sync::OnceCell::new(),
            runtime: tokio::sync::OnceCell::new(),
            valid_until: Mutex::new(None),
        }
    }

    pub fn profile(&self) -> &str {
        &self.profile
    }

    pub fn region(&self) -> &str {
        &self.region
    }

    async fn config(&self) -> &SdkConfig {
        self.config
            .get_or_init(|| async {
                aws_config::defaults(BehaviorVersion::latest())
                    .profile_name(&self.profile)
                    .region(aws_config::Region::new(self.region.clone()))
                    .load()
                    .await
            })
            .await
    }

    async fn runtime(&self) -> &aws_sdk_bedrockruntime::Client {
        self.runtime
            .get_or_init(|| async { aws_sdk_bedrockruntime::Client::new(self.config().await) })
            .await
    }

    /// Who the profile signs in as, or `Ok(None)` when it has no usable
    /// credentials — an expired or missing SSO token, which the user fixes by
    /// signing in again rather than by changing anything in Girard.
    pub async fn identity(&self) -> Result<Option<Identity>> {
        let known = profiles();
        let profile = known.iter().find(|p| p.name == self.profile);
        if profile.is_none() && !known.is_empty() {
            return Err(anyhow!(
                "No profile named `{}` in ~/.aws/config or ~/.aws/credentials",
                self.profile
            ));
        }
        if !self.credentials_valid().await {
            return Ok(None);
        }
        let detail = match profile.and_then(|p| p.sso_role.as_deref()) {
            Some(role) => format!("{} · {role}", self.region),
            None => self.region.clone(),
        };
        Ok(Some(Identity {
            account: self.profile.clone(),
            detail: Some(detail),
        }))
    }

    /// Whether the profile can sign a request right now. Cheaper than
    /// [`Session::identity`], which also reads `~/.aws/config`, so this is
    /// what the gateway checks before each request.
    pub async fn signed_in(&self) -> bool {
        self.credentials_valid().await
    }

    /// Drops the cached verdict on the credentials, after signing in or out
    /// changed them behind the SDK's back.
    pub fn forget_credentials(&self) {
        *self
            .valid_until
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = None;
    }

    /// Whether the profile's credentials resolve right now. Any failure here
    /// means "sign in again": the chain reports a missing profile, an expired
    /// SSO token and a failed refresh the same way.
    async fn credentials_valid(&self) -> bool {
        use aws_sdk_bedrock::config::ProvideCredentials as _;
        let now = SystemTime::now();
        let cached = *self
            .valid_until
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if cached.is_some_and(|until| now < until) {
            return true;
        }
        let Some(provider) = self.config().await.credentials_provider() else {
            return false;
        };
        let (valid, until) = match provider.provide_credentials().await {
            // Credentials close to expiry are valid, but not worth caching.
            Ok(creds) => (
                true,
                match creds.expiry() {
                    Some(expiry) => expiry.checked_sub(CREDENTIALS_MARGIN),
                    None => Some(now + CREDENTIALS_MARGIN),
                },
            ),
            Err(err) => {
                tracing::debug!("{}: no AWS credentials: {err}", self.profile);
                (false, None)
            }
        };
        *self
            .valid_until
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = until.filter(|until| *until > now);
        valid
    }

    /// The Claude models this role can invoke.
    ///
    /// Inference profiles first: their ids (`us.anthropic.…`) are the ones
    /// on-demand invocation wants. Failing that, the foundation models with
    /// the region's prefix applied, and failing that [`FALLBACK_MODELS`] — a
    /// role that cannot list models can usually still invoke them.
    pub async fn models(&self) -> Result<Vec<Model>> {
        match self.inference_profiles().await {
            Ok(models) if !models.is_empty() => return Ok(models),
            Ok(_) => tracing::debug!("{}: no Claude inference profiles", self.profile),
            Err(err) => {
                tracing::debug!("{}: could not list inference profiles: {err}", self.profile)
            }
        }
        match self.foundation_models().await {
            Ok(models) if !models.is_empty() => Ok(models),
            Ok(_) | Err(_) => {
                tracing::info!(
                    "{}: listing Bedrock models is not permitted; offering the built-in list",
                    self.profile
                );
                Ok(FALLBACK_MODELS
                    .iter()
                    .map(|(id, name)| Model {
                        id: format!("{}{id}", region_prefix(&self.region)),
                        name: (*name).to_string(),
                    })
                    .collect())
            }
        }
    }

    async fn inference_profiles(&self) -> Result<Vec<Model>> {
        let client = aws_sdk_bedrock::Client::new(self.config().await);
        let mut out = Vec::new();
        let mut next = None;
        loop {
            let page = client
                .list_inference_profiles()
                .max_results(100)
                .set_next_token(next)
                .send()
                .await
                .map_err(aws_error)?;
            out.extend(page.inference_profile_summaries().iter().filter_map(|p| {
                let id = p.inference_profile_id();
                let active = *p.status() == aws_sdk_bedrock::types::InferenceProfileStatus::Active;
                (active && is_claude(id)).then(|| Model {
                    id: id.to_string(),
                    name: p.inference_profile_name().to_string(),
                })
            }));
            next = page.next_token().map(str::to_string);
            if next.is_none() {
                break;
            }
        }
        Ok(sorted(prefer_regional(out, region_prefix(&self.region))))
    }

    async fn foundation_models(&self) -> Result<Vec<Model>> {
        let client = aws_sdk_bedrock::Client::new(self.config().await);
        let page = client
            .list_foundation_models()
            .by_provider("anthropic")
            .send()
            .await
            .map_err(aws_error)?;
        let prefix = region_prefix(&self.region);
        let models = page
            .model_summaries()
            .iter()
            .filter(|m| is_claude(m.model_id()) && m.response_streaming_supported() == Some(true))
            .map(|m| Model {
                id: format!("{prefix}{}", m.model_id()),
                name: m.model_name().unwrap_or(m.model_id()).to_string(),
            })
            .collect();
        Ok(sorted(models))
    }

    /// Invokes `model` with an Anthropic Messages `body` and returns its
    /// Anthropic response.
    pub async fn invoke(&self, model: &str, body: &Value) -> Result<Value> {
        let out = self
            .runtime()
            .await
            .invoke_model()
            .model_id(model)
            .content_type("application/json")
            .accept("application/json")
            .body(Blob::new(serde_json::to_vec(body)?))
            .send()
            .await
            .map_err(aws_error)
            .with_context(|| format!("Bedrock rejected a request for {model}"))?;
        serde_json::from_slice(out.body().as_ref()).context("Unreadable Bedrock response")
    }

    /// Invokes `model` and yields its Anthropic streaming events, already
    /// unwrapped from Bedrock's event-stream framing.
    pub async fn invoke_stream(
        &self,
        model: &str,
        body: &Value,
    ) -> Result<impl Stream<Item = Result<Value>> + Send + 'static> {
        let out = self
            .runtime()
            .await
            .invoke_model_with_response_stream()
            .model_id(model)
            .content_type("application/json")
            .accept("application/json")
            .body(Blob::new(serde_json::to_vec(body)?))
            .send()
            .await
            .map_err(aws_error)
            .with_context(|| format!("Bedrock rejected a request for {model}"))?;
        Ok(futures::stream::unfold(
            Some(out.body),
            |state| async move {
                let mut events = state?;
                loop {
                    let event = match events.recv().await {
                        Ok(Some(event)) => event,
                        Ok(None) => return None,
                        // The stream cannot continue past a transport error.
                        Err(err) => return Some((Err(aws_error(err)), None)),
                    };
                    let Ok(chunk) = event.as_chunk() else {
                        continue;
                    };
                    let Some(bytes) = chunk.bytes() else { continue };
                    let parsed = serde_json::from_slice::<Value>(bytes.as_ref())
                        .context("Unreadable Bedrock stream chunk");
                    return Some((parsed, Some(events)));
                }
            },
        ))
    }
}

/// The cross-region inference prefix for `region`. On-demand invocation of
/// the current Claude models goes through one of these profiles; a region
/// outside the geographies that have their own takes the global one.
fn region_prefix(region: &str) -> &'static str {
    if region.starts_with("us-gov-") {
        return "us-gov.";
    }
    match region.split('-').next().unwrap_or_default() {
        "us" => "us.",
        "eu" => "eu.",
        "ap" => "apac.",
        _ => "global.",
    }
}

fn is_claude(id: &str) -> bool {
    id.contains("anthropic.") && agent_core::models::claude_family(id).is_some()
}

/// The model an id names, without its inference-profile prefix.
fn base_model(id: &str) -> &str {
    id.split_once('.').map(|(_, rest)| rest).unwrap_or(id)
}

/// Bedrock offers most models twice: once as the region's inference profile
/// (`us.anthropic.…`) and once as the global one (`global.anthropic.…`).
/// They are the same model, and two entries each makes the model picker
/// unreadable, so keep the region's — which is also what the setup guide
/// documents — and keep a global profile only where there is no regional one.
fn prefer_regional(models: Vec<Model>, prefix: &str) -> Vec<Model> {
    let regional: std::collections::HashSet<&str> = models
        .iter()
        .filter(|m| m.id.starts_with(prefix))
        .map(|m| base_model(&m.id))
        .collect();
    let keep: Vec<bool> = models
        .iter()
        .map(|m| m.id.starts_with(prefix) || !regional.contains(base_model(&m.id)))
        .collect();
    models
        .into_iter()
        .zip(keep)
        .filter_map(|(m, keep)| keep.then_some(m))
        .collect()
}

/// Sorted by id, so a family's models sit together, without duplicates.
fn sorted(mut models: Vec<Model>) -> Vec<Model> {
    models.sort_by(|a, b| a.id.cmp(&b.id));
    models.dedup_by(|a, b| a.id == b.id);
    models
}

/// A failed AWS call as a [`ServiceError`]. AWS errors print as "service
/// error" unless their source chain is walked, so the message does that.
fn aws_error<E, R>(err: SdkError<E, R>) -> anyhow::Error
where
    E: std::error::Error + ProvideErrorMetadata + Send + Sync + 'static,
    R: std::fmt::Debug,
{
    let code = match &err {
        SdkError::ServiceError(_) => err.code().map(str::to_string),
        _ => None,
    };
    anyhow::Error::new(ServiceError {
        status: code.as_deref().map(status_for),
        message: DisplayErrorContext(&err).to_string(),
        code,
    })
}

/// The HTTP status Bedrock's error `code` stands for.
fn status_for(code: &str) -> u16 {
    match code {
        "ValidationException" => 400,
        "UnrecognizedClientException" | "ExpiredTokenException" => 401,
        "AccessDeniedException" => 403,
        "ResourceNotFoundException" => 404,
        "ThrottlingException" | "ServiceQuotaExceededException" => 429,
        "ServiceUnavailableException" | "ModelNotReadyException" => 503,
        "ModelTimeoutException" => 504,
        _ => 500,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefixes_model_ids_by_region() {
        assert_eq!(region_prefix("us-east-1"), "us.");
        assert_eq!(region_prefix("eu-central-1"), "eu.");
        assert_eq!(region_prefix("ap-southeast-2"), "apac.");
        assert_eq!(region_prefix("us-gov-west-1"), "us-gov.");
        assert_eq!(region_prefix("ca-central-1"), "global.");
        assert_eq!(region_prefix(""), "global.");
    }

    #[test]
    fn maps_aws_error_codes_to_http_statuses() {
        assert_eq!(status_for("ValidationException"), 400);
        assert_eq!(status_for("ExpiredTokenException"), 401);
        assert_eq!(status_for("AccessDeniedException"), 403);
        assert_eq!(status_for("ResourceNotFoundException"), 404);
        assert_eq!(status_for("ThrottlingException"), 429);
        assert_eq!(status_for("ServiceUnavailableException"), 503);
        assert_eq!(status_for("ModelTimeoutException"), 504);
        assert_eq!(status_for("ModelStreamErrorException"), 500);
    }

    #[test]
    fn recognises_claude_ids_only() {
        assert!(is_claude("us.anthropic.claude-opus-5-5"));
        assert!(!is_claude("us.amazon.nova-pro-v1:0"));
        assert!(!is_claude("anthropic.something-else"));
    }

    #[test]
    fn sorts_and_dedups_models() {
        let model = |id: &str| Model {
            id: id.into(),
            name: id.into(),
        };
        let models = sorted(vec![
            model("us.anthropic.claude-sonnet-5"),
            model("us.anthropic.claude-opus-5"),
            model("us.anthropic.claude-opus-5"),
        ]);
        assert_eq!(
            models.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
            ["us.anthropic.claude-opus-5", "us.anthropic.claude-sonnet-5"]
        );
    }

    #[test]
    fn keeps_the_regional_profile_over_the_global_one() {
        let model = |id: &str| Model {
            id: id.into(),
            name: id.into(),
        };
        let kept = prefer_regional(
            vec![
                model("global.anthropic.claude-opus-5-5"),
                model("us.anthropic.claude-opus-5-5"),
                // No regional twin: the global profile is the only way in.
                model("global.anthropic.claude-fable-5"),
            ],
            "us.",
        );
        assert_eq!(
            kept.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
            [
                "us.anthropic.claude-opus-5-5",
                "global.anthropic.claude-fable-5"
            ]
        );
        assert_eq!(
            base_model("us.anthropic.claude-opus-5-5"),
            "anthropic.claude-opus-5-5"
        );
    }
}
