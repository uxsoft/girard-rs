//! Grok on a SuperGrok or X Premium+ subscription, signed in with xAI's
//! device flow and served from xAI's public API.

use std::{cmp::Reverse, sync::Arc};

use agent_core::{ModelInfo, ProviderKind};
use anyhow::{Context as _, Result, bail};
use futures::future::BoxFuture;
use model_gateway::{CHAT_PATH, RESPONSES_PATH, Upstream, UpstreamCredentials, UpstreamModel};
use reqwest::{RequestBuilder, Response, StatusCode};
use serde_json::Value;

use crate::{
    Connection, GROK_ID, ListedModel, LoginPrompt, PromptFn, Provider, USAGE_TIMEOUT, Usage,
    grok_auth::{self, GrokSession, consts},
    openai::parse_models,
    usage,
};

/// [`Upstream`] for xAI's API with a subscription's tokens.
pub struct GrokUpstream {
    session: Arc<GrokSession>,
    models: Vec<UpstreamModel>,
}

impl Upstream for GrokUpstream {
    fn credentials(&self) -> BoxFuture<'_, Result<UpstreamCredentials>> {
        Box::pin(async move {
            let token = self
                .session
                .access_token()
                .await?
                .context("Sign in to Grok in Settings → Providers")?;
            Ok(UpstreamCredentials {
                api_base: consts::API_BASE.into(),
                headers: vec![("authorization".into(), format!("Bearer {token}"))],
            })
        })
    }

    fn models(&self) -> BoxFuture<'_, Result<Vec<UpstreamModel>>> {
        Box::pin(async move { Ok(self.models.clone()) })
    }

    /// xAI refuses a request with any other kind of tool.
    fn functions_only(&self) -> bool {
        true
    }

    fn credentials_refused<'a>(&'a self, creds: &'a UpstreamCredentials) -> BoxFuture<'a, bool> {
        Box::pin(async move {
            for (_, value) in &creds.headers {
                if let Some(token) = value.strip_prefix("Bearer ") {
                    self.session.refused(token).await;
                }
            }
            true
        })
    }
}

#[derive(Default)]
pub struct GrokProvider;

impl Provider for GrokProvider {
    fn id(&self) -> &str {
        GROK_ID
    }

    fn kind(&self) -> ProviderKind {
        ProviderKind::Grok
    }

    fn name(&self) -> String {
        "Grok".into()
    }

    fn connect(&self) -> BoxFuture<'_, Result<Option<Connection>>> {
        Box::pin(async move {
            let session = grok_auth::session();
            let request = grok_auth::http_client().get(format!("{}/models", consts::API_BASE));
            let Some((token, resp)) = send(session, request).await? else {
                return Ok(None);
            };
            let status = resp.status();
            let body: Value = resp.json().await.unwrap_or_default();
            if !status.is_success() {
                bail!(refusal(status, &body));
            }
            let listed = chat_models(&body);
            let email = session.email(&token).await;
            Ok(Some(Connection {
                account: email.unwrap_or_else(|| "Signed in".into()),
                detail: None,
                models: picker_models(&listed),
                upstream: Some(Arc::new(GrokUpstream {
                    session: session.clone(),
                    models: listed.iter().map(ListedModel::upstream_model).collect(),
                })),
                env: Vec::new(),
            }))
        })
    }

    fn login(&self, prompt: PromptFn) -> BoxFuture<'_, Result<()>> {
        Box::pin(async move {
            let session = grok_auth::session();
            let code = session.start_sign_in().await?;
            prompt(LoginPrompt::DeviceCode {
                url: code.url().into(),
                code: code.user_code.clone(),
            });
            session.finish_sign_in(&code).await
        })
    }

    fn logout(&self) -> BoxFuture<'_, Result<()>> {
        Box::pin(grok_auth::session().sign_out())
    }

    fn usage(&self) -> BoxFuture<'_, Result<Option<Usage>>> {
        Box::pin(async move {
            let (marker, value) = consts::BILLING_MARKER;
            let request = grok_auth::http_client()
                .get(consts::BILLING_URL)
                .header(marker, value)
                .timeout(USAGE_TIMEOUT);
            let Some((_, resp)) = send(grok_auth::session(), request).await? else {
                return Ok(None);
            };
            if !resp.status().is_success() {
                bail!(
                    "xAI doesn't tell this plan's usage (HTTP {})",
                    resp.status()
                );
            }
            let mut result = Usage::new(None, None);
            usage::parse_grok_billing(&resp.json().await?, &mut result);
            Ok(Some(result))
        })
    }
}

/// The answer to `request`, a GET, and the access token it was sent with;
/// `None` when signed out. A token refused before its time is replaced once.
async fn send(
    session: &Arc<GrokSession>,
    request: RequestBuilder,
) -> Result<Option<(String, Response)>> {
    let mut retried = false;
    loop {
        let Some(token) = session.access_token().await? else {
            return Ok(None);
        };
        let attempt = request.try_clone().context("request can't be repeated")?;
        let resp = attempt
            .bearer_auth(&token)
            .send()
            .await
            .context("Could not reach xAI")?;
        if resp.status() != StatusCode::UNAUTHORIZED || retried {
            return Ok(Some((token, resp)));
        }
        session.refused(&token).await;
        retried = true;
    }
}

/// Why xAI didn't list its models.
fn refusal(status: StatusCode, body: &Value) -> String {
    let why = body["error"]
        .as_str()
        .or_else(|| body["error"]["message"].as_str());
    let why = why.map(|w| format!(" xAI says: {w}")).unwrap_or_default();
    match status.as_u16() {
        402 | 403 => format!(
            "This Grok account can't use models outside Grok's own apps. Check that its plan \
             includes API access.{why}"
        ),
        _ => format!("Could not list Grok's models (HTTP {status}).{why}"),
    }
}

/// The models of a `GET /models` reply that agents can use. Image and video
/// models have no text price, and multi-agent ones take no client tools.
fn chat_models(body: &Value) -> Vec<ListedModel> {
    let other: Vec<&str> = body["data"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|m| m["completion_text_token_price"].as_u64().unwrap_or(0) == 0)
        .filter_map(|m| m["id"].as_str())
        .collect();
    let endpoints = [RESPONSES_PATH.to_string(), CHAT_PATH.to_string()];
    let mut models = parse_models(body, &endpoints);
    models.retain(|m| !other.contains(&m.id.as_str()) && !m.id.contains("multi-agent"));
    for m in &mut models {
        m.vendor = "xai".into();
        m.name = display_name(&m.id);
    }
    let created = |id: &str| {
        let listed = body["data"].as_array().into_iter().flatten();
        let entry = listed.into_iter().find(|m| m["id"] == id);
        entry.and_then(|m| m["created"].as_u64())
    };
    // General models first, each kind newest first. By date, not number:
    // xAI released 4.20 before 4.3.
    models.sort_by_cached_key(|m| (!is_general(&m.id), Reverse(created(&m.id)), m.id.clone()));
    models
}

fn picker_models(listed: &[ListedModel]) -> Vec<ModelInfo> {
    let mut models: Vec<ModelInfo> = listed.iter().map(ListedModel::model_info).collect();
    // Sorted newest first.
    if let Some(newest) = models.iter_mut().find(|m| is_general(&m.id)) {
        newest.is_default = true;
    }
    models
}

/// Whether `id` is a general model, `grok-4.7`, and not a variant.
fn is_general(id: &str) -> bool {
    id.strip_prefix("grok-")
        .is_some_and(|version| version.split('.').all(|n| n.parse::<u32>().is_ok()))
}

/// `grok-build-0.1` → `Grok Build 0.1`.
fn display_name(id: &str) -> String {
    id.split('-')
        .map(|word| {
            let mut chars = word.chars();
            chars.next().map_or_else(String::new, |c| {
                c.to_uppercase().chain(chars).collect::<String>()
            })
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn offers_the_models_agents_can_use() {
        let body = json!({"data": [
            {"id": "grok-4.20", "created": 100, "completion_text_token_price": 60000},
            {"id": "grok-4.3", "created": 200, "context_length": 1000000, "completion_text_token_price": 25000},
            {"id": "grok-4.7", "created": 300, "context_length": 256000, "completion_text_token_price": 60000,
             "capabilities": {"reasoning_effort": ["low", "high"],
                              "default_reasoning_effort": "high"}},
            {"id": "grok-build-0.1", "created": 400, "completion_text_token_price": 20000},
            {"id": "grok-4.20-multi-agent-0309", "completion_text_token_price": 60000},
            {"id": "grok-imagine-image", "image_price": 200000000},
        ]});
        let listed = chat_models(&body);
        let models = picker_models(&listed);
        let ids: Vec<&str> = models.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, ["grok-4.7", "grok-4.3", "grok-4.20", "grok-build-0.1"]);
        assert_eq!(models[3].name, "Grok Build 0.1");
        let defaults: Vec<bool> = models.iter().map(|m| m.is_default).collect();
        assert_eq!(defaults, [true, false, false, false]);
        assert_eq!(models[0].context_window, Some(256_000));
        let effort = models[0].effort.as_ref().unwrap();
        assert!(effort.supports("low") && !effort.supports("medium"));
        assert_eq!(effort.default.as_deref(), Some("high"));
        // Nothing listed means nothing known, whatever the name suggests.
        assert!(models[1].effort.is_none());
        assert_eq!(listed[0].upstream_model().vendor, "xai");
    }

    #[test]
    fn tells_general_models_from_variants() {
        assert!(is_general("grok-5") && is_general("grok-4.20"));
        for variant in ["grok-5-beta", "grok-4.20-0309-reasoning", "grok-build-0.1"] {
            assert!(!is_general(variant), "{variant}");
        }
    }

    /// The gateway's way to a new token once xAI refused one early.
    #[tokio::test]
    async fn a_refused_token_is_not_given_again() {
        use axum::{Json, Router, routing::post};
        use std::sync::atomic::{AtomicU32, Ordering};

        struct Stored;
        impl grok_auth::TokenStore for Stored {
            fn load(&self) -> Result<Option<String>> {
                Ok(Some("r".into()))
            }
            fn save(&self, _: &str) -> Result<()> {
                Ok(())
            }
            fn clear(&self) -> Result<()> {
                Ok(())
            }
        }
        let issued = Arc::new(AtomicU32::new(0));
        let app = Router::new().route(
            "/token",
            post(move || async move {
                let n = issued.fetch_add(1, Ordering::SeqCst);
                Json(json!({"access_token": format!("a{n}"), "expires_in": 21600}))
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let issuer = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let upstream = GrokUpstream {
            session: Arc::new(GrokSession::new(&issuer, Arc::new(Stored))),
            models: Vec::new(),
        };
        let first = upstream.credentials().await.unwrap();
        assert_eq!(first.headers[0].1, "Bearer a0");
        assert!(upstream.credentials_refused(&first).await);
        let second = upstream.credentials().await.unwrap();
        assert_eq!(second.headers[0].1, "Bearer a1");
    }

    #[test]
    fn a_refused_plan_is_told_apart() {
        let body = json!({"code": "x", "error": "No API access"});
        let plan = refusal(StatusCode::FORBIDDEN, &body);
        assert!(plan.contains("plan includes API access"), "{plan}");
        assert!(plan.contains("No API access"), "{plan}");
        let down = refusal(StatusCode::BAD_GATEWAY, &Value::Null);
        assert!(down.contains("502"), "{down}");
    }
}
