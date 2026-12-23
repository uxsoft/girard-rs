//! The MCP servers given to every harness. Their definitions live in
//! `mcp.json`; env var and header values, and the sign-ins of servers that
//! use OAuth ([`crate::mcp_oauth`]), live in the OS keychain and only in
//! memory otherwise.

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::Arc;

use agent_core::{McpServer, McpTransport};
use anyhow::{Context as _, Result};
use gpui_kit::*;
use serde::{Deserialize, Serialize};

use crate::{mcp_oauth, mcp_probe, runtime, store};

const SECRET_ACCOUNT: &str = "values";

fn secret_service(id: &str) -> String {
    format!("{}mcp.{id}", secrets::SERVICE_PREFIX)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum McpKind {
    Stdio,
    Http,
}

/// A server as saved in `mcp.json`, without its secret values.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct McpServerConfig {
    pub id: String,
    pub name: String,
    #[serde(default = "enabled")]
    pub enabled: bool,
    pub kind: McpKind,
    #[serde(default)]
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub url: String,
    /// Env vars (stdio) or headers (HTTP) whose values are in the keychain.
    #[serde(default)]
    pub value_names: Vec<String>,
    /// Whether the user signs in to it with OAuth (HTTP only).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub oauth: bool,
    /// The name Girard registers under when signing in with OAuth; `None`
    /// for [`mcp_oauth::default_client_name`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oauth_client_name: Option<String>,
    /// The client Girard signs in as when the server can't register one
    /// itself; `None` registers one (HTTP with OAuth only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oauth_client: Option<mcp_oauth::PresetClient>,
    /// The user trusts it: harnesses run its tools without asking. Only the
    /// user sets this, from a permission card or Settings.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub trusted: bool,
    /// Told to every agent given this server: when to use it, and what to
    /// prefer it over. Marketplace entries bring it.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub instructions: String,
}

fn enabled() -> bool {
    true
}

impl McpServerConfig {
    /// `npx -y server` or the URL, for the settings list.
    pub fn summary(&self) -> String {
        match self.kind {
            McpKind::Stdio => std::iter::once(self.command.as_str())
                .chain(self.args.iter().map(String::as_str))
                .map(|a| shlex::try_quote(a).map_or_else(|_| a.to_string(), |q| q.into_owned()))
                .collect::<Vec<_>>()
                .join(" "),
            McpKind::Http => self.url.clone(),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct McpFile {
    #[serde(default)]
    pub servers: Vec<McpServerConfig>,
}

/// What the settings form submits. A value of `None` keeps the stored one.
pub struct McpDraft {
    pub name: String,
    pub kind: McpKind,
    pub command: String,
    pub args: Vec<String>,
    pub url: String,
    pub values: Vec<(String, Option<String>)>,
    pub oauth: bool,
    pub oauth_client_name: Option<String>,
    pub oauth_client: Option<mcp_oauth::PresetClient>,
    /// What agents are told about the server; `None` keeps the stored text.
    pub instructions: Option<String>,
}

/// A server left out of a session.
#[derive(Clone, Debug, PartialEq)]
pub struct McpSkip {
    pub note: String,
    /// The server's id, when signing in to it would bring it back.
    pub sign_in: Option<String>,
}

impl McpSkip {
    fn note(note: String) -> Self {
        Self {
            note,
            sign_in: None,
        }
    }
}

/// [`McpHub::problem`] of an OAuth server nobody is signed in to.
pub const SIGN_IN_NEEDED: &str = "Sign in needed";

/// Whether Settings offers to sign in to `s` with OAuth when it turns
/// Girard away: a remote server without an Authorization header of its own.
pub fn offers_sign_in(s: &McpServerConfig) -> bool {
    s.kind == McpKind::Http
        && !s
            .value_names
            .iter()
            .any(|name| name.eq_ignore_ascii_case("authorization"))
}

/// Secret values of one server, as loaded from the keychain.
type Values = BTreeMap<String, String>;

/// Whether Girard could talk to a server (see [`crate::mcp_probe`]).
#[derive(Clone, Debug, PartialEq)]
pub enum McpCheck {
    Checking,
    /// It answered; what it speaks and offers.
    Connected(ServerReport),
    /// The server turned the request away (HTTP 401 or 403).
    NeedsAuth,
    Failed(String),
}

/// What a server that answered speaks and offers.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ServerReport {
    /// The protocol revision it speaks, such as `2026-07-28`.
    pub protocol: Option<String>,
    /// It speaks the stateless revision ([`mcp_client::protocol::MODERN`]).
    pub modern: bool,
    /// The names of its tools.
    pub tools: Vec<String>,
    pub prompts: Vec<Offered>,
    pub skills: Vec<Offered>,
    /// It runs long tool calls as tasks (`io.modelcontextprotocol/tasks`).
    pub tasks: bool,
    /// Its tools come with screens of their own (`io.modelcontextprotocol/ui`).
    pub apps: bool,
}

impl ServerReport {
    /// A legacy server offering only `tools`.
    #[cfg(test)]
    pub fn with_tools(tools: &[&str]) -> Self {
        Self {
            tools: tools.iter().map(|t| t.to_string()).collect(),
            ..Self::default()
        }
    }
}

/// A prompt or skill a server offers.
#[derive(Clone, Debug, PartialEq)]
pub struct Offered {
    pub name: String,
    pub description: String,
}

/// The latest check of each server. Kept apart from [`McpHub`], whose
/// observers sync agents and refresh sessions on every change.
#[derive(Default)]
pub struct McpChecks {
    /// By server id: the config that was checked, and how it went.
    results: HashMap<String, (McpServer, McpCheck)>,
}

impl McpChecks {
    fn start(&mut self, id: String, server: McpServer, cx: &mut Context<Self>) {
        self.results
            .insert(id.clone(), (server.clone(), McpCheck::Checking));
        cx.spawn(async move |this, cx| {
            let probed = server.clone();
            let check = runtime::on_tokio(async move { Ok(mcp_probe::probe(server).await) })
                .await
                .unwrap_or_else(|err| McpCheck::Failed(format!("{err:#}")));
            this.update(cx, |this, cx| {
                // A newer check of a changed config may have replaced this one.
                if let Some(entry) = this.results.get_mut(&id)
                    && entry.0 == probed
                {
                    entry.1 = check;
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
        cx.notify();
    }
}

pub struct McpHub {
    path: PathBuf,
    servers: Vec<McpServerConfig>,
    /// Why `mcp.json` couldn't be read; it is then never saved over.
    load_error: Option<String>,
    /// Loaded keychain values by server id; an error if they couldn't be read.
    values: HashMap<String, Result<Values, String>>,
    /// Whether the startup keychain read has finished.
    loaded: bool,
    revision: u64,
    checks: Entity<McpChecks>,
    /// Where OAuth servers' sign-ins live: [`mcp_oauth::proxy`], except
    /// in tests.
    oauth: Arc<mcp_oauth::Proxy>,
}

impl McpHub {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let path = store::data_dir().join("mcp.json");
        let (servers, load_error) = match store::load_json::<McpFile>(&path) {
            Ok(file) => (file.unwrap_or_default().servers, None),
            Err(error) => (Vec::new(), Some(error)),
        };
        // Each server's id and whether it signs in with OAuth.
        let ids = servers.iter().map(|s| (s.id.clone(), s.oauth)).collect();
        cx.spawn(async move |this, cx| {
            let loaded = cx
                .background_executor()
                .spawn(async move {
                    // Finds out whether secrets will survive a reboot.
                    secrets::probe();
                    load_all(ids)
                })
                .await;
            this.update(cx, |this, cx| {
                this.values.extend(loaded.values);
                this.sign_in_loaded(loaded.grants, cx);
                this.loaded = true;
                this.revision += 1;
                cx.notify();
            })
            .ok();
        })
        .detach();
        // Signing in or out, here or while a harness's request goes
        // through the proxy, changes what Settings shows.
        let oauth = mcp_oauth::proxy().clone();
        let mut changes = oauth.subscribe();
        cx.spawn(async move |this, cx| {
            while changes.changed().await.is_ok() {
                if this.update(cx, |_, cx| cx.notify()).is_err() {
                    break;
                }
            }
        })
        .detach();
        // A server asking for a wider sign-in changes only what Settings
        // shows, not what sessions get, so it redraws the checks.
        let checks = cx.new(|_| McpChecks::default());
        let mut wider = oauth.subscribe_wider();
        let redraw = checks.downgrade();
        cx.spawn(async move |_, cx| {
            while wider.changed().await.is_ok() {
                if redraw.update(cx, |_, cx| cx.notify()).is_err() {
                    break;
                }
            }
        })
        .detach();
        Self {
            path,
            servers,
            load_error,
            values: HashMap::new(),
            loaded: false,
            revision: 0,
            checks,
            oauth,
        }
    }

    pub fn ready(&self) -> bool {
        self.loaded
    }

    /// Why `mcp.json` couldn't be read, if it couldn't.
    pub fn load_error(&self) -> Option<&str> {
        self.load_error.as_deref()
    }

    /// Fails while `mcp.json` couldn't be read, so it isn't saved over.
    fn writable(&self) -> Result<()> {
        match &self.load_error {
            Some(error) => anyhow::bail!("{error}"),
            None => Ok(()),
        }
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn servers(&self) -> &[McpServerConfig] {
        &self.servers
    }

    pub fn server(&self, id: &str) -> Option<&McpServerConfig> {
        self.servers.iter().find(|s| s.id == id)
    }

    /// Why a server's values can't be used, if they can't.
    pub fn problem(&self, id: &str) -> Option<String> {
        match self.values.get(id) {
            Some(Err(err)) => Some(err.clone()),
            Some(Ok(values)) => {
                let missing = self
                    .server(id)?
                    .value_names
                    .iter()
                    .filter(|name| !values.contains_key(*name))
                    .cloned()
                    .collect::<Vec<_>>();
                if !missing.is_empty() {
                    Some(format!("Enter secret values for {}", missing.join(", ")))
                } else if self.server(id).is_some_and(|s| s.oauth) && !self.signed_in(id) {
                    Some(SIGN_IN_NEEDED.into())
                } else {
                    None
                }
            }
            None if self.loaded => Some("Values not loaded".into()),
            _ => None,
        }
    }

    /// Whether the user is signed in to OAuth server `id`.
    pub fn signed_in(&self, id: &str) -> bool {
        self.server(id)
            .is_some_and(|s| self.oauth.signed_in(id, &s.url))
    }

    /// What OAuth server `id` asked a wider sign-in for, since it was last
    /// signed in to.
    pub fn wider_sign_in(&self, id: &str) -> Option<mcp_oauth::WiderSignIn> {
        self.signed_in(id)
            .then(|| self.oauth.wider_sign_in(id))
            .flatten()
    }

    /// Hands the sign-ins read from the keychain to the proxy.
    /// Then signs out of any whose server names another authorization
    /// server than the one that issued its grant.
    fn sign_in_loaded(&self, grants: Vec<(String, mcp_oauth::Grant)>, cx: &mut Context<Self>) {
        let mut issued = Vec::new();
        for (id, grant) in grants {
            if let Some(s) = self.server(&id).filter(|s| s.oauth) {
                let service = secret_service(&id);
                if grant.issuer.is_some() {
                    issued.push((id.clone(), s.url.clone(), grant.clone()));
                }
                self.oauth.set(&id, &s.url, Some(service), grant);
            }
        }
        if issued.is_empty() {
            return;
        }
        cx.spawn(async move |this, cx| {
            for (id, url, grant) in issued {
                let checked_url = url.clone();
                let moved = runtime::on_tokio(async move {
                    Ok(mcp_oauth::moved_issuer(&checked_url, &grant).await)
                })
                .await
                .ok()
                .flatten();
                let Some(moved) = moved else { continue };
                tracing::warn!("MCP server {id} now signs in at {moved}; signing out of it");
                this.update(cx, |this, cx| {
                    // Unless it was changed or signed in again meanwhile.
                    if this.server(&id).is_some_and(|s| s.url == url) {
                        this.sign_out(&id, cx);
                    }
                })
                .ok();
            }
        })
        .detach();
    }

    /// Signs in to server `id` in the system browser, turning OAuth on for
    /// it. Dropping the task stops waiting for the user.
    pub fn sign_in(&mut self, id: &str, cx: &mut Context<Self>) -> Task<Result<()>> {
        let Some(server) = self.server(id).cloned() else {
            return Task::ready(Err(anyhow::anyhow!("No such MCP server.")));
        };
        if server.kind != McpKind::Http {
            return Task::ready(Err(anyhow::anyhow!(
                "Only remote (HTTP) servers sign in with OAuth."
            )));
        }
        let id = id.to_string();
        let service = secret_service(&id);
        let client_name = server
            .oauth_client_name
            .clone()
            .unwrap_or_else(|| mcp_oauth::default_client_name(&server.url));
        let preset = server.oauth_client.clone();
        let more = self.wider_sign_in(&id).map(|w| w.scope).unwrap_or_default();
        cx.spawn(async move |this, cx| {
            let (url, name) = (server.url.clone(), server.name.clone());
            let grant = runtime::on_tokio_cancellable(async move {
                mcp_oauth::sign_in_wider(
                    &url,
                    &name,
                    &client_name,
                    preset.as_ref(),
                    &more,
                    |page| crate::launch::open_url(page),
                )
                .await
            })
            .await?;
            let (saved, keychain) = (grant.clone(), service.clone());
            cx.background_executor()
                .spawn(async move { mcp_oauth::save_grant(&keychain, &saved) })
                .await?;
            this.update(cx, |this, cx| {
                let Some(current) = this.servers.iter_mut().find(|s| s.id == id) else {
                    anyhow::bail!("The server was removed while you signed in.");
                };
                anyhow::ensure!(
                    current.url == server.url,
                    "The server's URL changed while you signed in."
                );
                let turned_on = !current.oauth;
                current.oauth = true;
                this.oauth.set(&id, &server.url, Some(service), grant);
                this.revision += 1;
                if turned_on {
                    this.write()?;
                }
                cx.notify();
                this.recheck(&id, cx);
                Ok(())
            })?
        })
    }

    /// Forgets the sign-in to server `id`; it stays an OAuth server.
    pub fn sign_out(&mut self, id: &str, cx: &mut Context<Self>) {
        self.oauth.clear(id);
        let service = secret_service(id);
        cx.background_executor()
            .spawn(async move {
                if let Err(err) = mcp_oauth::clear_grant(&service) {
                    tracing::warn!("{err:#}");
                }
            })
            .detach();
        self.revision += 1;
        cx.notify();
    }

    /// The enabled servers ready to hand to a harness, and notes about any
    /// that had to be left out.
    #[cfg(test)]
    pub fn resolved(&self) -> (Vec<McpServer>, Vec<McpSkip>) {
        self.resolved_excluding(&[])
    }

    pub fn resolved_excluding(&self, excluded: &[String]) -> (Vec<McpServer>, Vec<McpSkip>) {
        let mut servers = Vec::new();
        let mut skipped = Vec::new();
        for s in self
            .servers
            .iter()
            .filter(|s| s.enabled && !excluded.contains(&s.id))
        {
            match self.resolve(s) {
                Ok(server) => servers.push(server),
                Err(note) => skipped.push(note),
            }
        }
        (servers, skipped)
    }

    /// What agents are told about the servers a session gets: the enabled
    /// ones not in `excluded` that resolve, as [`Self::resolved_excluding`]
    /// hands them out. A Markdown block, empty when none has any. Matched
    /// by id, never by the name of a server in the session, which may be
    /// one of Girard's own.
    pub fn instructions_block(&self, excluded: &[String]) -> String {
        let notes: Vec<String> = self
            .servers
            .iter()
            .filter(|s| s.enabled && !excluded.contains(&s.id))
            .filter(|s| !s.instructions.trim().is_empty())
            .filter(|s| self.resolve(s).is_ok())
            .map(|s| {
                format!(
                    "## {} (`{}` MCP server)\n{}",
                    s.name,
                    s.id,
                    s.instructions.trim()
                )
            })
            .collect();
        if notes.is_empty() {
            return String::new();
        }
        format!("\n# MCP server notes\n\n{}\n", notes.join("\n\n"))
    }

    /// Server `id` with its secret values, enabled or not, or why it can't
    /// be started.
    pub fn resolve_one(&self, id: &str) -> Result<McpServer, String> {
        let s = self.server(id).ok_or("No such MCP server.")?;
        self.resolve(s).map_err(|skip| skip.note)
    }

    /// `s` with its secret values, or a note on why it has to be left out.
    /// An OAuth server goes through [`mcp_oauth::proxy`], which adds the
    /// user's token.
    fn resolve(&self, s: &McpServerConfig) -> Result<McpServer, McpSkip> {
        let none = Values::new();
        let values = match self.values.get(&s.id) {
            Some(Ok(values)) => values,
            Some(Err(err)) => {
                return Err(McpSkip::note(format!(
                    "MCP server {} left out: {err}",
                    s.name
                )));
            }
            None if s.value_names.is_empty() => &none,
            None => {
                return Err(McpSkip::note(format!(
                    "MCP server {} left out: its values are still loading from the keychain",
                    s.name
                )));
            }
        };
        if s.value_names.iter().any(|name| !values.contains_key(name)) {
            return Err(McpSkip::note(format!(
                "MCP server {} left out: enter its secret values in Settings.",
                s.name
            )));
        }
        let mut values: Vec<(String, String)> = s
            .value_names
            .iter()
            .map(|name| (name.clone(), values.get(name).cloned().unwrap_or_default()))
            .collect();
        let transport = match s.kind {
            McpKind::Stdio => McpTransport::Stdio {
                command: s.command.clone(),
                args: s.args.clone(),
                env: values,
            },
            McpKind::Http if s.oauth => {
                let (url, secret) = self.oauth.route(&s.id, &s.url).map_err(|miss| match miss {
                    mcp_oauth::Miss::SignedOut => McpSkip {
                        note: format!(
                            "MCP server {} left out: you aren't signed in to it.",
                            s.name
                        ),
                        sign_in: Some(s.id.clone()),
                    },
                    mcp_oauth::Miss::NotRunning => McpSkip::note(format!(
                        "MCP server {} left out: Girard's local server for OAuth sign-ins \
isn't running.",
                        s.name
                    )),
                })?;
                // The proxy sets the server's own Authorization.
                values.retain(|(name, _)| !name.eq_ignore_ascii_case("authorization"));
                values.push(("Authorization".into(), format!("Bearer {secret}")));
                McpTransport::Http {
                    url,
                    headers: values,
                }
            }
            McpKind::Http => McpTransport::Http {
                url: s.url.clone(),
                headers: values,
            },
        };
        Ok(McpServer {
            name: s.id.clone(),
            transport,
            tool_timeout_secs: None,
            trusted: s.trusted,
        })
    }

    /// Which of server `id`'s value names have a stored value; `None` while
    /// they are loading or couldn't be read.
    pub fn stored_names(&self, id: &str) -> Option<Vec<String>> {
        let values = match self.values.get(id) {
            Some(Ok(values)) => values,
            Some(Err(_)) => return None,
            None if self.loaded => return Some(Vec::new()),
            None => return None,
        };
        Some(
            self.server(id)?
                .value_names
                .iter()
                .filter(|name| values.contains_key(*name))
                .cloned()
                .collect(),
        )
    }

    pub fn checks(&self) -> &Entity<McpChecks> {
        &self.checks
    }

    /// The latest check of `s`, unless its config changed since.
    pub fn check(&self, s: &McpServerConfig, cx: &App) -> Option<McpCheck> {
        let (checked, check) = self.checks.read(cx).results.get(&s.id)?;
        let current = self.resolve(s).ok().filter(|_| s.enabled)?;
        (*checked == current).then(|| check.clone())
    }

    /// Enabled servers that can start but haven't been checked as they are.
    fn unchecked(&self, cx: &App) -> Vec<(String, McpServer)> {
        let results = &self.checks.read(cx).results;
        self.servers
            .iter()
            .filter(|s| s.enabled)
            .filter_map(|s| {
                let server = self.resolve(s).ok()?;
                let current = results.get(&s.id).is_some_and(|(c, _)| *c == server);
                (!current).then(|| (s.id.clone(), server))
            })
            .collect()
    }

    pub fn has_unchecked(&self, cx: &App) -> bool {
        !self.unchecked(cx).is_empty()
    }

    /// Checks every server that [`Self::has_unchecked`] counts.
    pub fn check_unchecked(&self, cx: &mut App) {
        let todo = self.unchecked(cx);
        if !todo.is_empty() {
            self.checks.update(cx, |c, cx| {
                for (id, server) in todo {
                    c.start(id, server, cx);
                }
            });
        }
    }

    /// Records `checks` as the latest checks of those servers, as if they
    /// had just run.
    #[cfg(test)]
    pub(crate) fn seed_checks_preview(&self, checks: &[(&str, McpCheck)], cx: &mut App) {
        for (id, check) in checks {
            if let Ok(server) = self.resolve_one(id) {
                self.checks.update(cx, |c, cx| {
                    c.results.insert(id.to_string(), (server, check.clone()));
                    cx.notify();
                });
            }
        }
    }

    /// Checks server `id` again, unless a check is running.
    pub fn recheck(&self, id: &str, cx: &mut App) {
        let Some(s) = self.server(id) else {
            return;
        };
        if !s.enabled || self.check(s, cx) == Some(McpCheck::Checking) {
            return;
        }
        if let Ok(server) = self.resolve(s) {
            self.checks
                .update(cx, |c, cx| c.start(id.to_string(), server, cx));
        }
    }

    /// Adds (`id` = `None`) or updates a server, answering with its id. The
    /// keychain is written in the background, since it may prompt to unlock.
    pub fn save(
        &mut self,
        id: Option<String>,
        draft: McpDraft,
        cx: &mut Context<Self>,
    ) -> Task<Result<String>> {
        if let Err(error) = self.writable() {
            return Task::ready(Err(error));
        }
        let id = id.unwrap_or_else(|| self.new_id(&draft.name));
        let old = match self.values.get(&id) {
            Some(Ok(values)) => values.clone(),
            _ => Values::new(),
        };
        let values: Values = draft
            .values
            .iter()
            .filter_map(|(name, value)| {
                let value = value.clone().or_else(|| old.get(name).cloned())?;
                Some((name.clone(), value))
            })
            .collect();
        let oauth = draft.oauth && draft.kind == McpKind::Http;
        let config = McpServerConfig {
            id: id.clone(),
            name: draft.name,
            enabled: self.server(&id).is_none_or(|s| s.enabled),
            kind: draft.kind,
            command: draft.command,
            args: draft.args,
            url: draft.url,
            value_names: draft.values.into_iter().map(|(name, _)| name).collect(),
            oauth,
            oauth_client_name: draft
                .oauth_client_name
                .map(|name| name.trim().to_string())
                .filter(|name| oauth && !name.is_empty()),
            oauth_client: draft
                .oauth_client
                .filter(|c| oauth && !c.client_id.trim().is_empty()),
            trusted: self.server(&id).is_some_and(|s| s.trusted),
            instructions: kept_instructions(draft.instructions, self.server(&id)),
        };
        // A sign-in only holds for the URL it was made at.
        // A sign-in only holds for the URL and client it was made with.
        let sign_out = self.server(&id).is_some_and(|old| {
            old.oauth
                && (!config.oauth
                    || old.url != config.url
                    || old.oauth_client != config.oauth_client)
        });
        cx.spawn(async move |this, cx| {
            let secret = values.clone();
            let secret_id = id.clone();
            cx.background_executor()
                .spawn(async move { save_values(&secret_id, &secret) })
                .await?;
            this.update(cx, |this, cx| {
                match this.servers.iter_mut().find(|s| s.id == id) {
                    Some(s) => *s = config,
                    None => this.servers.push(config),
                }
                if sign_out {
                    this.sign_out(&id, cx);
                }
                this.values.insert(id.clone(), Ok(values));
                this.revision += 1;
                cx.notify();
                this.write()?;
                Ok(id)
            })?
        })
    }

    /// Turns server `id` on or off; leaves it as it was if that can't be
    /// saved.
    pub fn set_enabled(&mut self, id: &str, enabled: bool, cx: &mut Context<Self>) -> Result<()> {
        self.writable()?;
        let Some(s) = self.servers.iter_mut().find(|s| s.id == id) else {
            return Ok(());
        };
        let was = std::mem::replace(&mut s.enabled, enabled);
        if let Err(err) = self.write() {
            if let Some(s) = self.servers.iter_mut().find(|s| s.id == id) {
                s.enabled = was;
            }
            tracing::warn!("{err:#}");
            return Err(err);
        }
        self.revision += 1;
        cx.notify();
        Ok(())
    }

    /// Trusts server `id` or stops trusting it; leaves it as it was if that
    /// can't be saved. Sessions started after this follow it.
    pub fn set_trusted(&mut self, id: &str, trusted: bool, cx: &mut Context<Self>) -> Result<()> {
        self.writable()?;
        let Some(s) = self.servers.iter_mut().find(|s| s.id == id) else {
            return Ok(());
        };
        let was = std::mem::replace(&mut s.trusted, trusted);
        if let Err(err) = self.write() {
            if let Some(s) = self.servers.iter_mut().find(|s| s.id == id) {
                s.trusted = was;
            }
            tracing::warn!("{err:#}");
            return Err(err);
        }
        self.revision += 1;
        cx.notify();
        Ok(())
    }

    /// Sets what agents given server `id` are told about it.
    pub fn set_instructions(&mut self, id: &str, text: &str, cx: &mut Context<Self>) -> Result<()> {
        self.writable()?;
        let Some(s) = self.servers.iter_mut().find(|s| s.id == id) else {
            return Ok(());
        };
        let was = std::mem::replace(&mut s.instructions, text.trim().to_string());
        if let Err(err) = self.write() {
            if let Some(s) = self.servers.iter_mut().find(|s| s.id == id) {
                s.instructions = was;
            }
            tracing::warn!("{err:#}");
            return Err(err);
        }
        self.revision += 1;
        cx.notify();
        Ok(())
    }

    /// Removes server `id` with its stored values. A failed save is logged
    /// and returned; the server is gone until restart.
    pub fn remove(&mut self, id: &str, cx: &mut Context<Self>) -> Result<()> {
        self.writable()?;
        self.oauth.clear(id);
        self.servers.retain(|s| s.id != id);
        self.values.remove(id);
        self.checks.update(cx, |c, _| c.results.remove(id));
        self.revision += 1;
        let written = self.write();
        if let Err(err) = &written {
            tracing::warn!("{err:#}");
        }
        let service = secret_service(id);
        cx.background_executor()
            .spawn(async move {
                let cleared = [
                    secrets::clear(&service, SECRET_ACCOUNT),
                    mcp_oauth::clear_grant(&service),
                ];
                for err in cleared.into_iter().filter_map(Result::err) {
                    tracing::warn!("{err:#}");
                }
            })
            .detach();
        cx.notify();
        written
    }

    fn write(&self) -> Result<()> {
        let file = McpFile {
            servers: self.servers.clone(),
        };
        store::write_json(&self.path, &file)
            .with_context(|| format!("saving {}", self.path.display()))
    }

    pub(crate) fn new_id(&self, name: &str) -> String {
        let slug = crate::agents::slug_or(name, "server");
        crate::text::numbered(&slug, "-")
            .find(|id| !self.servers.iter().any(|s| s.id == *id))
            .expect("numbered names never run out")
    }
}

pub fn validate_file(file: &McpFile) -> Result<()> {
    let mut ids = std::collections::HashSet::new();
    for server in &file.servers {
        anyhow::ensure!(
            !server.id.is_empty()
                && server
                    .id
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'),
            "MCP IDs must contain letters, digits, '-' or '_'."
        );
        anyhow::ensure!(
            ids.insert(server.id.to_lowercase()),
            "Duplicate MCP ID: {}",
            server.id
        );
        anyhow::ensure!(
            !server.name.trim().is_empty(),
            "MCP server name cannot be empty."
        );
        anyhow::ensure!(
            !server.oauth || server.kind == McpKind::Http,
            "MCP server {} signs in with OAuth, which only remote (HTTP) servers can.",
            server.name
        );
        if server.enabled {
            match server.kind {
                McpKind::Stdio => anyhow::ensure!(
                    !server.command.trim().is_empty(),
                    "MCP server {} needs a command.",
                    server.name
                ),
                McpKind::Http => anyhow::ensure!(
                    crate::text::is_http_url(&server.url),
                    "MCP server {} needs an HTTP URL.",
                    server.name
                ),
            }
        }
    }
    Ok(())
}

/// What [`load_all`] read from the keychain.
struct Loaded {
    /// Each server's secret values, or why they couldn't be read.
    values: HashMap<String, Result<Values, String>>,
    /// The sign-ins of the servers that use OAuth, by server id.
    grants: Vec<(String, mcp_oauth::Grant)>,
}

/// Reads the secret values of `servers`, and the sign-ins of those that
/// use OAuth. Blocks on the keychain.
fn load_all(servers: Vec<(String, bool)>) -> Loaded {
    let mut values = HashMap::new();
    let mut grants = Vec::new();
    for (id, oauth) in servers {
        if oauth {
            match mcp_oauth::load_grant(&secret_service(&id)) {
                Ok(Some(grant)) => grants.push((id.clone(), grant)),
                Ok(None) => {}
                Err(err) => tracing::warn!("{err:#}"),
            }
        }
        let loaded = load_values(&id).map_err(|e| format!("{e:#}"));
        values.insert(id, loaded);
    }
    Loaded { values, grants }
}

fn load_values(id: &str) -> Result<Values> {
    match secrets::load(&secret_service(id), SECRET_ACCOUNT)? {
        Some(json) => serde_json::from_str(&json).context("Unreadable keychain entry"),
        None => Ok(Values::new()),
    }
}

/// A draft's instructions, or `old`'s when the draft leaves them out.
fn kept_instructions(draft: Option<String>, old: Option<&McpServerConfig>) -> String {
    match draft {
        Some(text) => text.trim().to_string(),
        None => old.map(|s| s.instructions.clone()).unwrap_or_default(),
    }
}

fn save_values(id: &str, values: &Values) -> Result<()> {
    if values.is_empty() {
        return secrets::clear(&secret_service(id), SECRET_ACCOUNT);
    }
    secrets::save(
        &secret_service(id),
        SECRET_ACCOUNT,
        &serde_json::to_string(values)?,
    )
}

#[cfg(test)]
mod tests {
    use super::{
        McpCheck, McpChecks, McpDraft, McpFile, McpHub, McpKind, McpServerConfig, SIGN_IN_NEEDED,
        Values, kept_instructions, validate_file,
    };
    use crate::store;
    use agent_core::McpTransport;
    use gpui_kit::{AppContext as _, TestAppContext};
    use std::sync::Arc;
    use std::{collections::HashMap, path::PathBuf};

    fn server(id: &str, enabled: bool) -> McpServerConfig {
        McpServerConfig {
            id: id.into(),
            name: "Tools".into(),
            enabled,
            kind: McpKind::Stdio,
            command: "tools".into(),
            args: Vec::new(),
            url: String::new(),
            value_names: Vec::new(),
            oauth: false,
            oauth_client_name: None,
            oauth_client: None,
            trusted: false,
            instructions: String::new(),
        }
    }
    fn hub(servers: Vec<McpServerConfig>, cx: &mut TestAppContext) -> McpHub {
        McpHub {
            path: PathBuf::new(),
            servers,
            load_error: None,
            values: HashMap::new(),
            loaded: true,
            revision: 0,
            checks: cx.new(|_| McpChecks::default()),
            oauth: Arc::new(crate::mcp_oauth::Proxy::new()),
        }
    }

    #[gpui_kit::test]
    fn an_unreadable_mcp_json_is_kept_and_never_saved_over(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mcp.json");
        let mut file = serde_json::to_value(McpFile {
            servers: vec![server("docs", true)],
        })
        .unwrap();
        // One field this version doesn't know.
        file["servers"][0]["timeout"] = 30.into();
        let bytes = serde_json::to_vec(&file).unwrap();
        std::fs::write(&path, &bytes).unwrap();
        let error = store::load_json::<McpFile>(&path).unwrap_err();
        assert!(error.contains("mcp.json.bad"), "{error}");
        assert_eq!(
            std::fs::read(dir.path().join("mcp.json.bad")).unwrap(),
            bytes
        );

        let mut loaded = hub(vec![server("search", true)], cx);
        loaded.path = path.clone();
        loaded.load_error = Some(error);
        let loaded = cx.new(|_| loaded);
        loaded.update(cx, |hub, cx| {
            assert!(hub.set_enabled("search", false, cx).is_err());
            assert!(hub.remove("search", cx).is_err());
            assert!(hub.server("search").is_some_and(|s| s.enabled));
            let draft = McpDraft {
                name: "New".into(),
                kind: McpKind::Stdio,
                command: "new".into(),
                args: Vec::new(),
                url: String::new(),
                values: Vec::new(),
                oauth: false,
                oauth_client_name: None,
                oauth_client: None,
                instructions: None,
            };
            drop(hub.save(None, draft, cx));
        });
        cx.run_until_parked();
        assert_eq!(loaded.read_with(cx, |hub, _| hub.servers().len()), 1);
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
    }

    #[gpui_kit::test]
    fn excluded_and_disabled_servers_are_left_out(cx: &mut TestAppContext) {
        let global = hub(vec![server("docs", true), server("search", true)], cx);
        let (kept, skipped) = global.resolved_excluding(&["docs".to_string()]);
        assert!(skipped.is_empty());
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].name, "search");
        assert!(hub(vec![server("docs", false)], cx).resolved().0.is_empty());
    }

    #[gpui_kit::test]
    fn instructions_reach_agents_given_the_server(cx: &mut TestAppContext) {
        let mut zword = server("zword", true);
        zword.name = "Zword".into();
        zword.instructions = " Use it instead of Ghidra. ".into();
        // Named like Girard's built-in browser server, but switched off.
        let mut browser = server("browser", false);
        browser.instructions = "Never shown.".into();
        let mut locked = server("locked", true);
        locked.instructions = "Its keys are missing.".into();
        locked.value_names = vec!["TOKEN".into()];
        let global = hub(vec![zword, server("docs", true), browser, locked], cx);
        assert_eq!(
            global.instructions_block(&[]),
            "\n# MCP server notes\n\n## Zword (`zword` MCP server)\nUse it instead of Ghidra.\n"
        );
        assert_eq!(global.instructions_block(&["zword".to_string()]), "");
    }

    #[test]
    fn instructions_are_kept_on_edit_and_left_out_when_empty() {
        let plain = serde_json::to_value(server("docs", true)).unwrap();
        assert!(plain.get("instructions").is_none());
        let mut old = server("zword", true);
        old.instructions = "Prefer it.".into();
        let json = serde_json::to_value(&old).unwrap();
        assert_eq!(json["instructions"], "Prefer it.");
        assert_eq!(
            serde_json::from_value::<McpServerConfig>(json).unwrap(),
            old
        );

        assert_eq!(kept_instructions(None, Some(&old)), "Prefer it.");
        assert_eq!(kept_instructions(Some(" New. ".into()), Some(&old)), "New.");
        assert_eq!(kept_instructions(None, None), "");
    }

    #[gpui_kit::test]
    fn trusted_servers_are_saved_and_reach_harnesses(cx: &mut TestAppContext) {
        let plain = serde_json::to_value(server("docs", true)).unwrap();
        assert!(plain.get("trusted").is_none());
        let old: McpServerConfig = serde_json::from_value(plain).unwrap();
        assert!(!old.trusted);

        let dir = tempfile::tempdir().unwrap();
        let mut hub = hub(vec![server("docs", true)], cx);
        hub.path = dir.path().join("mcp.json");
        assert!(!hub.resolved().0[0].trusted);
        let hub = cx.new(|_| hub);
        hub.update(cx, |hub, cx| hub.set_trusted("docs", true, cx).unwrap());
        assert!(hub.read_with(cx, |hub, _| hub.resolved().0[0].trusted));
        let saved = store::load_json::<McpFile>(&dir.path().join("mcp.json"))
            .unwrap()
            .unwrap();
        assert!(saved.servers[0].trusted);
    }

    #[gpui_kit::test]
    fn missing_secret_is_reported_without_passing_empty_values(cx: &mut TestAppContext) {
        let mut config = server("docs", true);
        config.value_names = vec!["TOKEN".into()];
        let mut hub = hub(vec![config], cx);
        hub.values.insert("docs".into(), Ok(Values::new()));
        let (servers, skipped) = hub.resolved();
        assert!(servers.is_empty());
        assert_eq!(skipped.len(), 1);
        let values = Values::from([("TOKEN".into(), "local-value".into())]);
        hub.values.insert("docs".into(), Ok(values));
        assert_eq!(hub.resolved().0[0].values()[0].1, "local-value");
    }

    #[gpui_kit::test]
    fn check_goes_stale_when_the_config_changes(cx: &mut TestAppContext) {
        let mut hub = hub(vec![server("docs", true), server("off", false)], cx);
        cx.update(|cx| {
            assert!(hub.has_unchecked(cx));
            let resolved = hub.resolve(&hub.servers[0]).unwrap();
            let connected = McpCheck::Connected(super::ServerReport::with_tools(&["search"]));
            hub.checks.update(cx, |c, _| {
                c.results
                    .insert("docs".into(), (resolved, connected.clone()))
            });
            assert!(!hub.has_unchecked(cx), "disabled servers aren't checked");
            assert_eq!(hub.check(&hub.servers[0], cx), Some(connected));

            hub.servers[0].args = vec!["--verbose".into()];
            assert_eq!(hub.check(&hub.servers[0], cx), None);
            assert!(hub.has_unchecked(cx));
            hub.servers[0].enabled = false;
            assert_eq!(hub.check(&hub.servers[0], cx), None);
        });
    }

    #[gpui_kit::test]
    fn oauth_servers_go_through_the_proxy_once_signed_in(cx: &mut TestAppContext) {
        let mut config = server("mcp-test-oauth", true);
        config.kind = McpKind::Http;
        config.url = "https://mcp.example.com/v1/mcp".into();
        config.oauth = true;
        config.value_names = vec!["X-Extra".into(), "Authorization".into()];
        let mut hub = hub(vec![config], cx);
        let proxy = hub.oauth.clone();
        proxy.start("http://127.0.0.1:9".into(), "peer-secret".into());
        let values = Values::from([
            ("X-Extra".into(), "1".into()),
            ("Authorization".into(), "ignored".into()),
        ]);
        hub.values.insert("mcp-test-oauth".into(), Ok(values));

        let (servers, skipped) = hub.resolved();
        assert!(servers.is_empty());
        assert_eq!(skipped[0].sign_in.as_deref(), Some("mcp-test-oauth"));
        assert_eq!(
            hub.problem("mcp-test-oauth").as_deref(),
            Some(SIGN_IN_NEEDED)
        );

        let grant = crate::mcp_oauth::Grant {
            issuer: None,
            client_id: "c".into(),
            client_secret: None,
            token_endpoint: "https://auth.example.com/token".into(),
            resource: None,
            access_token: "token".into(),
            refresh_token: None,
            expires_at: 0,
        };
        proxy.set(
            "mcp-test-oauth",
            "https://mcp.example.com/v1/mcp",
            None,
            grant,
        );
        assert!(hub.signed_in("mcp-test-oauth"));
        assert_eq!(hub.problem("mcp-test-oauth"), None);
        let (servers, skipped) = hub.resolved();
        assert!(skipped.is_empty());
        assert!(crate::mcp_oauth::is_proxied(&servers[0]));
        let McpTransport::Http { headers, .. } = &servers[0].transport else {
            panic!("expected HTTP");
        };
        assert_eq!(
            headers.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>(),
            ["X-Extra", "Authorization"]
        );
        assert_eq!(headers[1].1, "Bearer peer-secret");

        hub.servers[0].url = "https://other.example.com/mcp".into();
        assert!(
            !hub.signed_in("mcp-test-oauth"),
            "a sign-in holds for its URL only"
        );
    }

    #[test]
    fn validates_portable_definition() {
        let file = McpFile {
            servers: vec![server("docs", true), server("docs", false)],
        };
        assert!(validate_file(&file).is_err());
        let mut local = server("local", true);
        local.oauth = true;
        assert!(
            validate_file(&McpFile {
                servers: vec![local]
            })
            .is_err(),
            "only remote servers sign in with OAuth"
        );
        assert!(
            serde_json::from_str::<McpFile>(
                r#"{"servers":[{"id":"x","name":"x","kind":"stdio","env":{"TOKEN":"secret"}}]}"#
            )
            .is_err()
        );
    }

    #[test]
    fn oauth_client_name_is_saved_only_when_set() {
        let mut figma = server("figma", true);
        let plain = serde_json::to_value(&figma).unwrap();
        assert!(plain.get("oauth_client_name").is_none());
        figma.oauth_client_name = Some("Claude Code".into());
        let json = serde_json::to_string(&figma).unwrap();
        assert!(json.contains(r#""oauth_client_name":"Claude Code""#));
        assert_eq!(
            serde_json::from_str::<McpServerConfig>(&json).unwrap(),
            figma
        );
    }
}
