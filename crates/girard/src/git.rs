//! Shared non-interactive Git process execution.
use anyhow::{Context as _, Result};
use std::{
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

/// Commands never prompt invisibly. Capture output to a temporary file to avoid
/// pipe-buffer deadlocks, and kill stalled credential helpers or remote operations.
pub(crate) fn git(path: &Path, args: &[&str]) -> Result<Vec<u8>> {
    run(path, args, true, false).map(|(_, out)| out)
}

/// Like [`git`], but returns stdout alone, for output that is parsed; stderr
/// only goes into the error.
pub(crate) fn git_stdout(path: &Path, args: &[&str]) -> Result<Vec<u8>> {
    run(path, args, false, false).map(|(_, out)| out)
}

/// Like [`git_stdout`], for commands that answer no by exiting with 1
/// (`merge-tree` finding conflicts): whether it said yes, and its stdout.
/// Other failures stay errors.
pub(crate) fn git_answer(path: &Path, args: &[&str]) -> Result<(bool, Vec<u8>)> {
    run(path, args, false, true)
}

/// A repository's branches: its remotes', and its own.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct RepoBranches {
    /// Each remote's branches by name, sorted.
    pub remotes: std::collections::BTreeMap<String, Vec<String>>,
    /// The local branches, sorted.
    pub local: Vec<String>,
}

/// The repository's remotes with their branches, and its local branches.
pub(crate) fn repository_branches(path: &Path) -> Result<RepoBranches> {
    let remotes = String::from_utf8(git_stdout(path, &["remote"])?)?;
    let refs = String::from_utf8(git_stdout(
        path,
        &[
            "for-each-ref",
            "--format=%(refname)",
            "refs/remotes",
            "refs/heads",
        ],
    )?)?;
    Ok(RepoBranches {
        remotes: parse_remote_branches(&remotes, &refs),
        local: parse_local_branches(&refs),
    })
}

/// The URL `remote` fetches from.
pub(crate) fn remote_url(path: &Path, remote: &str) -> Result<String> {
    Ok(
        String::from_utf8(git_stdout(path, &["remote", "get-url", "--", remote])?)?
            .trim()
            .to_string(),
    )
}

/// Points `remote` at `url`, adding it when it's missing, and fetches it so
/// its branches and default branch are known; another repository's branches
/// go.
pub(crate) fn set_remote_url(path: &Path, remote: &str, url: &str) -> Result<()> {
    let verb = if remote_url(path, remote).is_ok() {
        "set-url"
    } else {
        "add"
    };
    git(path, &["remote", verb, "--", remote, url])?;
    git(path, &["fetch", "--quiet", "--prune", "--", remote])?;
    // An empty repository has no default branch yet.
    if let Err(error) = git(path, &["remote", "set-head", remote, "--auto"]) {
        tracing::warn!("finding {remote}'s default branch: {error:#}");
    }
    Ok(())
}

/// The branch names of `refs/heads/<branch>` refs, sorted.
fn parse_local_branches(refs: &str) -> Vec<String> {
    let mut found: Vec<String> = refs
        .lines()
        .filter_map(|line| line.trim().strip_prefix("refs/heads/"))
        .map(str::to_string)
        .collect();
    found.sort();
    found
}

/// `git remote`'s names and `refs/remotes/<remote>/<branch>` refs, as each
/// remote's branches; its `HEAD` isn't one.
fn parse_remote_branches(
    remotes: &str,
    refs: &str,
) -> std::collections::BTreeMap<String, Vec<String>> {
    let mut found: std::collections::BTreeMap<String, Vec<String>> = remotes
        .lines()
        .map(str::trim)
        .filter(|r| !r.is_empty())
        .map(|r| (r.to_string(), Vec::new()))
        .collect();
    for line in refs.lines() {
        let Some(rest) = line.trim().strip_prefix("refs/remotes/") else {
            continue;
        };
        // Remote names can't hold a "/"; branch names can.
        let Some((remote, branch)) = rest.split_once('/') else {
            continue;
        };
        if branch != "HEAD"
            && let Some(branches) = found.get_mut(remote)
        {
            branches.push(branch.to_string());
        }
    }
    for branches in found.values_mut() {
        branches.sort();
    }
    found
}

fn temp_output() -> Result<(PathBuf, std::fs::File)> {
    let path = std::env::temp_dir().join(format!("girard-git-{}", uuid::Uuid::new_v4()));
    let file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)?;
    Ok((path, file))
}

/// The git executable: `GIRARD_GIT_PATH` when set, else the one found on the
/// first call. Looking it up probes many directories; every Git command
/// needs it.
pub(crate) fn executable() -> Option<PathBuf> {
    static FOUND: std::sync::OnceLock<Option<PathBuf>> = std::sync::OnceLock::new();
    if let Some(path) = std::env::var_os("GIRARD_GIT_PATH").filter(|p| !p.is_empty()) {
        return Some(path.into());
    }
    FOUND
        .get_or_init(|| agent_core::find_tool("git", "GIRARD_GIT_PATH"))
        .clone()
}

/// The git command `args` run, past options such as `--no-optional-locks`.
fn command<'a>(args: &[&'a str]) -> &'a str {
    args.iter()
        .copied()
        .find(|arg| !arg.starts_with('-'))
        .unwrap_or_default()
}

fn run(
    path: &Path,
    args: &[&str],
    merge_stderr: bool,
    exit_one_answers: bool,
) -> Result<(bool, Vec<u8>)> {
    let executable = executable().context("git not found")?;
    let (output_path, output) = temp_output()?;
    let error = if merge_stderr {
        None
    } else {
        match temp_output() {
            Ok(error) => Some(error),
            Err(e) => {
                let _ = std::fs::remove_file(&output_path);
                return Err(e);
            }
        }
    };
    let stderr = match &error {
        Some((_, file)) => Stdio::from(file.try_clone()?),
        None => Stdio::from(output.try_clone()?),
    };
    let result = (|| {
        let mut child = Command::new(executable)
            .current_dir(path)
            .args(args)
            .env("GIT_TERMINAL_PROMPT", "0")
            .stdin(Stdio::null())
            .stdout(Stdio::from(output))
            .stderr(stderr)
            .spawn()?;
        let deadline = Instant::now() + Duration::from_secs(45);
        // Most commands finish within a few milliseconds: poll often at
        // first, then back off to spare long fetches and pushes.
        let mut wait = Duration::from_millis(1);
        loop {
            if let Some(status) = child.try_wait()? {
                let bytes = std::fs::read(&output_path)?;
                break if status.success() {
                    Ok((true, bytes))
                } else if exit_one_answers && status.code() == Some(1) {
                    Ok((false, bytes))
                } else {
                    let message = match &error {
                        Some((path, _)) => std::fs::read(path).unwrap_or_default(),
                        None => bytes,
                    };
                    Err(anyhow::anyhow!(
                        "git {}: {}",
                        command(args),
                        String::from_utf8_lossy(&message).trim()
                    ))
                };
            }
            if Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                break Err(anyhow::anyhow!("git {} timed out", command(args)));
            }
            std::thread::sleep(wait);
            wait = (wait * 2).min(Duration::from_millis(20));
        }
    })();
    let _ = std::fs::remove_file(output_path);
    if let Some((path, _)) = error {
        let _ = std::fs::remove_file(path);
    }
    result
}

#[cfg(test)]
mod tests {
    #[test]
    fn lists_each_remotes_branches() {
        let found = super::parse_remote_branches(
            "origin\nupstream\nempty\n",
            "refs/remotes/origin/HEAD\nrefs/remotes/origin/main\nrefs/remotes/origin/feature/x\n\
             refs/remotes/upstream/dev\nrefs/remotes/gone/main\n",
        );
        assert_eq!(found["origin"], ["feature/x", "main"]);
        assert_eq!(found["upstream"], ["dev"]);
        assert!(found["empty"].is_empty());
        assert!(!found.contains_key("gone"));
    }

    #[test]
    fn lists_local_branches() {
        let found = super::parse_local_branches(
            "refs/heads/main\nrefs/remotes/origin/main\nrefs/heads/feature/x\n",
        );
        assert_eq!(found, ["feature/x", "main"]);
    }

    /// A bare repository with one commit on `branch`, at `root/name`.
    fn bare_with_commit(root: &std::path::Path, name: &str, branch: &str) -> String {
        let bare = root.join(name);
        let seed = root.join(format!("{name}-seed"));
        let path = |p: &std::path::Path| p.to_str().unwrap().to_string();
        let init = format!("--initial-branch={branch}");
        super::git(root, &["init", "--bare", &init, &path(&bare)]).unwrap();
        super::git(root, &["init", &init, &path(&seed)]).unwrap();
        super::git(&seed, &["config", "user.name", "Girard test"]).unwrap();
        super::git(&seed, &["config", "user.email", "test@example.invalid"]).unwrap();
        super::git(&seed, &["commit", "--allow-empty", "-m", "initial"]).unwrap();
        super::git(&seed, &["push", &path(&bare), branch]).unwrap();
        path(&bare)
    }

    #[test]
    fn sets_a_remote_url_adding_the_remote_when_missing() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let first = bare_with_commit(root, "first.git", "main");
        let second = bare_with_commit(root, "second.git", "trunk");
        let repo = root.join("repo");
        super::git(root, &["init", repo.to_str().unwrap()]).unwrap();
        assert!(super::remote_url(&repo, "origin").is_err());

        super::set_remote_url(&repo, "origin", &first).unwrap();
        assert_eq!(super::remote_url(&repo, "origin").unwrap(), first);
        let branches = super::repository_branches(&repo).unwrap();
        assert_eq!(branches.remotes["origin"], ["main"]);

        super::set_remote_url(&repo, "origin", &second).unwrap();
        assert_eq!(super::remote_url(&repo, "origin").unwrap(), second);
        let branches = super::repository_branches(&repo).unwrap();
        assert_eq!(branches.remotes["origin"], ["trunk"]);
        let head = super::git_stdout(&repo, &["symbolic-ref", "refs/remotes/origin/HEAD"]);
        assert_eq!(
            String::from_utf8(head.unwrap()).unwrap().trim(),
            "refs/remotes/origin/trunk"
        );
    }
}
