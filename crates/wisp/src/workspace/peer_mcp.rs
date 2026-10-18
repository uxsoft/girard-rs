//! Answers the MCP Servers tools. Project sessions manage the servers every
//! session gets; assistants manage their own and only see the inherited
//! ones. Every change, secret value and sign-in waits for the user in a
//! card in the caller's chat; the agent learns the outcome and secret names,
//! never the values or tokens.

use std::collections::BTreeMap;

use futures::{FutureExt as _, channel::oneshot, future::BoxFuture};
use serde_json::{Value, json};

use super::*;
use crate::{
    local_server::{DECISION_TIMEOUT, McpCall, McpChange},
    mcp::{McpDraft, McpFile, McpKind, McpServerConfig, validate_file},
    mcp_card::{FieldChange, McpAction, McpRequestView},
};

/// What a peer call answers: now, or once the user or a probe has.
pub(super) enum PeerReply {
    Now(Result<Value, String>),
    Later(BoxFuture<'static, Result<Value, String>>),
}

/// An MCP request waiting for the user's answer.
pub(super) struct PendingMcp {
    session: WeakEntity<Session>,
    hub: Entity<McpHub>,
    /// Whether the change reaches every session rather than one assistant.
    global: bool,
    change: PlannedChange,
    reply: oneshot::Sender<Result<Value, String>>,
}

enum PlannedChange {
    /// Adds the server (`create`) or replaces the one with `config.id`.
    Save {
        create: Option<NewId>,
        config: McpServerConfig,
    },
    Delete {
        id: String,
    },
    /// New values for `names` of server `id`.
    Secrets {
        id: String,
        names: Vec<String>,
    },
    /// Signing in to OAuth server `id`.
    SignIn {
        id: String,
    },
}

/// How a new server got its id.
#[derive(Clone, Copy, PartialEq)]
enum NewId {
    /// Picked from the name; picked again if taken by the time it's added.
    Picked,
    /// Given by the agent.
    Given,
}

/// The servers a caller manages.
struct McpScope {
    hub: Entity<McpHub>,
    /// The assistant's name, for an assistant's own servers.
    assistant: Option<String>,
    /// The global servers an assistant inherits but can't change.
    inherited: Option<Entity<McpHub>>,
}

impl Workspace {
    pub(super) fn mcp_call(
        &mut self,
        caller: &Entity<Session>,
        call: McpCall,
        cx: &mut Context<Self>,
    ) -> PeerReply {
        let scope = match self.mcp_scope(caller, cx) {
            Ok(scope) => scope,
            Err(err) => return PeerReply::Now(Err(err)),
        };
        let request = match call {
            McpCall::List => return PeerReply::Now(Ok(list(&scope, cx))),
            McpCall::Test { id } => return self.test_mcp(&scope, &id, cx),
            McpCall::Create { id, change } => create_request(&scope, id, change, cx),
            McpCall::Update { id, change } => update_request(&scope, &id, change, cx),
            McpCall::Delete { id, reason } => delete_request(&scope, &id, reason, cx),
            McpCall::RequestSecrets { id, names, reason } => {
                secrets_request(&scope, &id, names, reason, cx)
            }
            McpCall::RequestSignIn { id, reason } => sign_in_request(&scope, &id, reason, cx),
        };
        match request {
            Ok((view, change)) => self.ask_user(caller, &scope, view, change, cx),
            Err(err) => PeerReply::Now(Err(err)),
        }
    }

    fn mcp_scope(&self, caller: &Entity<Session>, cx: &App) -> Result<McpScope, String> {
        let session = caller.read(cx);
        let Some(id) = &session.record.assistant_id else {
            return Ok(McpScope {
                hub: self.mcp.clone(),
                assistant: None,
                inherited: None,
            });
        };
        let entry = self
            .assistants
            .read(cx)
            .entry_for(id)
            .ok_or("Your assistant is no longer registered in Wisp.")?;
        Ok(McpScope {
            hub: entry.mcp.clone(),
            assistant: Some(self.assistant_name(session, cx)),
            inherited: Some(self.mcp.clone()),
        })
    }

    /// Shows the request's card and answers once the user has, or the
    /// request was abandoned or timed out.
    fn ask_user(
        &mut self,
        caller: &Entity<Session>,
        scope: &McpScope,
        view: McpRequestView,
        change: PlannedChange,
        cx: &mut Context<Self>,
    ) -> PeerReply {
        let request_id = format!("mcp-{}", uuid::Uuid::new_v4().simple());
        let (reply, answer) = oneshot::channel();
        let (gone, abandoned) = oneshot::channel::<()>();
        self.pending_mcp.insert(
            request_id.clone(),
            PendingMcp {
                session: caller.downgrade(),
                hub: scope.hub.clone(),
                global: scope.assistant.is_none(),
                change,
                reply,
            },
        );
        caller.update(cx, |s, cx| {
            s.push_mcp_request(request_id.clone(), view.to_value(), cx)
        });
        cx.spawn(async move |this, cx| {
            let timer = cx.background_executor().timer(DECISION_TIMEOUT);
            let expired = matches!(
                futures::future::select(abandoned, timer).await,
                futures::future::Either::Right(_)
            );
            this.update(cx, |this, cx| {
                this.mcp_request_ended(&request_id, expired, cx)
            })
            .ok();
        })
        .detach();
        PeerReply::Later(
            async move {
                // Dropped with this future when the harness gives up on the
                // call, which ends the request.
                let _gone = gone;
                answer
                    .await
                    .unwrap_or_else(|_| Err("The request was cancelled.".into()))
            }
            .boxed(),
        )
    }

    /// Ends a request the user didn't answer: the harness gave up on it, or
    /// it waited too long.
    fn mcp_request_ended(&mut self, request_id: &str, expired: bool, cx: &mut Context<Self>) {
        let Some(pending) = self.pending_mcp.remove(request_id) else {
            return;
        };
        if expired {
            pending
                .reply
                .send(Ok(json!({
                    "status": "cancelled",
                    "reason": "The user didn't answer in time.",
                })))
                .ok();
        }
        if let Some(session) = pending.session.upgrade() {
            session.update(cx, |s, cx| s.cancel_mcp_request(request_id, cx));
        }
    }

    /// Applies the user's answer to a request card.
    pub(super) fn mcp_decided(
        &mut self,
        request_id: &str,
        allow: bool,
        values: Vec<(String, String)>,
        cx: &mut Context<Self>,
    ) {
        let Some(pending) = self.pending_mcp.remove(request_id) else {
            return;
        };
        let PendingMcp {
            session,
            hub,
            global,
            change,
            reply,
        } = pending;
        let secrets = matches!(
            change,
            PlannedChange::Secrets { .. } | PlannedChange::SignIn { .. }
        );
        if !allow {
            let status = if secrets { "dismissed" } else { "denied" };
            reply.send(Ok(json!({ "status": status }))).ok();
            return;
        }
        let mut values: BTreeMap<String, String> = values.into_iter().collect();
        let (id, draft, enable) = match change {
            PlannedChange::SignIn { id } => {
                // An assistant may sign in to a global server it inherits.
                let hub = if hub.read(cx).server(&id).is_some() {
                    hub
                } else {
                    self.mcp.clone()
                };
                let task = self.mcp_sign_in(session, hub, id.clone(), cx);
                cx.spawn(async move |_, _| {
                    let answer = match task.await {
                        Ok(()) => json!({
                            "status": "signed_in",
                            "id": id,
                            "note": "Your session restarts after this turn to load the change; \
                        the server's tools reach you from your next turn.",
                        }),
                        Err(error) => json!({ "status": "failed", "id": id, "error": error }),
                    };
                    reply.send(Ok(answer)).ok();
                })
                .detach();
                return;
            }
            PlannedChange::Delete { id } => {
                hub.update(cx, |h, cx| h.remove(&id, cx));
                self.mcp_changed(&session, global, cx);
                reply
                    .send(Ok(json!({
                        "status": "approved",
                        "id": id,
                        "note": "Removed with its stored secret values.",
                    })))
                    .ok();
                return;
            }
            PlannedChange::Save { create, mut config } => {
                let current = hub.read(cx).server(&config.id).cloned();
                match (create, &current) {
                    (None, None) => {
                        reply
                            .send(Err("The server was removed in the meantime.".into()))
                            .ok();
                        return;
                    }
                    (Some(NewId::Given), Some(_)) => {
                        reply
                            .send(Err(format!(
                                "A server with id {} was added in the meantime.",
                                config.id
                            )))
                            .ok();
                        return;
                    }
                    (Some(NewId::Picked), Some(_)) => {
                        config.id = hub.read(cx).new_id(&config.name);
                    }
                    _ => {}
                }
                let current = current.filter(|_| create.is_none());
                let enable = current
                    .filter(|c| c.enabled != config.enabled)
                    .map(|_| config.enabled);
                (config.id.clone(), draft(&config, &mut values), enable)
            }
            PlannedChange::Secrets { id, names } => {
                let Some(config) = hub.read(cx).server(&id).cloned() else {
                    reply
                        .send(Err("The server was removed in the meantime.".into()))
                        .ok();
                    return;
                };
                values.retain(|name, _| names.contains(name));
                let draft = draft(&config, &mut values);
                (id, draft, None)
            }
        };
        let task = hub.update(cx, |h, cx| h.save(Some(id.clone()), draft, cx));
        cx.spawn(async move |this, cx| {
            let saved = task.await;
            this.update(cx, |this, cx| {
                if let Err(err) = &saved {
                    if let Some(session) = session.upgrade() {
                        session.update(cx, |s, cx| {
                            s.info(format!("Couldn't save MCP server {id}: {err:#}"), cx)
                        });
                    }
                    reply
                        .send(Err(format!("Wisp couldn't save the change: {err:#}")))
                        .ok();
                    return;
                }
                if let Some(enabled) = enable {
                    hub.update(cx, |h, cx| h.set_enabled(&id, enabled, cx));
                }
                this.mcp_changed(&session, global, cx);
                let (set, missing) = secret_names(hub.read(cx), &id);
                let mut answer = json!({
                    "status": if secrets { "saved" } else { "approved" },
                    "id": id,
                    "secrets_set": set,
                    "secrets_missing": missing,
                });
                answer["note"] = if secrets {
                    "Sessions started from now on get the new values; yours gets them after \
this turn."
                } else {
                    "Your session restarts after this turn to load the change; the server's \
tools reach you from your next turn."
                }
                .into();
                reply.send(Ok(answer)).ok();
            })
            .ok();
        })
        .detach();
    }

    /// The Sign in button of a notice in `session`'s transcript.
    pub(super) fn notice_sign_in(
        &mut self,
        session: &Entity<Session>,
        id: &str,
        cx: &mut Context<Self>,
    ) {
        let hub = match self.mcp_scope(session, cx) {
            Ok(scope) => find(&scope, id, cx).map(|(hub, _)| hub),
            Err(_) => None,
        };
        let Some(hub) = hub else {
            session.update(cx, |s, cx| s.info(no_such_server(id), cx));
            return;
        };
        self.mcp_sign_in(session.downgrade(), hub, id.to_string(), cx)
            .detach();
    }

    /// Signs in to OAuth server `id` of `hub` for `session`, telling it how
    /// that went and restarting it to load the server.
    fn mcp_sign_in(
        &mut self,
        session: WeakEntity<Session>,
        hub: Entity<McpHub>,
        id: String,
        cx: &mut Context<Self>,
    ) -> Task<Result<(), String>> {
        let name = hub
            .read(cx)
            .server(&id)
            .map_or_else(|| id.clone(), |s| s.name.clone());
        session
            .update(cx, |s, cx| {
                s.info(format!("Sign in to {name} in your browser."), cx)
            })
            .ok();
        let task = hub.update(cx, |h, cx| h.sign_in(&id, cx));
        cx.spawn(async move |_, cx| {
            let result = task.await.map_err(|err| format!("{err:#}"));
            session
                .update(cx, |s, cx| match &result {
                    Ok(()) => {
                        s.info(format!("Signed in to {name}."), cx);
                        s.configuration_changed(cx);
                    }
                    Err(err) => s.info(format!("Couldn't sign in to {name}: {err}"), cx),
                })
                .ok();
            result
        })
    }

    /// Restarts the caller's harness after its turn, so it loads the
    /// change. Assistants restart on their own when their servers change.
    fn mcp_changed(&self, session: &WeakEntity<Session>, global: bool, cx: &mut Context<Self>) {
        if !global {
            return;
        }
        if let Some(session) = session.upgrade() {
            session.update(cx, |s, cx| s.configuration_changed(cx));
        }
    }

    fn test_mcp(&self, scope: &McpScope, id: &str, cx: &App) -> PeerReply {
        let hub = match find(scope, id, cx) {
            Some((hub, _)) => hub,
            None => return PeerReply::Now(Err(no_such_server(id))),
        };
        if !hub.read(cx).ready() {
            return PeerReply::Now(Err(
                "Its secret values are still loading from the keychain. Try again shortly.".into(),
            ));
        }
        if hub.read(cx).server(id).is_some_and(|s| s.oauth) && !hub.read(cx).signed_in(id) {
            return PeerReply::Now(Ok(json!({
                "ok": false,
                "error": "Nobody is signed in to it. Ask the user with request_mcp_sign_in.",
            })));
        }
        let (_, missing) = secret_names(hub.read(cx), id);
        if !missing.is_empty() {
            return PeerReply::Now(Ok(json!({
                "ok": false,
                "error": format!(
                    "It has no value for {}. Ask the user with request_mcp_secrets.",
                    missing.join(", ")
                ),
            })));
        }
        let server = match hub.read(cx).resolve_one(id) {
            Ok(server) => server,
            Err(why) => {
                return PeerReply::Now(Ok(json!({
                    "ok": false,
                    "error": why,
                })));
            }
        };
        let probe = crate::runtime::rt().spawn(crate::mcp_probe::report(server));
        PeerReply::Later(
            async move { probe.await.map_err(|err| format!("The test failed: {err}")) }.boxed(),
        )
    }
}

/// The hub holding server `id` and whether the caller may change it.
fn find(scope: &McpScope, id: &str, cx: &App) -> Option<(Entity<McpHub>, bool)> {
    if scope.hub.read(cx).server(id).is_some() {
        return Some((scope.hub.clone(), true));
    }
    let inherited = scope.inherited.as_ref()?;
    inherited
        .read(cx)
        .server(id)
        .is_some()
        .then(|| (inherited.clone(), false))
}

fn no_such_server(id: &str) -> String {
    format!("No MCP server with id {id}. Use list_mcp_servers to see their ids.")
}

/// The server's secret names with a stored value, and those without.
fn secret_names(hub: &McpHub, id: &str) -> (Vec<String>, Vec<String>) {
    let Some(config) = hub.server(id) else {
        return (Vec::new(), Vec::new());
    };
    let stored = hub.stored_names(id).unwrap_or_default();
    config
        .value_names
        .iter()
        .cloned()
        .partition(|name| stored.contains(name))
}

fn list(scope: &McpScope, cx: &App) -> Value {
    let own = scope.hub.read(cx);
    let source = if scope.assistant.is_some() {
        "assistant"
    } else {
        "global"
    };
    let mut servers: Vec<Value> = own
        .servers()
        .iter()
        .map(|s| server_entry(s, own, source, true))
        .collect();
    if let Some(inherited) = &scope.inherited {
        let inherited = inherited.read(cx);
        servers.extend(
            inherited
                .servers()
                .iter()
                .filter(|s| own.server(&s.id).is_none())
                .map(|s| server_entry(s, inherited, "inherited", false)),
        );
    }
    Value::Array(servers)
}

fn server_entry(s: &McpServerConfig, hub: &McpHub, source: &str, editable: bool) -> Value {
    let stored = hub.stored_names(&s.id);
    let secrets: Vec<Value> = s
        .value_names
        .iter()
        .map(|name| {
            json!({
                "name": name,
                "set": stored.as_ref().map(|stored| stored.contains(name)),
            })
        })
        .collect();
    let mut entry = json!({
        "id": s.id,
        "name": s.name,
        "enabled": s.enabled,
        "kind": kind_name(s.kind),
        "secrets": secrets,
        "source": source,
        "editable": editable,
    });
    if s.oauth {
        entry["oauth"] = true.into();
        entry["signed_in"] = hub.signed_in(&s.id).into();
    }
    match s.kind {
        McpKind::Stdio => {
            entry["command"] = s.command.clone().into();
            entry["args"] = json!(s.args);
        }
        McpKind::Http => entry["url"] = s.url.clone().into(),
    }
    if let Some(problem) = hub.problem(&s.id) {
        entry["problem"] = problem.into();
    }
    if !editable {
        entry["note"] = "Inherited from Wisp's global servers. Create one with the same id to \
override it for you."
            .into();
    }
    entry
}

fn kind_name(kind: McpKind) -> &'static str {
    match kind {
        McpKind::Stdio => "stdio",
        McpKind::Http => "http",
    }
}

/// `config` with `change` applied; fields of the other kind are cleared.
fn apply(mut config: McpServerConfig, change: &McpChange) -> McpServerConfig {
    if let Some(name) = &change.name {
        config.name = name.clone();
    }
    if let Some(kind) = change.kind {
        config.kind = kind;
    }
    if let Some(command) = &change.command {
        config.command = command.clone();
    }
    if let Some(args) = &change.args {
        config.args = args.clone();
    }
    if let Some(url) = &change.url {
        config.url = url.clone();
    }
    if let Some(names) = &change.secret_names {
        config.value_names = names.clone();
    }
    if let Some(oauth) = change.oauth {
        config.oauth = oauth;
    }
    if let Some(enabled) = change.enabled {
        config.enabled = enabled;
    }
    match config.kind {
        McpKind::Stdio => {
            config.url.clear();
            config.oauth = false;
            config.oauth_client_name = None;
        }
        McpKind::Http => {
            config.command.clear();
            config.args.clear();
        }
    }
    config
}

/// Checks the hub's servers with `config` added or replacing its namesake.
fn validate(hub: &McpHub, config: &McpServerConfig) -> Result<(), String> {
    let mut servers = hub.servers().to_vec();
    match servers.iter_mut().find(|s| s.id == config.id) {
        Some(s) => *s = config.clone(),
        None => servers.push(config.clone()),
    }
    validate_file(&McpFile { servers }).map_err(|e| e.to_string())
}

fn view(
    scope: &McpScope,
    action: McpAction,
    config: &McpServerConfig,
    secrets: Vec<String>,
    stored: Vec<String>,
    reason: Option<String>,
) -> McpRequestView {
    McpRequestView {
        action,
        assistant: scope.assistant.clone(),
        id: config.id.clone(),
        name: config.name.clone(),
        kind: config.kind,
        target: config.summary(),
        changes: Vec::new(),
        secrets,
        stored,
        oauth: config.oauth,
        reason,
    }
}

type Request = Result<(McpRequestView, PlannedChange), String>;

fn create_request(scope: &McpScope, id: Option<String>, change: McpChange, cx: &App) -> Request {
    let hub = scope.hub.read(cx);
    let blank = McpServerConfig {
        id: String::new(),
        name: String::new(),
        enabled: true,
        kind: McpKind::Stdio,
        command: String::new(),
        args: Vec::new(),
        url: String::new(),
        value_names: Vec::new(),
        oauth: false,
        oauth_client_name: None,
    };
    let mut config = apply(blank, &change);
    let create = match id {
        Some(id) if hub.server(&id).is_some() => {
            return Err(format!(
                "There is already a server with id {id}. Change it with update_mcp_server."
            ));
        }
        Some(id) => {
            config.id = id;
            NewId::Given
        }
        None => {
            config.id = hub.new_id(&config.name);
            NewId::Picked
        }
    };
    validate(hub, &config)?;
    let view = view(
        scope,
        McpAction::Create,
        &config,
        config.value_names.clone(),
        Vec::new(),
        change.reason,
    );
    Ok((
        view,
        PlannedChange::Save {
            create: Some(create),
            config,
        },
    ))
}

/// The editable server `id`, or why it can't be changed.
fn editable<'a>(scope: &McpScope, id: &str, cx: &'a App) -> Result<&'a McpServerConfig, String> {
    match find(scope, id, cx) {
        Some((_, false)) => Err(format!(
            "{id} is one of Wisp's global servers, which assistants can't change. Create a \
server with the same id to override it for you."
        )),
        Some((hub, true)) if !hub.read(cx).ready() => {
            Err("Its secret values are still loading from the keychain. Try again shortly.".into())
        }
        Some(_) => scope
            .hub
            .read(cx)
            .server(id)
            .ok_or_else(|| no_such_server(id)),
        None => Err(no_such_server(id)),
    }
}

fn update_request(scope: &McpScope, id: &str, change: McpChange, cx: &App) -> Request {
    let current = editable(scope, id, cx)?.clone();
    let config = apply(current.clone(), &change);
    if config == current {
        return Err("That wouldn't change anything.".into());
    }
    validate(scope.hub.read(cx), &config)?;
    let new_secrets: Vec<String> = config
        .value_names
        .iter()
        .filter(|name| !current.value_names.contains(name))
        .cloned()
        .collect();
    let mut view = view(
        scope,
        McpAction::Update,
        &config,
        new_secrets,
        Vec::new(),
        change.reason,
    );
    view.changes = changes(&current, &config);
    Ok((
        view,
        PlannedChange::Save {
            create: None,
            config,
        },
    ))
}

fn changes(before: &McpServerConfig, after: &McpServerConfig) -> Vec<FieldChange> {
    let target = |c: &McpServerConfig| match c.kind {
        McpKind::Stdio => c.summary(),
        McpKind::Http => c.url.clone(),
    };
    let on = |c: &McpServerConfig| if c.enabled { "on" } else { "off" }.to_string();
    let sign_in = |c: &McpServerConfig| if c.oauth { "OAuth" } else { "—" }.to_string();
    [
        ("Name", before.name.clone(), after.name.clone()),
        (
            "Kind",
            kind_name(before.kind).into(),
            kind_name(after.kind).into(),
        ),
        (
            match (before.kind, after.kind) {
                (McpKind::Stdio, McpKind::Stdio) => "Command",
                (McpKind::Http, McpKind::Http) => "URL",
                _ => "Command / URL",
            },
            target(before),
            target(after),
        ),
        (
            "Secret names",
            before.value_names.join(", "),
            after.value_names.join(", "),
        ),
        ("Sign-in", sign_in(before), sign_in(after)),
        ("Enabled", on(before), on(after)),
    ]
    .into_iter()
    .filter(|(_, before, after)| before != after)
    .map(|(field, before, after)| FieldChange {
        field: field.into(),
        before,
        after,
    })
    .collect()
}

fn delete_request(scope: &McpScope, id: &str, reason: Option<String>, cx: &App) -> Request {
    let config = editable(scope, id, cx)?.clone();
    let view = view(
        scope,
        McpAction::Delete,
        &config,
        Vec::new(),
        Vec::new(),
        reason,
    );
    Ok((view, PlannedChange::Delete { id: config.id }))
}

fn secrets_request(
    scope: &McpScope,
    id: &str,
    names: Vec<String>,
    reason: Option<String>,
    cx: &App,
) -> Request {
    let config = editable(scope, id, cx)?.clone();
    if config.value_names.is_empty() {
        return Err(format!(
            "{id} has no secret names. Add them with update_mcp_server's secret_names first."
        ));
    }
    let names = if names.is_empty() {
        config.value_names.clone()
    } else {
        if let Some(unknown) = names.iter().find(|n| !config.value_names.contains(n)) {
            return Err(format!(
                "{id} has no secret named {unknown}. Its secret names are {}; add new ones \
with update_mcp_server.",
                config.value_names.join(", ")
            ));
        }
        names
    };
    let stored = scope.hub.read(cx).stored_names(id).unwrap_or_default();
    let stored = names
        .iter()
        .filter(|n| stored.contains(n))
        .cloned()
        .collect();
    let view = view(
        scope,
        McpAction::Secrets,
        &config,
        names.clone(),
        stored,
        reason,
    );
    Ok((
        view,
        PlannedChange::Secrets {
            id: config.id,
            names,
        },
    ))
}

fn sign_in_request(scope: &McpScope, id: &str, reason: Option<String>, cx: &App) -> Request {
    let config = match find(scope, id, cx) {
        Some((hub, _)) => hub
            .read(cx)
            .server(id)
            .cloned()
            .ok_or_else(|| no_such_server(id))?,
        None => return Err(no_such_server(id)),
    };
    if config.kind != McpKind::Http {
        return Err(format!(
            "{id} is a local command; only remote (http) servers sign in with OAuth."
        ));
    }
    if !config.oauth {
        return Err(format!(
            "{id} doesn't sign in with OAuth. Turn it on with update_mcp_server's oauth first."
        ));
    }
    let view = view(
        scope,
        McpAction::SignIn,
        &config,
        Vec::new(),
        Vec::new(),
        reason,
    );
    Ok((view, PlannedChange::SignIn { id: config.id }))
}

/// The settings form's draft for `config`, with the values the user typed;
/// names without one keep their stored value.
fn draft(config: &McpServerConfig, values: &mut BTreeMap<String, String>) -> McpDraft {
    McpDraft {
        name: config.name.clone(),
        kind: config.kind,
        command: config.command.clone(),
        args: config.args.clone(),
        url: config.url.clone(),
        values: config
            .value_names
            .iter()
            .map(|name| (name.clone(), values.remove(name)))
            .collect(),
        oauth: config.oauth,
        oauth_client_name: config.oauth_client_name.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn server(id: &str) -> McpServerConfig {
        McpServerConfig {
            id: id.into(),
            name: "GitHub".into(),
            enabled: true,
            kind: McpKind::Stdio,
            command: "npx".into(),
            args: vec!["-y".into(), "github".into()],
            url: String::new(),
            value_names: vec!["GITHUB_TOKEN".into()],
            oauth: false,
            oauth_client_name: None,
        }
    }

    #[::core::prelude::v1::test]
    fn applies_changes_and_lists_them() {
        let before = server("github");
        let change = McpChange {
            kind: Some(McpKind::Http),
            url: Some("https://mcp.example.com".into()),
            secret_names: Some(vec!["Authorization".into()]),
            enabled: Some(false),
            ..Default::default()
        };
        let after = apply(before.clone(), &change);
        assert!(after.command.is_empty() && after.args.is_empty());
        assert_eq!(after.url, "https://mcp.example.com");
        let fields: Vec<_> = changes(&before, &after)
            .into_iter()
            .map(|c| (c.field, c.before, c.after))
            .collect();
        assert_eq!(
            fields,
            [
                ("Kind".into(), "stdio".into(), "http".into()),
                (
                    "Command / URL".into(),
                    "npx -y github".into(),
                    "https://mcp.example.com".into()
                ),
                (
                    "Secret names".into(),
                    "GITHUB_TOKEN".into(),
                    "Authorization".into()
                ),
                ("Enabled".into(), "on".into(), "off".into()),
            ]
        );
    }

    #[::core::prelude::v1::test]
    fn drafts_keep_values_the_user_left_empty() {
        let mut config = server("github");
        config.value_names.push("OTHER".into());
        let mut values = BTreeMap::from([
            ("GITHUB_TOKEN".to_string(), "ghp_x".to_string()),
            ("UNKNOWN".to_string(), "y".to_string()),
        ]);
        let draft = draft(&config, &mut values);
        assert_eq!(
            draft.values,
            [
                ("GITHUB_TOKEN".to_string(), Some("ghp_x".to_string())),
                ("OTHER".to_string(), None),
            ]
        );
    }
}
