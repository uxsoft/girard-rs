//! The MCP servers given to every harness. Their definitions live in
//! `mcp.json`; env var and header values live in the OS keychain and only in
//! memory otherwise.

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;

use agent_core::{McpServer, McpTransport};
use anyhow::{Context as _, Result};
use gpui_kit::*;
use serde::{Deserialize, Serialize};

use crate::store;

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
}

/// Secret values of one server, as loaded from the keychain.
type Values = BTreeMap<String, String>;

pub struct McpHub {
    path: PathBuf,
    namespace: String,
    /// The namespace secrets were kept under before a rename; values found
    /// only there are moved to `namespace` when read.
    legacy_namespace: Option<String>,
    servers: Vec<McpServerConfig>,
    /// Loaded keychain values by server id; an error if they couldn't be read.
    values: HashMap<String, Result<Values, String>>,
    /// Whether the startup keychain read has finished.
    loaded: bool,
    revision: u64,
    load_generation: u64,
}

impl McpHub {
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self::scoped(store::data_dir().join("mcp.json"), String::new(), None, cx)
    }

    pub fn scoped(
        path: PathBuf,
        namespace: String,
        legacy_namespace: Option<String>,
        cx: &mut Context<Self>,
    ) -> Self {
        let servers = std::fs::read(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<McpFile>(&bytes).ok())
            .unwrap_or_default()
            .servers;
        let ids: Vec<String> = servers.iter().map(|s| s.id.clone()).collect();
        let load_namespace = namespace.clone();
        let load_legacy = legacy_namespace.clone();
        cx.spawn(async move |this, cx| {
            let values = cx
                .background_executor()
                .spawn(async move {
                    // Finds out whether secrets will survive a reboot.
                    secrets::probe();
                    ids.into_iter()
                        .map(|id| {
                            let values = load_scoped(&load_namespace, load_legacy.as_deref(), &id)
                                .map_err(|e| format!("{e:#}"));
                            (id, values)
                        })
                        .collect::<HashMap<_, _>>()
                })
                .await;
            this.update(cx, |this, cx| {
                if this.load_generation != 0 {
                    return;
                }
                this.values.extend(values);
                this.loaded = true;
                this.revision += 1;
                cx.notify();
            })
            .ok();
        })
        .detach();
        Self {
            path,
            namespace,
            legacy_namespace,
            servers,
            values: HashMap::new(),
            loaded: false,
            revision: 0,
            load_generation: 0,
        }
    }

    pub fn ready(&self) -> bool {
        self.loaded
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn reload(&mut self, file: McpFile, cx: &mut Context<Self>) {
        if self.servers == file.servers {
            return;
        }
        self.servers = file.servers;
        self.revision += 1;
        self.load_generation += 1;
        let generation = self.load_generation;
        self.values
            .retain(|id, _| self.servers.iter().any(|s| &s.id == id));
        let ids: Vec<_> = self.servers.iter().map(|s| s.id.clone()).collect();
        let namespace = self.namespace.clone();
        let legacy = self.legacy_namespace.clone();
        self.loaded = false;
        cx.spawn(async move |this, cx| {
            let values = cx
                .background_executor()
                .spawn(async move {
                    ids.into_iter()
                        .map(|id| {
                            let values = load_scoped(&namespace, legacy.as_deref(), &id)
                                .map_err(|e| format!("{e:#}"));
                            (id, values)
                        })
                        .collect::<HashMap<_, _>>()
                })
                .await;
            this.update(cx, |this, cx| {
                if this.load_generation != generation {
                    return;
                }
                this.values = values;
                this.loaded = true;
                this.revision += 1;
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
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
                if missing.is_empty() {
                    None
                } else {
                    Some(format!("Enter secret values for {}", missing.join(", ")))
                }
            }
            None if self.loaded => Some("Values not loaded".into()),
            _ => None,
        }
    }

    /// The enabled servers ready to hand to a harness, and notes about any
    /// that had to be left out.
    pub fn resolved(&self) -> (Vec<McpServer>, Vec<String>) {
        self.resolved_excluding(&[])
    }

    pub fn resolved_excluding(&self, excluded: &[String]) -> (Vec<McpServer>, Vec<String>) {
        let mut servers = Vec::new();
        let mut skipped = Vec::new();
        for s in self
            .servers
            .iter()
            .filter(|s| s.enabled && !excluded.contains(&s.id))
        {
            match self.resolve(s) {
                Ok(server) => servers.push(server),
                Err(why) => skipped.push(format!("MCP server {} left out: {why}", s.name)),
            }
        }
        (servers, skipped)
    }

    /// Server `id` with its secret values, enabled or not, or why it can't
    /// be started.
    pub fn resolve_one(&self, id: &str) -> Result<McpServer, String> {
        let s = self.server(id).ok_or("No such MCP server.")?;
        self.resolve(s)
    }

    fn resolve(&self, s: &McpServerConfig) -> Result<McpServer, String> {
        let values = match self.values.get(&s.id) {
            Some(Ok(values)) => values,
            Some(Err(err)) => return Err(err.clone()),
            None if s.value_names.is_empty() => &Values::new(),
            None => return Err("its values are still loading from the keychain".into()),
        };
        if s.value_names.iter().any(|name| !values.contains_key(name)) {
            return Err("enter its secret values in Settings.".into());
        }
        let values: Vec<(String, String)> = s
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
            McpKind::Http => McpTransport::Http {
                url: s.url.clone(),
                headers: values,
            },
        };
        Ok(McpServer {
            name: s.id.clone(),
            transport,
            tool_timeout_secs: None,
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

    /// Adds (`id` = `None`) or updates a server. The keychain is written in
    /// the background, since it may prompt to unlock.
    pub fn save(
        &mut self,
        id: Option<String>,
        draft: McpDraft,
        cx: &mut Context<Self>,
    ) -> Task<Result<()>> {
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
        let config = McpServerConfig {
            id: id.clone(),
            name: draft.name,
            enabled: self.server(&id).is_none_or(|s| s.enabled),
            kind: draft.kind,
            command: draft.command,
            args: draft.args,
            url: draft.url,
            value_names: draft.values.into_iter().map(|(name, _)| name).collect(),
        };
        let namespace = self.namespace.clone();
        cx.spawn(async move |this, cx| {
            let secret = values.clone();
            let secret_id = scoped_id(&namespace, &id);
            cx.background_executor()
                .spawn(async move { save_values(&secret_id, &secret) })
                .await?;
            this.update(cx, |this, cx| {
                match this.servers.iter_mut().find(|s| s.id == id) {
                    Some(s) => *s = config,
                    None => this.servers.push(config),
                }
                this.values.insert(id, Ok(values));
                this.revision += 1;
                cx.notify();
                this.write()
            })?
        })
    }

    pub fn set_enabled(&mut self, id: &str, enabled: bool, cx: &mut Context<Self>) {
        if let Some(s) = self.servers.iter_mut().find(|s| s.id == id) {
            s.enabled = enabled;
            self.revision += 1;
            if let Err(err) = self.write() {
                tracing::warn!("{err:#}");
            }
            cx.notify();
        }
    }

    pub fn remove(&mut self, id: &str, cx: &mut Context<Self>) {
        self.servers.retain(|s| s.id != id);
        self.values.remove(id);
        self.revision += 1;
        if let Err(err) = self.write() {
            tracing::warn!("{err:#}");
        }
        let ids: Vec<String> = std::iter::once(&self.namespace)
            .chain(&self.legacy_namespace)
            .map(|namespace| scoped_id(namespace, id))
            .collect();
        cx.background_executor()
            .spawn(async move {
                for id in ids {
                    if let Err(err) = secrets::clear(&secret_service(&id), SECRET_ACCOUNT) {
                        tracing::warn!("{err:#}");
                    }
                }
            })
            .detach();
        cx.notify();
    }

    fn write(&self) -> Result<()> {
        let file = McpFile {
            servers: self.servers.clone(),
        };
        store::write_atomic(&self.path, &serde_json::to_vec_pretty(&file)?)
            .with_context(|| format!("saving {}", self.path.display()))
    }

    pub(crate) fn new_id(&self, name: &str) -> String {
        let slug = name
            .to_lowercase()
            .split(|c: char| !c.is_ascii_alphanumeric())
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("-");
        let slug = if slug.is_empty() {
            "server".into()
        } else {
            slug
        };
        let taken = |id: &str| self.servers.iter().any(|s| s.id == id);
        if !taken(&slug) {
            return slug;
        }
        (2..)
            .map(|n| format!("{slug}-{n}"))
            .find(|id| !taken(id))
            .expect("unbounded")
    }
}

fn scoped_id(namespace: &str, id: &str) -> String {
    if namespace.is_empty() {
        id.to_string()
    } else {
        format!("{namespace}.{id}")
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
        if server.enabled {
            match server.kind {
                McpKind::Stdio => anyhow::ensure!(
                    !server.command.trim().is_empty(),
                    "MCP server {} needs a command.",
                    server.name
                ),
                McpKind::Http => anyhow::ensure!(
                    server.url.starts_with("https://") || server.url.starts_with("http://"),
                    "MCP server {} needs an HTTP URL.",
                    server.name
                ),
            }
        }
    }
    Ok(())
}

fn load_values(id: &str) -> Result<Values> {
    match secrets::load(&secret_service(id), SECRET_ACCOUNT)? {
        Some(json) => serde_json::from_str(&json).context("Unreadable keychain entry"),
        None => Ok(Values::new()),
    }
}

/// Server `id`'s values under `namespace`. Values found only under `legacy`
/// are moved to `namespace`.
fn load_scoped(namespace: &str, legacy: Option<&str>, id: &str) -> Result<Values> {
    let new_id = scoped_id(namespace, id);
    let values = load_values(&new_id)?;
    let Some(legacy) = legacy.filter(|_| values.is_empty()) else {
        return Ok(values);
    };
    let old_id = scoped_id(legacy, id);
    let old = match load_values(&old_id) {
        Ok(old) if !old.is_empty() => old,
        Ok(_) => return Ok(values),
        Err(err) => {
            tracing::warn!("{err:#}");
            return Ok(values);
        }
    };
    match save_values(&new_id, &old) {
        Ok(()) => {
            if let Err(err) = secrets::clear(&secret_service(&old_id), SECRET_ACCOUNT) {
                tracing::warn!("{err:#}");
            }
        }
        Err(err) => tracing::warn!("{err:#}"),
    }
    Ok(old)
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
    use super::{McpFile, McpHub, McpKind, McpServerConfig, Values, scoped_id, validate_file};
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
        }
    }
    fn hub(servers: Vec<McpServerConfig>) -> McpHub {
        McpHub {
            path: PathBuf::new(),
            namespace: String::new(),
            legacy_namespace: None,
            servers,
            values: HashMap::new(),
            loaded: true,
            revision: 0,
            load_generation: 0,
        }
    }

    #[test]
    fn own_disabled_server_excludes_inherited_server() {
        let global = hub(vec![server("docs", true), server("search", true)]);
        let own = hub(vec![server("docs", false)]);
        let excluded = own.servers.iter().map(|s| s.id.clone()).collect::<Vec<_>>();
        let (inherited, skipped) = global.resolved_excluding(&excluded);
        assert!(skipped.is_empty());
        assert_eq!(inherited.len(), 1);
        assert_eq!(inherited[0].name, "search");
        assert!(own.resolved().0.is_empty());
    }

    #[test]
    fn missing_secret_is_reported_without_passing_empty_values() {
        let mut config = server("docs", true);
        config.value_names = vec!["TOKEN".into()];
        let mut hub = hub(vec![config]);
        hub.values.insert("docs".into(), Ok(Values::new()));
        let (servers, skipped) = hub.resolved();
        assert!(servers.is_empty());
        assert_eq!(skipped.len(), 1);
        let values = Values::from([("TOKEN".into(), "local-value".into())]);
        hub.values.insert("docs".into(), Ok(values));
        assert_eq!(hub.resolved().0[0].values()[0].1, "local-value");
    }

    #[test]
    fn validates_portable_definition_and_separates_secret_namespaces() {
        let file = McpFile {
            servers: vec![server("docs", true), server("docs", false)],
        };
        assert!(validate_file(&file).is_err());
        assert!(
            serde_json::from_str::<McpFile>(
                r#"{"servers":[{"id":"x","name":"x","kind":"stdio","env":{"TOKEN":"secret"}}]}"#
            )
            .is_err()
        );
        assert_ne!(
            scoped_id("assistant.a", "docs"),
            scoped_id("assistant.b", "docs")
        );
        assert_eq!(scoped_id("", "docs"), "docs");
    }
}
