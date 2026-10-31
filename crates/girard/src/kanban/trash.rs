//! Removing a ticket's worktree at once: it is renamed into the trash, git
//! forgets it, and its files are deleted in the background, so a large
//! `target/` or `node_modules/` doesn't hold up the merge or the deletion.

use super::*;
use std::io::ErrorKind;

/// Where removed worktrees wait to be deleted.
pub fn dir() -> PathBuf {
    store::data_dir().join("worktrees").join(TRASH)
}

const TRASH: &str = ".trash";

/// The trash for `worktree` (`…/worktrees/<project>/<ticket>`): beside the
/// project folders, so moving it there never crosses file systems.
fn trash_for(worktree: &Path) -> Option<PathBuf> {
    let worktrees = worktree.parent()?.parent()?;
    (worktrees.file_name()? == "worktrees").then(|| worktrees.join(TRASH))
}

/// `git worktree list --porcelain -z`'s entry for `path` in `repo`, its
/// fields separated by NULs, when it is registered there.
pub(super) fn registered(repo: &Path, path: &Path) -> Result<Option<String>> {
    let listing = text(repo, &["worktree", "list", "--porcelain", "-z"])?;
    Ok(listing
        .split("\0\0")
        .find(|entry| {
            entry
                .split('\0')
                .next()
                .and_then(|line| line.strip_prefix("worktree "))
                .is_some_and(|registered| same_path(Path::new(registered), path))
        })
        .map(str::to_string))
}

/// Git reports worktrees by their resolved path (e.g. `/private/var` on macOS),
/// so symlinked prefixes must not hide a registered worktree.
pub(super) fn same_path(a: &Path, b: &Path) -> bool {
    a == b
        || match (a.canonicalize(), b.canonicalize()) {
            (Ok(a), Ok(b)) => a == b,
            _ => false,
        }
}

/// Removes worktree `path` of `repo` with everything in it: moves it into
/// the trash, has git forget it, and deletes it on a background thread. A
/// locked worktree, or one the trash can't take, goes through
/// `git worktree remove --force` instead.
pub(super) fn remove_worktree(repo: &Path, path: &Path) -> Result<()> {
    let Some(entry) = registered(repo, path)? else {
        ensure!(
            !path.try_exists()?,
            "Worktree path exists but is not registered to this repository"
        );
        return Ok(());
    };
    if !path.try_exists()? {
        return prune(repo);
    }
    let locked = entry
        .split('\0')
        .any(|line| line == "locked" || line.starts_with("locked "));
    if !locked && let Some(trash) = trash_for(path) {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let millis = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis();
        let moved = trash.join(format!("{name}-{millis}"));
        match std::fs::create_dir_all(&trash).and_then(|()| std::fs::rename(path, &moved)) {
            Ok(()) => {
                prune(repo)?;
                delete_later(moved);
                return Ok(());
            }
            // Another file system, or files held open on Windows.
            Err(error) => tracing::debug!("Not moving {} to the trash: {error}", path.display()),
        }
    }
    git(
        repo,
        &[
            "worktree",
            "remove",
            "--force",
            path.to_str().context("Non-UTF8 worktree path")?,
        ],
    )?;
    Ok(())
}

/// Removes worktree folder `path`, which no ticket owns any more: through
/// `repo` when it still lists it, else as a plain folder; `repo` then
/// forgets worktrees whose folders are gone.
pub fn remove_orphan(repo: Option<&Path>, path: &Path) -> Result<()> {
    if let Some(repo) = repo
        && registered(repo, path).ok().flatten().is_some()
    {
        return remove_worktree(repo, path);
    }
    remove_tree(path).with_context(|| format!("Cannot delete {}", path.display()))?;
    if let Some(repo) = repo.filter(|r| r.exists()) {
        // Best effort: a repository git can't read keeps a stale entry.
        let _ = prune(repo);
    }
    Ok(())
}

/// Has git forget worktrees whose folders are gone.
fn prune(repo: &Path) -> Result<()> {
    git(repo, &["worktree", "prune"]).context("Forgetting the removed worktree")?;
    Ok(())
}

/// Deletes `path` on its own thread.
fn delete_later(path: PathBuf) {
    let delete = move || {
        if let Err(error) = remove_tree(&path) {
            tracing::warn!("Deleting removed worktree {}: {error}", path.display());
        }
    };
    let thread = std::thread::Builder::new().name("girard-trash".into());
    // Without a thread, deleting it now still removes it.
    if let Err(error) = thread.spawn(delete.clone()) {
        tracing::debug!("No thread to delete the removed worktree: {error}");
        delete();
    }
}

/// Deletes what removals left in trash `dir`, for one Girard quit while
/// deleting. Blocking.
pub fn empty(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        if let Err(error) = remove_tree(&entry.path()) {
            tracing::warn!("Emptying {}: {error}", entry.path().display());
        }
    }
}

/// Deletes `path` and all in it without following links, making read-only
/// folders writable first (pnpm makes some).
pub(crate) fn remove_tree(path: &Path) -> std::io::Result<()> {
    let removed = match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() => match std::fs::remove_dir_all(path) {
            Err(error) if error.kind() == ErrorKind::PermissionDenied => {
                make_writable(path);
                std::fs::remove_dir_all(path)
            }
            removed => removed,
        },
        Ok(_) => std::fs::remove_file(path),
        Err(error) => Err(error),
    };
    match removed {
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        removed => removed,
    }
}

/// Gives the owner write access to every folder in `path`, and on Windows
/// clears read-only files too.
fn make_writable(path: &Path) {
    let mut stack = vec![path.to_path_buf()];
    while let Some(path) = stack.pop() {
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        #[cfg(unix)]
        if meta.is_dir() {
            use std::os::unix::fs::PermissionsExt as _;
            let mut perms = meta.permissions();
            perms.set_mode(perms.mode() | 0o700);
            let _ = std::fs::set_permissions(&path, perms);
        }
        #[cfg(windows)]
        if meta.permissions().readonly() {
            let mut perms = meta.permissions();
            #[allow(clippy::permissions_set_readonly_false)]
            perms.set_readonly(false);
            let _ = std::fs::set_permissions(&path, perms);
        }
        if meta.is_dir()
            && let Ok(entries) = std::fs::read_dir(&path)
        {
            stack.extend(entries.flatten().map(|e| e.path()));
        }
    }
}
