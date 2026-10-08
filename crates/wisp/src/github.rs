//! Cloning projects from GitHub with the user's own `git` and `gh` setup
//! (Copilot's sign-in token can't be relied on for private repositories).

use std::{path::Path, process::Stdio};

use anyhow::{Context as _, Result, bail};
use futures::channel::mpsc;
use serde::Deserialize;
use tokio::io::AsyncReadExt as _;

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

/// Signed-in accounts from `gh auth status --json hosts`, active ones first.
pub fn parse_accounts(json: &[u8]) -> Result<Vec<Account>> {
    #[derive(Deserialize)]
    struct Status {
        hosts: std::collections::HashMap<String, Vec<Entry>>,
    }
    #[derive(Deserialize)]
    struct Entry {
        #[serde(default)]
        state: String,
        #[serde(default)]
        active: bool,
        #[serde(default)]
        login: String,
    }
    let status: Status = serde_json::from_slice(json)?;
    let mut accounts: Vec<Account> = status
        .hosts
        .into_iter()
        .flat_map(|(host, entries)| {
            entries
                .into_iter()
                .filter(|e| e.state == "success" && !e.login.is_empty())
                .map(move |e| Account {
                    host: host.clone(),
                    login: e.login,
                    active: e.active,
                })
        })
        .collect();
    let key = |a: &Account| {
        (
            !a.active,
            a.host != "github.com",
            a.host.clone(),
            a.login.clone(),
        )
    };
    accounts.sort_by_key(key);
    Ok(accounts)
}

fn gh() -> Result<tokio::process::Command> {
    let gh = claude_harness::find_tool("gh", "WISP_GH_PATH")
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
    if !out.status.success() {
        bail!("{}", String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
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
    let token = token_for(account).await?;
    let mut cmd = gh()?;
    account.apply(&mut cmd, &token);
    let out = cmd
        .args([
            "api",
            "--paginate",
            "--slurp",
            "user/repos?per_page=100&sort=pushed&affiliation=owner,collaborator,organization_member",
        ])
        .output()
        .await
        .context("running gh")?;
    if !out.status.success() {
        bail!("{}", String::from_utf8_lossy(&out.stderr).trim());
    }
    let pages: Vec<Vec<Repo>> = serde_json::from_slice(&out.stdout)?;
    Ok(pages.into_iter().flatten().collect())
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
    let Ok(git) = claude_harness::find_tool("git", "WISP_GIT_PATH").context("git") else {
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
    let git = claude_harness::find_tool("git", "WISP_GIT_PATH").context("git not found")?;
    let mut cmd = tokio::process::Command::new(git);
    if let Some(account) = account
        && url.starts_with("https://")
        && let Ok(gh) = claude_harness::find_tool("gh", "WISP_GH_PATH").context("gh")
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
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target(input: &str) -> Option<(String, String)> {
        parse_clone_target(input).map(|t| (t.url, t.name))
    }

    #[test]
    fn parses_clone_targets() {
        let gh = |s: &str| Some((s.to_string(), "wisp".to_string()));
        assert_eq!(
            target("uxsoft/wisp"),
            gh("https://github.com/uxsoft/wisp.git")
        );
        assert_eq!(
            target(" https://github.com/uxsoft/wisp/ "),
            gh("https://github.com/uxsoft/wisp")
        );
        assert_eq!(
            target("https://github.com/uxsoft/wisp.git"),
            gh("https://github.com/uxsoft/wisp.git")
        );
        assert_eq!(
            target("git@github.com:uxsoft/wisp.git"),
            gh("git@github.com:uxsoft/wisp.git")
        );
        assert_eq!(target("wisp"), None);
        assert_eq!(target("a/b/c"), None);
        assert_eq!(target("two words"), None);
    }

    #[test]
    fn parses_repo_paths() {
        let p = |h: &str, r: &str| Some((h.to_string(), r.to_string()));
        assert_eq!(
            repo_path("https://github.com/uxsoft/wisp.git"),
            p("github.com", "uxsoft/wisp")
        );
        assert_eq!(
            repo_path("git@ghe.corp.com:team/app.git"),
            p("ghe.corp.com", "team/app")
        );
        assert_eq!(
            repo_path("ssh://git@github.com:22/uxsoft/wisp"),
            p("github.com", "uxsoft/wisp")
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
            "ghe.corp.com":[{"state":"success","active":true,"host":"ghe.corp.com","login":"jdryk"}],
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
    }

    /// `cargo test -p wisp -- --ignored github`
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
                    "https://github.com/octocat/does-not-exist-wisp".into(),
                    accounts.clone()
                )
                .await,
                Reachability::NotFound
            );
            let dest = std::env::temp_dir()
                .join(format!("wisp-clone-{}", uuid::Uuid::new_v4().simple()))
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
                "https://github.com/octocat/does-not-exist-wisp.git".into(),
                &std::env::temp_dir().join("wisp-missing"),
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
