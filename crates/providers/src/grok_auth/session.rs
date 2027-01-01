use std::{
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use anyhow::{Context as _, Result, bail};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use serde_json::Value;
use tokio::sync::Mutex;

use super::{
    TokenReply,
    consts::CLIENT_ID,
    device::{self, DeviceCode, REQUEST_TIMEOUT},
};

/// Where the refresh token is kept. Calls may block.
pub trait TokenStore: Send + Sync + 'static {
    fn load(&self) -> Result<Option<String>>;
    fn save(&self, refresh_token: &str) -> Result<()>;
    fn clear(&self) -> Result<()>;
}

/// An access token is replaced this long before it expires.
const EARLY: Duration = Duration::from_secs(5 * 60);
/// How long a token that is still valid is used before trying to replace it
/// again, after that failed: a refresh that hangs holds up every request.
const RETRY_AFTER: Duration = Duration::from_secs(60);
/// How long signing out waits for xAI to revoke the token.
const REVOKE_TIMEOUT: Duration = Duration::from_secs(5);

const SIGN_IN_AGAIN: &str = "The Grok sign-in is no longer valid. Sign in to Grok again.";

#[derive(Clone)]
struct Access {
    token: String,
    expires_at: SystemTime,
}

impl Access {
    fn lasts(&self, at_least: Duration) -> bool {
        SystemTime::now() + at_least < self.expires_at
    }
}

#[derive(Default)]
struct State {
    access: Option<Access>,
    /// A refresh token the store wouldn't take: the one it holds is spent.
    unsaved: Option<String>,
    /// Not before then is a token that still works replaced early.
    retry_at: Option<SystemTime>,
}

/// A Grok sign-in that hands out fresh access tokens on demand.
pub struct GrokSession {
    http: reqwest::Client,
    issuer: String,
    store: Arc<dyn TokenStore>,
    /// Locked throughout a refresh: a refresh token works once.
    state: Mutex<State>,
}

/// How xAI answered a refresh.
enum Refreshed {
    Tokens(TokenReply),
    /// The refresh token is spent or revoked.
    Rejected,
}

impl GrokSession {
    pub fn new(issuer: &str, store: Arc<dyn TokenStore>) -> Self {
        Self {
            http: super::http_client(),
            issuer: issuer.into(),
            store,
            state: Mutex::default(),
        }
    }

    pub async fn start_sign_in(&self) -> Result<DeviceCode> {
        device::start(&self.http, &self.issuer).await
    }

    /// Waits until the user approved `code`, then keeps the sign-in.
    pub async fn finish_sign_in(&self, code: &DeviceCode) -> Result<()> {
        let reply = device::poll(&self.http, &self.issuer, code).await?;
        let refresh = reply.refresh_token.clone().context("no refresh token")?;
        let mut state = self.state.lock().await;
        let store = self.store.clone();
        crate::blocking(move || store.save(&refresh))
            .await
            .context("Could not keep the Grok sign-in in the keychain")?;
        *state = State {
            access: access_of(&reply),
            ..State::default()
        };
        Ok(())
    }

    /// A valid access token, refreshed when it is about to expire; `None`
    /// when signed out.
    pub async fn access_token(self: &Arc<Self>) -> Result<Option<String>> {
        // In a task of its own: dropping a request halfway through a refresh
        // would lose the new refresh token after the old one was spent.
        let this = self.clone();
        tokio::spawn(async move { this.fresh().await }).await?
    }

    /// Forgets `token`, which the API refused, so the next one is new.
    pub async fn refused(&self, token: &str) {
        let mut state = self.state.lock().await;
        if state.access.as_ref().is_some_and(|a| a.token == token) {
            state.access = None;
        }
    }

    async fn fresh(&self) -> Result<Option<String>> {
        let mut state = self.state.lock().await;
        let waiting = state.retry_at.is_some_and(|at| SystemTime::now() < at);
        let enough = if waiting { Duration::ZERO } else { EARLY };
        if let Some(access) = state.access.as_ref().filter(|a| a.lasts(enough)) {
            return Ok(Some(access.token.clone()));
        }
        let mut refresh = match &state.unsaved {
            Some(unsaved) => unsaved.clone(),
            None => match self.load().await? {
                Some(stored) => stored,
                None => {
                    state.access = None;
                    return Ok(None);
                }
            },
        };
        let mut retried = false;
        let reply = loop {
            match self.refresh(&refresh).await {
                Ok(Refreshed::Tokens(reply)) => break reply,
                Ok(Refreshed::Rejected) => {
                    // Another Girard may have used it and stored its successor.
                    match self.load().await? {
                        Some(stored) if stored != refresh && !retried => {
                            refresh = stored;
                            retried = true;
                        }
                        _ => bail!(SIGN_IN_AGAIN),
                    }
                }
                Err(err) => {
                    // The token at hand may still do.
                    if let Some(access) = state.access.clone()
                        && access.lasts(Duration::ZERO)
                    {
                        tracing::warn!("refreshing the Grok sign-in: {err:#}");
                        state.retry_at = Some(SystemTime::now() + RETRY_AFTER);
                        return Ok(Some(access.token));
                    }
                    return Err(err);
                }
            }
        };
        let next = reply.refresh_token.clone().unwrap_or(refresh);
        let store = self.store.clone();
        let saving = next.clone();
        state.unsaved = match crate::blocking(move || store.save(&saving)).await {
            Ok(()) => None,
            Err(err) => {
                tracing::warn!("saving the Grok sign-in: {err:#}");
                Some(next)
            }
        };
        state.access = access_of(&reply);
        state.retry_at = None;
        Ok(state.access.as_ref().map(|a| a.token.clone()))
    }

    async fn load(&self) -> Result<Option<String>> {
        let store = self.store.clone();
        crate::blocking(move || store.load()).await
    }

    async fn refresh(&self, refresh_token: &str) -> Result<Refreshed> {
        let resp = self
            .http
            .post(format!("{}/token", self.issuer))
            .header("accept", "application/json")
            .form(&[
                ("grant_type", "refresh_token"),
                ("client_id", CLIENT_ID),
                ("refresh_token", refresh_token),
            ])
            .timeout(REQUEST_TIMEOUT)
            .send()
            .await
            .context("Could not reach xAI to refresh the Grok sign-in")?;
        let status = resp.status();
        let reply: TokenReply = resp.json().await.unwrap_or_default();
        if status.is_success() && reply.access_token.is_some() {
            return Ok(Refreshed::Tokens(reply));
        }
        if reply.error.as_deref() == Some("invalid_grant") || status.as_u16() == 401 {
            return Ok(Refreshed::Rejected);
        }
        match reply.error_description.or(reply.error) {
            Some(why) => bail!("xAI didn't refresh the Grok sign-in: {why}"),
            None => bail!("xAI didn't refresh the Grok sign-in (HTTP {status})"),
        }
    }

    /// The signed-in account's email, when xAI tells it.
    pub async fn email(&self, access_token: &str) -> Option<String> {
        let resp = self
            .http
            .get(format!("{}/userinfo", self.issuer))
            .bearer_auth(access_token)
            .timeout(REQUEST_TIMEOUT)
            .send()
            .await
            .and_then(|r| r.error_for_status());
        match resp {
            Ok(resp) => resp.json::<Value>().await.ok()?["email"]
                .as_str()
                .map(str::to_string),
            Err(err) => {
                tracing::warn!("reading the Grok account: {err}");
                None
            }
        }
    }

    /// Revokes the sign-in, if xAI can be reached, and forgets it.
    pub async fn sign_out(&self) -> Result<()> {
        let mut state = self.state.lock().await;
        let token = match state.unsaved.take() {
            Some(unsaved) => Some(unsaved),
            None => self.load().await.unwrap_or_default(),
        };
        state.access = None;
        if let Some(token) = token {
            let revoked = self
                .http
                .post(format!("{}/revoke", self.issuer))
                .form(&[
                    ("token", token.as_str()),
                    ("token_type_hint", "refresh_token"),
                    ("client_id", CLIENT_ID),
                ])
                .timeout(REVOKE_TIMEOUT)
                .send()
                .await
                .and_then(|r| r.error_for_status());
            if let Err(err) = revoked {
                tracing::warn!("revoking the Grok sign-in: {err}");
            }
        }
        let store = self.store.clone();
        crate::blocking(move || store.clear()).await
    }
}

/// The access token of a reply and when it expires: as the reply says, else
/// as the token itself does, else in an hour.
fn access_of(reply: &TokenReply) -> Option<Access> {
    let token = reply.access_token.clone()?;
    let expires_at = match reply.expires_in {
        Some(seconds) => SystemTime::now() + Duration::from_secs(seconds),
        None => jwt_expiry(&token).unwrap_or(SystemTime::now() + Duration::from_secs(3600)),
    };
    Some(Access { token, expires_at })
}

pub(super) fn jwt_expiry(token: &str) -> Option<SystemTime> {
    let claims = URL_SAFE_NO_PAD.decode(token.split('.').nth(1)?).ok()?;
    let claims: Value = serde_json::from_slice(&claims).ok()?;
    UNIX_EPOCH.checked_add(Duration::from_secs(claims["exp"].as_u64()?))
}
