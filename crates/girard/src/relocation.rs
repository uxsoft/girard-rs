//! What follows a project folder that moved: its saved paths, git's record
//! of its ticket worktrees, and Claude Code's conversations for it.

use std::path::{Path, PathBuf};

/// `path` with `old` replaced by `new`, when it is in `old`.
pub(crate) fn rebased(path: &Path, old: &Path, new: &Path) -> Option<PathBuf> {
    let rest = path.strip_prefix(old).ok()?;
    Some(if rest.as_os_str().is_empty() {
        new.to_path_buf()
    } else {
        new.join(rest)
    })
}

/// Tells the repository in `repo` where `worktrees`, those of them that
/// exist, are.
pub(crate) fn repair_worktrees_in(repo: &Path, worktrees: &[PathBuf]) -> anyhow::Result<()> {
    let worktrees: Vec<&str> = worktrees
        .iter()
        .filter(|w| w.exists())
        .filter_map(|w| w.to_str())
        .collect();
    if worktrees.is_empty() {
        return Ok(());
    }
    let mut args = vec!["worktree", "repair"];
    args.extend(worktrees);
    crate::git::git(repo, &args).map(|_| ())
}

/// Renames Claude Code's conversation folder for the folder `old` to the
/// one for `new`, so the conversations held there resume in `new`.
pub(crate) fn move_claude_conversations(old: &Path, new: &Path) {
    let Some(home) = dirs::home_dir() else {
        return;
    };
    let (claude, _) =
        crate::containers::harness_config_dir(agent_core::HarnessKind::ClaudeCode, &home, |name| {
            std::env::var(name).ok()
        });
    move_claude_folder(&claude.join("projects"), old, new);
}

/// Renames `old`'s folder in `projects` to `new`'s: that one only, as other
/// keys starting with it may be siblings (`repo-old` for `repo`). True when
/// it moved.
fn move_claude_folder(projects: &Path, old: &Path, new: &Path) -> bool {
    let (from, to) = (
        projects.join(claude_key(old)),
        projects.join(claude_key(new)),
    );
    if !from.is_dir() || to.exists() {
        return false;
    }
    match std::fs::rename(&from, &to) {
        Ok(()) => true,
        Err(err) => {
            tracing::warn!("Moving {}: {err}", from.display());
            false
        }
    }
}

/// The folder name Claude Code keeps the conversations held in `path` under.
fn claude_key(path: &Path) -> String {
    path.to_string_lossy()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rebases_paths_in_the_old_folder_only() {
        let (old, new) = (Path::new("/home/u/repo"), Path::new("/home/u/code/repo"));
        assert_eq!(
            rebased(Path::new("/home/u/repo/src/main.rs"), old, new),
            Some(PathBuf::from("/home/u/code/repo/src/main.rs"))
        );
        assert_eq!(rebased(old, old, new), Some(new.to_path_buf()));
        assert_eq!(rebased(Path::new("/home/u/repo-old/x"), old, new), None);
        assert_eq!(rebased(Path::new("/home/u/Repos/app"), old, new), None);
    }

    #[test]
    fn names_folders_like_claude_code() {
        assert_eq!(
            claude_key(Path::new("/home/u/.girard/worktrees/a_b")),
            "-home-u--girard-worktrees-a-b"
        );
    }

    #[test]
    fn moves_only_the_claude_conversations_of_the_relocated_folder() {
        let temp = tempfile::tempdir().unwrap();
        let projects = temp.path().join("projects");
        let (old, new) = (Path::new("/home/u/repo"), Path::new("/home/u/code/repo"));
        for name in ["-home-u-repo", "-home-u-repo-old", "-home-u-repo-sub"] {
            std::fs::create_dir_all(projects.join(name)).unwrap();
        }

        assert!(move_claude_folder(&projects, old, new));
        // Nothing left to move, and an existing target is kept.
        assert!(!move_claude_folder(&projects, old, new));
        std::fs::create_dir_all(projects.join("-home-u-repo")).unwrap();
        assert!(!move_claude_folder(&projects, old, new));

        let mut names: Vec<String> = std::fs::read_dir(&projects)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        assert_eq!(
            names,
            [
                "-home-u-code-repo",
                "-home-u-repo",
                "-home-u-repo-old",
                "-home-u-repo-sub"
            ]
        );
    }
}
