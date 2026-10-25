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
    run(path, args, true)
}

/// Like [`git`], but returns stdout alone, for output that is parsed; stderr
/// only goes into the error.
pub(crate) fn git_stdout(path: &Path, args: &[&str]) -> Result<Vec<u8>> {
    run(path, args, false)
}

/// The repository's remotes, each with its branches by name, sorted.
pub(crate) fn remote_branches(
    path: &Path,
) -> Result<std::collections::BTreeMap<String, Vec<String>>> {
    let remotes = String::from_utf8(git_stdout(path, &["remote"])?)?;
    let refs = String::from_utf8(git_stdout(
        path,
        &["for-each-ref", "--format=%(refname)", "refs/remotes"],
    )?)?;
    Ok(parse_remote_branches(&remotes, &refs))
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

fn run(path: &Path, args: &[&str], merge_stderr: bool) -> Result<Vec<u8>> {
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
                    Ok(bytes)
                } else {
                    let message = match &error {
                        Some((path, _)) => std::fs::read(path).unwrap_or_default(),
                        None => bytes,
                    };
                    Err(anyhow::anyhow!(
                        "git {}: {}",
                        args[0],
                        String::from_utf8_lossy(&message).trim()
                    ))
                };
            }
            if Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                break Err(anyhow::anyhow!("git {} timed out", args[0]));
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
}
