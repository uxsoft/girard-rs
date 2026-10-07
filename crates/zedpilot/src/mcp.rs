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
    format!("dev.zedpilot.mcp.{id}")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum McpKind {
    Stdio,
    Http,
}

/// A server as saved in `mcp.json`, without its secret values.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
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

#[derive(Default, Serialize, Deserialize)]
struct McpFile {
    #[serde(default)]
    servers: Vec<McpServerConfig>,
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
    servers: Vec<McpServerConfig>,
    /// Loaded keychain values by server id; an error if they couldn't be read.
    values: HashMap<String, Result<Values, String>>,
    /// Whether the startup keychain read has finished.
    loaded: bool,
}

impl McpHub {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let path = store::data_dir().join("mcp.json");
        let servers = std::fs::read(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<McpFile>(&bytes).ok())
            .unwrap_or_default()
            .servers;
        let ids: Vec<String> = servers.iter().map(|s| s.id.clone()).collect();
        cx.spawn(async move |this, cx| {
            let values = cx
                .background_executor()
                .spawn(async move {
                    // Finds out whether secrets will survive a reboot.
                    secrets::probe();
                    ids.into_iter()
                        .map(|id| {
                            let values = load_values(&id).map_err(|e| format!("{e:#}"));
                            (id, values)
                        })
                        .collect::<HashMap<_, _>>()
                })
                .await;
            this.update(cx, |this, cx| {
                this.values.extend(values);
                this.loaded = true;
                cx.notify();
            })
            .ok();
        })
        .detach();
        Self {
            path,
            servers,
            values: HashMap::new(),
            loaded: false,
        }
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
            None if self.loaded => Some("Values not loaded".into()),
            _ => None,
        }
    }

    /// The enabled servers ready to hand to a harness, and notes about any
    /// that had to be left out.
    pub fn resolved(&self) -> (Vec<McpServer>, Vec<String>) {
        let mut servers = Vec::new();
        let mut skipped = Vec::new();
        for s in self.servers.iter().filter(|s| s.enabled) {
            let values = match self.values.get(&s.id) {
                Some(Ok(values)) => values,
                Some(Err(err)) => {
                    skipped.push(format!("MCP server {} left out: {err}", s.name));
                    continue;
                }
                None if s.value_names.is_empty() => &Values::new(),
                None => {
                    skipped.push(format!(
                        "MCP server {} left out: its values are still loading from the keychain",
                        s.name
                    ));
                    continue;
                }
            };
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
            servers.push(McpServer {
                name: s.name.clone(),
                transport,
            });
        }
        (servers, skipped)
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
                this.values.insert(id, Ok(values));
                cx.notify();
                this.write()
            })?
        })
    }

    pub fn set_enabled(&mut self, id: &str, enabled: bool, cx: &mut Context<Self>) {
        if let Some(s) = self.servers.iter_mut().find(|s| s.id == id) {
            s.enabled = enabled;
            if let Err(err) = self.write() {
                tracing::warn!("{err:#}");
            }
            cx.notify();
        }
    }

    pub fn remove(&mut self, id: &str, cx: &mut Context<Self>) {
        self.servers.retain(|s| s.id != id);
        self.values.remove(id);
        if let Err(err) = self.write() {
            tracing::warn!("{err:#}");
        }
        let id = id.to_string();
        cx.background_executor()
            .spawn(async move {
                if let Err(err) = secrets::clear(&secret_service(&id), SECRET_ACCOUNT) {
                    tracing::warn!("{err:#}");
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

    fn new_id(&self, name: &str) -> String {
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

fn load_values(id: &str) -> Result<Values> {
    match secrets::load(&secret_service(id), SECRET_ACCOUNT)? {
        Some(json) => serde_json::from_str(&json).context("Unreadable keychain entry"),
        None => Ok(Values::new()),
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
