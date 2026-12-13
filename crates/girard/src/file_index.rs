//! The files below a folder, for finding one by typing part of its name:
//! what Git tracks or would, or a walk outside a repository.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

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
        Self { files, changed }
    }

    /// Reads the files below `dir`. Blocks on Git and the disk.
    fn read(dir: &Path, target: Option<&Target>) -> Self {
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

#[derive(Default)]
struct Slot {
    index: Option<Arc<FileIndex>>,
    read_at: Option<Instant>,
    reading: bool,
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
        if slot.reading || slot.read_at.is_some_and(|at| at.elapsed() < FRESH) {
            return;
        }
        slot.reading = true;
        let folder = dir.to_path_buf();
        let reading = {
            let folder = folder.clone();
            cx.background_spawn(async move { FileIndex::read(&folder, target.as_ref()) })
        };
        cx.spawn(async move |this, cx| {
            let index = reading.await;
            this.update(cx, |this, cx| {
                this.folders.insert(
                    folder,
                    Slot {
                        index: Some(Arc::new(index)),
                        read_at: Some(Instant::now()),
                        reading: false,
                    },
                );
                cx.notify();
            })
            .ok();
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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
