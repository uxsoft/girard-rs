//! The marketplace: ready-made MCP server setups and agent CLI plugins from
//! github.com/uxsoft/girard-marketplace, kept as a shallow clone in the data
//! folder. Each `mcp/<id>/` holds an `mcp.json`, an `icon.svg` and a README;
//! adding one turns it into an ordinary [`crate::mcp`] server. Each
//! `plugins/<id>/` holds a `plugin.json` naming a plugin marketplace, which
//! [`crate::plugins`] installs with each CLI's own plugin manager. Each
//! `skills/<id>/` holds a `skill.json` naming Agent Skills in a Git
//! repository, which [`crate::skill_install`] copies into the global skills.

use agent_core::Locked as _;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use agent_core::HarnessKind;
use anyhow::{Context as _, Result, ensure};
use serde::Deserialize;

use crate::git::git;
use crate::mcp::{McpDraft, McpKind, McpServerConfig};
use crate::store;

pub const REPO_URL: &str = "https://github.com/uxsoft/girard-marketplace.git";
pub const PAGE_URL: &str = "https://github.com/uxsoft/girard-marketplace";

/// How long a sync counts as fresh, so reopening Settings doesn't fetch again.
const FRESH: Duration = Duration::from_secs(10 * 60);

/// A server in the marketplace. Unknown fields are ignored, so entries
/// written for newer Girard versions still load.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Entry {
    /// The folder name; also the server's id once added.
    #[serde(skip)]
    pub id: String,
    pub name: String,
    pub description: String,
    #[serde(default)]
    pub homepage: String,
    pub kind: McpKind,
    #[serde(default)]
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub oauth: bool,
    #[serde(default)]
    pub oauth_client_name: Option<String>,
    /// A client registered ahead, for servers that don't let apps register
    /// themselves (Microsoft Entra ID).
    #[serde(default)]
    pub oauth_client: Option<crate::mcp_oauth::PresetClient>,
    #[serde(default)]
    pub inputs: Vec<Input>,
    #[serde(default)]
    pub secrets: Vec<Secret>,
    /// Told to every agent given the server, with `{id}` filled in like
    /// the arguments. The card shows it, so the user sees it before adding.
    #[serde(default)]
    pub instructions: String,
    /// The icon, rendered to a cached PNG.
    #[serde(skip)]
    pub icon: Option<PathBuf>,
}

/// A plain value asked for when adding a server, put in place of `{id}` in
/// its arguments or URL.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Input {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub placeholder: String,
}

/// An env var (stdio) or header (HTTP) whose value goes in the keychain.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Secret {
    pub name: String,
    pub label: String,
    #[serde(default)]
    pub description: String,
    /// Where to get the value.
    #[serde(default)]
    pub link: String,
    /// Put before the value the user enters, such as `Bearer `.
    #[serde(default)]
    pub prefix: String,
    /// Left out when the user leaves it empty.
    #[serde(default)]
    pub optional: bool,
}

impl Entry {
    /// Whether adding it asks for anything.
    pub fn needs_form(&self) -> bool {
        !self.inputs.is_empty() || !self.secrets.is_empty()
    }

    /// `npx -y server` or the URL, for the card.
    pub fn summary(&self) -> String {
        match self.kind {
            McpKind::Stdio => std::iter::once(self.command.as_str())
                .chain(self.args.iter().map(String::as_str))
                .collect::<Vec<_>>()
                .join(" "),
            McpKind::Http => self.url.clone(),
        }
    }
}

/// An agent CLI plugin in the marketplace. Unknown fields are ignored, and
/// so are harnesses this Girard doesn't know.
#[derive(Clone, Debug, PartialEq)]
pub struct PluginEntry {
    /// The folder name.
    pub id: String,
    pub name: String,
    pub description: String,
    pub homepage: String,
    /// The plugin marketplace each CLI adds: `owner/repo` or a Git URL.
    pub source: String,
    /// The marketplace's name in the source.
    pub marketplace: String,
    /// The plugin's name in that marketplace.
    pub plugin: String,
    /// The CLIs it supports, in Girard's order.
    pub harnesses: Vec<HarnessKind>,
    /// Commands it needs on `PATH`.
    pub requires: Vec<String>,
    /// What to do after installing it, per CLI.
    pub notes: BTreeMap<String, String>,
    /// The icon, rendered to a cached PNG.
    pub icon: Option<PathBuf>,
}

#[derive(Deserialize)]
struct RawPlugin {
    name: String,
    description: String,
    #[serde(default)]
    homepage: String,
    source: String,
    #[serde(default)]
    marketplace: String,
    #[serde(default)]
    plugin: String,
    #[serde(default)]
    harnesses: Vec<String>,
    #[serde(default)]
    requires: Vec<String>,
    #[serde(default)]
    notes: BTreeMap<String, String>,
}

impl PluginEntry {
    /// `plugin@marketplace`, as the CLIs name an installed plugin.
    pub fn selector(&self) -> String {
        format!("{}@{}", self.plugin, self.marketplace)
    }

    pub fn note(&self, harness: HarnessKind) -> Option<&str> {
        self.notes.get(harness.id()).map(String::as_str)
    }
}

/// Which upstream version a skill entry follows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Track {
    /// The highest release tag, by semver; pre-releases are skipped.
    Releases,
    /// The head of a branch, or of the remote's default branch.
    Branch(Option<String>),
}

/// One skill folder a skill entry installs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkillPart {
    /// The folder in the source holding its SKILL.md.
    pub path: String,
    /// The global skill's name.
    pub name: String,
}

/// Agent Skills in the marketplace, copied from a Git repository into
/// Girard's global skills. Unknown fields are ignored.
#[derive(Clone, Debug, PartialEq)]
pub struct SkillEntry {
    /// The folder name.
    pub id: String,
    pub name: String,
    pub description: String,
    pub homepage: String,
    /// A Git URL.
    pub source: String,
    pub track: Track,
    pub skills: Vec<SkillPart>,
    /// Commands it needs on `PATH`.
    pub requires: Vec<String>,
    /// Release notes, with `{version}` for the release's tag.
    pub notes_url: Option<String>,
    /// The icon, rendered to a cached PNG.
    pub icon: Option<PathBuf>,
}

impl SkillEntry {
    /// Where to read what changed in release `tag`, if anywhere.
    pub fn notes_for(&self, tag: &str) -> Option<String> {
        if let Some(url) = &self.notes_url {
            return Some(url.replace("{version}", tag));
        }
        let repo = self
            .source
            .strip_prefix("https://github.com/")?
            .trim_end_matches('/')
            .trim_end_matches(".git");
        (self.track == Track::Releases)
            .then(|| format!("https://github.com/{repo}/releases/tag/{tag}"))
    }
}

#[derive(Deserialize)]
struct RawSkill {
    name: String,
    description: String,
    #[serde(default)]
    homepage: String,
    source: String,
    #[serde(default)]
    track: Option<String>,
    #[serde(default, rename = "ref")]
    git_ref: Option<String>,
    skills: Vec<RawSkillPart>,
    #[serde(default)]
    requires: Vec<String>,
    #[serde(default)]
    notes_url: Option<String>,
}

#[derive(Deserialize)]
struct RawSkillPart {
    path: String,
    #[serde(default)]
    name: Option<String>,
}

/// `owner/repo` as a GitHub URL; other sources as they are, if they are a
/// Git URL Girard may hand to Git: `https://`, `ssh://`, `git://`,
/// `file://` or `user@host:path`. Anything else, an option (`--upload-pack=…`)
/// above all, is refused.
fn git_source(source: &str) -> Result<String> {
    let source = source.trim();
    ensure!(
        !source.starts_with('-') && !source.chars().any(char::is_whitespace),
        "source {source:?} isn't a Git URL"
    );
    let part = |p: &str| {
        !p.is_empty()
            && !p.starts_with('.')
            && p.chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    };
    if let Some((owner, repo)) = source.split_once('/')
        && part(owner)
        && part(repo)
    {
        return Ok(format!("https://github.com/{source}.git"));
    }
    let scheme = ["https://", "http://", "ssh://", "git://", "file://"]
        .iter()
        .any(|s| source.starts_with(s));
    // scp-like `git@github.com:owner/repo.git`.
    let scp = source
        .split_once(':')
        .is_some_and(|(host, path)| host.contains('@') && !host.contains('/') && !path.is_empty());
    ensure!(scheme || scp, "source {source:?} isn't a Git URL");
    Ok(source.to_string())
}

pub fn dir() -> PathBuf {
    store::data_dir().join("marketplace")
}

fn icon_cache() -> PathBuf {
    store::data_dir().join("marketplace-icons")
}

fn valid_id(id: &str) -> bool {
    id.chars()
        .next()
        .is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        && id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

static LAST_SYNC: Mutex<Option<Instant>> = Mutex::new(None);

/// Brings the clone in `dir` up to date with the marketplace, unless it
/// was synced in the last few minutes and isn't `force`d. Blocks on Git.
pub fn sync(dir: &Path, force: bool) -> Result<()> {
    // One sync at a time: the Marketplace tab and the skill update check
    // may both ask, and a second one waits, then finds the clone fresh.
    static RUNNING: Mutex<()> = Mutex::new(());
    let _running = RUNNING.locked();
    let fresh = LAST_SYNC.locked().is_some_and(|at| at.elapsed() < FRESH);
    if fresh && !force && dir.join(".git").exists() {
        return Ok(());
    }
    sync_from(dir, REPO_URL)?;
    *LAST_SYNC.locked() = Some(Instant::now());
    Ok(())
}

/// Clones `url` into `dir`, or fetches its latest commit and checks it out.
fn sync_from(dir: &Path, url: &str) -> Result<()> {
    if dir.join(".git").exists() {
        git(dir, &["fetch", "--depth", "1", "origin", "HEAD"])?;
        git(dir, &["reset", "--hard", "FETCH_HEAD"])?;
        return Ok(());
    }
    let parent = dir
        .parent()
        .context("The marketplace folder has no parent")?;
    std::fs::create_dir_all(parent).context("Creating the data folder")?;
    // Cloned beside it and moved in, so a failed clone leaves nothing behind.
    let temp = parent.join(format!(".marketplace-{}", uuid::Uuid::new_v4()));
    let temp_arg = temp.to_string_lossy().into_owned();
    if let Err(err) = git(
        parent,
        &["clone", "--depth", "1", "--quiet", url, &temp_arg],
    ) {
        let _ = std::fs::remove_dir_all(&temp);
        return Err(err);
    }
    if dir.exists() {
        std::fs::remove_dir_all(dir).context("Replacing the marketplace folder")?;
    }
    std::fs::rename(&temp, dir).context("Moving the marketplace into place")
}

/// The servers in the clone in `dir`, by name. Broken entries are left out.
pub fn load(dir: &Path) -> Vec<Entry> {
    let mut entries = load_folder(&dir.join("mcp"), "mcp.json", load_entry);
    entries.sort_by_key(|e| e.name.to_lowercase());
    entries
}

/// The plugins in the clone in `dir`, by name. Broken entries are left out,
/// and a marketplace without plugins has none.
pub fn load_plugins(dir: &Path) -> Vec<PluginEntry> {
    let mut entries = load_folder(&dir.join("plugins"), "plugin.json", load_plugin);
    entries.sort_by_key(|e| e.name.to_lowercase());
    entries
}

/// The skill entries in the clone in `dir`, by name. Broken entries are
/// left out.
pub fn load_skills(dir: &Path) -> Vec<SkillEntry> {
    let mut entries = load_folder(&dir.join("skills"), "skill.json", load_skill);
    entries.sort_by_key(|e| e.name.to_lowercase());
    entries
}

/// Reads each `<id>/<file>` under `top` with `parse`, given its JSON, id
/// and icon, logging and leaving out the ones that fail.
fn load_folder<T>(
    top: &Path,
    file: &str,
    parse: impl Fn(&[u8], &str, Option<PathBuf>) -> Result<T>,
) -> Vec<T> {
    let Ok(folders) = std::fs::read_dir(top) else {
        return Vec::new();
    };
    let icons = icon_cache();
    folders
        .flatten()
        .filter(|f| f.path().is_dir())
        .filter_map(|f| {
            let id = f.file_name().to_string_lossy().into_owned();
            let folder = f.path();
            let read = || -> Result<T> {
                ensure!(valid_id(&id), "the folder name isn't a valid id");
                let json =
                    std::fs::read(folder.join(file)).with_context(|| format!("Reading {file}"))?;
                let icon = std::fs::read(folder.join("icon.svg")).ok().and_then(|svg| {
                    crate::agents::icons::cache_icon(&svg, &icons)
                        .inspect_err(|err| tracing::warn!("Marketplace icon of {id}: {err:#}"))
                        .ok()
                });
                parse(&json, &id, icon).with_context(|| format!("Reading {file}"))
            };
            read()
                .inspect_err(|err| tracing::warn!("Marketplace entry {id}: {err:#}"))
                .ok()
        })
        .collect()
}

fn load_entry(json: &[u8], id: &str, icon: Option<PathBuf>) -> Result<Entry> {
    let mut entry: Entry = serde_json::from_slice(json)?;
    entry.id = id.to_string();
    ensure!(!entry.name.trim().is_empty(), "it has no name");
    match entry.kind {
        McpKind::Stdio => ensure!(!entry.command.trim().is_empty(), "it has no command"),
        McpKind::Http => ensure!(crate::text::is_http_url(&entry.url), "it has no HTTP URL"),
    }
    entry.icon = icon;
    Ok(entry)
}

fn load_plugin(json: &[u8], id: &str, icon: Option<PathBuf>) -> Result<PluginEntry> {
    let raw: RawPlugin = serde_json::from_slice(json)?;
    ensure!(!raw.name.trim().is_empty(), "it has no name");
    ensure!(!raw.source.trim().is_empty(), "it has no source");
    // Girard's order, whatever the entry's; ones it doesn't know are skipped.
    // Girard's own harness loads Claude Code's plugin format.
    let supports = |h: HarnessKind| {
        raw.harnesses.iter().any(|name| {
            name == h.id() || (h == HarnessKind::Girard && name == HarnessKind::ClaudeCode.id())
        })
    };
    let harnesses: Vec<HarnessKind> = HarnessKind::ALL
        .into_iter()
        .filter(|h| supports(*h))
        .collect();
    ensure!(
        !harnesses.is_empty(),
        "it supports none of Girard's harnesses"
    );
    let or_id = |name: String| {
        if name.trim().is_empty() {
            id.to_string()
        } else {
            name
        }
    };
    Ok(PluginEntry {
        id: id.to_string(),
        name: raw.name,
        description: raw.description,
        homepage: raw.homepage,
        source: raw.source.trim().to_string(),
        marketplace: or_id(raw.marketplace),
        plugin: or_id(raw.plugin),
        harnesses,
        requires: raw.requires,
        notes: raw.notes,
        icon,
    })
}

fn load_skill(json: &[u8], id: &str, icon: Option<PathBuf>) -> Result<SkillEntry> {
    let raw: RawSkill = serde_json::from_slice(json)?;
    ensure!(!raw.name.trim().is_empty(), "it has no name");
    ensure!(!raw.source.trim().is_empty(), "it has no source");
    let track = match raw.track.as_deref() {
        None | Some("releases") => {
            ensure!(raw.git_ref.is_none(), "'ref' is for \"track\": \"branch\"");
            Track::Releases
        }
        Some("branch") => {
            let branch = raw
                .git_ref
                .map(|r| r.trim().to_string())
                .filter(|r| !r.is_empty());
            if let Some(branch) = &branch {
                ensure!(
                    !branch.starts_with('-')
                        && !branch.contains("..")
                        && branch.chars().all(
                            |c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '/')
                        ),
                    "ref {branch:?} isn't a branch name"
                );
            }
            Track::Branch(branch)
        }
        Some(other) => anyhow::bail!("unknown track {other:?}"),
    };
    ensure!(!raw.skills.is_empty(), "it lists no skills");
    let mut skills: Vec<SkillPart> = Vec::new();
    for part in raw.skills {
        let path = part.path.trim().trim_matches('/').to_string();
        ensure!(
            !path.is_empty()
                && Path::new(&path)
                    .components()
                    .all(|c| matches!(c, std::path::Component::Normal(_))),
            "skill path {path:?} must be a relative folder without '..'"
        );
        let name = part
            .name
            .unwrap_or_else(|| path.rsplit('/').next().unwrap_or(&path).to_string());
        crate::skills::validate_name(&name).with_context(|| format!("skill {name:?}"))?;
        ensure!(
            !skills.iter().any(|s| s.name == name),
            "skill {name:?} is listed twice"
        );
        skills.push(SkillPart { path, name });
    }
    Ok(SkillEntry {
        id: id.to_string(),
        name: raw.name,
        description: raw.description,
        // Only web pages: the Docs button hands it to the system opener.
        homepage: Some(raw.homepage)
            .filter(|h| crate::text::is_http_url(h))
            .unwrap_or_default(),
        source: git_source(&raw.source)?,
        track,
        skills,
        requires: raw.requires,
        notes_url: raw.notes_url.filter(|u| crate::text::is_http_url(u)),
        icon,
    })
}

/// The server to add from `entry`, given the values entered for its
/// `inputs` and `secrets`, in order; or what's missing.
pub fn draft(entry: &Entry, inputs: &[String], secrets: &[String]) -> Result<McpDraft, String> {
    let mut filled = Vec::new();
    for (input, value) in entry.inputs.iter().zip(inputs) {
        let value = value.trim();
        if value.is_empty() {
            return Err(format!("Enter the {}.", input.label.to_lowercase()));
        }
        filled.push((format!("{{{}}}", input.id), value));
    }
    let fill = |text: &str| {
        filled.iter().fold(text.to_string(), |text, (key, value)| {
            text.replace(key, value)
        })
    };
    let mut values = Vec::new();
    for (secret, value) in entry.secrets.iter().zip(secrets) {
        let value = value.trim();
        if value.is_empty() {
            if secret.optional {
                continue;
            }
            return Err(format!("Enter the {}.", secret.label.to_lowercase()));
        }
        // Pasting the whole `Bearer …` value works too.
        let prefixed = value
            .get(..secret.prefix.len())
            .is_some_and(|start| start.eq_ignore_ascii_case(&secret.prefix));
        let value = if prefixed {
            value.to_string()
        } else {
            format!("{}{value}", secret.prefix)
        };
        values.push((secret.name.clone(), Some(value)));
    }
    let oauth = entry.oauth && entry.kind == McpKind::Http;
    Ok(McpDraft {
        name: entry.name.clone(),
        kind: entry.kind,
        command: fill(&entry.command),
        args: entry.args.iter().map(|arg| fill(arg)).collect(),
        url: fill(&entry.url),
        values,
        oauth,
        oauth_client_name: entry.oauth_client_name.clone().filter(|_| oauth),
        oauth_client: entry.oauth_client.clone().filter(|_| oauth),
        instructions: Some(fill(&entry.instructions)).filter(|text| !text.trim().is_empty()),
    })
}

/// The instructions of `entry` for server `config`, added from it, when
/// they differ from the stored ones: the entry gained or changed them since.
/// The inputs are read back from what the server runs. `None` when they
/// match, when the entry has none (a user's own text is kept), or when an
/// input can't be read back.
pub fn instructions_update(entry: &Entry, config: &McpServerConfig) -> Option<String> {
    if entry.instructions.trim().is_empty() {
        return None;
    }
    let ids: Vec<&str> = entry.inputs.iter().map(|i| i.id.as_str()).collect();
    let mut values = Vec::new();
    let templates = std::iter::once((&entry.command, &config.command))
        .chain(std::iter::once((&entry.url, &config.url)));
    let args = (entry.args.len() == config.args.len())
        .then(|| entry.args.iter().zip(&config.args))
        .into_iter()
        .flatten();
    for (template, text) in templates.chain(args) {
        if let Some(found) = match_template(template, text, &ids) {
            values.extend(found);
        }
    }
    let mut filled = entry.instructions.trim().to_string();
    for id in &ids {
        let key = format!("{{{id}}}");
        if !filled.contains(&key) {
            continue;
        }
        let (_, value) = values.iter().find(|(found, _)| found == id)?;
        filled = filled.replace(&key, value);
    }
    (filled != config.instructions.trim()).then_some(filled)
}

/// The values of the `{id}` placeholders (`ids` only) of `template` as they
/// appear in `text`; `None` when `text` doesn't follow it, or two
/// placeholders touch so that the split is a guess.
fn match_template(template: &str, text: &str, ids: &[&str]) -> Option<Vec<(String, String)>> {
    enum Part<'a> {
        Text(&'a str),
        Input(&'a str),
    }
    let mut parts = Vec::new();
    let mut rest = template;
    while !rest.is_empty() {
        let next = ids
            .iter()
            .filter_map(|id| rest.find(&format!("{{{id}}}")).map(|at| (at, *id)))
            .min_by_key(|(at, _)| *at);
        match next {
            Some((at, id)) => {
                if at > 0 {
                    parts.push(Part::Text(&rest[..at]));
                }
                parts.push(Part::Input(id));
                rest = &rest[at + id.len() + 2..];
            }
            None => {
                parts.push(Part::Text(rest));
                rest = "";
            }
        }
    }
    let mut values = Vec::new();
    let mut at = 0;
    for (ix, part) in parts.iter().enumerate() {
        match part {
            Part::Text(literal) => {
                if !text[at..].starts_with(literal) {
                    return None;
                }
                at += literal.len();
            }
            Part::Input(id) => {
                let end = match parts.get(ix + 1) {
                    None => text.len(),
                    Some(Part::Text(literal)) => at + text[at..].find(literal)?,
                    Some(Part::Input(_)) => return None,
                };
                if end == at {
                    return None;
                }
                values.push((id.to_string(), text[at..end].to_string()));
                at = end;
            }
        }
    }
    (at == text.len()).then_some(values)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(dir: &Path, file: &str, text: &str) {
        let path = dir.join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    const ICON: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><rect width="24" height="24" rx="5" fill="#2EAD33"/></svg>"##;

    fn sqlite() -> Entry {
        serde_json::from_str(
            r#"{
                "name": "SQLite", "description": "Query a database.", "kind": "stdio",
                "command": "uvx", "args": ["mcp-server-sqlite", "--db-path", "{db_path}"],
                "inputs": [{"id": "db_path", "label": "Database file"}],
                "secrets": [
                    {"name": "Authorization", "label": "Token", "prefix": "Bearer "},
                    {"name": "X-Extra", "label": "Extra key", "optional": true}
                ],
                "added_in_a_later_version": true
            }"#,
        )
        .unwrap()
    }

    #[test]
    fn draft_fills_inputs_and_prefixes_secrets() {
        let entry = sqlite();
        let inputs = ["/data/app.db".to_string()];
        let draft = draft(&entry, &inputs, &["abc".into(), String::new()]).unwrap();
        assert_eq!(
            draft.args,
            ["mcp-server-sqlite", "--db-path", "/data/app.db"]
        );
        assert_eq!(
            draft.values,
            [("Authorization".to_string(), Some("Bearer abc".to_string()))],
            "an empty optional secret is left out"
        );
        let pasted = super::draft(&entry, &inputs, &["bearer abc".into(), "x".into()]).unwrap();
        assert_eq!(pasted.values[0].1.as_deref(), Some("bearer abc"));
        assert_eq!(pasted.values[1].1.as_deref(), Some("x"));
    }

    #[test]
    fn draft_fills_inputs_into_instructions() {
        let secrets = ["abc".to_string(), String::new()];
        let draft_of = |entry: &Entry| draft(entry, &["/data/app.db".into()], &secrets).unwrap();
        assert_eq!(draft_of(&sqlite()).instructions, None);
        let mut entry = sqlite();
        entry.instructions = "Prefer it over sqlite3 for {db_path}.".into();
        assert_eq!(
            draft_of(&entry).instructions.as_deref(),
            Some("Prefer it over sqlite3 for /data/app.db.")
        );
    }

    #[test]
    fn templates_give_back_their_inputs() {
        let ids = ["db_path", "port"];
        assert_eq!(
            match_template("--db={db_path}:{port}", "--db=/a.db:80", &ids),
            Some(vec![
                ("db_path".into(), "/a.db".into()),
                ("port".into(), "80".into())
            ])
        );
        assert_eq!(match_template("plain", "plain", &ids), Some(Vec::new()));
        assert_eq!(match_template("plain", "other", &ids), None);
        assert_eq!(match_template("{db_path}{port}", "ab", &ids), None);
        assert_eq!(match_template("--db={db_path}", "--db=", &ids), None);
        assert_eq!(
            match_template("{other}", "{other}", &ids),
            Some(Vec::new()),
            "braces that aren't inputs are text"
        );
    }

    #[test]
    fn instructions_update_when_the_entry_changes_them() {
        let mut entry = sqlite();
        let inputs = ["/data/app.db".to_string()];
        let draft = draft(&entry, &inputs, &["abc".into(), String::new()]).unwrap();
        let mut config = McpServerConfig {
            id: "sqlite".into(),
            name: draft.name,
            enabled: true,
            kind: draft.kind,
            command: draft.command,
            args: draft.args,
            url: draft.url,
            value_names: Vec::new(),
            oauth: false,
            oauth_client_name: None,
            oauth_client: None,
            trusted: false,
            instructions: String::new(),
        };
        assert_eq!(
            instructions_update(&entry, &config),
            None,
            "the entry has none"
        );
        entry.instructions = "Prefer it for {db_path}.".into();
        assert_eq!(
            instructions_update(&entry, &config).as_deref(),
            Some("Prefer it for /data/app.db.")
        );
        config.instructions = "Prefer it for /data/app.db.".into();
        assert_eq!(instructions_update(&entry, &config), None, "up to date");
        config.args = vec!["something-else".into()];
        assert_eq!(
            instructions_update(&entry, &config),
            None,
            "the input can't be read back"
        );
    }

    #[test]
    fn draft_asks_for_what_is_missing() {
        let entry = sqlite();
        assert_eq!(
            draft(&entry, &[" ".into()], &["abc".into(), String::new()])
                .err()
                .unwrap(),
            "Enter the database file."
        );
        assert_eq!(
            draft(&entry, &["/a.db".into()], &[String::new(), String::new()])
                .err()
                .unwrap(),
            "Enter the token."
        );
    }

    #[test]
    fn oauth_is_for_remote_servers_only() {
        let mut entry = sqlite();
        entry.oauth = true;
        entry.oauth_client_name = Some("Claude Code".into());
        let preset = crate::mcp_oauth::PresetClient {
            client_id: "abc".into(),
            redirect_port: Some(12798),
        };
        entry.oauth_client = Some(preset.clone());
        let local = draft(&entry, &["/a.db".into()], &["t".into(), String::new()]).unwrap();
        assert!(!local.oauth && local.oauth_client_name.is_none());
        assert!(local.oauth_client.is_none());
        entry.kind = McpKind::Http;
        let remote = draft(&entry, &["/a.db".into()], &["t".into(), String::new()]).unwrap();
        assert!(remote.oauth);
        assert_eq!(remote.oauth_client_name.as_deref(), Some("Claude Code"));
        assert_eq!(remote.oauth_client, Some(preset));
    }

    #[test]
    fn load_skips_broken_entries_and_sorts_by_name() {
        let temp = tempfile::tempdir().unwrap();
        let _data = store::TestDataDir::new(temp.path().join("data"));
        let root = temp.path().join("marketplace");
        let entry = |name: &str| {
            format!(
                r#"{{"name":"{name}","description":"d","kind":"http","url":"https://x.test/mcp"}}"#
            )
        };
        write(&root, "mcp/zeta/mcp.json", &entry("Zeta"));
        write(&root, "mcp/zeta/icon.svg", ICON);
        write(&root, "mcp/alpha/mcp.json", &entry("alpha"));
        write(&root, "mcp/Bad_Id/mcp.json", &entry("Bad"));
        write(&root, "mcp/broken/mcp.json", "{");
        write(
            &root,
            "mcp/no-url/mcp.json",
            r#"{"name":"No URL","description":"d","kind":"http"}"#,
        );
        let entries = load(&root);
        let ids: Vec<_> = entries.iter().map(|e| e.id.as_str()).collect();
        assert_eq!(ids, ["alpha", "zeta"]);
        assert!(entries[0].icon.is_none());
        assert!(entries[1].icon.as_ref().is_some_and(|p| p.is_file()));
        assert!(
            load_plugins(&root).is_empty(),
            "no plugins folder, no plugins"
        );
    }

    #[test]
    fn load_plugins_reads_defaults_and_skips_unknown_harnesses() {
        let temp = tempfile::tempdir().unwrap();
        let _data = store::TestDataDir::new(temp.path().join("data"));
        let root = temp.path().join("marketplace");
        write(
            &root,
            "plugins/saver/plugin.json",
            r#"{"name":"Saver","description":"d","source":"me/saver",
                "harnesses":["copilot-cli","vim","claude-code"],"requires":["python3"],
                "notes":{"claude-code":"Run /saver:setup."},"added_later":1}"#,
        );
        write(&root, "plugins/saver/icon.svg", ICON);
        write(
            &root,
            "plugins/named/plugin.json",
            r#"{"name":"Another","description":"d","source":"https://x.test/m.git",
                "marketplace":"market","plugin":"thing","harnesses":["codex"]}"#,
        );
        write(
            &root,
            "plugins/nothing-known/plugin.json",
            r#"{"name":"N","description":"d","source":"a/b","harnesses":["vim"]}"#,
        );
        write(
            &root,
            "plugins/no-source/plugin.json",
            r#"{"name":"N","description":"d","source":" ","harnesses":["codex"]}"#,
        );
        let plugins = load_plugins(&root);
        let ids: Vec<_> = plugins.iter().map(|p| p.id.as_str()).collect();
        assert_eq!(ids, ["named", "saver"], "by name, broken ones left out");
        let named = &plugins[0];
        assert_eq!(named.selector(), "thing@market");
        assert!(named.icon.is_none());
        let saver = &plugins[1];
        assert_eq!(saver.selector(), "saver@saver", "names default to the id");
        assert_eq!(
            saver.harnesses,
            // Girard's harness takes Claude Code's plugins.
            [
                HarnessKind::ClaudeCode,
                HarnessKind::CopilotCli,
                HarnessKind::Girard
            ]
        );
        assert_eq!(saver.requires, ["python3"]);
        assert_eq!(
            saver.note(HarnessKind::ClaudeCode),
            Some("Run /saver:setup.")
        );
        assert_eq!(saver.note(HarnessKind::CopilotCli), None);
        assert!(saver.icon.as_ref().is_some_and(|p| p.is_file()));
    }

    #[test]
    fn load_skills_reads_defaults_and_skips_broken_entries() {
        let temp = tempfile::tempdir().unwrap();
        let _data = store::TestDataDir::new(temp.path().join("data"));
        let root = temp.path().join("marketplace");
        write(
            &root,
            "skills/archify/skill.json",
            r#"{"name":"Archify","description":"d","source":"tt-a1i/archify",
                "skills":[{"path":"archify"},{"path":"nested/archify-pr/"}],
                "requires":["node"],"added_later":1}"#,
        );
        write(&root, "skills/archify/icon.svg", ICON);
        write(
            &root,
            "skills/branchy/skill.json",
            r#"{"name":"Branchy","description":"d","source":"https://x.test/b.git",
                "homepage":"file:///Applications/Calculator.app",
                "track":"branch","ref":"dev","notes_url":"https://x.test/{version}",
                "skills":[{"path":"one","name":"renamed"}]}"#,
        );
        let broken = [
            (
                "option",
                r#"{"name":"O","description":"d","source":"--upload-pack=touch /tmp/x","skills":[{"path":"x"}]}"#,
            ),
            (
                "odd-scheme",
                r#"{"name":"O","description":"d","source":"ext::sh -c touch% /tmp/x","skills":[{"path":"x"}]}"#,
            ),
            (
                "local-path",
                r#"{"name":"O","description":"d","source":"/home/me/repo","skills":[{"path":"x"}]}"#,
            ),
            (
                "option-ref",
                r#"{"name":"O","description":"d","source":"a/b","track":"branch","ref":"--upload-pack=x","skills":[{"path":"x"}]}"#,
            ),
            (
                "escape",
                r#"{"name":"E","description":"d","source":"a/b","skills":[{"path":"../x"}]}"#,
            ),
            (
                "twice",
                r#"{"name":"T","description":"d","source":"a/b","skills":[{"path":"x"},{"path":"y/x"}]}"#,
            ),
            (
                "bad-name",
                r#"{"name":"B","description":"d","source":"a/b","skills":[{"path":"Bad_Name"}]}"#,
            ),
            (
                "none",
                r#"{"name":"N","description":"d","source":"a/b","skills":[]}"#,
            ),
            (
                "odd-track",
                r#"{"name":"O","description":"d","source":"a/b","track":"nightly","skills":[{"path":"x"}]}"#,
            ),
            (
                "ref-on-releases",
                r#"{"name":"R","description":"d","source":"a/b","ref":"main","skills":[{"path":"x"}]}"#,
            ),
        ];
        for (id, json) in broken {
            write(&root, &format!("skills/{id}/skill.json"), json);
        }
        let skills = load_skills(&root);
        let ids: Vec<_> = skills.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(ids, ["archify", "branchy"], "by name, broken ones left out");
        let archify = &skills[0];
        assert_eq!(archify.source, "https://github.com/tt-a1i/archify.git");
        assert_eq!(archify.track, Track::Releases);
        let names: Vec<_> = archify.skills.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["archify", "archify-pr"]);
        assert_eq!(archify.skills[1].path, "nested/archify-pr");
        assert_eq!(archify.requires, ["node"]);
        assert!(archify.icon.as_ref().is_some_and(|p| p.is_file()));
        assert_eq!(
            archify.notes_for("v3.4.0").as_deref(),
            Some("https://github.com/tt-a1i/archify/releases/tag/v3.4.0")
        );
        let branchy = &skills[1];
        assert_eq!(branchy.track, Track::Branch(Some("dev".into())));
        assert_eq!(branchy.skills[0].name, "renamed");
        assert_eq!(branchy.homepage, "", "only web pages open from Docs");
        assert_eq!(
            branchy.notes_for("abc").as_deref(),
            Some("https://x.test/abc")
        );
    }

    #[test]
    fn sync_clones_then_follows_the_remote() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("source");
        std::fs::create_dir_all(&source).unwrap();
        git(&source, &["init", "--initial-branch=main"]).unwrap();
        git(&source, &["config", "user.name", "Marketplace Test"]).unwrap();
        git(&source, &["config", "user.email", "market@example.invalid"]).unwrap();
        let commit = |file: &str, text: &str| {
            write(&source, file, text);
            git(&source, &["add", "--all"]).unwrap();
            git(&source, &["commit", "-m", file]).unwrap();
        };
        commit("mcp/one/mcp.json", "1");
        let url = format!("file://{}", source.display());
        let clone = temp.path().join("data/marketplace");
        sync_from(&clone, &url).unwrap();
        assert!(clone.join("mcp/one/mcp.json").is_file());
        commit("mcp/two/mcp.json", "2");
        sync_from(&clone, &url).unwrap();
        assert!(clone.join("mcp/two/mcp.json").is_file());
        // A failed clone leaves no folder behind.
        let missing = temp.path().join("elsewhere/marketplace");
        assert!(sync_from(&missing, "file:///nonexistent/repo").is_err());
        assert!(!missing.exists());
        let leftovers = std::fs::read_dir(temp.path().join("elsewhere")).unwrap();
        assert_eq!(leftovers.count(), 0);
    }

    /// Reads the real marketplace from GitHub, or from the repository in
    /// `MARKETPLACE_URL` to check changes before they are pushed.
    #[test]
    #[ignore = "needs the network"]
    fn the_published_marketplace_loads() {
        let temp = tempfile::tempdir().unwrap();
        let _data = store::TestDataDir::new(temp.path().join("data"));
        let clone = temp.path().join("marketplace");
        let url = std::env::var("MARKETPLACE_URL").unwrap_or_else(|_| REPO_URL.into());
        sync_from(&clone, &url).unwrap();
        let folders = std::fs::read_dir(clone.join("mcp")).unwrap().count();
        let entries = load(&clone);
        assert_eq!(entries.len(), folders, "every server loads");
        for entry in &entries {
            assert!(entry.icon.is_some(), "{} has an icon", entry.id);
        }
        let folders = std::fs::read_dir(clone.join("plugins"))
            .map(|dir| dir.count())
            .unwrap_or(0);
        let plugins = load_plugins(&clone);
        assert_eq!(plugins.len(), folders, "every plugin loads");
        for plugin in &plugins {
            assert!(plugin.icon.is_some(), "{} has an icon", plugin.id);
        }
        let folders = std::fs::read_dir(clone.join("skills"))
            .map(|dir| dir.count())
            .unwrap_or(0);
        let skills = load_skills(&clone);
        assert_eq!(skills.len(), folders, "every skill entry loads");
        for skill in &skills {
            assert!(skill.icon.is_some(), "{} has an icon", skill.id);
        }
    }
}
