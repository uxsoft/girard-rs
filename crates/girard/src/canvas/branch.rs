//! The commits of the branch a Diff tab shows, and which of its changes are
//! picked.

use std::path::{Path, PathBuf};

use super::diff::{self, Changes, EMPTY_TREE, Scope};
use crate::git::git_stdout;
use crate::store::ProjectRecord;

/// Commits listed of a branch, and of a checkout without a target.
const MAX_COMMITS: usize = 100;
const RECENT_COMMITS: usize = 20;

/// What a ticket's branch merges into, as its Diff tab looks it up.
#[derive(Clone)]
pub struct Target {
    pub project: ProjectRecord,
    /// The ticket's own target branch, over the project's.
    pub branch: Option<String>,
    /// The commit the ticket started from, when the target can't be found.
    pub base: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Commit {
    pub hash: String,
    pub subject: String,
}

/// A checkout's commits, newest first.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Trail {
    /// The branch they merge into and the commit they forked from it at.
    pub base: Option<(String, String)>,
    pub commits: Vec<Commit>,
    /// What it was read for: both sides' commits.
    heads: (String, String),
}

/// A step of the trail.
#[derive(Clone, Debug, PartialEq)]
pub enum Step {
    Uncommitted,
    Commit(String),
}

/// The picked changes.
#[derive(Clone, Debug, PartialEq)]
pub enum Picked {
    /// From `oldest` to `newest`, both included.
    Steps { newest: Step, oldest: Step },
    /// Everything since the branch forked, uncommitted edits included.
    Branch,
}

impl Picked {
    pub const UNCOMMITTED: Self = Self::Steps {
        newest: Step::Uncommitted,
        oldest: Step::Uncommitted,
    };
}

impl Trail {
    /// Where `step` is: 0 for uncommitted work, then the commits.
    fn index(&self, step: &Step) -> Option<usize> {
        match step {
            Step::Uncommitted => Some(0),
            Step::Commit(hash) => self
                .commits
                .iter()
                .position(|c| c.hash == *hash)
                .map(|ix| ix + 1),
        }
    }

    fn step(&self, ix: usize) -> Option<Step> {
        match ix {
            0 => Some(Step::Uncommitted),
            _ => Some(Step::Commit(self.commits.get(ix - 1)?.hash.clone())),
        }
    }

    /// The picked steps, as indexes; `None` when one is gone.
    pub fn range(&self, picked: &Picked) -> Option<std::ops::RangeInclusive<usize>> {
        match picked {
            Picked::Steps { newest, oldest } => Some(self.index(newest)?..=self.index(oldest)?),
            Picked::Branch => self.base.as_ref().map(|_| 0..=self.commits.len()),
        }
    }

    /// Step `ix` alone, or with everything between it and `anchor`.
    pub fn pick(&self, ix: usize, anchor: Option<usize>) -> Option<Picked> {
        let anchor = anchor.filter(|a| *a <= self.commits.len()).unwrap_or(ix);
        Some(Picked::Steps {
            newest: self.step(ix.min(anchor))?,
            oldest: self.step(ix.max(anchor))?,
        })
    }

    /// What to compare for `picked`.
    fn scope(&self, root: &Path, picked: &Picked) -> Option<Scope> {
        let (newest, oldest) = match picked {
            Picked::Branch => {
                return Some(Scope {
                    from: Some(self.base.as_ref()?.1.clone()),
                    to: None,
                });
            }
            Picked::Steps { newest, oldest } => (newest, oldest),
        };
        let from = match oldest {
            Step::Uncommitted => None,
            Step::Commit(hash) => {
                let parent = format!("{hash}^");
                let parent = git_stdout(root, &["rev-parse", "--verify", "-q", &parent]);
                Some(match parent {
                    Ok(out) => line(&out),
                    // The repository's first commit.
                    Err(_) => EMPTY_TREE.to_string(),
                })
            }
        };
        let to = match newest {
            Step::Uncommitted => None,
            Step::Commit(hash) => Some(hash.clone()),
        };
        Some(Scope { from, to })
    }
}

fn line(out: &[u8]) -> String {
    String::from_utf8_lossy(out).trim().to_string()
}

/// The commit `reference` names in the checkout at `root`.
fn commit(root: &Path, reference: &str) -> Option<String> {
    let reference = format!("{reference}^{{commit}}");
    git_stdout(root, &["rev-parse", "--verify", "-q", &reference])
        .ok()
        .map(|out| line(&out))
}

/// The commit `target` is at, as last fetched, and what it's called.
fn find_target(root: &Path, target: &Target) -> Option<(String, String)> {
    let local = crate::kanban::local(&target.project);
    let named = crate::kanban::target_reference(&target.project, local, &target.branch).ok();
    match named.and_then(|(reference, name)| Some((commit(root, &reference)?, name))) {
        Some(found) => Some(found),
        None => Some((target.base.clone()?, "start".to_string())),
    }
}

/// Where the branch checked out at `root` forked from `target`. Blocks on git.
pub fn fork(root: &Path, target: &Target) -> Option<String> {
    let (commit, _) = find_target(root, target)?;
    let fork = git_stdout(root, &["merge-base", &commit, "HEAD"]).ok()?;
    Some(line(&fork))
}

/// Reads `root`'s commits, or keeps `previous` when neither side moved.
/// Nothing is fetched. Blocks on git.
fn trail(root: &Path, target: Option<&Target>, previous: Option<&Trail>) -> Trail {
    let Some(head) = commit(root, "HEAD") else {
        return Trail::default();
    };
    let found = target.and_then(|target| find_target(root, target));
    let heads = (
        head,
        found.as_ref().map(|f| f.0.clone()).unwrap_or_default(),
    );
    if let Some(previous) = previous
        && previous.heads == heads
    {
        return previous.clone();
    }
    let base = found.and_then(|(commit, name)| {
        let fork = git_stdout(root, &["merge-base", &commit, &heads.0]).ok()?;
        Some((name, line(&fork)))
    });
    let (range, count) = match &base {
        Some((_, fork)) => (format!("{fork}..{}", heads.0), MAX_COMMITS),
        None => (heads.0.clone(), RECENT_COMMITS),
    };
    let count = count.to_string();
    let log = git_stdout(
        root,
        &[
            "log",
            "--first-parent",
            "--format=%H%x00%s",
            "-n",
            &count,
            &range,
            "--",
        ],
    );
    let commits = log
        .map(|out| {
            String::from_utf8_lossy(&out)
                .lines()
                .filter_map(|line| line.split_once('\0'))
                .map(|(hash, subject)| Commit {
                    hash: hash.to_string(),
                    subject: subject.to_string(),
                })
                .collect()
        })
        .unwrap_or_default();
    Trail {
        base,
        commits,
        heads,
    }
}

/// A load's result.
pub struct Loaded {
    pub trail: Trail,
    pub picked: Picked,
    pub changes: Changes,
}

/// What a load needs of the last one.
#[derive(Clone)]
pub struct Load {
    pub dir: PathBuf,
    pub root: Option<PathBuf>,
    pub target: Option<Target>,
    pub trail: Option<Trail>,
    /// The picked changes; `None` before the first load chose.
    pub picked: Option<Picked>,
}

/// Reads the picked changes of the checkout. Without a pick, or once a
/// rebase took one of its commits, it's the uncommitted changes, or the
/// whole branch when there are none. Blocks on git.
pub fn load(load: &Load) -> Loaded {
    let root = match diff::root(&load.dir, load.root.clone()) {
        Some(root) => root,
        None => {
            return Loaded {
                trail: Trail::default(),
                picked: Picked::UNCOMMITTED,
                changes: Changes::NotARepo,
            };
        }
    };
    let trail = trail(&root, load.target.as_ref(), load.trail.as_ref());
    let picked = load
        .picked
        .clone()
        .filter(|picked| trail.range(picked).is_some());
    if let Some(picked) = picked
        && let Some(scope) = trail.scope(&root, &picked)
    {
        let changes = diff::load_scope(root, &scope);
        return Loaded {
            trail,
            picked,
            changes,
        };
    }
    let changes = diff::load_scope(root.clone(), &Scope::default());
    let empty = matches!(&changes, Changes::Files { files, .. } if files.is_empty());
    if empty
        && !trail.commits.is_empty()
        && trail.base.is_some()
        && let Some(scope) = trail.scope(&root, &Picked::Branch)
    {
        let changes = diff::load_scope(root, &scope);
        return Loaded {
            trail,
            picked: Picked::Branch,
            changes,
        };
    }
    Loaded {
        trail,
        picked: Picked::UNCOMMITTED,
        changes,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::git;
    use std::prelude::v1::test;

    struct Repo {
        dir: tempfile::TempDir,
        load: Load,
    }

    impl Repo {
        /// `main` with one commit, and `work` checked out with two more.
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().to_path_buf();
            for args in [
                &["init", "-q", "-b", "main"][..],
                &["config", "user.email", "t@example.com"],
                &["config", "user.name", "T"],
                &["config", "commit.gpgsign", "false"],
            ] {
                git(&path, args).unwrap();
            }
            let mut project = ProjectRecord::new("Test".into(), path.clone());
            project.target_branch = Some("main".into());
            let repo = Self {
                dir,
                load: Load {
                    dir: path,
                    root: None,
                    target: Some(Target {
                        project,
                        branch: None,
                        base: None,
                    }),
                    trail: None,
                    picked: None,
                },
            };
            repo.commit("base", "base");
            repo.git(&["checkout", "-q", "-b", "work"]);
            repo.commit("one", "one");
            repo.commit("two", "two");
            repo
        }

        fn git(&self, args: &[&str]) {
            git(self.dir.path(), args).unwrap();
        }

        fn commit(&self, file: &str, subject: &str) {
            std::fs::write(self.dir.path().join(file), subject).unwrap();
            self.git(&["add", "."]);
            self.git(&["commit", "-q", "-m", subject]);
        }

        /// Loads, keeping the trail as a poll does.
        fn load(&mut self, picked: Option<Picked>) -> Loaded {
            self.load.picked = picked;
            let loaded = load(&self.load);
            self.load.trail = Some(loaded.trail.clone());
            loaded
        }
    }

    fn files(loaded: &Loaded) -> Vec<String> {
        match &loaded.changes {
            Changes::Files { files, .. } => files.iter().map(|f| f.path.clone()).collect(),
            other => panic!("{other:?}"),
        }
    }

    fn subjects(trail: &Trail) -> Vec<&str> {
        trail.commits.iter().map(|c| c.subject.as_str()).collect()
    }

    #[test]
    fn opens_on_what_there_is() {
        let mut repo = Repo::new();
        let loaded = repo.load(None);
        assert_eq!(loaded.picked, Picked::Branch);
        assert_eq!(files(&loaded), ["one", "two"]);
        assert_eq!(subjects(&loaded.trail), ["two", "one"]);
        assert_eq!(loaded.trail.base.as_ref().unwrap().0, "main");

        std::fs::write(repo.dir.path().join("new"), "x").unwrap();
        let loaded = repo.load(None);
        assert_eq!(loaded.picked, Picked::UNCOMMITTED);
        assert_eq!(files(&loaded), ["new"]);
        assert_eq!(
            files(&repo.load(Some(Picked::Branch))),
            ["new", "one", "two"]
        );
    }

    #[test]
    fn picks_commits_and_what_lies_between() {
        let mut repo = Repo::new();
        std::fs::write(repo.dir.path().join("new"), "x").unwrap();
        let trail = repo.load(None).trail;
        let mut pick = |ix, anchor| {
            let picked = trail.pick(ix, anchor);
            files(&repo.load(picked))
        };
        assert_eq!(pick(0, None), ["new"]);
        assert_eq!(pick(1, None), ["two"]);
        assert_eq!(pick(2, None), ["one"]);
        assert_eq!(pick(2, Some(1)), ["one", "two"]);
        assert_eq!(pick(1, Some(2)), ["one", "two"]);
        assert_eq!(pick(0, Some(1)), ["new", "two"]);
    }

    #[test]
    fn a_merge_brings_only_the_branch() {
        let mut repo = Repo::new();
        repo.git(&["checkout", "-q", "main"]);
        repo.commit("theirs", "theirs");
        repo.git(&["checkout", "-q", "work"]);
        repo.git(&["merge", "-q", "--no-edit", "main"]);
        let loaded = repo.load(None);
        assert_eq!(files(&loaded), ["one", "two"]);
        assert_eq!(subjects(&loaded.trail)[1..], ["two", "one"]);
    }

    #[test]
    fn without_a_target_the_last_commits_show() {
        let mut repo = Repo::new();
        repo.load.target = None;
        let loaded = repo.load(None);
        assert_eq!(loaded.trail.base, None);
        assert_eq!(loaded.picked, Picked::UNCOMMITTED);
        assert_eq!(subjects(&loaded.trail), ["two", "one", "base"]);
        // The first commit has nothing before it.
        let first = loaded.trail.pick(3, None);
        assert_eq!(files(&repo.load(first)), ["base"]);
        assert!(loaded.trail.range(&Picked::Branch).is_none());
    }

    #[test]
    fn a_rebase_that_takes_a_picked_commit_starts_over() {
        let mut repo = Repo::new();
        let trail = repo.load(None).trail;
        let picked = trail.pick(1, None);
        repo.git(&["commit", "-q", "--amend", "-m", "two again"]);
        let loaded = repo.load(picked);
        assert_eq!(loaded.picked, Picked::Branch);
        assert_eq!(subjects(&loaded.trail), ["two again", "one"]);
    }
}
