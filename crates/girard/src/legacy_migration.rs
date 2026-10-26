//! Moves the data of Wisp, as Girard was called before, to Girard's data
//! folder once: `~/.wisp` becomes `~/.girard`, with a link left in its place
//! so paths saved inside it (images in transcripts, for one) still resolve.
//! The saved worktree, session and project paths are rebased, git learns
//! where the ticket worktrees went, Claude Code's conversations follow their
//! folders so sessions resume, and Wisp's containers, images and cache
//! volumes are removed.

use std::path::{Path, PathBuf};

use crate::{kanban, store};

/// Wisp's data folder in the home folder.
const LEGACY_DIR: &str = ".wisp";
/// What chose Wisp's data folder; Girard keeps using that folder unmoved.
pub const LEGACY_DATA_DIR_VAR: &str = "WISP_DATA_DIR";
/// The labels and volume prefix Wisp's containers, images and home volumes
/// carry.
const LEGACY_SESSION_LABEL: &str = "dev.uxsoft.wisp.session";
const LEGACY_IMAGE_LABELS: [&str; 2] = ["dev.uxsoft.wisp.sandbox", "dev.uxsoft.wisp.agent"];
const LEGACY_VOLUME_PREFIX: &str = "wisp-home-";

/// Which of Girard's own tools agents may use, as Wisp named the file.
const LEGACY_TOOLS_FILE: &str = "wisp_tools.json";

/// Wisp's data folder, moved to Girard's.
pub struct Moved {
    old: PathBuf,
    new: PathBuf,
}

/// Moves `~/.wisp` to `~/.girard` when only the former exists and no
/// variable chooses the data folder. Runs before anything reads the data
/// folder; when the move fails, Girard uses `~/.wisp` where it is.
pub fn move_data_dir() -> Option<Moved> {
    if std::env::var_os(store::DATA_DIR_VAR).is_some()
        || std::env::var_os(LEGACY_DATA_DIR_VAR).is_some()
    {
        return None;
    }
    let home = dirs::home_dir()?;
    let (old, new) = (home.join(LEGACY_DIR), home.join(store::DATA_DIR_NAME));
    // After a move `~/.wisp` links to `~/.girard`, which exists.
    if new.symlink_metadata().is_ok() || !old.is_dir() {
        return None;
    }
    if let Err(err) = std::fs::rename(&old, &new) {
        tracing::error!(
            "Moving {} to {}: {err}; using it where it is",
            old.display(),
            new.display()
        );
        store::use_data_dir(old);
        return None;
    }
    #[cfg(unix)]
    if let Err(err) = std::os::unix::fs::symlink(&new, &old) {
        tracing::warn!("Linking {} to {}: {err}", old.display(), new.display());
    }
    tracing::info!(
        "Moved Wisp's data from {} to {}",
        old.display(),
        new.display()
    );
    Some(Moved { old, new })
}

impl Moved {
    /// Updates what refers to the old folder. Runs once the login
    /// environment is loaded, as it runs git and podman.
    pub fn finish(self) {
        let tools = self.new.join(LEGACY_TOOLS_FILE);
        let renamed = self.new.join(crate::girard_tools::FILE);
        if tools.exists() && !renamed.exists() {
            let _ = std::fs::rename(tools, renamed);
        }
        rebase_records(&self.old, &self.new);
        repair_worktrees(&self.new);
        if let Some(home) = dirs::home_dir() {
            let (claude, _) = crate::containers::harness_config_dir(
                agent_core::HarnessKind::ClaudeCode,
                &home,
                |name| std::env::var(name).ok(),
            );
            move_claude_projects(&claude.join("projects"), &self.old, &self.new);
        }
        remove_legacy_containers();
    }
}

/// `path` with `old` replaced by `new`, when it is in `old`.
pub(crate) fn rebased(path: &Path, old: &Path, new: &Path) -> Option<PathBuf> {
    let rest = path.strip_prefix(old).ok()?;
    Some(if rest.as_os_str().is_empty() {
        new.to_path_buf()
    } else {
        new.join(rest)
    })
}

/// Points the saved tickets, sessions and projects in `old` at `new`.
fn rebase_records(old: &Path, new: &Path) {
    match kanban::load() {
        Ok(tickets) => {
            for mut ticket in tickets {
                if let Some(path) = rebased(&ticket.worktree, old, new) {
                    ticket.worktree = path;
                    if let Err(err) = ticket.save() {
                        tracing::warn!("Saving ticket {}: {err:#}", ticket.id);
                    }
                }
            }
        }
        Err(err) => tracing::warn!("Loading tickets to move: {err:#}"),
    }
    for mut session in store::load_sessions() {
        if let Some(path) = rebased(&session.cwd, old, new) {
            session.cwd = path;
            if let Err(err) = store::save_session(&session) {
                tracing::warn!("Saving session {}: {err:#}", session.id);
            }
        }
    }
    let mut projects = store::load_projects();
    let mut changed = false;
    for project in &mut projects {
        if let Some(path) = rebased(&project.path, old, new) {
            project.path = path;
            changed = true;
        }
    }
    if changed && let Err(err) = store::save_projects(&projects) {
        tracing::warn!("Saving projects: {err:#}");
    }
}

/// Tells each project's repository where its ticket worktrees in `data`
/// are now.
fn repair_worktrees(data: &Path) {
    let tickets = kanban::load().unwrap_or_default();
    for project in store::load_projects() {
        let worktrees: Vec<PathBuf> = tickets
            .iter()
            .filter(|t| t.project_id == project.id && t.worktree.starts_with(data))
            .map(|t| t.worktree.clone())
            .collect();
        if let Err(err) = repair_worktrees_in(&project.path, &worktrees) {
            tracing::warn!("Repairing the worktrees of {}: {err:#}", project.name);
        }
    }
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

/// Renames Claude Code's conversation folders for folders in `old` to
/// their names in `new`, so their sessions resume. Returns how many moved.
fn move_claude_projects(projects: &Path, old: &Path, new: &Path) -> usize {
    let (from, to) = (claude_key(old), claude_key(new));
    let Ok(entries) = std::fs::read_dir(projects) else {
        return 0;
    };
    let mut moved = 0;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(rest) = name.to_str().and_then(|name| name.strip_prefix(&from)) else {
            continue;
        };
        // `-` stands for the separator of a folder inside `old`.
        if !(rest.is_empty() || rest.starts_with('-')) {
            continue;
        }
        let target = projects.join(format!("{to}{rest}"));
        if target.exists() {
            continue;
        }
        match std::fs::rename(entry.path(), &target) {
            Ok(()) => moved += 1,
            Err(err) => tracing::warn!("Moving {}: {err}", entry.path().display()),
        }
    }
    moved
}

/// Removes Wisp's session containers, sandbox images and home volumes,
/// which only held caches, in the background.
fn remove_legacy_containers() {
    let Some(podman) = crate::containers::podman_path() else {
        return;
    };
    std::thread::spawn(move || {
        let run = |args: &[&str]| crate::containers::podman_output(&podman, args);
        let filter = format!("label={LEGACY_SESSION_LABEL}");
        if let Ok(ids) = run(&["ps", "-aq", "--filter", &filter]) {
            for id in ids.split_whitespace() {
                let _ = run(&["rm", "-f", "-t", "0", id]);
            }
        }
        for label in LEGACY_IMAGE_LABELS {
            let filter = format!("label={label}");
            if let Ok(ids) = run(&["images", "-q", "--filter", &filter]) {
                for id in ids.split_whitespace() {
                    let _ = run(&["image", "rm", "-f", id]);
                }
            }
        }
        if let Ok(names) = run(&["volume", "ls", "--format", "{{.Name}}"]) {
            for name in names
                .lines()
                .filter(|name| name.starts_with(LEGACY_VOLUME_PREFIX))
            {
                let _ = run(&["volume", "rm", "-f", name]);
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rebases_paths_in_the_old_folder_only() {
        let (old, new) = (Path::new("/home/u/.wisp"), Path::new("/home/u/.girard"));
        assert_eq!(
            rebased(Path::new("/home/u/.wisp/worktrees/p/t"), old, new),
            Some(PathBuf::from("/home/u/.girard/worktrees/p/t"))
        );
        assert_eq!(rebased(old, old, new), Some(new.to_path_buf()));
        assert_eq!(rebased(Path::new("/home/u/.wispy/x"), old, new), None);
        assert_eq!(rebased(Path::new("/home/u/Repos/app"), old, new), None);
    }

    #[test]
    fn names_folders_like_claude_code() {
        assert_eq!(
            claude_key(Path::new("/home/u/.wisp/worktrees/a_b")),
            "-home-u--wisp-worktrees-a-b"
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

    #[test]
    fn moves_the_claude_conversations_of_moved_folders() {
        let temp = tempfile::tempdir().unwrap();
        let projects = temp.path().join("projects");
        let (old, new) = (Path::new("/home/u/.wisp"), Path::new("/home/u/.girard"));
        for name in [
            "-home-u--wisp-worktrees-p-t",
            "-home-u--wisp",
            "-home-u--wispy",
            "-home-u-Repos-app",
            "-home-u--wisp-skills",
            "-home-u--girard-skills",
        ] {
            std::fs::create_dir_all(projects.join(name)).unwrap();
        }
        std::fs::write(projects.join("-home-u--wisp-skills/s.jsonl"), "old").unwrap();

        assert_eq!(move_claude_projects(&projects, old, new), 2);

        let mut names: Vec<String> = std::fs::read_dir(&projects)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        assert_eq!(
            names,
            [
                "-home-u--girard",
                "-home-u--girard-skills",
                "-home-u--girard-worktrees-p-t",
                "-home-u--wisp-skills",
                "-home-u--wispy",
                "-home-u-Repos-app",
            ]
        );
        assert_eq!(move_claude_projects(&temp.path().join("none"), old, new), 0);
    }

    #[test]
    fn moved_ticket_worktrees_keep_working() {
        let temp = tempfile::tempdir().unwrap();
        let checkout = temp.path().join("app");
        let (old, new) = (temp.path().join(".wisp"), temp.path().join(".girard"));
        let worktree = old.join("worktrees/p/t");
        let git = |dir: &Path, args: &[&str]| {
            let out = crate::git::git(dir, args).unwrap();
            String::from_utf8(out).unwrap()
        };
        std::fs::create_dir_all(&checkout).unwrap();
        git(&checkout, &["init", "-q", "-b", "main"]);
        git(
            &checkout,
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "commit",
                "-q",
                "--allow-empty",
                "-m",
                "init",
            ],
        );
        git(
            &checkout,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "girard/t",
                worktree.to_str().unwrap(),
            ],
        );

        std::fs::rename(&old, &new).unwrap();
        let _data = store::TestDataDir::new(new.clone());
        let mut project = store::ProjectRecord::new("app".into(), checkout.clone());
        project.id = "p".into();
        store::save_projects(&[project.clone()]).unwrap();
        let mut ticket = kanban::Ticket::new(
            &project,
            "T".into(),
            String::new(),
            store::AgentSetup::default(),
        );
        ticket.id = "t".into();
        ticket.worktree = worktree.clone();
        ticket.save().unwrap();

        rebase_records(&old, &new);
        repair_worktrees(&new);

        let moved = new.join("worktrees/p/t");
        assert_eq!(kanban::load().unwrap()[0].worktree, moved);
        let listing = git(&checkout, &["worktree", "list", "--porcelain"]);
        assert!(
            listing.contains(&format!("worktree {}", moved.display())),
            "{listing}"
        );
        assert!(git(&moved, &["status", "--porcelain"]).is_empty());
    }
}
