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

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Repo {
    pub name_with_owner: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub is_private: bool,
}

/// The signed-in `gh` user's repositories. Must run on the tokio runtime.
pub async fn list_repos() -> Result<Vec<Repo>> {
    let gh = claude_harness::find_tool("gh", "ZEDPILOT_GH_PATH")
        .context("Install the GitHub CLI (gh) to browse your repositories")?;
    let out = tokio::process::Command::new(gh)
        .args([
            "repo",
            "list",
            "--limit",
            "200",
            "--json",
            "nameWithOwner,description,isPrivate",
        ])
        .stdin(Stdio::null())
        .output()
        .await
        .context("running gh")?;
    if !out.status.success() {
        bail!(
            "gh repo list failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(serde_json::from_slice(&out.stdout)?)
}

/// `git clone`s `url` into `dest`, sending git's progress lines as they come.
/// Must run on the tokio runtime.
pub async fn clone(
    url: String,
    dest: &Path,
    progress: mpsc::UnboundedSender<String>,
) -> Result<()> {
    let git = claude_harness::find_tool("git", "ZEDPILOT_GIT_PATH").context("git not found")?;
    let mut child = tokio::process::Command::new(git)
        .arg("clone")
        .arg("--progress")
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
        let gh = |s: &str| Some((s.to_string(), "zedpilot".to_string()));
        assert_eq!(
            target("uxsoft/zedpilot"),
            gh("https://github.com/uxsoft/zedpilot.git")
        );
        assert_eq!(
            target(" https://github.com/uxsoft/zedpilot/ "),
            gh("https://github.com/uxsoft/zedpilot")
        );
        assert_eq!(
            target("https://github.com/uxsoft/zedpilot.git"),
            gh("https://github.com/uxsoft/zedpilot.git")
        );
        assert_eq!(
            target("git@github.com:uxsoft/zedpilot.git"),
            gh("git@github.com:uxsoft/zedpilot.git")
        );
        assert_eq!(target("zedpilot"), None);
        assert_eq!(target("a/b/c"), None);
        assert_eq!(target("two words"), None);
    }

    /// `cargo test -p zedpilot -- --ignored github`
    #[test]
    #[ignore = "needs network, gh and git"]
    fn lists_repos_and_clones() {
        use futures::StreamExt as _;
        crate::runtime::rt().block_on(async {
            let repos = list_repos().await.unwrap();
            assert!(!repos.is_empty(), "gh listed no repositories");
            let dest = std::env::temp_dir()
                .join(format!("zedpilot-clone-{}", uuid::Uuid::new_v4().simple()))
                .join("Hello-World");
            let (tx, rx) = mpsc::unbounded();
            let target = parse_clone_target("octocat/Hello-World").unwrap();
            clone(target.url, &dest, tx).await.unwrap();
            assert!(dest.join(".git").is_dir());
            let lines: Vec<String> = rx.collect().await;
            assert!(!lines.is_empty(), "no progress reported");
            let _ = std::fs::remove_dir_all(dest.parent().unwrap());
            let err = clone(
                "https://github.com/octocat/does-not-exist-zedpilot.git".into(),
                &std::env::temp_dir().join("zedpilot-missing"),
                mpsc::unbounded().0,
            )
            .await
            .unwrap_err();
            assert!(!err.to_string().is_empty());
        });
    }
}
