//! The files below a folder, for finding one by typing part of its name:
//! what Git tracks or would, or a walk outside a repository.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures::FutureExt as _;
use futures::future::Shared;
use gpui_kit::*;

use crate::canvas::branch::{Target, fork};
use crate::canvas::diff::FileStatus;
use crate::git::git_stdout;
use crate::palette::score;

/// Most files listed of a folder.
const MAX_FILES: usize = 50_000;
/// How old a list may get before a picker opening reads it again.
const FRESH: Duration = Duration::from_secs(3);

/// A folder's files, by their paths below it.
#[derive(Debug, Default)]
pub struct FileIndex {
    files: Vec<String>,
    /// Those changed on the folder's branch, or since the last commit.
    changed: Vec<(String, FileStatus)>,
    /// `files` by name, to find one by the end of its path.
    by_name: HashMap<String, Vec<u32>>,
}

/// A found file.
#[derive(Clone, Debug, PartialEq)]
pub struct Hit {
    pub path: String,
    pub status: Option<FileStatus>,
}

impl Hit {
    pub fn name(&self) -> &str {
        name_of(&self.path)
    }

    pub fn folder(&self) -> &str {
        self.path.rsplit_once('/').map_or("", |(folder, _)| folder)
    }
}

/// A file or folder in [`FileIndex::list`].
#[derive(Clone, Debug, PartialEq)]
pub struct Listed {
    pub name: String,
    pub path: String,
    pub dir: bool,
    pub status: Option<FileStatus>,
    /// Changed files in a folder.
    pub changed: u32,
}

/// The files a query finds, best first.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Hits {
    pub changed: Vec<Hit>,
    pub others: Vec<Hit>,
}

impl Hits {
    pub fn len(&self) -> usize {
        self.changed.len() + self.others.len()
    }

    /// The `ix`-th, counting the changed ones first.
    pub fn get(&self, ix: usize) -> Option<&Hit> {
        self.changed
            .get(ix)
            .or_else(|| self.others.get(ix - self.changed.len()))
    }
}

fn name_of(path: &str) -> &str {
    path.rsplit_once('/').map_or(path, |(_, name)| name)
}

impl FileIndex {
    fn new(files: Vec<String>, changed: Vec<(String, FileStatus)>) -> Self {
        let mut by_name: HashMap<String, Vec<u32>> = HashMap::new();
        for (ix, path) in files.iter().enumerate() {
            by_name
                .entry(name_of(path).to_string())
                .or_default()
                .push(ix as u32);
        }
        Self {
            files,
            changed,
            by_name,
        }
    }

    /// Reads the files below `dir`. Blocks on Git and the disk.
    pub(crate) fn read(dir: &Path, target: Option<&Target>) -> Self {
        let list = |args: &[&str]| git_stdout(dir, args).ok().map(|out| split(&out));
        let Some(mut files) = list(&["ls-files", "-co", "--exclude-standard", "-z"]) else {
            return Self::new(walk(dir), Vec::new());
        };
        let from = target
            .and_then(|target| fork(dir, target))
            .unwrap_or_else(|| "HEAD".into());
        let mut changed = list(&[
            "diff",
            "--name-status",
            "--relative",
            "--no-ext-diff",
            "-M",
            "-z",
            &from,
            "--",
        ])
        .map(statuses)
        .unwrap_or_default();
        let untracked = list(&["ls-files", "-o", "--exclude-standard", "-z"]).unwrap_or_default();
        changed.extend(
            untracked
                .into_iter()
                .filter(|path| !path.ends_with('/'))
                .map(|path| (path, FileStatus::Untracked)),
        );
        let gone: HashSet<String> = changed
            .iter()
            .filter(|(_, status)| *status == FileStatus::Deleted)
            .map(|(path, _)| path.clone())
            .collect();
        changed.retain(|(_, status)| *status != FileStatus::Deleted);
        files.retain(|path| !path.ends_with('/') && !gone.contains(path));
        files.sort();
        files.dedup();
        files.truncate(MAX_FILES);
        Self::new(files, changed)
    }

    /// The best matches for `query`, at most `limit` in each group.
    pub fn find(&self, query: &str, limit: usize) -> Hits {
        let score = |path: &str| -> Option<i32> {
            let whole = score(query, path);
            if query.contains('/') {
                return whole;
            }
            // A match in the name counts for more than one in its folders.
            let name = score(query, name_of(path)).map(|score| score + 10);
            name.max(whole)
        };
        let changed: HashSet<&str> = self.changed.iter().map(|(path, _)| path.as_str()).collect();
        let best = |files: Vec<(&str, Option<FileStatus>)>| {
            let mut found: Vec<(i32, &str, Option<FileStatus>)> = files
                .into_iter()
                .filter_map(|(path, status)| Some((score(path)?, path, status)))
                .collect();
            found.sort_by(|a, b| {
                (b.0.cmp(&a.0))
                    .then_with(|| a.1.len().cmp(&b.1.len()))
                    .then_with(|| a.1.cmp(b.1))
            });
            found
                .into_iter()
                .take(limit)
                .map(|(_, path, status)| Hit {
                    path: path.to_string(),
                    status,
                })
                .collect()
        };
        Hits {
            changed: best(
                self.changed
                    .iter()
                    .map(|(path, status)| (path.as_str(), Some(*status)))
                    .collect(),
            ),
            others: best(
                self.files
                    .iter()
                    .map(String::as_str)
                    .filter(|path| !changed.contains(path))
                    .map(|path| (path, None))
                    .collect(),
            ),
        }
    }

    /// Whether the file at exactly `path` is listed.
    pub fn contains(&self, path: &str) -> bool {
        self.by_name
            .get(name_of(path))
            .is_some_and(|named| named.iter().any(|ix| self.files[*ix as usize] == path))
    }

    /// What `folder` (empty for the whole) holds: folders first, then files,
    /// each by name ignoring case. Folders exist by the files in them, so
    /// one with only ignored files isn't there. `None` for no such folder.
    pub fn list(&self, folder: &str) -> Option<Vec<Listed>> {
        let below = |path: &str| -> Option<(String, bool)> {
            let rest = match folder {
                "" => path,
                _ => path.strip_prefix(folder)?.strip_prefix('/')?,
            };
            Some(match rest.split_once('/') {
                Some((dir, _)) => (dir.to_string(), true),
                None => (rest.to_string(), false),
            })
        };
        let mut found: HashMap<(String, bool), Listed> = HashMap::new();
        for path in &self.files {
            if let Some((name, dir)) = below(path) {
                found.entry((name, dir)).or_insert_with_key(|key| Listed {
                    path: match folder {
                        "" => key.0.clone(),
                        _ => format!("{folder}/{}", key.0),
                    },
                    name: key.0.clone(),
                    dir,
                    status: None,
                    changed: 0,
                });
            }
        }
        for (path, status) in &self.changed {
            if let Some(entry) = below(path).and_then(|key| found.get_mut(&key)) {
                if entry.dir {
                    entry.changed += 1;
                } else {
                    entry.status = Some(*status);
                }
            }
        }
        let mut found: Vec<Listed> = found.into_values().collect();
        found.sort_by_cached_key(|e| (!e.dir, e.name.to_lowercase(), e.name.clone()));
        (folder.is_empty() || !found.is_empty()).then_some(found)
    }

    /// The listed file `path` names, whole or by the end of its path. Of
    /// several, a changed one, or else the shortest path.
    pub fn resolve(&self, path: &str) -> Option<&str> {
        let path = path.trim_start_matches("./");
        let named = self.by_name.get(name_of(path))?;
        let suffix = format!("/{path}");
        let mut found: Vec<&str> = named
            .iter()
            .map(|ix| self.files[*ix as usize].as_str())
            .filter(|file| *file == path || file.ends_with(&suffix))
            .collect();
        found.sort_by_key(|file| {
            let changed = self.changed.iter().any(|(path, _)| path == file);
            (*file != path, !changed, file.len())
        });
        found.first().copied()
    }
}

fn split(out: &[u8]) -> Vec<String> {
    out.split(|b| *b == 0)
        .filter(|part| !part.is_empty())
        .map(|part| String::from_utf8_lossy(part).into_owned())
        .collect()
}

/// `diff --name-status -z`: a status, then its path, or both of a rename.
fn statuses(parts: Vec<String>) -> Vec<(String, FileStatus)> {
    let mut parts = parts.into_iter();
    let mut out = Vec::new();
    while let Some(status) = parts.next() {
        let status = match status.as_bytes()[0] {
            b'A' => FileStatus::Added,
            b'D' => FileStatus::Deleted,
            b'R' | b'C' => {
                parts.next();
                FileStatus::Renamed
            }
            b'U' => FileStatus::Conflicted,
            _ => FileStatus::Modified,
        };
        let Some(path) = parts.next() else { break };
        out.push((path, status));
    }
    out
}

/// The files below `dir` outside a repository.
fn walk(dir: &Path) -> Vec<String> {
    let mut files: Vec<String> = ignore::WalkBuilder::new(dir)
        .build()
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_some_and(|kind| kind.is_file()))
        .filter_map(|entry| {
            let path = entry.path().strip_prefix(dir).ok()?;
            Some(path.to_str()?.replace('\\', "/"))
        })
        .take(MAX_FILES)
        .collect();
    files.sort();
    files
}

type Reading = Shared<Task<Arc<FileIndex>>>;

#[derive(Default)]
struct Slot {
    index: Option<Arc<FileIndex>>,
    read_at: Option<Instant>,
    reading: Option<Reading>,
    /// Whether it was read knowing what the branch merges into.
    with_target: bool,
}

/// The lists read so far, by folder.
#[derive(Default)]
pub struct FileIndexes {
    folders: HashMap<PathBuf, Slot>,
}

pub fn hub(cx: &mut App) -> Entity<FileIndexes> {
    crate::hub::get_or_init(cx, |cx| cx.new(|_| FileIndexes::default()))
}

impl FileIndexes {
    pub fn get(&self, dir: &Path) -> Option<Arc<FileIndex>> {
        self.folders.get(dir)?.index.clone()
    }

    /// Reads `dir`'s files again unless they were just read; notifies once
    /// they are in. `target` is what the folder's branch merges into.
    pub fn refresh(&mut self, dir: &Path, target: Option<Target>, cx: &mut Context<Self>) {
        let slot = self.folders.entry(dir.to_path_buf()).or_default();
        let fresh = slot.read_at.is_some_and(|at| at.elapsed() < FRESH);
        if (slot.reading.is_some() || fresh) && slot.with_target >= target.is_some() {
            return;
        }
        let folder = dir.to_path_buf();
        slot.with_target = target.is_some();
        let reading = cx
            .background_spawn(async move { Arc::new(FileIndex::read(&folder, target.as_ref())) })
            .shared();
        slot.reading = Some(reading.clone());
        let folder = dir.to_path_buf();
        cx.spawn(async move |this, cx| {
            let index = reading.clone().await;
            this.update(cx, |this, cx| {
                let slot = this.folders.entry(folder).or_default();
                // A later read took over.
                if slot.reading.as_ref().is_none_or(|r| !r.ptr_eq(&reading)) {
                    return;
                }
                slot.index = Some(index);
                slot.read_at = Some(Instant::now());
                slot.reading = None;
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// `dir`'s files as they are now, or were at most [`FRESH`] ago.
    pub fn current(
        &mut self,
        dir: &Path,
        target: Option<Target>,
        cx: &mut Context<Self>,
    ) -> impl Future<Output = Option<Arc<FileIndex>>> + Send + use<> {
        self.refresh(dir, target, cx);
        let slot = self.folders.get(dir);
        let reading = slot.and_then(|slot| slot.reading.clone());
        let index = slot.and_then(|slot| slot.index.clone());
        async move {
            match reading {
                Some(reading) => Some(reading.await),
                None => index,
            }
        }
    }

    /// `dir`'s files, read now if they never were.
    pub fn load(
        &mut self,
        dir: &Path,
        cx: &mut Context<Self>,
    ) -> impl Future<Output = Option<Arc<FileIndex>>> + Send + use<> {
        let index = self.get(dir);
        if index.is_none() {
            self.refresh(dir, None, cx);
        }
        let reading = self.folders.get(dir).and_then(|slot| slot.reading.clone());
        async move {
            match (index, reading) {
                (Some(index), _) => Some(index),
                (None, Some(reading)) => Some(reading.await),
                (None, None) => None,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn lists_a_folder() {
        let index = index(
            &[
                "README.md",
                "docs/a.md",
                "docs/deep/b.md",
                "Zed/z",
                "docsx/n",
            ],
            &["docs/deep/b.md", "docs/a.md", "README.md"],
        );
        let names = |folder: &str| {
            let listed = index.list(folder)?;
            let brief = |e: Listed| (e.path, e.dir, e.status.is_some(), e.changed);
            Some(listed.into_iter().map(brief).collect::<Vec<_>>())
        };
        let row = |path: &str, dir, status, changed| (path.to_string(), dir, status, changed);
        assert_eq!(
            names("").unwrap(),
            [
                row("docs", true, false, 2),
                row("docsx", true, false, 0),
                row("Zed", true, false, 0),
                row("README.md", false, true, 0),
            ]
        );
        assert_eq!(
            names("docs").unwrap(),
            [
                row("docs/deep", true, false, 1),
                row("docs/a.md", false, true, 0),
            ]
        );
        assert_eq!(names("nope"), None);
        assert!(index.contains("docs/a.md") && !index.contains("a.md"));
    }
    use crate::git::git;
    use std::prelude::v1::test;

    fn index(files: &[&str], changed: &[&str]) -> FileIndex {
        FileIndex::new(
            files.iter().map(|f| f.to_string()).collect(),
            changed
                .iter()
                .map(|f| (f.to_string(), FileStatus::Modified))
                .collect(),
        )
    }

    fn paths(hits: &[Hit]) -> Vec<&str> {
        hits.iter().map(|hit| hit.path.as_str()).collect()
    }

    #[test]
    fn names_beat_folders_and_changed_files_lead() {
        let index = index(
            &[
                "src/session.rs",
                "src/session/events.rs",
                "src/session/queue.rs",
                "docs/a.md",
            ],
            &["src/session/queue.rs"],
        );
        let hits = index.find("sess", 10);
        assert_eq!(paths(&hits.changed), ["src/session/queue.rs"]);
        assert_eq!(
            paths(&hits.others),
            ["src/session.rs", "src/session/events.rs"]
        );
        assert_eq!(hits.get(1).unwrap().name(), "session.rs");
        assert_eq!(hits.get(1).unwrap().folder(), "src");
        assert_eq!(hits.get(3), None);
        assert_eq!(
            paths(&index.find("session/ev", 10).others),
            ["src/session/events.rs"]
        );
        assert_eq!(index.find("", 2).others.len(), 2);
        assert_eq!(index.find("zzz", 2).len(), 0);
    }

    #[test]
    fn a_path_resolves_by_its_end() {
        let index = index(
            &["a/b/mod.rs", "b/mod.rs", "src/x/mod.rs", "README.md"],
            &["src/x/mod.rs"],
        );
        assert_eq!(index.resolve("README.md"), Some("README.md"));
        assert_eq!(index.resolve("./b/mod.rs"), Some("b/mod.rs"));
        assert_eq!(index.resolve("x/mod.rs"), Some("src/x/mod.rs"));
        assert_eq!(index.resolve("mod.rs"), Some("src/x/mod.rs"), "changed");
        assert_eq!(index.resolve("d.rs"), None);
        assert_eq!(index.resolve("y/mod.rs"), None);
    }

    #[test]
    fn reads_what_git_tracks_or_would() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        for args in [
            &["init", "-q", "-b", "main"][..],
            &["config", "user.email", "t@example.com"],
            &["config", "user.name", "T"],
            &["config", "commit.gpgsign", "false"],
        ] {
            git(dir, args).unwrap();
        }
        std::fs::create_dir(dir.join("sub")).unwrap();
        for file in ["kept", "gone", "sub/edited", "old name"] {
            std::fs::write(dir.join(file), format!("{file}\n")).unwrap();
        }
        std::fs::write(dir.join(".gitignore"), "ignored\n").unwrap();
        git(dir, &["add", "."]).unwrap();
        git(dir, &["commit", "-q", "-m", "init"]).unwrap();
        std::fs::remove_file(dir.join("gone")).unwrap();
        std::fs::write(dir.join("sub/edited"), "more\n").unwrap();
        std::fs::write(dir.join("sub/new"), "").unwrap();
        std::fs::write(dir.join("ignored"), "").unwrap();
        git(dir, &["mv", "old name", "new name"]).unwrap();

        let index = FileIndex::read(dir, None);
        assert_eq!(
            index.files,
            [".gitignore", "kept", "new name", "sub/edited", "sub/new"]
        );
        let mut changed = index.changed;
        changed.sort_by(|a, b| a.0.cmp(&b.0));
        assert_eq!(
            changed,
            [
                ("new name".into(), FileStatus::Renamed),
                ("sub/edited".into(), FileStatus::Modified),
                ("sub/new".into(), FileStatus::Untracked),
            ]
        );
        // Below the root, paths are the folder's own.
        let sub = FileIndex::read(&dir.join("sub"), None);
        assert_eq!(sub.files, ["edited", "new"]);
        assert_eq!(sub.changed.len(), 2);
    }

    #[test]
    fn walks_a_folder_outside_git() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::create_dir(temp.path().join("a")).unwrap();
        std::fs::write(temp.path().join("a/b.txt"), "").unwrap();
        assert_eq!(FileIndex::read(temp.path(), None).files, ["a/b.txt"]);
    }
}
