//! Agent CLI plugins from the marketplace, installed with each CLI's own
//! plugin manager: `<cli> plugin marketplace add <source>`, then the
//! plugin's install. The plugin lands in the CLI's config folder, so it is
//! active in Girard's sessions (sandboxed ones too, with the harness folder
//! mounted) and in the user's terminal alike. Girard keeps no copy; it asks
//! the CLI what is installed, and records only the marketplaces it added,
//! so removing a plugin can take its marketplace too.
//!
//! Everything here spawns processes: run it on the tokio runtime.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use agent_core::HarnessKind;
use anyhow::{Context as _, Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub use codex_harness::PluginHook;

use crate::marketplace::PluginEntry;
use crate::store;

/// How long one CLI command may take; adding a marketplace clones it.
const TIMEOUT: Duration = Duration::from_secs(180);

/// The marketplaces Girard added, in the data folder.
const RECORDS: &str = "plugins.json";

/// A plugin as a CLI reports it.
#[derive(Clone, Debug, PartialEq)]
pub struct Installed {
    pub version: Option<String>,
    pub enabled: bool,
}

/// Where a plugin stands in one CLI.
#[derive(Clone, Debug, PartialEq)]
pub enum Status {
    /// The CLI isn't installed.
    NoCli,
    NotInstalled,
    Installed(Installed),
    /// The CLI couldn't say.
    Failed(String),
}

impl Status {
    pub fn is_installed(&self) -> bool {
        matches!(self, Self::Installed(_))
    }
}

// MARK: Commands

fn args(parts: &[&str]) -> Vec<String> {
    parts.iter().map(|s| s.to_string()).collect()
}

/// The installed plugins, as JSON.
fn list_args() -> Vec<String> {
    args(&["plugin", "list", "--json"])
}

/// The configured marketplaces, as JSON.
fn marketplaces_args() -> Vec<String> {
    args(&["plugin", "marketplace", "list", "--json"])
}

fn add_marketplace_args(kind: HarnessKind, source: &str) -> Vec<String> {
    match kind {
        HarnessKind::CopilotCli => args(&["plugin", "marketplace", "add", source]),
        _ => args(&["plugin", "marketplace", "add", source, "--json"]),
    }
}

fn install_args(kind: HarnessKind, selector: &str) -> Vec<String> {
    match kind {
        HarnessKind::ClaudeCode | HarnessKind::Girard => {
            args(&["plugin", "install", selector, "--json"])
        }
        HarnessKind::Codex => args(&["plugin", "add", selector, "--json"]),
        HarnessKind::CopilotCli => args(&["plugin", "install", selector]),
    }
}

/// Fetching the marketplace's latest commit, then moving the plugin to it.
/// Codex keeps a copy of the plugin, which adding it again refreshes.
fn update_steps(kind: HarnessKind, marketplace: &str, selector: &str) -> [Vec<String>; 2] {
    match kind {
        HarnessKind::ClaudeCode | HarnessKind::Girard => [
            args(&["plugin", "marketplace", "update", marketplace, "--json"]),
            args(&["plugin", "update", selector, "--json"]),
        ],
        HarnessKind::Codex => [
            args(&["plugin", "marketplace", "upgrade", marketplace, "--json"]),
            install_args(kind, selector),
        ],
        HarnessKind::CopilotCli => [
            args(&["plugin", "marketplace", "update", marketplace]),
            args(&["plugin", "update", selector]),
        ],
    }
}

fn uninstall_args(kind: HarnessKind, selector: &str) -> Vec<String> {
    match kind {
        HarnessKind::ClaudeCode | HarnessKind::Girard => {
            args(&["plugin", "uninstall", selector, "--json"])
        }
        HarnessKind::Codex => args(&["plugin", "remove", selector, "--json"]),
        HarnessKind::CopilotCli => args(&["plugin", "uninstall", selector]),
    }
}

fn remove_marketplace_args(kind: HarnessKind, marketplace: &str) -> Vec<String> {
    match kind {
        HarnessKind::CopilotCli => args(&["plugin", "marketplace", "remove", marketplace]),
        _ => args(&["plugin", "marketplace", "remove", marketplace, "--json"]),
    }
}

/// Runs `kind`'s CLI with `args` in the home folder, with no input; its
/// output, or why it failed.
async fn run(kind: HarnessKind, args: &[String]) -> Result<String> {
    // Girard's own harness keeps its plugins itself, answering as Claude
    // Code's CLI does.
    if kind == HarnessKind::Girard {
        tracing::info!("plugins: Girard {}", args.join(" "));
        return girard_harness::plugins::cli(&girard_state_dir(), args).await;
    }
    let binary = crate::harnesses::binary(kind)
        .with_context(|| format!("{} isn't installed", kind.label()))?;
    let mut cmd = tokio::process::Command::new(&binary);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    if let Some(home) = std::env::home_dir() {
        cmd.current_dir(home);
    }
    let mut cmd = agent_core::process_tree::local(cmd, agent_core::process_tree::Isolation::Shared);
    tracing::info!("plugins: {} {}", kind.label(), args.join(" "));
    let out = tokio::time::timeout(TIMEOUT, cmd.output())
        .await
        .map_err(|_| anyhow!("{} took longer than 3 minutes", kind.label()))?
        .with_context(|| format!("Starting {}", kind.label()))?;
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    if out.status.success() {
        return Ok(stdout);
    }
    let stderr = String::from_utf8_lossy(&out.stderr);
    bail!("{}: {}", kind.label(), failure(&stdout, &stderr))
}

/// Where Girard's own harness keeps its plugins.
fn girard_state_dir() -> PathBuf {
    store::data_dir().join("harness")
}

/// The line that says why a CLI command failed: the `message` of a `--json`
/// result, else stderr's last line that isn't a warning, else stdout's.
fn failure(stdout: &str, stderr: &str) -> String {
    let last = |text: &str| {
        text.lines()
            .map(str::trim)
            .rfind(|l| !l.is_empty() && !l.starts_with("WARNING:"))
            .map(str::to_string)
    };
    let message = stdout.lines().rev().find_map(|line| {
        let v: Value = serde_json::from_str(line.trim()).ok()?;
        v["message"].as_str().and_then(last)
    });
    message
        .or_else(|| last(stderr))
        .or_else(|| last(stdout))
        .unwrap_or_else(|| "it failed without saying why".into())
}

/// A CLI's JSON answer: the first JSON value that starts a line. Lines
/// printed before it, brackets and all, and anything after it are skipped.
fn parse_json(out: &str) -> Result<Value> {
    let line_starts = std::iter::once(0).chain(out.match_indices('\n').map(|(ix, _)| ix + 1));
    line_starts
        .filter_map(|start| {
            let line = &out[start..];
            let rest = line.trim_start_matches([' ', '\t']);
            rest.starts_with(['[', '{']).then_some(rest)
        })
        .find_map(|rest| {
            serde_json::Deserializer::from_str(rest)
                .into_iter::<Value>()
                .next()?
                .ok()
        })
        .context("The CLI's answer isn't JSON")
}

// MARK: Parsing

/// The installed plugins in `kind`'s `plugin list --json`, by
/// `plugin@marketplace`. Copilot's built-in plugins have no marketplace and
/// are left out.
fn installed_plugins(kind: HarnessKind, list: &Value) -> Vec<(String, Installed)> {
    let items = match kind {
        HarnessKind::Codex => &list["installed"],
        _ => list,
    };
    items
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|item| {
            let id = match kind {
                HarnessKind::ClaudeCode | HarnessKind::Girard => item["id"].as_str()?.to_string(),
                HarnessKind::Codex => {
                    if item["installed"].as_bool() == Some(false) {
                        return None;
                    }
                    item["pluginId"].as_str()?.to_string()
                }
                HarnessKind::CopilotCli => {
                    let market = item["marketplace"].as_str().filter(|m| !m.is_empty())?;
                    format!("{}@{market}", item["name"].as_str()?)
                }
            };
            let installed = Installed {
                version: item["version"].as_str().map(str::to_string),
                enabled: item["enabled"].as_bool().unwrap_or(true),
            };
            Some((id, installed))
        })
        .collect()
}

/// A marketplace a CLI has: its name, and where it comes from when the CLI
/// says.
#[derive(Clone, Debug, PartialEq)]
struct Marketplace {
    name: String,
    source: Option<String>,
}

/// The marketplaces in `kind`'s `plugin marketplace list --json`.
fn listed_marketplaces(kind: HarnessKind, list: &Value) -> Vec<Marketplace> {
    let items = match kind {
        HarnessKind::Codex => &list["marketplaces"],
        _ => list,
    };
    items
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|m| {
            let source = match kind {
                // `{"source":"github","repo":…}`, `{"source":"git","url":…}`
                // or `{"source":"directory","path":…}`.
                HarnessKind::ClaudeCode | HarnessKind::Girard => ["repo", "url", "path"]
                    .iter()
                    .find_map(|key| m[*key].as_str())
                    .map(str::to_string),
                HarnessKind::Codex => m["marketplaceSource"]["source"]
                    .as_str()
                    .map(str::to_string),
                // "GitHub: owner/repo", "URL: https://…" or "Local: /path".
                HarnessKind::CopilotCli => m["source"].as_str().map(|source| {
                    ["GitHub: ", "URL: ", "Local: "]
                        .iter()
                        .find_map(|prefix| source.strip_prefix(prefix))
                        .unwrap_or(source)
                        .to_string()
                }),
            };
            Some(Marketplace {
                name: m["name"].as_str()?.to_string(),
                source,
            })
        })
        .collect()
}

fn marketplace_names(kind: HarnessKind, list: &Value) -> Vec<String> {
    listed_marketplaces(kind, list)
        .into_iter()
        .map(|m| m.name)
        .collect()
}

/// A marketplace source as one string for comparing: a GitHub repository
/// as `owner/repo` however it was written, lower case; other URLs and
/// paths without a trailing `/` or `.git`.
fn source_key(source: &str) -> String {
    let source = source.trim().trim_end_matches('/');
    let source = source.strip_suffix(".git").unwrap_or(source);
    let source = [
        "https://github.com/",
        "http://github.com/",
        "git@github.com:",
        "ssh://git@github.com/",
    ]
    .iter()
    .find_map(|prefix| source.strip_prefix(prefix))
    .unwrap_or(source);
    let local = source.starts_with('/') || source.starts_with('.') || source.contains('\\');
    if local {
        source.to_string()
    } else {
        source.to_lowercase()
    }
}

fn find(kind: HarnessKind, list: &Value, entry: &PluginEntry) -> Option<Installed> {
    let selector = entry.selector();
    installed_plugins(kind, list)
        .into_iter()
        .find(|(id, _)| *id == selector)
        .map(|(_, installed)| installed)
}

// MARK: Records

#[derive(Default, Serialize, Deserialize)]
struct Records {
    /// Per harness id, the marketplaces Girard added.
    #[serde(default)]
    added: BTreeMap<String, BTreeSet<String>>,
}

static RECORDS_LOCK: Mutex<()> = Mutex::new(());

fn records_path() -> PathBuf {
    store::data_dir().join(RECORDS)
}

fn update_records(change: impl FnOnce(&mut Records)) -> Result<()> {
    let _lock = RECORDS_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let mut records: Records = store::read_json(&records_path()).unwrap_or_default();
    change(&mut records);
    store::write_json(&records_path(), &records).context("Saving the plugin records")
}

fn record_added(kind: HarnessKind, marketplace: &str) -> Result<()> {
    update_records(|r| {
        r.added
            .entry(kind.id().to_string())
            .or_default()
            .insert(marketplace.to_string());
    })
}

fn forget_added(kind: HarnessKind, marketplace: &str) -> Result<()> {
    update_records(|r| {
        if let Some(set) = r.added.get_mut(kind.id()) {
            set.remove(marketplace);
            if set.is_empty() {
                r.added.remove(kind.id());
            }
        }
    })
}

fn girard_added(kind: HarnessKind, marketplace: &str) -> bool {
    let _lock = RECORDS_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    store::read_json::<Records>(&records_path()).is_some_and(|r| {
        r.added
            .get(kind.id())
            .is_some_and(|set| set.contains(marketplace))
    })
}

// MARK: Operations

/// Whether `entry` is installed in `kind`'s CLI.
#[cfg(test)]
async fn status(kind: HarnessKind, entry: &PluginEntry) -> Status {
    statuses(kind, std::slice::from_ref(entry)).await.remove(0)
}

/// [`status`] of each of `entries`, from one listing.
pub async fn statuses(kind: HarnessKind, entries: &[PluginEntry]) -> Vec<Status> {
    if crate::harnesses::binary(kind).is_none() {
        return vec![Status::NoCli; entries.len()];
    }
    let listed = async { parse_json(&run(kind, &list_args()).await?) }.await;
    entries
        .iter()
        .map(|entry| match &listed {
            Ok(list) => match find(kind, list, entry) {
                Some(installed) => Status::Installed(installed),
                None => Status::NotInstalled,
            },
            Err(err) => Status::Failed(format!("{err:#}")),
        })
        .collect()
}

/// Where each plugin stands, by id: per supported CLI, what it needs that
/// is missing, and the Codex hooks still waiting to be trusted.
#[derive(Clone, Debug, Default)]
pub struct Overview {
    pub status: HashMap<String, Vec<(HarnessKind, Status)>>,
    pub missing: HashMap<String, Vec<String>>,
    pub untrusted: HashMap<String, Vec<PluginHook>>,
}

/// Asks each CLI what it has installed, all at once.
pub async fn overview(entries: Vec<PluginEntry>) -> Overview {
    let (claude, codex, copilot, girard) = tokio::join!(
        statuses(HarnessKind::ClaudeCode, &entries),
        statuses(HarnessKind::Codex, &entries),
        statuses(HarnessKind::CopilotCli, &entries),
        statuses(HarnessKind::Girard, &entries),
    );
    // Girard's harness runs a plugin's hooks once they are trusted.
    let girard_untrusted = girard_harness::plugins::untrusted(&girard_state_dir());
    let mut overview = Overview::default();
    let mut in_codex = Vec::new();
    for (ix, entry) in entries.iter().enumerate() {
        let all = [
            (HarnessKind::ClaudeCode, &claude[ix]),
            (HarnessKind::Codex, &codex[ix]),
            (HarnessKind::CopilotCli, &copilot[ix]),
            (HarnessKind::Girard, &girard[ix]),
        ];
        let status: Vec<_> = all
            .into_iter()
            .filter(|(kind, _)| entry.harnesses.contains(kind))
            .map(|(kind, status)| (kind, status.clone()))
            .collect();
        if status
            .iter()
            .any(|(kind, s)| *kind == HarnessKind::Codex && s.is_installed())
        {
            in_codex.push(entry);
        }
        if let Some(hooks) = girard_untrusted.get(&entry.selector())
            && status
                .iter()
                .any(|(kind, s)| *kind == HarnessKind::Girard && s.is_installed())
        {
            overview
                .untrusted
                .entry(entry.id.clone())
                .or_default()
                .extend(hooks.iter().map(|h| PluginHook {
                    key: format!("{GIRARD_HOOK}{}", entry.selector()),
                    event: h.event.clone(),
                    command: h.command.clone(),
                    hash: String::new(),
                    trusted: false,
                }));
        }
        overview.status.insert(entry.id.clone(), status);
        let missing = missing_requirements(entry);
        if !missing.is_empty() {
            overview.missing.insert(entry.id.clone(), missing);
        }
    }
    if !in_codex.is_empty() {
        match codex_plugin_hooks().await {
            Ok(mut by_plugin) => {
                for entry in in_codex {
                    let untrusted: Vec<_> = by_plugin
                        .remove(&entry.selector())
                        .unwrap_or_default()
                        .into_iter()
                        .filter(|h| !h.trusted)
                        .collect();
                    if !untrusted.is_empty() {
                        overview.untrusted.insert(entry.id.clone(), untrusted);
                    }
                }
            }
            Err(err) => tracing::warn!("Codex plugin hooks: {err:#}"),
        }
    }
    overview
}

async fn marketplaces(kind: HarnessKind) -> Result<Vec<String>> {
    Ok(marketplace_names(
        kind,
        &parse_json(&run(kind, &marketplaces_args()).await?)?,
    ))
}

/// Why `kind` can't use the marketplace it has under `entry`'s marketplace
/// name: it comes from another source.
fn other_source(kind: HarnessKind, existing: &Marketplace, entry: &PluginEntry) -> Option<String> {
    let source = existing.source.as_deref()?;
    (source_key(source) != source_key(&entry.source)).then(|| {
        format!(
            "{} already has a marketplace named “{}”, from {source} rather than {}. Remove it from {} to install this plugin.",
            kind.label(),
            existing.name,
            entry.source,
            kind.label()
        )
    })
}

/// Adds `entry`'s marketplace to `kind`'s CLI unless it has it, then
/// installs the plugin from it. A marketplace of the same name from
/// another source is left alone, and nothing is installed. A marketplace
/// added for an install that fails is removed again.
pub async fn install(kind: HarnessKind, entry: &PluginEntry) -> Result<()> {
    let listed = listed_marketplaces(kind, &parse_json(&run(kind, &marketplaces_args()).await?)?);
    let existing = listed.iter().find(|m| m.name == entry.marketplace);
    if let Some(why) = existing.and_then(|m| other_source(kind, m, entry)) {
        bail!("{why}");
    }
    let added = if existing.is_some() {
        false
    } else {
        run(kind, &add_marketplace_args(kind, &entry.source)).await?;
        record_added(kind, &entry.marketplace)?;
        true
    };
    if let Err(err) = run(kind, &install_args(kind, &entry.selector())).await {
        if added
            && run(kind, &remove_marketplace_args(kind, &entry.marketplace))
                .await
                .is_ok()
        {
            forget_added(kind, &entry.marketplace).ok();
        }
        return Err(err);
    }
    Ok(())
}

/// Brings the plugin up to its marketplace's latest commit. Codex only
/// fetches Git marketplaces; a local one is read as it is.
pub async fn update(kind: HarnessKind, entry: &PluginEntry) -> Result<()> {
    let [refresh, plugin] = update_steps(kind, &entry.marketplace, &entry.selector());
    let local = kind == HarnessKind::Codex
        && codex_local_marketplace(
            &parse_json(&run(kind, &marketplaces_args()).await?)?,
            &entry.marketplace,
        );
    if !local {
        run(kind, &refresh).await?;
    }
    run(kind, &plugin).await?;
    Ok(())
}

/// Whether Codex's `plugin marketplace list --json` has `name` as a folder
/// rather than a Git repository.
fn codex_local_marketplace(list: &Value, name: &str) -> bool {
    list["marketplaces"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|m| m["name"].as_str() == Some(name))
        .is_some_and(|m| m["marketplaceSource"]["sourceType"].as_str() != Some("git"))
}

/// Uninstalls the plugin; its marketplace goes too when Girard added it
/// and no other installed plugin comes from it.
/// A failure after the uninstall is only logged: the plugin is gone, and
/// the record stays so a later removal tries again.
pub async fn remove(kind: HarnessKind, entry: &PluginEntry) -> Result<()> {
    run(kind, &uninstall_args(kind, &entry.selector())).await?;
    if let Err(err) = remove_marketplace(kind, entry).await {
        tracing::warn!(
            "Removing the marketplace {} from {}: {err:#}",
            entry.marketplace,
            kind.label()
        );
    }
    Ok(())
}

/// Removes `entry`'s marketplace from `kind` when Girard added it and no
/// other installed plugin comes from it.
async fn remove_marketplace(kind: HarnessKind, entry: &PluginEntry) -> Result<()> {
    let marketplace = &entry.marketplace;
    if !girard_added(kind, marketplace) {
        return Ok(());
    }
    let list = parse_json(&run(kind, &list_args()).await?)?;
    let suffix = format!("@{marketplace}");
    let selector = entry.selector();
    // Copilot only disables a plugin it loads from a local folder, and
    // still lists it; removing the marketplace removes it.
    if installed_plugins(kind, &list)
        .iter()
        .any(|(id, _)| id.ends_with(&suffix) && *id != selector)
    {
        return Ok(());
    }
    if marketplaces(kind).await?.contains(marketplace) {
        run(kind, &remove_marketplace_args(kind, marketplace)).await?;
    }
    forget_added(kind, marketplace)
}

/// Every plugin's hooks in Codex, by plugin id, from one short-lived
/// app-server. Codex runs only those that are trusted.
async fn codex_plugin_hooks() -> Result<HashMap<String, Vec<PluginHook>>> {
    let server = codex_harness::AppServer::start().await?;
    // Plugin hooks are the user's, wherever a session runs.
    let cwd = std::env::home_dir().unwrap_or_else(|| PathBuf::from("/"));
    server.plugin_hooks(&cwd).await
}

/// The key prefix of a Girard harness plugin's hooks, before its id.
const GIRARD_HOOK: &str = "girard:";

/// Trusts `hooks` as they are now: Girard's harness's by plugin, the rest
/// in Codex.
pub async fn trust_codex_hooks(hooks: Vec<PluginHook>) -> Result<()> {
    let (girard, codex): (Vec<_>, Vec<_>) = hooks
        .into_iter()
        .partition(|h| h.key.starts_with(GIRARD_HOOK));
    let mut plugins: Vec<&str> = girard
        .iter()
        .filter_map(|h| h.key.strip_prefix(GIRARD_HOOK))
        .collect();
    plugins.dedup();
    for plugin in plugins {
        girard_harness::plugins::trust(&girard_state_dir(), plugin)?;
    }
    if codex.is_empty() {
        return Ok(());
    }
    let server = codex_harness::AppServer::start().await?;
    server.trust_hooks(&codex).await
}

/// The commands `entry` needs that aren't on `PATH`. Looks at the file
/// system: run it off the UI thread.
pub fn missing_requirements(entry: &PluginEntry) -> Vec<String> {
    entry
        .requires
        .iter()
        .filter(|name| which::which(name).is_err())
        .cloned()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry() -> PluginEntry {
        PluginEntry {
            id: "tokeneconomizer".into(),
            name: "TokenEconomizer".into(),
            description: "d".into(),
            homepage: String::new(),
            source: "microsoft/TokenEconomizer".into(),
            marketplace: "tokeneconomizer".into(),
            plugin: "tokeneconomizer".into(),
            harnesses: HarnessKind::ALL.to_vec(),
            requires: vec!["python3".into()],
            notes: BTreeMap::new(),
            icon: None,
        }
    }

    fn fixture(name: &str) -> Value {
        let text = match name {
            "claude-list" => include_str!("plugins/fixtures/claude-list.json"),
            "claude-mlist" => include_str!("plugins/fixtures/claude-mlist.json"),
            "codex-list" => include_str!("plugins/fixtures/codex-list.json"),
            "codex-mlist" => include_str!("plugins/fixtures/codex-mlist.json"),
            "copilot-list" => include_str!("plugins/fixtures/copilot-list.json"),
            "copilot-mlist" => include_str!("plugins/fixtures/copilot-mlist.json"),
            _ => unreachable!(),
        };
        serde_json::from_str(text).unwrap()
    }

    #[test]
    fn builds_each_clis_commands() {
        use HarnessKind::*;
        let sel = "p@m";
        assert_eq!(
            install_args(ClaudeCode, sel),
            ["plugin", "install", sel, "--json"]
        );
        assert_eq!(install_args(Codex, sel), ["plugin", "add", sel, "--json"]);
        assert_eq!(install_args(CopilotCli, sel), ["plugin", "install", sel]);
        assert_eq!(
            add_marketplace_args(Codex, "o/r"),
            ["plugin", "marketplace", "add", "o/r", "--json"]
        );
        assert_eq!(
            add_marketplace_args(CopilotCli, "o/r"),
            ["plugin", "marketplace", "add", "o/r"],
            "Copilot's add has no --json"
        );
        assert_eq!(
            update_steps(Codex, "m", sel),
            [
                args(&["plugin", "marketplace", "upgrade", "m", "--json"]),
                args(&["plugin", "add", sel, "--json"]),
            ]
        );
        assert_eq!(
            uninstall_args(Codex, sel),
            ["plugin", "remove", sel, "--json"]
        );
        assert_eq!(
            uninstall_args(CopilotCli, sel),
            ["plugin", "uninstall", sel]
        );
        assert_eq!(
            remove_marketplace_args(ClaudeCode, "m"),
            ["plugin", "marketplace", "remove", "m", "--json"]
        );
    }

    #[test]
    fn reads_what_each_cli_has_installed() {
        let entry = entry();
        for (kind, list, mlist) in [
            (HarnessKind::ClaudeCode, "claude-list", "claude-mlist"),
            (HarnessKind::Codex, "codex-list", "codex-mlist"),
            (HarnessKind::CopilotCli, "copilot-list", "copilot-mlist"),
        ] {
            assert_eq!(
                find(kind, &fixture(list), &entry),
                Some(Installed {
                    version: Some("0.1.0".into()),
                    enabled: true
                }),
                "{kind:?}"
            );
            assert!(
                marketplace_names(kind, &fixture(mlist)).contains(&"tokeneconomizer".to_string()),
                "{kind:?}"
            );
        }
        assert!(!codex_local_marketplace(
            &fixture("codex-mlist"),
            "tokeneconomizer"
        ));
        let local = serde_json::json!({"marketplaces": [
            {"name": "mine", "marketplaceSource": {"sourceType": "local", "source": "/m"}}
        ]});
        assert!(codex_local_marketplace(&local, "mine"));
        // Copilot's built-in plugins have no marketplace.
        let copilot = installed_plugins(HarnessKind::CopilotCli, &fixture("copilot-list"));
        assert_eq!(copilot.len(), 1);
        let empty = serde_json::json!({"installed": [], "available": []});
        assert_eq!(find(HarnessKind::Codex, &empty, &entry), None);
        let disabled =
            serde_json::json!([{"id": "tokeneconomizer@tokeneconomizer", "enabled": false}]);
        assert_eq!(
            find(HarnessKind::ClaudeCode, &disabled, &entry),
            Some(Installed {
                version: None,
                enabled: false
            })
        );
    }

    #[test]
    fn reads_json_after_warnings_and_names_failures() {
        let out = "WARNING: proceeding anyway\n{\"installed\": []}\n";
        assert_eq!(parse_json(out).unwrap()["installed"], serde_json::json!([]));
        assert!(parse_json("nothing here").is_err());
        // Brackets in a line before it, and text after it.
        let out = "WARNING: [deprecated] option x\nLoading {config}…\n[{\"name\": \"m\"}]\nDone.\n";
        assert_eq!(parse_json(out).unwrap()[0]["name"], "m");
        let out = "  {\"installed\": []} trailing words";
        assert_eq!(parse_json(out).unwrap()["installed"], serde_json::json!([]));
        assert_eq!(
            failure(
                "{\"outcome\":\"error\",\"message\":\"Cloning…\\nPlugin not found\"}\n",
                "x"
            ),
            "Plugin not found",
            "a --json result's message"
        );
        assert_eq!(
            failure(
                "",
                "Failed to add marketplace: already registered\nWARNING: noise\n"
            ),
            "Failed to add marketplace: already registered"
        );
        assert_eq!(failure("done\n", ""), "done");
        assert_eq!(failure("", ""), "it failed without saying why");
    }

    #[test]
    fn knows_where_each_clis_marketplaces_come_from() {
        let github = Some("microsoft/TokenEconomizer".to_string());
        let claude = listed_marketplaces(HarnessKind::ClaudeCode, &fixture("claude-mlist"));
        assert_eq!(claude[0].source, github);
        let copilot = listed_marketplaces(HarnessKind::CopilotCli, &fixture("copilot-mlist"));
        assert_eq!(copilot[0].source, github, "without the \"GitHub: \" label");
        let codex = listed_marketplaces(HarnessKind::Codex, &fixture("codex-mlist"));
        assert_eq!(
            codex[0].source.as_deref(),
            Some("https://github.com/microsoft/TokenEconomizer.git")
        );
        let copilot_url = serde_json::json!([
            {"name": "m", "source": "URL: https://github.com/Microsoft/TokenEconomizer.git"},
            {"name": "l", "source": "Local: /home/me/market"}
        ]);
        let listed = listed_marketplaces(HarnessKind::CopilotCli, &copilot_url);
        assert_eq!(listed[1].source.as_deref(), Some("/home/me/market"));
        let claude_dir = serde_json::json!([{"name": "l", "source": "directory", "path": "/m"}]);
        let listed = listed_marketplaces(HarnessKind::ClaudeCode, &claude_dir);
        assert_eq!(listed[0].source.as_deref(), Some("/m"));

        // The same repository however it is written; another one is refused.
        let entry = entry();
        for same in [
            &codex[0],
            &copilot[0],
            &listed_marketplaces(HarnessKind::CopilotCli, &copilot_url)[0],
        ] {
            assert_eq!(
                other_source(HarnessKind::Codex, same, &entry),
                None,
                "{same:?}"
            );
        }
        let fork = Marketplace {
            name: "tokeneconomizer".into(),
            source: Some("someone/TokenEconomizer-fork".into()),
        };
        let why = other_source(HarnessKind::ClaudeCode, &fork, &entry).unwrap();
        assert!(why.contains("someone/TokenEconomizer-fork"), "{why}");
        let unknown = Marketplace {
            name: "tokeneconomizer".into(),
            source: None,
        };
        assert_eq!(
            other_source(HarnessKind::ClaudeCode, &unknown, &entry),
            None
        );
        assert_eq!(
            source_key("/home/Me/market/"),
            "/home/Me/market",
            "paths keep case"
        );
    }

    #[test]
    fn records_the_marketplaces_girard_added() {
        let temp = tempfile::tempdir().unwrap();
        let _data = store::TestDataDir::new(temp.path().to_path_buf());
        assert!(!girard_added(HarnessKind::Codex, "m"));
        record_added(HarnessKind::Codex, "m").unwrap();
        record_added(HarnessKind::Codex, "n").unwrap();
        assert!(girard_added(HarnessKind::Codex, "m"));
        assert!(!girard_added(HarnessKind::ClaudeCode, "m"), "per harness");
        forget_added(HarnessKind::Codex, "m").unwrap();
        assert!(!girard_added(HarnessKind::Codex, "m"));
        assert!(girard_added(HarnessKind::Codex, "n"));
        forget_added(HarnessKind::Codex, "n").unwrap();
        let records: Records = store::read_json(&records_path()).unwrap();
        assert!(records.added.is_empty());
    }

    #[test]
    fn finds_missing_requirements_on_path() {
        let mut entry = entry();
        entry.requires = vec!["sh".into(), "surely-not-a-command-girard".into()];
        assert_eq!(
            missing_requirements(&entry),
            ["surely-not-a-command-girard"]
        );
    }

    /// A marketplace with one plugin, `hello@girard-test`, for all three
    /// CLIs, with a Codex hook.
    fn fixture_marketplace(root: &std::path::Path) {
        let write = |file: &str, text: &str| {
            let path = root.join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        write(
            ".claude-plugin/marketplace.json",
            r#"{"name":"girard-test","owner":{"name":"Girard"},
                "plugins":[{"name":"hello","source":"./hello","description":"A test plugin."}]}"#,
        );
        let manifest = r#"{"name":"hello","version":"0.1.0","description":"A test plugin."}"#;
        write("hello/.claude-plugin/plugin.json", manifest);
        write("hello/.github/plugin/plugin.json", manifest);
        write(
            "hello/.codex-plugin/plugin.json",
            r#"{"name":"hello","version":"0.1.0","description":"A test plugin.","hooks":"./hooks.json"}"#,
        );
        write(
            "hello/hooks.json",
            r#"{"hooks":{"SessionStart":[{"hooks":[{"type":"command","command":"true","timeout":5}]}]}}"#,
        );
    }

    /// Installs a plugin into all three CLIs, each with a config folder of
    /// its own in a temporary folder, then updates and removes it. Uses a
    /// local fixture marketplace, or `PLUGIN_SOURCE` (with `PLUGIN_ID`,
    /// default `tokeneconomizer`), such as `microsoft/TokenEconomizer`.
    /// Run it alone: it sets the CLIs' config variables for the process.
    #[test]
    #[ignore = "needs the CLIs and, for PLUGIN_SOURCE, the network"]
    fn installs_updates_and_removes_with_each_cli() {
        let temp = tempfile::tempdir().unwrap();
        let _data = store::TestDataDir::new(temp.path().join("data"));
        for (var, dir) in [
            ("CLAUDE_CONFIG_DIR", "claude"),
            ("CODEX_HOME", "codex"),
            ("COPILOT_HOME", "copilot"),
        ] {
            let dir = temp.path().join(dir);
            std::fs::create_dir_all(&dir).unwrap();
            // SAFETY: the test runs alone, before it starts any thread.
            unsafe { std::env::set_var(var, dir) };
        }
        let mut entry = entry();
        // The same marketplace name in another folder, for the local run.
        let mut impostor = None;
        match std::env::var("PLUGIN_SOURCE") {
            Ok(source) => {
                let id = std::env::var("PLUGIN_ID").unwrap_or_else(|_| "tokeneconomizer".into());
                entry.source = source;
                entry.marketplace = id.clone();
                entry.plugin = id;
            }
            Err(_) => {
                let market = temp.path().join("market");
                fixture_marketplace(&market);
                let other = temp.path().join("other-market");
                fixture_marketplace(&other);
                impostor = Some(other.to_string_lossy().into_owned());
                entry.source = market.to_string_lossy().into_owned();
                entry.marketplace = "girard-test".into();
                entry.plugin = "hello".into();
            }
        }
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            for kind in HarnessKind::ALL {
                if crate::harnesses::binary(kind).is_none() {
                    eprintln!("{} isn't installed; skipped", kind.label());
                    continue;
                }
                assert_eq!(status(kind, &entry).await, Status::NotInstalled, "{kind:?}");
                if let Some(other) = &impostor {
                    run(kind, &add_marketplace_args(kind, other)).await.unwrap();
                    let err = install(kind, &entry).await.unwrap_err().to_string();
                    assert!(err.contains("already has a marketplace"), "{kind:?}: {err}");
                    // Copilot lists a local marketplace's plugins, turned off.
                    let after = status(kind, &entry).await;
                    assert!(
                        !matches!(after, Status::Installed(Installed { enabled: true, .. })),
                        "{kind:?}: {after:?}"
                    );
                    run(kind, &remove_marketplace_args(kind, &entry.marketplace))
                        .await
                        .unwrap();
                }
                install(kind, &entry).await.unwrap();
                assert!(status(kind, &entry).await.is_installed(), "{kind:?}");
                assert!(girard_added(kind, &entry.marketplace), "{kind:?}");
                // Installing again finds the marketplace already there.
                install(kind, &entry).await.unwrap();
                if kind == HarnessKind::Codex {
                    let hooks = codex_plugin_hooks()
                        .await
                        .unwrap()
                        .remove(&entry.selector())
                        .unwrap_or_default();
                    assert!(!hooks.is_empty(), "the plugin's hooks are listed");
                    let untrusted: Vec<_> = hooks.into_iter().filter(|h| !h.trusted).collect();
                    assert!(!untrusted.is_empty(), "new hooks need trusting");
                    trust_codex_hooks(untrusted).await.unwrap();
                    let hooks = &codex_plugin_hooks().await.unwrap()[&entry.selector()];
                    assert!(hooks.iter().all(|h| h.trusted), "{hooks:?}");
                }
                update(kind, &entry).await.unwrap();
                assert!(status(kind, &entry).await.is_installed(), "{kind:?}");
                remove(kind, &entry).await.unwrap();
                assert_eq!(status(kind, &entry).await, Status::NotInstalled, "{kind:?}");
                assert!(
                    !marketplaces(kind)
                        .await
                        .unwrap()
                        .contains(&entry.marketplace),
                    "{kind:?} keeps no marketplace Girard added"
                );
                assert!(!girard_added(kind, &entry.marketplace));
            }
        });
    }
}
