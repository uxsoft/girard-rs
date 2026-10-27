//! What the canvas's Files tool shows: a folder's entries, and the git status
//! and ignore rules of the checkout it is in. Also the file operations the
//! explorer offers. Everything here blocks on the file system or git.

use std::collections::{HashMap, HashSet};
use std::io;
use std::path::{Path, PathBuf};

use super::diff::FileStatus;
use crate::git::git_stdout;

/// One file or folder in a listing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub path: PathBuf,
    /// A folder, or a link to one.
    pub is_dir: bool,
}

/// A folder's entries, or why it couldn't be read.
pub type Listing = Result<Vec<Entry>, String>;

/// The entries of `dir`: folders first, then files, each by name ignoring
/// case. `.git` is left out: a folder in a checkout, a file in a worktree.
pub fn list_dir(dir: &Path) -> Listing {
    let read = std::fs::read_dir(dir).map_err(|e| format!("Couldn't read this folder: {e}"))?;
    let mut entries: Vec<Entry> = read
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name == ".git" {
                return None;
            }
            let path = entry.path();
            let is_dir = match entry.file_type() {
                Ok(kind) if kind.is_symlink() => path.is_dir(),
                Ok(kind) => kind.is_dir(),
                Err(_) => false,
            };
            Some(Entry { name, path, is_dir })
        })
        .collect();
    entries.sort_by(|a, b| {
        (!a.is_dir, a.name.to_lowercase(), &a.name).cmp(&(
            !b.is_dir,
            b.name.to_lowercase(),
            &b.name,
        ))
    });
    Ok(entries)
}

/// What git says about the files under a folder, by absolute path under it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct GitState {
    /// Changed files, and untracked folders as a whole.
    statuses: HashMap<PathBuf, FileStatus>,
    /// Ignored files, and ignored folders as a whole.
    ignored: HashSet<PathBuf>,
    /// Folders with a changed file somewhere inside.
    changed_dirs: HashSet<PathBuf>,
}

impl GitState {
    /// The state of the checkout `root` is in; `None` outside one.
    pub fn load(root: &Path) -> Option<Self> {
        let prefix = git_stdout(root, &["rev-parse", "--show-prefix"]).ok()?;
        let prefix = String::from_utf8_lossy(&prefix)
            .trim_end_matches(['\n', '\r'])
            .to_string();
        let status = git_stdout(
            root,
            &[
                "-c",
                "core.quotePath=false",
                "status",
                "--porcelain=v1",
                "-z",
                "--ignored=matching",
                "--untracked-files=normal",
            ],
        )
        .ok()?;
        Some(Self::parse(root, &prefix, &status))
    }

    /// Reads `git status --porcelain=v1 -z` output, whose paths are relative
    /// to the repository's top level; `root` is that top level plus `prefix`
    /// (`git rev-parse --show-prefix`). Paths outside `root` are left out.
    pub fn parse(root: &Path, prefix: &str, output: &[u8]) -> Self {
        let mut state = Self::default();
        let mut records = output.split(|b| *b == 0);
        while let Some(record) = records.next() {
            if record.len() < 4 {
                continue;
            }
            let (x, y) = (record[0], record[1]);
            // Renames and copies are followed by the path they came from.
            if matches!(x, b'R' | b'C') || matches!(y, b'R' | b'C') {
                records.next();
            }
            let path = String::from_utf8_lossy(&record[3..]);
            let Some(relative) = path.strip_prefix(prefix) else {
                continue;
            };
            let relative = relative.trim_end_matches('/');
            if relative.is_empty() {
                continue;
            }
            let path = root.join(relative);
            let status = match (x, y) {
                (b'!', b'!') => {
                    state.ignored.insert(path);
                    continue;
                }
                (b'?', b'?') => FileStatus::Untracked,
                (b'U', _) | (_, b'U') | (b'A', b'A') | (b'D', b'D') => FileStatus::Conflicted,
                (b'R', _) | (_, b'R') => FileStatus::Renamed,
                (b'A', _) | (b'C', _) | (_, b'C') => FileStatus::Added,
                // Deleted files aren't on disk to show.
                (b'D', _) | (_, b'D') => continue,
                _ => FileStatus::Modified,
            };
            for dir in path.ancestors().skip(1) {
                if dir == root || !state.changed_dirs.insert(dir.to_path_buf()) {
                    break;
                }
            }
            state.statuses.insert(path, status);
        }
        state
    }

    /// The status of `path`: its own, else that of an untracked folder it
    /// is in.
    pub fn status_of(&self, path: &Path) -> Option<FileStatus> {
        if let Some(status) = self.statuses.get(path) {
            return Some(*status);
        }
        path.ancestors()
            .skip(1)
            .any(|dir| self.statuses.get(dir) == Some(&FileStatus::Untracked))
            .then_some(FileStatus::Untracked)
    }

    /// Whether `path` has a changed file somewhere inside.
    pub fn has_changes_inside(&self, path: &Path) -> bool {
        self.changed_dirs.contains(path)
    }

    /// Whether git ignores `path`, or a folder it is in.
    pub fn is_ignored(&self, path: &Path) -> bool {
        path.ancestors().any(|p| self.ignored.contains(p))
    }
}

/// Why `name` can't name a new or renamed file, if it can't.
pub fn validate_name(name: &str) -> Result<(), &'static str> {
    if name.is_empty() {
        Err("Enter a name.")
    } else if name == "." || name == ".." {
        Err("That name is reserved.")
    } else if name.contains(['/', '\\', '\0']) {
        Err("Names can't contain / or \\.")
    } else {
        Ok(())
    }
}

/// Creates the empty file `name` in `dir`; fails when it exists.
pub fn create_file(dir: &Path, name: &str) -> io::Result<PathBuf> {
    let path = dir.join(name);
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)?;
    Ok(path)
}

/// Creates the folder `name` in `dir`; fails when it exists.
pub fn create_dir(dir: &Path, name: &str) -> io::Result<PathBuf> {
    let path = dir.join(name);
    std::fs::create_dir(&path)?;
    Ok(path)
}

/// Renames `path` to `name` in the same folder, without replacing anything.
/// A change of case alone is allowed on file systems that ignore it, where
/// the new name finds the file itself.
pub fn rename(path: &Path, name: &str) -> io::Result<PathBuf> {
    let parent = path.parent().unwrap_or(Path::new("/"));
    let target = parent.join(name);
    let same_name = path
        .file_name()
        .is_some_and(|old| old.to_string_lossy().to_lowercase() == name.to_lowercase());
    let itself = same_name && same_file::is_same_file(path, &target).unwrap_or(false);
    if !itself && std::fs::symlink_metadata(&target).is_ok() {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            format!("“{name}” already exists"),
        ));
    }
    std::fs::rename(path, &target)?;
    Ok(target)
}

/// Moves `path` to the Trash (the recycle bin on Windows).
pub fn trash(path: &Path) -> Result<(), String> {
    trash::delete(path).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::git;

    fn names(listing: &Listing) -> Vec<(&str, bool)> {
        listing
            .as_ref()
            .unwrap()
            .iter()
            .map(|e| (e.name.as_str(), e.is_dir))
            .collect()
    }

    #[::core::prelude::v1::test]
    fn lists_folders_first_without_git() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path();
        std::fs::create_dir(path.join(".git")).unwrap();
        std::fs::create_dir(path.join("src")).unwrap();
        std::fs::create_dir(path.join("Docs")).unwrap();
        std::fs::write(path.join("b.txt"), "").unwrap();
        std::fs::write(path.join("A.md"), "").unwrap();
        std::fs::write(path.join(".env"), "").unwrap();
        assert_eq!(
            names(&list_dir(path)),
            [
                ("Docs", true),
                ("src", true),
                (".env", false),
                ("A.md", false),
                ("b.txt", false)
            ]
        );
        // A worktree's `.git` is a file.
        std::fs::remove_dir(path.join(".git")).unwrap();
        std::fs::write(path.join(".git"), "gitdir: x").unwrap();
        assert_eq!(list_dir(path).unwrap().len(), 5);
        assert!(list_dir(&path.join("missing")).is_err());
    }

    #[::core::prelude::v1::test]
    fn parses_porcelain_status() {
        let root = Path::new("/r/sub");
        let output = [
            " M sub/src/main.rs",
            "A  sub/new.rs",
            "AM sub/both.rs",
            "R  sub/to.rs",
            "sub/from.rs",
            "UU sub/conflict.rs",
            " D sub/gone.rs",
            "?? sub/fresh/",
            "!! sub/target/",
            "!! sub/debug.log",
            " M outside.rs",
        ]
        .join("\0");
        let state = GitState::parse(root, "sub/", output.as_bytes());
        let status = |p: &str| state.status_of(&root.join(p));
        assert_eq!(status("src/main.rs"), Some(FileStatus::Modified));
        assert_eq!(status("new.rs"), Some(FileStatus::Added));
        assert_eq!(status("both.rs"), Some(FileStatus::Added));
        assert_eq!(status("to.rs"), Some(FileStatus::Renamed));
        assert_eq!(status("from.rs"), None);
        assert_eq!(status("conflict.rs"), Some(FileStatus::Conflicted));
        assert_eq!(status("gone.rs"), None);
        assert_eq!(status("fresh"), Some(FileStatus::Untracked));
        assert_eq!(status("fresh/deep/a.txt"), Some(FileStatus::Untracked));
        assert_eq!(state.status_of(Path::new("/r/outside.rs")), None);
        assert!(state.is_ignored(&root.join("target")));
        assert!(state.is_ignored(&root.join("target/debug/x")));
        assert!(state.is_ignored(&root.join("debug.log")));
        assert!(!state.is_ignored(&root.join("src")));
        assert!(state.has_changes_inside(&root.join("src")));
        assert!(!state.has_changes_inside(root));
        assert!(!state.has_changes_inside(&root.join("target")));
    }

    #[::core::prelude::v1::test]
    fn loads_from_a_repository() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path();
        git(path, &["init", "-q", "-b", "main"]).unwrap();
        git(path, &["config", "user.email", "t@example.com"]).unwrap();
        git(path, &["config", "user.name", "T"]).unwrap();
        git(path, &["config", "commit.gpgsign", "false"]).unwrap();
        std::fs::create_dir_all(path.join("src")).unwrap();
        std::fs::write(path.join("src/lib.rs"), "a").unwrap();
        std::fs::write(path.join(".gitignore"), "target/\n").unwrap();
        git(path, &["add", "."]).unwrap();
        git(path, &["commit", "-q", "-m", "init"]).unwrap();
        std::fs::write(path.join("src/lib.rs"), "b").unwrap();
        std::fs::create_dir_all(path.join("target/debug")).unwrap();
        std::fs::write(path.join("target/debug/x"), "").unwrap();
        std::fs::write(path.join("notes.md"), "").unwrap();
        let state = GitState::load(path).unwrap();
        assert_eq!(
            state.status_of(&path.join("src/lib.rs")),
            Some(FileStatus::Modified)
        );
        assert_eq!(
            state.status_of(&path.join("notes.md")),
            Some(FileStatus::Untracked)
        );
        assert!(state.is_ignored(&path.join("target/debug/x")));
        assert!(state.has_changes_inside(&path.join("src")));
        // From a subfolder, paths are still under it.
        let sub = GitState::load(&path.join("src")).unwrap();
        assert_eq!(
            sub.status_of(&path.join("src/lib.rs")),
            Some(FileStatus::Modified)
        );
        assert_eq!(sub.status_of(&path.join("notes.md")), None);
        let plain = tempfile::tempdir().unwrap();
        assert_eq!(GitState::load(plain.path()), None);
    }

    #[::core::prelude::v1::test]
    fn validates_names() {
        assert!(validate_name("a.rs").is_ok());
        assert!(validate_name(".env").is_ok());
        for bad in ["", ".", "..", "a/b", "a\\b", "a\0b"] {
            assert!(validate_name(bad).is_err(), "{bad:?}");
        }
    }

    #[::core::prelude::v1::test]
    fn creates_and_renames_without_replacing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path();
        let file = create_file(path, "a.txt").unwrap();
        assert!(file.is_file());
        assert!(create_file(path, "a.txt").is_err());
        let folder = create_dir(path, "src").unwrap();
        assert!(folder.is_dir());
        assert!(create_dir(path, "src").is_err());
        let err = rename(&file, "src").unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);
        let renamed = rename(&file, "b.txt").unwrap();
        assert_eq!(renamed, path.join("b.txt"));
        assert!(renamed.is_file() && !file.exists());
        assert_eq!(rename(&renamed, "B.txt").unwrap(), path.join("B.txt"));
    }

    #[::core::prelude::v1::test]
    fn a_change_of_case_never_replaces_another_file() {
        let dir = tempfile::tempdir().unwrap();
        let lower = dir.path().join("a.txt");
        let upper = dir.path().join("A.txt");
        std::fs::write(&lower, "lower").unwrap();
        std::fs::write(&upper, "upper").unwrap();
        if std::fs::read_to_string(&lower).unwrap() != "lower" {
            // The file system ignores case: both names are one file.
            return;
        }
        let err = rename(&lower, "A.txt").unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(std::fs::read_to_string(&lower).unwrap(), "lower");
        assert_eq!(std::fs::read_to_string(&upper).unwrap(), "upper");
    }
}
