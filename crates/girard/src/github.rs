//! Cloning projects from GitHub with the user's own `git` and `gh` setup
//! (Copilot's sign-in token can't be relied on for private repositories).

use std::{path::Path, process::Stdio};

use anyhow::{Context as _, Result, bail, ensure};
use futures::channel::mpsc;
use serde::Deserialize;
use tokio::io::AsyncReadExt as _;

use crate::git::{git, git_stdout};

/// What to clone and the folder name it gets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloneTarget {
    pub url: String,
    pub name: String,
}

/// Accepts `owner/repo`, an https or ssh GitHub URL, or any other git URL.
pub fn parse_clone_target(input: &str) -> Option<CloneTarget> {
    let input = input.trim().trim_end_matches('/');
    if input.is_empty() || input.contains(char::is_whitespace) {
        return None;
    }
    let is_url = input.contains("://") || input.starts_with("git@");
    let url = if is_url {
        input.to_string()
    } else {
        let mut parts = input.split('/');
        match (parts.next(), parts.next(), parts.next()) {
            (Some(owner), Some(repo), None) if !owner.is_empty() && !repo.is_empty() => {
                format!(
                    "https://github.com/{owner}/{}.git",
                    repo.trim_end_matches(".git")
                )
            }
            _ => return None,
        }
    };
    let name = url
        .rsplit(['/', ':'])
        .next()?
        .trim_end_matches(".git")
        .to_string();
    (!name.is_empty()).then_some(CloneTarget { url, name })
}

/// `host/owner/repo` of a GitHub-style URL (https, ssh or scp-like).
pub fn repo_path(url: &str) -> Option<(String, String)> {
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
        .or_else(|| url.strip_prefix("ssh://"))
        .map(|r| r.to_string())
        .or_else(|| url.strip_prefix("git@").map(|r| r.replacen(':', "/", 1)))?;
    let rest = rest.rsplit_once('@').map_or(rest.as_str(), |(_, r)| r);
    let mut parts = rest.trim_end_matches('/').split('/');
    let (host, owner, repo) = (parts.next()?, parts.next()?, parts.next()?);
    let repo = repo.trim_end_matches(".git");
    if parts.next().is_some() || owner.is_empty() || repo.is_empty() {
        return None;
    }
    // Drop an explicit port (`ssh://git@host:22/...`).
    let host = host.split(':').next()?;
    Some((host.to_string(), format!("{owner}/{repo}")))
}

/// An account `gh` is signed in to.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Account {
    pub host: String,
    pub login: String,
    /// The account `gh` currently uses for this host.
    pub active: bool,
}

impl Account {
    pub fn label(&self) -> String {
        if self.host == "github.com" {
            self.login.clone()
        } else {
            format!("{}@{}", self.login, self.host)
        }
    }

    /// Lets `gh` act as this account without switching the user's active one.
    fn apply(&self, cmd: &mut tokio::process::Command, token: &str) {
        cmd.env("GH_HOST", &self.host);
        if self.host == "github.com" {
            cmd.env("GH_TOKEN", token);
        } else {
            cmd.env("GH_ENTERPRISE_TOKEN", token);
        }
    }
}

/// An account of `gh auth status --json hosts`.
struct StatusEntry {
    account: Account,
    /// Whether `gh` could check its token just now.
    checked: bool,
    git_protocol: String,
}

/// The accounts of `gh auth status --json hosts`, active ones first.
fn parse_status(json: &[u8]) -> Result<Vec<StatusEntry>> {
    #[derive(Deserialize)]
    struct Status {
        hosts: std::collections::HashMap<String, Vec<Entry>>,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Entry {
        #[serde(default)]
        state: String,
        #[serde(default)]
        active: bool,
        #[serde(default)]
        login: String,
        #[serde(default)]
        git_protocol: String,
    }
    let status: Status = serde_json::from_slice(json)?;
    let mut entries: Vec<StatusEntry> = status
        .hosts
        .into_iter()
        .flat_map(|(host, entries)| {
            entries
                .into_iter()
                .filter(|e| !e.login.is_empty())
                .map(move |e| StatusEntry {
                    account: Account {
                        host: host.clone(),
                        login: e.login,
                        active: e.active,
                    },
                    checked: e.state == "success",
                    git_protocol: e.git_protocol,
                })
        })
        .collect();
    let key = |e: &StatusEntry| {
        let a = &e.account;
        (
            !a.active,
            a.host != "github.com",
            a.host.clone(),
            a.login.clone(),
        )
    };
    entries.sort_by_key(key);
    Ok(entries)
}

/// Signed-in accounts from `gh auth status --json hosts`, active ones first.
pub fn parse_accounts(json: &[u8]) -> Result<Vec<Account>> {
    Ok(parse_status(json)?
        .into_iter()
        .filter(|e| e.checked)
        .map(|e| e.account)
        .collect())
}

fn gh() -> Result<tokio::process::Command> {
    let gh = agent_core::find_tool("gh", "GIRARD_GH_PATH")
        .context("Install the GitHub CLI (gh) to browse your repositories")?;
    let mut cmd = tokio::process::Command::new(gh);
    cmd.stdin(Stdio::null()).kill_on_drop(true);
    Ok(cmd)
}

/// Every account `gh` is signed in to. Must run on the tokio runtime.
pub async fn list_accounts() -> Result<Vec<Account>> {
    let out = gh()?
        .args(["auth", "status", "--json", "hosts"])
        .output()
        .await
        .context("running gh")?;
    let accounts = parse_accounts(&out.stdout)
        .with_context(|| String::from_utf8_lossy(&out.stderr).trim().to_string())?;
    if accounts.is_empty() {
        bail!("Sign in with `gh auth login` to browse your repositories");
    }
    Ok(accounts)
}

async fn token_for(account: &Account) -> Result<String> {
    let out = gh()?
        .args([
            "auth",
            "token",
            "--hostname",
            account.host.as_str(),
            "--user",
            account.login.as_str(),
        ])
        .output()
        .await
        .context("running gh")?;
    Ok(String::from_utf8_lossy(&check(out)?).trim().to_string())
}

/// A `gh` call that failed: gh's message, and the HTTP status it names
/// (`… (HTTP 404)`) when the API answered.
#[derive(Debug)]
pub struct GhError {
    pub status: Option<u16>,
    message: String,
}

impl std::fmt::Display for GhError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for GhError {}

impl GhError {
    fn new(stderr: &[u8]) -> Self {
        let message = String::from_utf8_lossy(stderr).trim().to_string();
        let status = message.rfind("(HTTP ").and_then(|at| {
            let code = &message[at + "(HTTP ".len()..];
            code.split(')').next()?.parse().ok()
        });
        Self { status, message }
    }
}

/// The HTTP status of a failed `gh api` call somewhere in `error`.
pub fn status(error: &anyhow::Error) -> Option<u16> {
    error
        .chain()
        .find_map(|e| e.downcast_ref::<GhError>())
        .and_then(|e| e.status)
}

/// `out`'s stdout, or a [`GhError`] when gh failed.
fn check(out: std::process::Output) -> Result<Vec<u8>> {
    if !out.status.success() {
        return Err(GhError::new(&out.stderr).into());
    }
    Ok(out.stdout)
}

/// An account `gh` is signed in to, with its token, to copy into a sandbox.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignIn {
    pub account: Account,
    pub token: String,
    pub git_protocol: String,
}

/// Every account `gh` is signed in to here, with its token: also those it
/// couldn't check just now, so a sandbox started offline still gets them.
/// Nothing when `gh` isn't installed or signed in. Blocks on the tokio
/// runtime, so never call it from there.
pub fn sign_ins() -> Result<Vec<SignIn>> {
    if agent_core::find_tool("gh", "GIRARD_GH_PATH").is_none() {
        return Ok(Vec::new());
    }
    crate::runtime::rt().block_on(async {
        let out = gh()?
            .args(["auth", "status", "--json", "hosts"])
            .output()
            .await
            .context("running gh")?;
        let mut sign_ins = Vec::new();
        for entry in parse_status(&out.stdout)? {
            // Fails for a token that only comes from the environment.
            match token_for(&entry.account).await {
                Ok(token) if !token.is_empty() => sign_ins.push(SignIn {
                    account: entry.account,
                    token,
                    git_protocol: entry.git_protocol,
                }),
                Ok(_) => {}
                Err(err) => {
                    tracing::debug!("No gh token for {}: {err:#}", entry.account.label())
                }
            }
        }
        Ok(sign_ins)
    })
}

/// `sign_ins` as the `hosts.yml` of a `gh` keeping its tokens in its
/// config: each host's accounts, the active one (or the first) as its
/// `user`. Accounts whose names or tokens YAML would need quoting for are
/// left out.
pub fn hosts_yml(sign_ins: &[SignIn]) -> String {
    let token_safe =
        |t: &str| !t.is_empty() && t.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    let mut hosts: Vec<(&str, Vec<&SignIn>)> = Vec::new();
    for sign_in in sign_ins {
        let Account { host, login, .. } = &sign_in.account;
        if !(shell_safe(host) && shell_safe(login) && token_safe(&sign_in.token)) {
            tracing::warn!(
                "Not copying gh account {} into sandboxes",
                sign_in.account.label()
            );
            continue;
        }
        match hosts.iter_mut().find(|(h, _)| h == host) {
            Some((_, accounts)) => accounts.push(sign_in),
            None => hosts.push((host, vec![sign_in])),
        }
    }
    let mut yml = String::new();
    for (host, accounts) in hosts {
        let user = accounts
            .iter()
            .find(|s| s.account.active)
            .unwrap_or(&accounts[0]);
        yml.push_str(&format!("{host}:\n    users:\n"));
        for sign_in in &accounts {
            yml.push_str(&format!(
                "        {}:\n            oauth_token: {}\n",
                sign_in.account.login, sign_in.token
            ));
        }
        let protocol = match user.git_protocol.as_str() {
            "ssh" => "ssh",
            _ => "https",
        };
        yml.push_str(&format!(
            "    git_protocol: {protocol}\n    user: {}\n    oauth_token: {}\n",
            user.account.login, user.token
        ));
    }
    yml
}

#[derive(Debug, Clone, Deserialize)]
pub struct Repo {
    #[serde(rename = "full_name")]
    pub name_with_owner: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default, rename = "private")]
    pub is_private: bool,
    #[serde(default)]
    pub pushed_at: Option<chrono::DateTime<chrono::Utc>>,
    /// The https URL.
    #[serde(default)]
    pub clone_url: String,
    #[serde(default)]
    pub ssh_url: String,
}

impl Repo {
    pub fn url(&self, ssh: bool) -> &str {
        if ssh && !self.ssh_url.is_empty() {
            &self.ssh_url
        } else {
            &self.clone_url
        }
    }
}

/// The scp-style ssh form of an https GitHub URL.
pub fn ssh_url(url: &str) -> Option<String> {
    if !url.starts_with("https://") {
        return None;
    }
    let (host, path) = repo_path(url)?;
    Some(format!("git@{host}:{path}.git"))
}

/// How to clone, beyond what and where.
#[derive(Debug, Clone, Default)]
pub struct CloneOptions {
    pub branch: Option<String>,
    /// Only the latest commit (`--depth 1`).
    pub shallow: bool,
}

/// Repositories `account` can see, including organization ones, most
/// recently pushed first. Must run on the tokio runtime.
pub async fn list_repos(account: &Account) -> Result<Vec<Repo>> {
    let auth = ApiAuth {
        account: account.clone(),
        token: token_for(account).await?,
    };
    let out = api_pages(
        &auth,
        "user/repos?per_page=100&sort=pushed&affiliation=owner,collaborator,organization_member",
    )
    .await?;
    let pages: Vec<Vec<Repo>> = serde_json::from_slice(&out)?;
    Ok(pages.into_iter().flatten().collect())
}

/// A signed-in account and its token, for REST calls as that account.
#[derive(Clone)]
pub struct ApiAuth {
    account: Account,
    token: String,
}

/// The `owner/repo` of `remote` in `repo`, and the account to call the API
/// as: the one the clone is pinned to, else the one `gh` has active for its
/// host. Must run on the tokio runtime.
pub async fn repo_auth(repo: &Path, remote: &str) -> Result<(ApiAuth, String)> {
    let url = String::from_utf8(git_stdout(repo, &["remote", "get-url", remote])?)?;
    let (host, path) =
        repo_path(url.trim()).with_context(|| format!("Remote {remote} is not on GitHub"))?;
    let pinned = [ACCOUNT_KEY, LEGACY_ACCOUNT_KEY]
        .iter()
        .find_map(|key| git_stdout(repo, &["config", "--local", "--get", key]).ok())
        .map(|b| String::from_utf8_lossy(&b).trim().to_string())
        .unwrap_or_default();
    let accounts = list_accounts().await?;
    let on_host = || accounts.iter().filter(|a| a.host == host);
    let account = on_host()
        .find(|a| pin_value(a) == pinned)
        .or_else(|| on_host().find(|a| a.active))
        .or_else(|| on_host().next())
        .with_context(|| format!("Sign in to {host} with `gh auth login`"))?
        .clone();
    let token = token_for(&account).await?;
    Ok((ApiAuth { account, token }, path))
}

/// `gh api -X method path -f key=value… -F key=value…`: the response body.
/// `typed` fields go with `-F`, so `true`, `false` and numbers keep their
/// JSON type. Errors are a [`GhError`]; [`status`] reads its HTTP status.
/// Must run on the tokio runtime.
pub async fn api_typed(
    auth: &ApiAuth,
    method: &str,
    path: &str,
    fields: &[(&str, String)],
    typed: &[(&str, String)],
) -> Result<Vec<u8>> {
    let mut cmd = gh()?;
    auth.account.apply(&mut cmd, &auth.token);
    cmd.args(["api", "-X", method, path]);
    for (key, value) in fields {
        cmd.arg("-f").arg(format!("{key}={value}"));
    }
    for (key, value) in typed {
        cmd.arg("-F").arg(format!("{key}={value}"));
    }
    check(cmd.output().await.context("running gh")?)
}

/// Every page of a GET list, as one JSON array of pages. Must run on the
/// tokio runtime.
pub async fn api_pages(auth: &ApiAuth, path: &str) -> Result<Vec<u8>> {
    let mut cmd = gh()?;
    auth.account.apply(&mut cmd, &auth.token);
    let out = cmd
        .args(["api", "--paginate", "--slurp", path])
        .output()
        .await
        .context("running gh")?;
    check(out)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reachability {
    /// `via` is the account that can see it, when it's on a signed-in host.
    Reachable {
        via: Option<Account>,
    },
    NotFound,
    Error(String),
}

/// Whether `url` can be cloned: through the GitHub API with each signed-in
/// account of its host, otherwise with `git ls-remote`. Must run on the tokio
/// runtime.
pub async fn check_reachable(url: String, accounts: Vec<Account>) -> Reachability {
    if let Some((host, path)) = repo_path(&url) {
        let candidates: Vec<&Account> = accounts.iter().filter(|a| a.host == host).collect();
        if !candidates.is_empty() {
            for account in candidates {
                let Ok(token) = token_for(account).await else {
                    continue;
                };
                let Ok(mut cmd) = gh() else { break };
                account.apply(&mut cmd, &token);
                let ok = cmd
                    .args(["api", "--silent", format!("repos/{path}").as_str()])
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status()
                    .await
                    .is_ok_and(|s| s.success());
                if ok {
                    return Reachability::Reachable {
                        via: Some(account.clone()),
                    };
                }
            }
            return Reachability::NotFound;
        }
    }
    let Some(git) = crate::git::executable() else {
        return Reachability::Error("git not found".into());
    };
    let mut cmd = tokio::process::Command::new(git);
    cmd.args(["ls-remote", "--exit-code", url.as_str(), "HEAD"])
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    if std::env::var_os("GIT_SSH_COMMAND").is_none() {
        cmd.env("GIT_SSH_COMMAND", "ssh -o BatchMode=yes");
    }
    match cmd.output().await {
        // 2: reachable but has no HEAD (an empty repository).
        Ok(out) if matches!(out.status.code(), Some(0 | 2)) => {
            Reachability::Reachable { via: None }
        }
        Ok(out) => {
            let err = String::from_utf8_lossy(&out.stderr);
            match err.lines().rev().find(|l| !l.trim().is_empty()) {
                Some(line) => Reachability::Error(line.trim().to_string()),
                None => Reachability::NotFound,
            }
        }
        Err(err) => Reachability::Error(err.to_string()),
    }
}

/// `git clone`s `url` into `dest` (as `account`, for https URLs on its host),
/// sending git's progress lines as they come. Must run on the tokio runtime.
pub async fn clone(
    url: String,
    dest: &Path,
    account: Option<Account>,
    options: CloneOptions,
    progress: mpsc::UnboundedSender<String>,
) -> Result<()> {
    let git = crate::git::executable().context("git not found")?;
    let mut cmd = tokio::process::Command::new(git);
    let mut pin = None;
    if let Some(account) = account
        && url.starts_with("https://")
        && let Ok(gh) = agent_core::find_tool("gh", "GIRARD_GH_PATH").context("gh")
    {
        let token = token_for(&account).await?;
        // Replace the user's helpers so git authenticates as this account.
        cmd.args(["-c", "credential.helper="])
            .arg("-c")
            .arg(format!(
                "credential.helper=!'{}' auth git-credential",
                Path::new(&gh).display()
            ));
        account.apply(&mut cmd, &token);
        pin = Some(account);
    }
    cmd.arg("clone").arg("--progress");
    if let Some(branch) = options.branch.filter(|b| !b.trim().is_empty()) {
        cmd.arg("--branch").arg(branch.trim());
    }
    if options.shallow {
        cmd.args(["--depth", "1"]);
    }
    let mut child = cmd
        .arg("--")
        .arg(&url)
        .arg(dest)
        // Never hang on a credential prompt nobody can see.
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .context("running git")?;
    let mut stderr = child.stderr.take().context("stderr")?;
    let mut output = String::new();
    let mut buf = [0u8; 4096];
    loop {
        let n = stderr.read(&mut buf).await?;
        if n == 0 {
            break;
        }
        output.push_str(&String::from_utf8_lossy(&buf[..n]));
        if let Some(line) = output
            .split(['\r', '\n'])
            .rev()
            .find(|l| !l.trim().is_empty())
        {
            let _ = progress.unbounded_send(line.trim().to_string());
        }
    }
    if !child.wait().await?.success() {
        let tail: Vec<&str> = output
            .lines()
            .flat_map(|l| l.split('\r'))
            .filter(|l| !l.trim().is_empty())
            .collect();
        bail!("{}", tail[tail.len().saturating_sub(3)..].join("\n"));
    }
    if let Some(account) = pin {
        // Later fetches and pushes, also from agents and the terminal, keep this account.
        let dest = dest.to_path_buf();
        tokio::task::spawn_blocking(move || pin_account(&dest, &account))
            .await?
            .context("Saving the GitHub account in the clone")?;
    }
    Ok(())
}

/// Repository config naming the account [`pin_account`] set up.
const ACCOUNT_KEY: &str = "girard.githubAccount";
/// [`ACCOUNT_KEY`] as Wisp named it, read until the pin is written again.
const LEGACY_ACCOUNT_KEY: &str = "wisp.githubAccount";

fn shell_safe(value: &str) -> bool {
    !value.is_empty()
        && value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

/// A git credential helper that answers as `account`, whichever account `gh`
/// has active. It finds `gh` when it runs, on PATH or among mise's shims, so
/// upgrading `gh` can't leave it pointing at a removed binary.
fn credential_helper(account: &Account) -> Result<String> {
    ensure!(
        shell_safe(&account.host) && shell_safe(&account.login),
        "Unsupported GitHub account {}",
        account.label()
    );
    let (host, login) = (&account.host, &account.login);
    let token = if host == "github.com" {
        "GH_TOKEN"
    } else {
        "GH_ENTERPRISE_TOKEN"
    };
    // Without the account's token, answer nothing rather than fall back to
    // the active account: the auth failure lets the repair step in.
    Ok(format!(
        "!f() {{ command -v gh >/dev/null 2>&1 || PATH=\"$HOME/.local/share/mise/shims:$PATH\"; t=\"$(gh auth token --hostname {host} --user {login})\" && GH_HOST={host} {token}=\"$t\" gh auth git-credential \"$@\"; }}; f"
    ))
}

fn helper_key(account: &Account) -> String {
    format!("credential.https://{}.helper", account.host)
}

fn pin_value(account: &Account) -> String {
    format!("{}@{}", account.login, account.host)
}

/// Makes every https Git operation in `repo` (and its worktrees) authenticate
/// as `account`, instead of the account `gh` has active.
pub fn pin_account(repo: &Path, account: &Account) -> Result<()> {
    let helper = credential_helper(account)?;
    let key = helper_key(account);
    // Fails when nothing is set yet.
    let _ = git(repo, &["config", "--local", "--unset-all", &key]);
    // The empty entry drops the user's global helpers for this host.
    git(repo, &["config", "--local", "--add", &key, ""])?;
    git(repo, &["config", "--local", "--add", &key, &helper])?;
    git(
        repo,
        &["config", "--local", ACCOUNT_KEY, &pin_value(account)],
    )?;
    // Fails when Wisp never pinned the repository.
    let _ = git(repo, &["config", "--local", "--unset", LEGACY_ACCOUNT_KEY]);
    Ok(())
}

/// Whether `repo` is pinned to `account` with the helper [`pin_account`] writes
/// today; older pins named a versioned `gh` path that upgrades remove.
fn pin_is_current(repo: &Path, account: &Account) -> bool {
    let config = |args: &[&str]| {
        git_stdout(repo, args)
            .map(|b| {
                String::from_utf8_lossy(&b)
                    .trim_end_matches('\n')
                    .to_string()
            })
            .ok()
    };
    let Ok(helper) = credential_helper(account) else {
        return false;
    };
    config(&["config", "--local", "--get", ACCOUNT_KEY]) == Some(pin_value(account))
        && config(&["config", "--local", "--get-all", &helper_key(account)])
            == Some(format!("\n{helper}"))
}

/// GitHub answers "not found" when the signed-in account can't see a private
/// repository.
fn auth_failure(error: &anyhow::Error) -> bool {
    let message = format!("{error:#}");
    [
        "Repository not found",
        "Authentication failed",
        "could not read Username",
        "terminal prompts disabled",
        "returned error: 403",
    ]
    .iter()
    .any(|m| message.contains(m))
}

/// Runs a remote Git operation. When it fails because Git signed in as an
/// account that can't see `remote`, pins the signed-in `gh` account that can
/// and retries once. Blocks on the tokio runtime, so never call it from there.
pub fn with_account_repair<T>(repo: &Path, remote: &str, op: impl Fn() -> Result<T>) -> Result<T> {
    match op() {
        Err(error) if auth_failure(&error) => match repair_account(repo, remote) {
            Ok(true) => op(),
            Ok(false) => Err(error),
            Err(repair) => {
                tracing::warn!("GitHub account repair failed: {repair:#}");
                Err(error)
            }
        },
        result => result,
    }
}

fn repair_account(repo: &Path, remote: &str) -> Result<bool> {
    let url = String::from_utf8(git(repo, &["remote", "get-url", remote])?)?
        .trim()
        .to_string();
    if !url.starts_with("https://") || repo_path(&url).is_none() {
        return Ok(false);
    }
    let found = crate::runtime::rt().block_on(async move {
        let accounts = list_accounts().await?;
        anyhow::Ok(check_reachable(url, accounts).await)
    })?;
    let Reachability::Reachable { via: Some(account) } = found else {
        return Ok(false);
    };
    if pin_is_current(repo, &account) {
        return Ok(false);
    }
    pin_account(repo, &account)?;
    tracing::info!(
        "Using GitHub account {} for {}",
        account.label(),
        repo.display()
    );
    Ok(true)
}

// MARK: New repositories

/// The branch a new project starts on.
pub const MAIN_BRANCH: &str = "main";

/// An `ApiAuth` for calls as `account`. Must run on the tokio runtime.
pub async fn account_auth(account: &Account) -> Result<ApiAuth> {
    let token = token_for(account).await?;
    Ok(ApiAuth {
        account: account.clone(),
        token,
    })
}

/// Logins of the organizations in `gh api --paginate --slurp user/orgs`.
pub fn parse_orgs(json: &[u8]) -> Result<Vec<String>> {
    #[derive(Deserialize)]
    struct Org {
        login: String,
    }
    let pages: Vec<Vec<Org>> = serde_json::from_slice(json)?;
    Ok(pages.into_iter().flatten().map(|o| o.login).collect())
}

/// Organizations `account` belongs to. Must run on the tokio runtime.
pub async fn list_orgs(account: &Account) -> Result<Vec<String>> {
    let auth = account_auth(account).await?;
    parse_orgs(&api_pages(&auth, "user/orgs").await?)
}

/// Whether GitHub accepts `name` for a repository, unchanged.
pub fn valid_repo_name(name: &str) -> bool {
    (1..=100).contains(&name.len())
        && name != "."
        && name != ".."
        && !name.starts_with('-')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

/// A repository name from the first words of `idea`.
pub fn suggest_repo_name(idea: &str) -> String {
    let mut name = String::new();
    let words = idea
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| !w.is_empty())
        .take(5);
    for word in words {
        let word = word.to_ascii_lowercase();
        let extra = usize::from(!name.is_empty()) + word.len();
        if !name.is_empty() && name.len() + extra > 40 {
            break;
        }
        if !name.is_empty() {
            name.push('-');
        }
        name.push_str(&word);
    }
    name.truncate(40);
    name
}

/// Creates an empty repository for `auth`'s account, or for `org` when
/// given. Must run on the tokio runtime.
pub async fn create_repo(
    auth: &ApiAuth,
    org: Option<&str>,
    name: &str,
    description: &str,
    private: bool,
) -> Result<Repo> {
    let path = match org {
        Some(org) => format!("orgs/{org}/repos"),
        None => "user/repos".into(),
    };
    let body = api_typed(
        auth,
        "POST",
        &path,
        &[
            ("name", name.to_string()),
            ("description", description.to_string()),
        ],
        &[("private", private.to_string())],
    )
    .await?;
    Ok(serde_json::from_slice(&body)?)
}

/// The README a new project starts with.
pub fn readme(name: &str, description: &str, idea: &str) -> String {
    let mut text = format!("# {name}\n\n");
    if !description.trim().is_empty() {
        text.push_str(description.trim());
        text.push_str("\n\n");
    }
    text.push_str("## Idea\n\n");
    text.push_str(idea.trim());
    text.push('\n');
    text
}

/// Makes `dir` an empty repository on [`MAIN_BRANCH`].
pub fn init_repo(dir: &Path) -> Result<()> {
    std::fs::create_dir_all(dir).with_context(|| format!("Creating {}", dir.display()))?;
    git(dir, &["init", "--quiet"])?;
    // `git init -b` needs git 2.28.
    git(
        dir,
        &["symbolic-ref", "HEAD", &format!("refs/heads/{MAIN_BRANCH}")],
    )?;
    Ok(())
}

/// Commits `readme` as the repository's first commit.
pub fn initial_commit(dir: &Path, readme: &str) -> Result<()> {
    std::fs::write(dir.join("README.md"), readme)?;
    git(dir, &["add", "README.md"])?;
    git(dir, &["commit", "--quiet", "-m", "Initial commit"])?;
    Ok(())
}

/// Adds `url` as `origin`, pushes [`MAIN_BRANCH`] to it and records it as
/// the remote's default branch, which ticket worktrees start from.
pub fn push_initial(dir: &Path, url: &str) -> Result<()> {
    git(dir, &["remote", "add", "origin", url])?;
    git(dir, &["push", "--quiet", "-u", "origin", MAIN_BRANCH])?;
    git(dir, &["remote", "set-head", "origin", MAIN_BRANCH])?;
    Ok(())
}

/// Pushes a new project to its freshly created `repo` as `account`.
pub fn publish(dir: &Path, repo: &Repo, account: &Account) -> Result<()> {
    pin_account(dir, account)?;
    push_initial(dir, &repo.clone_url)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target(input: &str) -> Option<(String, String)> {
        parse_clone_target(input).map(|t| (t.url, t.name))
    }

    #[test]
    fn gh_errors_carry_the_http_status() {
        let error = |stderr: &str| anyhow::Error::from(GhError::new(stderr.as_bytes()));
        let gone = error("gh: Not Found (HTTP 404)\n").context("Reading the issue");
        assert_eq!(status(&gone), Some(404));
        assert_eq!(
            format!("{gone:#}"),
            "Reading the issue: gh: Not Found (HTTP 404)"
        );
        assert_eq!(
            status(&error("gh: Validation Failed (HTTP 422)")),
            Some(422)
        );
        assert_eq!(status(&error("error connecting to api.github.com")), None);
        assert_eq!(status(&anyhow::anyhow!("HTTP 404")), None);
    }

    #[test]
    fn parses_clone_targets() {
        let gh = |s: &str| Some((s.to_string(), "girard".to_string()));
        assert_eq!(
            target("uxsoft/girard"),
            gh("https://github.com/uxsoft/girard.git")
        );
        assert_eq!(
            target(" https://github.com/uxsoft/girard/ "),
            gh("https://github.com/uxsoft/girard")
        );
        assert_eq!(
            target("https://github.com/uxsoft/girard.git"),
            gh("https://github.com/uxsoft/girard.git")
        );
        assert_eq!(
            target("git@github.com:uxsoft/girard.git"),
            gh("git@github.com:uxsoft/girard.git")
        );
        assert_eq!(target("girard"), None);
        assert_eq!(target("a/b/c"), None);
        assert_eq!(target("two words"), None);
    }

    #[test]
    fn parses_repo_paths() {
        let p = |h: &str, r: &str| Some((h.to_string(), r.to_string()));
        assert_eq!(
            repo_path("https://github.com/uxsoft/girard.git"),
            p("github.com", "uxsoft/girard")
        );
        assert_eq!(
            repo_path("git@ghe.corp.com:team/app.git"),
            p("ghe.corp.com", "team/app")
        );
        assert_eq!(
            repo_path("ssh://git@github.com:22/uxsoft/girard"),
            p("github.com", "uxsoft/girard")
        );
        assert_eq!(repo_path("https://example.com/a/b/c"), None);
        assert_eq!(repo_path("/local/path"), None);
        assert_eq!(
            ssh_url("https://ghe.corp.com/team/app.git").as_deref(),
            Some("git@ghe.corp.com:team/app.git")
        );
        assert_eq!(ssh_url("git@github.com:a/b.git"), None);
    }

    #[test]
    fn parses_accounts() {
        let json = br#"{"hosts":{
            "ghe.corp.com":[{"state":"success","active":true,"host":"ghe.corp.com","login":"jdryk","gitProtocol":"ssh"}],
            "github.com":[
                {"state":"success","active":false,"host":"github.com","login":"work"},
                {"state":"success","active":true,"host":"github.com","login":"me"},
                {"state":"error","active":false,"host":"github.com","login":"stale"}
            ]}}"#;
        let logins: Vec<String> = parse_accounts(json)
            .unwrap()
            .into_iter()
            .map(|a| a.label())
            .collect();
        assert_eq!(logins, ["me", "jdryk@ghe.corp.com", "work"]);
        let status = parse_status(json).unwrap();
        assert_eq!(status.len(), 4);
        let stale = status.iter().find(|e| e.account.login == "stale").unwrap();
        assert!(!stale.checked);
        assert_eq!(status[1].git_protocol, "ssh");
    }

    #[test]
    fn writes_sign_ins_as_hosts_yml() {
        let sign_in = |host: &str, login: &str, active: bool, token: &str, protocol: &str| SignIn {
            account: Account {
                active,
                ..account(host, login)
            },
            token: token.into(),
            git_protocol: protocol.into(),
        };
        let yml = hosts_yml(&[
            sign_in("github.com", "uxsoft", true, "gho_active", "https"),
            sign_in("github.com", "dryk_merck", false, "gho_work", ""),
            sign_in("ghe.corp.com", "jdryk", false, "gho_corp", "ssh"),
            sign_in(
                "github.com",
                "evil",
                false,
                "gho_x\n    user: evil",
                "https",
            ),
            sign_in("github.com", "a: b", false, "gho_y", "https"),
        ]);
        assert_eq!(
            yml,
            "github.com:\n    users:\n        uxsoft:\n            oauth_token: gho_active\n        \
             dryk_merck:\n            oauth_token: gho_work\n    git_protocol: https\n    \
             user: uxsoft\n    oauth_token: gho_active\n\
             ghe.corp.com:\n    users:\n        jdryk:\n            oauth_token: gho_corp\n    \
             git_protocol: ssh\n    user: jdryk\n    oauth_token: gho_corp\n"
        );
        assert_eq!(hosts_yml(&[]), "");
    }

    fn account(host: &str, login: &str) -> Account {
        Account {
            host: host.into(),
            login: login.into(),
            active: false,
        }
    }

    #[test]
    fn builds_credential_helpers() {
        assert_eq!(
            credential_helper(&account("github.com", "dryk_merck")).unwrap(),
            "!f() { command -v gh >/dev/null 2>&1 || PATH=\"$HOME/.local/share/mise/shims:$PATH\"; t=\"$(gh auth token --hostname github.com --user dryk_merck)\" && GH_HOST=github.com GH_TOKEN=\"$t\" gh auth git-credential \"$@\"; }; f"
        );
        assert!(
            credential_helper(&account("ghe.corp.com", "jdryk"))
                .unwrap()
                .contains("GH_ENTERPRISE_TOKEN=")
        );
        assert!(credential_helper(&account("github.com", "a;rm -rf")).is_err());
        assert!(credential_helper(&account("$(x)", "me")).is_err());
    }

    #[test]
    fn detects_auth_failures() {
        let failed = |m: &str| auth_failure(&anyhow::anyhow!("git fetch: {m}"));
        assert!(failed(
            "remote: Repository not found.\nfatal: repository 'https://github.com/dryk_merck/cts-moonshot-prototype.git/' not found"
        ));
        assert!(failed(
            "fatal: could not read Username for 'https://github.com': terminal prompts disabled"
        ));
        assert!(failed(
            "fatal: unable to access 'https://github.com/a/b.git/': The requested URL returned error: 403"
        ));
        assert!(!failed("fatal: couldn't find remote ref main"));
        assert!(!failed("timed out"));
    }

    #[test]
    fn pins_account_in_repository_config() {
        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path();
        git(repo, &["init", "--quiet"]).unwrap();
        let helpers = || {
            String::from_utf8(
                git(
                    repo,
                    &[
                        "config",
                        "--local",
                        "--get-all",
                        "credential.https://github.com.helper",
                    ],
                )
                .unwrap(),
            )
            .unwrap()
        };
        let me = account("github.com", "dryk_merck");
        assert!(!pin_is_current(repo, &me));
        // A pin from before the helper found `gh` on its own.
        let key = "credential.https://github.com.helper";
        git(repo, &["config", "--local", "--add", key, ""]).unwrap();
        git(
            repo,
            &[
                "config",
                "--local",
                "--add",
                key,
                "!f() { GH_HOST=github.com GH_TOKEN=\"$('/mise/installs/gh/latest/gh_2.101.0_macOS_arm64/bin/gh' auth token --hostname github.com --user dryk_merck)\" '/mise/installs/gh/latest/gh_2.101.0_macOS_arm64/bin/gh' auth git-credential \"$@\"; }; f",
            ],
        )
        .unwrap();
        git(
            repo,
            &["config", "--local", ACCOUNT_KEY, "dryk_merck@github.com"],
        )
        .unwrap();
        assert!(!pin_is_current(repo, &me));
        pin_account(repo, &account("github.com", "work")).unwrap();
        assert!(!pin_is_current(repo, &me));
        pin_account(repo, &me).unwrap();
        assert!(pin_is_current(repo, &me));
        let expected = credential_helper(&me).unwrap();
        assert_eq!(helpers(), format!("\n{expected}\n"));
        assert_eq!(
            git(repo, &["config", "--local", "--get", ACCOUNT_KEY]).unwrap(),
            b"dryk_merck@github.com\n"
        );
    }

    /// The pinned helper finds `gh` when it runs: on PATH, else among mise's
    /// shims.
    #[cfg(unix)]
    #[test]
    fn helper_resolves_gh_at_run_time() {
        use std::{io::Write as _, os::unix::fs::PermissionsExt as _};
        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path().join("repo");
        std::fs::create_dir(&repo).unwrap();
        git(&repo, &["init", "--quiet"]).unwrap();
        pin_account(&repo, &account("github.com", "me")).unwrap();
        let fake_gh = |dir: &Path| {
            std::fs::create_dir_all(dir).unwrap();
            let path = dir.join("gh");
            std::fs::write(
                &path,
                "#!/bin/sh\n\
                 case \"$1 $2\" in\n\
                 \"auth token\") echo \"token-$6\" ;;\n\
                 \"auth git-credential\") echo username=x-access-token; echo \"password=$GH_TOKEN\" ;;\n\
                 *) exit 1 ;;\n\
                 esac\n",
            )
            .unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        };
        let git_path = crate::git::executable().unwrap();
        let fill = |path: &str, home: &Path| {
            let mut child = std::process::Command::new(&git_path)
                .args(["credential", "fill"])
                .current_dir(&repo)
                .env("PATH", path)
                .env("HOME", home)
                .env("GIT_TERMINAL_PROMPT", "0")
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::null())
                .spawn()
                .unwrap();
            child
                .stdin
                .take()
                .unwrap()
                .write_all(b"url=https://github.com/a/b\n\n")
                .unwrap();
            String::from_utf8(child.wait_with_output().unwrap().stdout).unwrap()
        };
        let empty_home = temp.path().join("empty-home");
        std::fs::create_dir(&empty_home).unwrap();
        let on_path = temp.path().join("bin");
        fake_gh(&on_path);
        let out = fill(&format!("{}:/usr/bin:/bin", on_path.display()), &empty_home);
        assert!(out.contains("password=token-me"), "{out}");

        // Without system directories on PATH: CI runners have a real gh in /usr/bin.
        let home = temp.path().join("home");
        fake_gh(&home.join(".local/share/mise/shims"));
        let no_gh = temp.path().join("no-gh");
        std::fs::create_dir(&no_gh).unwrap();
        let out = fill(&no_gh.display().to_string(), &home);
        assert!(out.contains("password=token-me"), "{out}");
    }

    #[test]
    fn repair_leaves_non_github_remotes_alone() {
        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path();
        git(repo, &["init", "--quiet"]).unwrap();
        git(repo, &["remote", "add", "origin", "/elsewhere/repo.git"]).unwrap();
        let calls = std::cell::Cell::new(0);
        let error = with_account_repair(repo, "origin", || -> Result<()> {
            calls.set(calls.get() + 1);
            bail!("remote: Repository not found.")
        })
        .unwrap_err();
        assert_eq!(calls.get(), 1);
        assert!(error.to_string().contains("Repository not found"));
    }

    #[test]
    fn validates_and_suggests_repo_names() {
        for ok in ["girard", "my-app_2", "a.b", "A"] {
            assert!(valid_repo_name(ok), "{ok}");
        }
        for bad in ["", ".", "..", "-x", "two words", "ünï", &"a".repeat(101)] {
            assert!(!valid_repo_name(bad), "{bad}");
        }
        assert_eq!(
            suggest_repo_name("A to-do app, for my family's chores & more"),
            "a-to-do-app-for"
        );
        assert_eq!(suggest_repo_name("  !!  "), "");
        let long = suggest_repo_name(&"abcdefghijklmnopqrstuvwxyz ".repeat(5));
        assert_eq!(long, "abcdefghijklmnopqrstuvwxyz");
        assert_eq!(suggest_repo_name(&"x".repeat(60)).len(), 40);
        assert!(valid_repo_name(&suggest_repo_name("Recipe planner")));
    }

    #[test]
    fn parses_orgs_and_created_repos() {
        let orgs = parse_orgs(br#"[[{"login":"acme","id":1}],[{"login":"tools"}]]"#).unwrap();
        assert_eq!(orgs, ["acme", "tools"]);
        let repo: Repo = serde_json::from_slice(
            br#"{"full_name":"acme/app","private":true,"clone_url":"https://github.com/acme/app.git","ssh_url":"git@github.com:acme/app.git","default_branch":"main"}"#,
        )
        .unwrap();
        assert_eq!(repo.name_with_owner, "acme/app");
        assert!(repo.is_private);
        assert_eq!(repo.url(false), "https://github.com/acme/app.git");
    }

    #[test]
    fn readme_holds_the_idea() {
        assert_eq!(
            readme("app", " Plans meals ", "Weekly meal planner\n"),
            "# app\n\nPlans meals\n\n## Idea\n\nWeekly meal planner\n"
        );
        assert_eq!(readme("app", "", "x"), "# app\n\n## Idea\n\nx\n");
    }

    #[test]
    fn new_repository_is_pushed_with_its_default_branch() {
        let temp = tempfile::tempdir().unwrap();
        let remote = temp.path().join("remote.git");
        std::fs::create_dir(&remote).unwrap();
        git(&remote, &["init", "--quiet", "--bare"]).unwrap();
        let dir = temp.path().join("app");
        init_repo(&dir).unwrap();
        git(&dir, &["config", "user.name", "Test"]).unwrap();
        git(&dir, &["config", "user.email", "t@example.com"]).unwrap();
        initial_commit(&dir, &readme("app", "", "An idea")).unwrap();
        push_initial(&dir, remote.to_str().unwrap()).unwrap();

        let text = |args: &[&str]| String::from_utf8(git(&dir, args).unwrap()).unwrap();
        assert_eq!(text(&["rev-list", "--count", "HEAD"]).trim(), "1");
        assert_eq!(text(&["ls-files"]).trim(), "README.md");
        let project = crate::store::ProjectRecord::new("app".into(), dir.clone());
        assert_eq!(crate::kanban::target(&project).unwrap(), MAIN_BRANCH);
        assert_eq!(
            String::from_utf8(git(&remote, &["rev-parse", "main"]).unwrap()).unwrap(),
            text(&["rev-parse", "HEAD"])
        );
    }

    /// `cargo test -p girard -- --ignored github`
    #[test]
    #[ignore = "needs network, gh and git"]
    fn lists_repos_and_clones() {
        use futures::StreamExt as _;
        crate::runtime::rt().block_on(async {
            let accounts = list_accounts().await.unwrap();
            let repos = list_repos(&accounts[0]).await.unwrap();
            assert!(!repos.is_empty(), "gh listed no repositories");
            assert!(matches!(
                check_reachable(
                    "https://github.com/octocat/Hello-World".into(),
                    accounts.clone()
                )
                .await,
                Reachability::Reachable { via: Some(_) }
            ));
            assert_eq!(
                check_reachable(
                    "https://github.com/octocat/does-not-exist-girard".into(),
                    accounts.clone()
                )
                .await,
                Reachability::NotFound
            );
            let dest = std::env::temp_dir()
                .join(format!("girard-clone-{}", uuid::Uuid::new_v4().simple()))
                .join("Hello-World");
            let (tx, rx) = mpsc::unbounded();
            let target = parse_clone_target("octocat/Hello-World").unwrap();
            clone(
                target.url,
                &dest,
                Some(accounts[0].clone()),
                CloneOptions {
                    branch: Some("master".into()),
                    shallow: true,
                },
                tx,
            )
            .await
            .unwrap();
            assert!(dest.join(".git/shallow").is_file());
            assert!(dest.join(".git").is_dir());
            let lines: Vec<String> = rx.collect().await;
            assert!(!lines.is_empty(), "no progress reported");
            let _ = std::fs::remove_dir_all(dest.parent().unwrap());
            let err = clone(
                "https://github.com/octocat/does-not-exist-girard.git".into(),
                &std::env::temp_dir().join("girard-missing"),
                None,
                CloneOptions::default(),
                mpsc::unbounded().0,
            )
            .await
            .unwrap_err();
            assert!(!err.to_string().is_empty());
        });
    }
}
