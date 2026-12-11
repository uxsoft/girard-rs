//! Benchmark tasks: `bench/tasks/<id>/` holds `task.toml`, the starting
//! repository (`repo/`), an optional `setup.sh` that generates large or
//! historical fixtures, the hidden `verify.sh`, and a reference
//! `solution.patch` that `validate` checks the task with.

use std::{
    path::{Path, PathBuf},
    process::Command,
};

use anyhow::{Context as _, Result, bail};
use serde::Deserialize;

#[derive(Clone, Debug, Deserialize)]
pub struct Task {
    pub id: String,
    pub category: String,
    pub timeout_s: u64,
    #[serde(default)]
    pub tags: Vec<String>,
    pub prompt: String,
    #[serde(skip)]
    pub dir: PathBuf,
}

/// Where the tasks are: `bench/tasks` in the repository.
pub fn tasks_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../bench/tasks")
}

/// The tasks in `dir`, all or those named in `only` (comma-separated ids or
/// tags).
pub fn load(dir: &Path, only: Option<&str>) -> Result<Vec<Task>> {
    let mut tasks = Vec::new();
    for entry in std::fs::read_dir(dir).with_context(|| format!("reading {}", dir.display()))? {
        let path = entry?.path();
        let toml = path.join("task.toml");
        if !toml.is_file() {
            continue;
        }
        let mut task: Task = toml::from_str(&std::fs::read_to_string(&toml)?)
            .with_context(|| format!("reading {}", toml.display()))?;
        task.dir = path;
        tasks.push(task);
    }
    tasks.sort_by(|a, b| a.id.cmp(&b.id));
    if let Some(only) = only {
        let wanted: Vec<&str> = only.split(',').map(str::trim).collect();
        tasks.retain(|t| {
            wanted
                .iter()
                .any(|w| *w == t.id || *w == t.category || t.tags.iter().any(|g| g == w))
        });
    }
    if tasks.is_empty() {
        bail!("no tasks match");
    }
    Ok(tasks)
}

fn run(cmd: &mut Command, what: &str) -> Result<String> {
    let out = cmd.output().with_context(|| format!("running {what}"))?;
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    if !out.status.success() {
        bail!("{what} failed: {}", text.trim());
    }
    Ok(text)
}

fn git(dir: &Path) -> Command {
    let mut cmd = Command::new("git");
    cmd.current_dir(dir)
        .env("GIT_AUTHOR_NAME", "bench")
        .env("GIT_AUTHOR_EMAIL", "bench@girard.test")
        .env("GIT_COMMITTER_NAME", "bench")
        .env("GIT_COMMITTER_EMAIL", "bench@girard.test");
    cmd
}

fn copy_dir(src: &Path, dest: &Path) -> Result<()> {
    std::fs::create_dir_all(dest)?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let to = dest.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_dir(&entry.path(), &to)?;
        } else {
            std::fs::copy(entry.path(), &to)?;
        }
    }
    Ok(())
}

impl Task {
    /// A fresh working copy in `work`: the repository, committed, then its
    /// setup's fixtures, committed too, so the agent's changes show in
    /// `git diff`.
    pub fn prepare(&self, work: &Path) -> Result<()> {
        copy_dir(&self.dir.join("repo"), work)?;
        run(git(work).args(["init", "-q", "."]), "git init")?;
        run(git(work).args(["add", "-A"]), "git add")?;
        run(git(work).args(["commit", "-qm", "Task"]), "git commit")?;
        let setup = self.dir.join("setup.sh");
        if setup.is_file() {
            run(
                Command::new("bash").arg(&setup).current_dir(work),
                "setup.sh",
            )?;
            run(git(work).args(["add", "-A"]), "git add")?;
            run(
                git(work).args(["commit", "-qm", "Fixtures", "--allow-empty"]),
                "git commit",
            )?;
        }
        Ok(())
    }

    /// Runs the hidden check in `work`: whether it passed, and its output.
    pub fn verify(&self, work: &Path) -> (bool, String) {
        let out = Command::new("bash")
            .arg(self.dir.join("verify.sh"))
            .current_dir(work)
            .output();
        match out {
            Ok(out) => (
                out.status.success(),
                format!(
                    "{}{}",
                    String::from_utf8_lossy(&out.stdout),
                    String::from_utf8_lossy(&out.stderr)
                ),
            ),
            Err(e) => (false, e.to_string()),
        }
    }

    /// Applies the reference solution in `work`.
    pub fn apply_solution(&self, work: &Path) -> Result<()> {
        run(
            git(work)
                .args(["apply", "--whitespace=nowarn"])
                .arg(self.dir.join("solution.patch")),
            "git apply",
        )
        .map(drop)
    }

    /// Checks the task can be told apart: its check fails as it starts and
    /// passes with the reference solution.
    pub fn validate(&self) -> Result<()> {
        let work = tempfile::tempdir()?;
        self.prepare(work.path())?;
        let (passed, out) = self.verify(work.path());
        if passed {
            bail!("{}: the check passes before any change:\n{out}", self.id);
        }
        self.apply_solution(work.path())?;
        let (passed, out) = self.verify(work.path());
        if !passed {
            bail!("{}: the check fails with the solution:\n{out}", self.id);
        }
        Ok(())
    }
}
