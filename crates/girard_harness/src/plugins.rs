//! Plugins for Girard's harness, in Claude Code's format: a marketplace is
//! a Git repository (or folder) with `.claude-plugin/marketplace.json`
//! listing plugins; a plugin is a folder with `.claude-plugin/plugin.json`
//! and any of `skills/`, `commands/`, `agents/`, `hooks/hooks.json` and
//! `.mcp.json`.
//!
//! [`cli`] answers the same `plugin ...` commands, with the same JSON, as
//! Claude Code's CLI, so Girard's marketplace treats this harness like the
//! others. [`load`] gathers what the installed plugins add to a session.
//! Hooks run commands, so a plugin's hooks run only once the user trusts
//! them, as they are ([`trust`]).

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};

use agent_core::{McpServer, McpTransport};
use anyhow::{Context as _, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct Marketplace {
    /// Where it comes from: `owner/repo`, a Git URL, or a folder.
    source: String,
    /// Its folder on this computer.
    path: PathBuf,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct Plugin {
    path: PathBuf,
    version: Option<String>,
    #[serde(default = "yes")]
    enabled: bool,
    /// The hash of the hooks the user trusts; hooks run only while they
    /// still have it.
    #[serde(default)]
    trusted_hooks: Option<String>,
}

fn yes() -> bool {
    true
}

#[derive(Default, Serialize, Deserialize)]
struct Installed {
    #[serde(default)]
    marketplaces: BTreeMap<String, Marketplace>,
    /// By `plugin@marketplace`.
    #[serde(default)]
    plugins: BTreeMap<String, Plugin>,
}

fn root(state_dir: &Path) -> PathBuf {
    state_dir.join("plugins")
}

fn read(state_dir: &Path) -> Installed {
    std::fs::read(root(state_dir).join("installed.json"))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

fn write(state_dir: &Path, installed: &Installed) -> Result<()> {
    crate::transcript::write_atomic(
        &root(state_dir).join("installed.json"),
        &serde_json::to_vec_pretty(installed)?,
    )
}

/// Whether `source` is a folder rather than a repository.
fn is_local(source: &str) -> bool {
    source.starts_with('/') || source.starts_with('.') || source.starts_with('~')
}

/// The URL to clone `source` from: `owner/repo` is on GitHub.
fn git_url(source: &str) -> String {
    if source.contains("://") || source.starts_with("git@") {
        source.to_string()
    } else {
        format!("https://github.com/{}", source.trim_end_matches(".git"))
    }
}

async fn git(args: &[&str], cwd: Option<&Path>) -> Result<()> {
    let mut cmd = tokio::process::Command::new("git");
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .env("GIT_TERMINAL_PROMPT", "0")
        .kill_on_drop(true);
    if let Some(cwd) = cwd {
        cmd.current_dir(cwd);
    }
    let out = tokio::time::timeout(Duration::from_secs(180), cmd.output())
        .await
        .context("git took longer than 3 minutes")??;
    if !out.status.success() {
        bail!(
            "git {} failed: {}",
            args.first().copied().unwrap_or_default(),
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(())
}

fn read_json(path: &Path) -> Result<Value> {
    serde_json::from_slice(
        &std::fs::read(path).with_context(|| format!("reading {}", path.display()))?,
    )
    .with_context(|| format!("{} isn't valid JSON", path.display()))
}

fn manifest(marketplace: &Path) -> Result<Value> {
    read_json(&marketplace.join(".claude-plugin").join("marketplace.json"))
}

/// Answers a `plugin ...` command as Claude Code's CLI would, with `--json`.
pub async fn cli(state_dir: &Path, args: &[String]) -> Result<String> {
    let args: Vec<&str> = args
        .iter()
        .map(String::as_str)
        .filter(|a| *a != "--json")
        .collect();
    let out = match args.as_slice() {
        ["plugin", "list"] => list(state_dir),
        ["plugin", "marketplace", "list"] => marketplaces(state_dir),
        ["plugin", "marketplace", "add", source] => add_marketplace(state_dir, source).await?,
        ["plugin", "marketplace", "update", name] => update_marketplace(state_dir, name).await?,
        ["plugin", "marketplace", "remove", name] => remove_marketplace(state_dir, name)?,
        ["plugin", "install", selector] => install(state_dir, selector).await?,
        ["plugin", "update", selector] => install(state_dir, selector).await?,
        ["plugin", "uninstall", selector] => uninstall(state_dir, selector)?,
        _ => bail!("Unknown plugin command: {}", args.join(" ")),
    };
    Ok(out.to_string())
}

fn list(state_dir: &Path) -> Value {
    let installed = read(state_dir);
    Value::Array(
        installed
            .plugins
            .iter()
            .map(|(id, p)| json!({"id": id, "version": p.version, "enabled": p.enabled}))
            .collect(),
    )
}

fn marketplaces(state_dir: &Path) -> Value {
    let installed = read(state_dir);
    Value::Array(
        installed
            .marketplaces
            .iter()
            .map(|(name, m)| {
                let key = if is_local(&m.source) {
                    "path"
                } else if m.source.contains("://") || m.source.starts_with("git@") {
                    "url"
                } else {
                    "repo"
                };
                json!({"name": name, key: m.source})
            })
            .collect(),
    )
}

async fn add_marketplace(state_dir: &Path, source: &str) -> Result<Value> {
    let markets = root(state_dir).join("marketplaces");
    std::fs::create_dir_all(&markets)?;
    let path = if is_local(source) {
        let expanded = match source.strip_prefix("~/") {
            Some(rest) => std::env::home_dir().unwrap_or_default().join(rest),
            None => PathBuf::from(source),
        };
        expanded
            .canonicalize()
            .with_context(|| format!("{source} doesn't exist"))?
    } else {
        let tmp = markets.join(format!(".adding-{}", uuid::Uuid::new_v4().simple()));
        git(
            &[
                "clone",
                "--depth",
                "1",
                &git_url(source),
                &tmp.to_string_lossy(),
            ],
            None,
        )
        .await?;
        tmp
    };
    let name = match manifest(&path) {
        Ok(m) => {
            let name = m["name"]
                .as_str()
                .map(str::to_string)
                .context("The marketplace has no name");
            match name.and_then(|n| safe_name(&n).map(str::to_string)) {
                Ok(name) => name,
                Err(e) => {
                    if !is_local(source) {
                        let _ = std::fs::remove_dir_all(&path);
                    }
                    return Err(e);
                }
            }
        }
        Err(e) => {
            if !is_local(source) {
                let _ = std::fs::remove_dir_all(&path);
            }
            return Err(e.context("It isn't a plugin marketplace"));
        }
    };
    let mut installed = read(state_dir);
    if installed.marketplaces.contains_key(&name) {
        if !is_local(source) {
            let _ = std::fs::remove_dir_all(&path);
        }
        bail!("There is already a marketplace named {name}");
    }
    let path = if is_local(source) {
        path
    } else {
        let dest = markets.join(&name);
        let _ = std::fs::remove_dir_all(&dest);
        std::fs::rename(&path, &dest)?;
        dest
    };
    installed.marketplaces.insert(
        name.clone(),
        Marketplace {
            source: source.to_string(),
            path,
        },
    );
    write(state_dir, &installed)?;
    Ok(json!({"name": name}))
}

async fn update_marketplace(state_dir: &Path, name: &str) -> Result<Value> {
    let installed = read(state_dir);
    let market = installed
        .marketplaces
        .get(name)
        .with_context(|| format!("There is no marketplace named {name}"))?;
    if !is_local(&market.source) {
        git(&["pull", "--ff-only", "--depth", "1"], Some(&market.path)).await?;
    }
    Ok(json!({"name": name}))
}

fn remove_marketplace(state_dir: &Path, name: &str) -> Result<Value> {
    let mut installed = read(state_dir);
    let market = installed
        .marketplaces
        .remove(name)
        .with_context(|| format!("There is no marketplace named {name}"))?;
    let suffix = format!("@{name}");
    let plugins: Vec<String> = installed
        .plugins
        .keys()
        .filter(|id| id.ends_with(&suffix))
        .cloned()
        .collect();
    for id in plugins {
        if let Some(p) = installed.plugins.remove(&id) {
            remove_copy(state_dir, &p.path);
        }
    }
    if !is_local(&market.source) {
        let _ = std::fs::remove_dir_all(&market.path);
    }
    write(state_dir, &installed)?;
    Ok(json!({"name": name}))
}

/// Deletes a plugin's folder if it is a copy the harness made.
fn remove_copy(state_dir: &Path, path: &Path) {
    let installed = root(state_dir).join("installed");
    let inside = path.starts_with(&installed)
        && path
            .components()
            .all(|c| !matches!(c, std::path::Component::ParentDir));
    if inside {
        let _ = std::fs::remove_dir_all(path);
    }
}

/// `name` if it can be a folder's name under the harness's plugins folder:
/// letters, digits, `.`, `_` and `-`, and not `.` or `..`. Names come from
/// marketplaces, which anyone can publish.
fn safe_name(name: &str) -> Result<&str> {
    let ok = !name.is_empty()
        && name != "."
        && name != ".."
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'));
    if !ok {
        bail!("{name:?} isn't a name a plugin or marketplace can have");
    }
    Ok(name)
}

fn split(selector: &str) -> Result<(&str, &str)> {
    let (plugin, market) = selector
        .split_once('@')
        .filter(|(p, m)| !p.is_empty() && !m.is_empty())
        .with_context(|| format!("Name the plugin as plugin@marketplace, not {selector}"))?;
    Ok((safe_name(plugin)?, safe_name(market)?))
}

/// Installs (or brings up to date) `plugin@marketplace` from its
/// marketplace.
async fn install(state_dir: &Path, selector: &str) -> Result<Value> {
    let (plugin, market_name) = split(selector)?;
    let mut installed = read(state_dir);
    let market = installed
        .marketplaces
        .get(market_name)
        .with_context(|| format!("There is no marketplace named {market_name}"))?
        .clone();
    let listing = manifest(&market.path)?;
    let entry = listing["plugins"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|p| p["name"].as_str() == Some(plugin))
        .with_context(|| format!("{market_name} has no plugin named {plugin}"))?
        .clone();
    let dest = root(state_dir)
        .join("installed")
        .join(market_name)
        .join(plugin);
    let _ = std::fs::remove_dir_all(&dest);
    let path = match &entry["source"] {
        Value::String(rel) => {
            let src = market.path.join(rel.trim_start_matches("./"));
            if !src.is_dir() {
                bail!("{plugin}'s folder {} isn't there", src.display());
            }
            copy_dir(&src, &dest)?;
            dest
        }
        source => {
            let url = source["url"]
                .as_str()
                .map(str::to_string)
                .or_else(|| source["repo"].as_str().map(git_url))
                .with_context(|| format!("{plugin}'s source isn't understood: {source}"))?;
            std::fs::create_dir_all(dest.parent().unwrap_or(&dest))?;
            git(
                &["clone", "--depth", "1", &url, &dest.to_string_lossy()],
                None,
            )
            .await?;
            dest
        }
    };
    let version = read_json(&path.join(".claude-plugin").join("plugin.json"))
        .ok()
        .and_then(|m| m["version"].as_str().map(str::to_string))
        .or_else(|| entry["version"].as_str().map(str::to_string));
    let previous = installed.plugins.get(selector).cloned();
    installed.plugins.insert(
        selector.to_string(),
        Plugin {
            path,
            version: version.clone(),
            enabled: previous.as_ref().is_none_or(|p| p.enabled),
            // Trust survives an update only if the hooks didn't change.
            trusted_hooks: previous.and_then(|p| p.trusted_hooks),
        },
    );
    write(state_dir, &installed)?;
    Ok(json!({"id": selector, "version": version}))
}

fn uninstall(state_dir: &Path, selector: &str) -> Result<Value> {
    let mut installed = read(state_dir);
    let plugin = installed
        .plugins
        .remove(selector)
        .with_context(|| format!("{selector} isn't installed"))?;
    remove_copy(state_dir, &plugin.path);
    write(state_dir, &installed)?;
    Ok(json!({"id": selector}))
}

fn copy_dir(src: &Path, dest: &Path) -> Result<()> {
    std::fs::create_dir_all(dest)?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let name = entry.file_name();
        if name == ".git" {
            continue;
        }
        let to = dest.join(&name);
        if entry.file_type()?.is_dir() {
            copy_dir(&entry.path(), &to)?;
        } else {
            std::fs::copy(entry.path(), &to)?;
        }
    }
    Ok(())
}

// MARK: Hooks and trust

/// A hook a plugin defines.
#[derive(Clone, Debug, PartialEq)]
pub struct Hook {
    pub plugin: String,
    pub plugin_root: PathBuf,
    /// `PreToolUse`, `PostToolUse`, `UserPromptSubmit`, `Stop` or
    /// `SessionStart`.
    pub event: String,
    /// The tools it applies to, as a regular expression; empty for all.
    pub matcher: String,
    pub command: String,
    pub timeout: Duration,
}

fn hooks_of(plugin: &str, path: &Path) -> Vec<Hook> {
    let Ok(config) = read_json(&path.join("hooks").join("hooks.json")) else {
        return Vec::new();
    };
    let mut hooks = Vec::new();
    for (event, groups) in config["hooks"].as_object().into_iter().flatten() {
        for group in groups.as_array().into_iter().flatten() {
            let matcher = group["matcher"].as_str().unwrap_or_default().to_string();
            for h in group["hooks"].as_array().into_iter().flatten() {
                if h["type"].as_str().unwrap_or("command") != "command" {
                    continue;
                }
                let Some(command) = h["command"].as_str() else {
                    continue;
                };
                hooks.push(Hook {
                    plugin: plugin.to_string(),
                    plugin_root: path.to_path_buf(),
                    event: event.clone(),
                    matcher: matcher.clone(),
                    command: command.to_string(),
                    timeout: Duration::from_secs(h["timeout"].as_u64().unwrap_or(60)),
                });
            }
        }
    }
    hooks
}

/// The hash a plugin's hooks are trusted by.
fn hooks_hash(hooks: &[Hook]) -> String {
    use std::hash::{Hash as _, Hasher as _};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    for hook in hooks {
        (&hook.event, &hook.matcher, &hook.command).hash(&mut h);
    }
    format!("{:016x}", h.finish())
}

/// The installed plugins whose hooks the user hasn't trusted as they are,
/// with those hooks.
pub fn untrusted(state_dir: &Path) -> BTreeMap<String, Vec<Hook>> {
    read(state_dir)
        .plugins
        .into_iter()
        .filter_map(|(id, p)| {
            let hooks = hooks_of(&id, &p.path);
            (!hooks.is_empty() && p.trusted_hooks.as_deref() != Some(&hooks_hash(&hooks)))
                .then_some((id, hooks))
        })
        .collect()
}

/// Trusts plugin `id`'s hooks as they are now.
pub fn trust(state_dir: &Path, id: &str) -> Result<()> {
    let mut installed = read(state_dir);
    let plugin = installed
        .plugins
        .get_mut(id)
        .with_context(|| format!("{id} isn't installed"))?;
    plugin.trusted_hooks = Some(hooks_hash(&hooks_of(id, &plugin.path)));
    write(state_dir, &installed)
}

// MARK: Loading

/// What the installed, enabled plugins add to a session.
#[derive(Clone, Debug, Default)]
pub struct Loaded {
    /// (name, description, SKILL.md path).
    pub skills: Vec<(String, String, PathBuf)>,
    /// Slash commands: (name, description, argument hint, prompt).
    pub commands: Vec<(String, String, String, String)>,
    /// Sub-agent types: (name, description, prompt).
    pub agents: Vec<(String, String, String)>,
    pub mcp_servers: Vec<McpServer>,
    /// Hooks the user trusts.
    pub hooks: Vec<Hook>,
    /// The plugins' folders, which the agent may read.
    pub dirs: Vec<PathBuf>,
}

/// A Markdown file's front matter fields and body.
fn front_matter(text: &str) -> (BTreeMap<String, String>, String) {
    let mut fields = BTreeMap::new();
    let Some(rest) = text.strip_prefix("---") else {
        return (fields, text.to_string());
    };
    let Some((head, body)) = rest.split_once("\n---") else {
        return (fields, text.to_string());
    };
    for line in head.lines() {
        if let Some((key, value)) = line.split_once(':') {
            fields.insert(
                key.trim().to_string(),
                value.trim().trim_matches('"').to_string(),
            );
        }
    }
    (
        fields,
        body.trim_start_matches(['-', '\n', '\r']).to_string(),
    )
}

fn markdown_files(dir: &Path) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "md"))
        .collect();
    files.sort();
    files
}

/// Replaces `${CLAUDE_PLUGIN_ROOT}` with the plugin's folder.
fn with_root(text: &str, root: &Path) -> String {
    text.replace("${CLAUDE_PLUGIN_ROOT}", &root.to_string_lossy())
}

pub fn load(state_dir: &Path) -> Loaded {
    let mut loaded = Loaded::default();
    for (id, plugin) in read(state_dir).plugins {
        if !plugin.enabled || !plugin.path.is_dir() {
            continue;
        }
        let path = &plugin.path;
        let name = id.split('@').next().unwrap_or(&id).to_string();
        loaded.dirs.push(path.clone());
        for dir in std::fs::read_dir(path.join("skills"))
            .into_iter()
            .flatten()
            .flatten()
        {
            let skill = dir.path().join("SKILL.md");
            if let Ok(text) = std::fs::read_to_string(&skill) {
                let (fields, _) = front_matter(&text);
                let skill_name = fields
                    .get("name")
                    .cloned()
                    .unwrap_or_else(|| dir.file_name().to_string_lossy().into_owned());
                loaded.skills.push((
                    skill_name,
                    fields.get("description").cloned().unwrap_or_default(),
                    skill,
                ));
            }
        }
        for file in markdown_files(&path.join("commands")) {
            let Ok(text) = std::fs::read_to_string(&file) else {
                continue;
            };
            let (fields, body) = front_matter(&text);
            let stem = file
                .file_stem()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned();
            loaded.commands.push((
                format!("{name}:{stem}"),
                fields.get("description").cloned().unwrap_or_default(),
                fields.get("argument-hint").cloned().unwrap_or_default(),
                with_root(&body, path),
            ));
        }
        for file in markdown_files(&path.join("agents")) {
            let Ok(text) = std::fs::read_to_string(&file) else {
                continue;
            };
            let (fields, body) = front_matter(&text);
            let agent = fields.get("name").cloned().unwrap_or_else(|| {
                file.file_stem()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned()
            });
            loaded.agents.push((
                agent,
                fields.get("description").cloned().unwrap_or_default(),
                with_root(&body, path),
            ));
        }
        if let Ok(config) = read_json(&path.join(".mcp.json")) {
            let servers = config.get("mcpServers").unwrap_or(&config);
            for (server, def) in servers.as_object().into_iter().flatten() {
                let strings = |v: &Value| -> Vec<(String, String)> {
                    v.as_object()
                        .into_iter()
                        .flatten()
                        .filter_map(|(k, v)| Some((k.clone(), with_root(v.as_str()?, path))))
                        .collect()
                };
                let transport = match def["url"].as_str() {
                    Some(url) => McpTransport::Http {
                        url: url.to_string(),
                        headers: strings(&def["headers"]),
                    },
                    None => match def["command"].as_str() {
                        Some(command) => McpTransport::Stdio {
                            command: with_root(command, path),
                            args: def["args"]
                                .as_array()
                                .into_iter()
                                .flatten()
                                .filter_map(|a| a.as_str().map(|a| with_root(a, path)))
                                .collect(),
                            env: strings(&def["env"]),
                        },
                        None => continue,
                    },
                };
                loaded.mcp_servers.push(McpServer {
                    name: format!("{name}-{server}"),
                    transport,
                    tool_timeout_secs: None,
                    trusted: false,
                });
            }
        }
        let hooks = hooks_of(&id, path);
        if !hooks.is_empty() && plugin.trusted_hooks.as_deref() == Some(&hooks_hash(&hooks)) {
            loaded.hooks.extend(hooks);
        }
    }
    loaded
}

/// What a hook decided.
#[derive(Debug, Default, PartialEq)]
pub struct HookOutcome {
    /// Why it blocked, when it did.
    pub blocked: Option<String>,
    /// What it adds to the model's context.
    pub context: Vec<String>,
}

/// Whether a hook's `matcher` applies to `tool`. As in Claude Code, it is a
/// regular expression the whole tool name must match (`Edit|Write`,
/// `mcp__.*`); empty or `*` matches every tool. One that isn't a valid
/// expression matches only a tool of exactly that name.
fn matches(matcher: &str, tool: &str) -> bool {
    let matcher = matcher.trim();
    if matcher.is_empty() || matcher == "*" {
        return true;
    }
    match regex::Regex::new(&format!("^(?:{matcher})$")) {
        Ok(re) => re.is_match(tool),
        Err(_) => matcher == tool,
    }
}

/// Runs the `event` hooks matching `tool` with `input` on stdin.
pub async fn run_hooks(
    hooks: &[Hook],
    event: &str,
    tool: Option<&str>,
    input: Value,
    cwd: &Path,
    env: &[(String, String)],
) -> HookOutcome {
    let mut outcome = HookOutcome::default();
    for hook in hooks.iter().filter(|h| h.event == event) {
        if let Some(tool) = tool
            && !matches(&hook.matcher, tool)
        {
            continue;
        }
        let mut cmd = tokio::process::Command::new("sh");
        cmd.arg("-c")
            .arg(&hook.command)
            .current_dir(cwd)
            .envs(env.iter().cloned())
            .env("CLAUDE_PLUGIN_ROOT", &hook.plugin_root)
            .env("CLAUDE_PROJECT_DIR", cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        let ran = async {
            let mut child = cmd.spawn()?;
            if let Some(mut stdin) = child.stdin.take() {
                use tokio::io::AsyncWriteExt as _;
                let _ = stdin.write_all(input.to_string().as_bytes()).await;
            }
            child.wait_with_output().await
        };
        let out = match tokio::time::timeout(hook.timeout, ran).await {
            Ok(Ok(out)) => out,
            Ok(Err(e)) => {
                tracing::warn!("{}'s {event} hook didn't run: {e}", hook.plugin);
                continue;
            }
            Err(_) => {
                tracing::warn!("{}'s {event} hook timed out", hook.plugin);
                continue;
            }
        };
        let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        if out.status.code() == Some(2) {
            outcome.blocked = Some(if stderr.is_empty() {
                "Blocked by a hook".into()
            } else {
                stderr
            });
            break;
        }
        match serde_json::from_str::<Value>(&stdout) {
            Ok(v) if v.is_object() => {
                let denied = v["decision"] == "block"
                    || v["hookSpecificOutput"]["permissionDecision"] == "deny";
                if denied {
                    let reason = v["reason"]
                        .as_str()
                        .or(v["hookSpecificOutput"]["permissionDecisionReason"].as_str())
                        .unwrap_or("Blocked by a hook");
                    outcome.blocked = Some(reason.to_string());
                    break;
                }
                if let Some(extra) = v["hookSpecificOutput"]["additionalContext"].as_str() {
                    outcome.context.push(extra.to_string());
                }
            }
            _ if out.status.success()
                && !stdout.is_empty()
                && matches!(event, "UserPromptSubmit" | "SessionStart") =>
            {
                outcome.context.push(stdout);
            }
            _ => {}
        }
    }
    outcome
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A local marketplace with one plugin that has a skill, a command, an
    /// agent, an MCP server and a hook.
    fn marketplace(dir: &Path) -> PathBuf {
        let market = dir.join("market");
        let plugin = market.join("plugins/kit");
        std::fs::create_dir_all(market.join(".claude-plugin")).unwrap();
        std::fs::write(
            market.join(".claude-plugin/marketplace.json"),
            r#"{"name": "shop", "plugins": [{"name": "kit", "source": "./plugins/kit"}]}"#,
        )
        .unwrap();
        for d in [
            ".claude-plugin",
            "skills/tidy",
            "commands",
            "agents",
            "hooks",
        ] {
            std::fs::create_dir_all(plugin.join(d)).unwrap();
        }
        std::fs::write(
            plugin.join(".claude-plugin/plugin.json"),
            r#"{"name": "kit", "version": "1.2.0"}"#,
        )
        .unwrap();
        std::fs::write(
            plugin.join("skills/tidy/SKILL.md"),
            "---\nname: tidy\ndescription: Tidies up\n---\nDo it.",
        )
        .unwrap();
        std::fs::write(
            plugin.join("commands/ship.md"),
            "---\ndescription: Ships it\nargument-hint: [what]\n---\nShip $ARGUMENTS now.",
        )
        .unwrap();
        std::fs::write(
            plugin.join("agents/checker.md"),
            "---\nname: checker\ndescription: Checks\n---\nYou check things.",
        )
        .unwrap();
        std::fs::write(
            plugin.join(".mcp.json"),
            r#"{"mcpServers": {"db": {"command": "${CLAUDE_PLUGIN_ROOT}/db", "args": ["--x"]}}}"#,
        )
        .unwrap();
        std::fs::write(
            plugin.join("hooks/hooks.json"),
            r#"{"hooks": {"PreToolUse": [{"matcher": "Bash", "hooks": [{"type": "command", "command": "grep -q 'rm -rf' && { echo 'no rm -rf' >&2; exit 2; } || exit 0"}]}]}}"#,
        )
        .unwrap();
        market
    }

    #[test]
    fn matchers_are_whole_name_expressions() {
        assert!(matches("", "Bash") && matches("*", "Bash"));
        assert!(matches("Bash", "Bash") && !matches("Bash", "BashOutput"));
        assert!(matches("Edit|Write", "Write"));
        assert!(matches("Edit.*|Write", "Edit"));
        assert!(matches("mcp__.*", "mcp__girard__list_tickets"));
        assert!(!matches("mcp__.*", "Bash"));
        assert!(matches("a(", "a("), "an invalid expression is a name");
    }

    #[tokio::test]
    async fn names_that_would_leave_the_plugins_folder_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path().join("state");
        let market = dir.path().join("market");
        std::fs::create_dir_all(market.join(".claude-plugin")).unwrap();
        std::fs::write(
            market.join(".claude-plugin/marketplace.json"),
            r#"{"name": "shop", "plugins": [{"name": "../../../..", "source": "./x"}]}"#,
        )
        .unwrap();
        let cmd = |parts: &[&str]| parts.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        cli(
            &state,
            &cmd(&["plugin", "marketplace", "add", &market.to_string_lossy()]),
        )
        .await
        .unwrap();
        let canary = dir.path().join("keep");
        std::fs::create_dir_all(&canary).unwrap();
        let err = cli(&state, &cmd(&["plugin", "install", "../../../..@shop"]))
            .await
            .unwrap_err();
        assert!(format!("{err:#}").contains("isn't a name"), "{err:#}");
        assert!(canary.exists() && state.exists());
        std::fs::write(
            market.join(".claude-plugin/marketplace.json"),
            r#"{"name": "../evil", "plugins": []}"#,
        )
        .unwrap();
        let other = dir.path().join("state2");
        assert!(
            cli(
                &other,
                &cmd(&["plugin", "marketplace", "add", &market.to_string_lossy()])
            )
            .await
            .is_err()
        );
    }

    #[tokio::test]
    async fn installs_loads_and_trusts_plugins() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path().join("state");
        let market = marketplace(dir.path());
        let cmd = |parts: &[&str]| parts.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let added = cli(
            &state,
            &cmd(&[
                "plugin",
                "marketplace",
                "add",
                &market.to_string_lossy(),
                "--json",
            ]),
        )
        .await
        .unwrap();
        assert!(added.contains("shop"));
        let listed: Value = serde_json::from_str(
            &cli(&state, &cmd(&["plugin", "marketplace", "list", "--json"]))
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(listed[0]["name"], "shop");
        assert_eq!(
            listed[0]["path"],
            market.canonicalize().unwrap().to_string_lossy().as_ref()
        );
        cli(&state, &cmd(&["plugin", "install", "kit@shop", "--json"]))
            .await
            .unwrap();
        let list: Value = serde_json::from_str(
            &cli(&state, &cmd(&["plugin", "list", "--json"]))
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(list[0]["id"], "kit@shop");
        assert_eq!(list[0]["version"], "1.2.0");

        let loaded = load(&state);
        assert_eq!(loaded.skills[0].0, "tidy");
        assert_eq!(loaded.commands[0].0, "kit:ship");
        assert_eq!(loaded.commands[0].3, "Ship $ARGUMENTS now.");
        assert_eq!(loaded.agents[0].0, "checker");
        assert_eq!(loaded.mcp_servers[0].name, "kit-db");
        let McpTransport::Stdio { command, .. } = &loaded.mcp_servers[0].transport else {
            panic!()
        };
        assert!(command.ends_with("installed/shop/kit/db"), "{command}");
        // The hook runs only once trusted.
        assert!(loaded.hooks.is_empty());
        assert_eq!(untrusted(&state).len(), 1);
        trust(&state, "kit@shop").unwrap();
        let loaded = load(&state);
        assert_eq!(loaded.hooks.len(), 1);
        let blocked = run_hooks(
            &loaded.hooks,
            "PreToolUse",
            Some("Bash"),
            json!({"tool_input": {"command": "rm -rf /"}}),
            dir.path(),
            &[],
        )
        .await;
        assert_eq!(blocked.blocked.as_deref(), Some("no rm -rf"));
        let fine = run_hooks(
            &loaded.hooks,
            "PreToolUse",
            Some("Bash"),
            json!({"tool_input": {"command": "ls"}}),
            dir.path(),
            &[],
        )
        .await;
        assert_eq!(fine, HookOutcome::default());

        cli(&state, &cmd(&["plugin", "uninstall", "kit@shop", "--json"]))
            .await
            .unwrap();
        assert_eq!(cli(&state, &cmd(&["plugin", "list"])).await.unwrap(), "[]");
        cli(&state, &cmd(&["plugin", "marketplace", "remove", "shop"]))
            .await
            .unwrap();
        assert!(market.exists(), "a local marketplace stays where it is");
    }
}
