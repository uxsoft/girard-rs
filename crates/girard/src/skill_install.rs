//! Agent Skills from the marketplace: copied from a Git repository into the
//! global skills folder at a release tag (or a branch head), recorded in
//! `skills.json` so Girard can tell when upstream publishes something newer,
//! and kept out of the skills folder's sync through its `.git/info/exclude`,
//! so each computer installs them itself.

use std::cmp::Ordering;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, bail, ensure};

use crate::git::{git, git_stdout};
use crate::marketplace::{SkillEntry, Track};
use crate::skills::{self, MarketInstall};
use crate::store;

mod updates;

pub use updates::{NOTIFICATION_TAG, SkillUpdates, init, updates};

/// A version of a skill entry upstream.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Release {
    /// What users see: the tag, or for a branch the short commit.
    pub version: String,
    /// What to check out: the tag or branch; empty for the remote's HEAD.
    pub git_ref: String,
    /// The object the ref points at.
    pub commit: String,
}

/// A release tag's numbers: `v1.2.3`, `1.2` or `4`. Pre-releases
/// (`1.0.0-rc.1`) and other tags are `None`.
fn parse_version(tag: &str) -> Option<[u64; 3]> {
    let bare = tag.strip_prefix(['v', 'V']).unwrap_or(tag);
    let parts: Vec<&str> = bare.split('.').collect();
    if parts.is_empty() || parts.len() > 3 {
        return None;
    }
    let mut version = [0; 3];
    for (slot, part) in version.iter_mut().zip(&parts) {
        if part.is_empty() || !part.chars().all(|c| c.is_ascii_digit()) {
            return None;
        }
        *slot = part.parse().ok()?;
    }
    Some(version)
}

/// The highest release in `git ls-remote --tags --refs` output: its tag and object.
fn highest_release(ls_remote: &str) -> Option<(String, String)> {
    ls_remote
        .lines()
        .filter_map(|line| {
            let (object, name) = line.split_once('\t')?;
            let tag = name.trim().strip_prefix("refs/tags/")?;
            Some((
                parse_version(tag)?,
                tag.to_string(),
                object.trim().to_string(),
            ))
        })
        .max_by(|a, b| a.0.cmp(&b.0).then_with(|| b.1.len().cmp(&a.1.len())))
        .map(|(_, tag, object)| (tag, object))
}

/// Where Git commands that need no repository run.
fn scratch() -> Result<PathBuf> {
    let dir = store::data_dir();
    std::fs::create_dir_all(&dir).context("Creating the data folder")?;
    Ok(dir)
}

/// The version `entry` follows upstream now. Blocks on the network.
pub fn latest(entry: &SkillEntry) -> Result<Release> {
    let here = scratch()?;
    match &entry.track {
        Track::Releases => {
            let out = git_stdout(
                &here,
                &["ls-remote", "--tags", "--refs", "--", &entry.source],
            )
            .with_context(|| format!("Reading {}'s releases", entry.name))?;
            let (tag, commit) = highest_release(&String::from_utf8_lossy(&out))
                .with_context(|| format!("{} has no release tags yet", entry.source))?;
            Ok(Release {
                version: tag.clone(),
                git_ref: tag,
                commit,
            })
        }
        Track::Branch(branch) => {
            let wanted = branch
                .as_ref()
                .map(|b| format!("refs/heads/{b}"))
                .unwrap_or_else(|| "HEAD".into());
            let out = git_stdout(&here, &["ls-remote", "--", &entry.source, &wanted])
                .with_context(|| format!("Reading {}'s latest commit", entry.name))?;
            let commit = String::from_utf8_lossy(&out)
                .lines()
                .find_map(|line| {
                    let (object, name) = line.split_once('\t')?;
                    (name.trim() == wanted).then(|| object.trim().to_string())
                })
                .with_context(|| format!("{} has no {wanted}", entry.source))?;
            Ok(Release {
                version: commit.chars().take(7).collect(),
                git_ref: branch.clone().unwrap_or_default(),
                commit,
            })
        }
    }
}

/// Whether `release` is newer than what `installed` has. A release whose
/// tag went away upstream is no reason to go back.
pub fn is_newer(track: &Track, release: &Release, installed: &MarketInstall) -> bool {
    match track {
        Track::Releases => match (
            parse_version(&release.version),
            parse_version(&installed.version),
        ) {
            (Some(new), Some(old)) => new.cmp(&old) == Ordering::Greater,
            _ => release.version != installed.version,
        },
        Track::Branch(_) => release.commit != installed.commit,
    }
}

/// What `id` installed, if anything.
pub fn installed(id: &str) -> Option<MarketInstall> {
    skills::saved().marketplace.get(id).cloned()
}

/// Copies `entry`'s skills at `release` into the global skills folder,
/// replacing an earlier install of the entry. Blocks on Git.
pub fn install(entry: &SkillEntry, release: &Release) -> Result<MarketInstall> {
    let skills_dir = skills::dir();
    let prior = installed(&entry.id);
    let ours = |name: &str| {
        prior
            .as_ref()
            .is_some_and(|p| p.skills.iter().any(|s| s == name))
    };
    for part in &entry.skills {
        if skills_dir.join(&part.name).exists() && !ours(&part.name) {
            bail!(
                "A skill named {} already exists. Rename or delete it under Settings → Skills, then add {} again.",
                part.name,
                entry.name
            );
        }
    }
    let names: Vec<String> = entry.skills.iter().map(|p| p.name.clone()).collect();
    // Left out of the skills sync before they land, so no sync picks them up.
    write_exclude_with(&skills_dir, &names)?;
    let here = scratch()?;
    let staging = here.join("skill-install");
    std::fs::create_dir_all(&staging).context("Creating the install folder")?;
    let work = staging.join(uuid::Uuid::new_v4().to_string());
    let result = fetch_and_place(entry, release, &here, &work, &skills_dir);
    let _ = std::fs::remove_dir_all(&work);
    let commit = match result {
        Ok(commit) => commit,
        Err(error) => {
            let _ = write_exclude(&skills_dir);
            return Err(error);
        }
    };
    // Skills an earlier version had and this one doesn't go.
    if let Some(prior) = &prior {
        for gone in prior.skills.iter().filter(|s| !names.contains(s)) {
            let folder = skills::safe_file(&skills_dir, gone)?;
            if folder.exists() {
                std::fs::remove_dir_all(&folder)
                    .with_context(|| format!("Removing skill {gone}"))?;
            }
        }
    }
    // A branch may have moved since `latest`: what was checked out counts.
    let version = match entry.track {
        Track::Releases => release.version.clone(),
        Track::Branch(_) => commit.chars().take(7).collect(),
    };
    let record = MarketInstall {
        source: entry.source.clone(),
        skills: names,
        version,
        commit,
    };
    let mut saved = skills::saved();
    saved.marketplace.insert(entry.id.clone(), record.clone());
    // Installing a version counts as having heard of it.
    saved
        .notified
        .insert(entry.id.clone(), record.version.clone());
    skills::write_saved(&saved)?;
    write_exclude(&skills_dir)?;
    Ok(record)
}

/// Clones `release` of `entry` sparsely into `work`, then moves each skill
/// folder into `skills_dir`, staging the copies under `work` first; returns
/// the commit checked out. All the folders are placed, or none: a failure
/// puts back what was there before.
fn fetch_and_place(
    entry: &SkillEntry,
    release: &Release,
    here: &Path,
    work: &Path,
    skills_dir: &Path,
) -> Result<String> {
    let checkout = work.join("checkout");
    let checkout_arg = checkout.to_string_lossy().into_owned();
    let mut args = vec![
        "clone",
        "--quiet",
        "--depth",
        "1",
        "--filter=blob:none",
        "--no-checkout",
    ];
    if !release.git_ref.is_empty() {
        args.extend(["--branch", release.git_ref.as_str()]);
    }
    // `--`: the source is never read as an option.
    args.extend(["--", entry.source.as_str(), checkout_arg.as_str()]);
    git(here, &args).with_context(|| format!("Downloading {}", entry.name))?;
    let patterns: Vec<String> = entry
        .skills
        .iter()
        .map(|p| format!("/{}/", p.path))
        .collect();
    let mut sparse = vec!["sparse-checkout", "set", "--no-cone"];
    sparse.extend(patterns.iter().map(String::as_str));
    git(&checkout, &sparse)?;
    git(&checkout, &["checkout", "--quiet", "HEAD"])?;
    let commit = String::from_utf8_lossy(&git_stdout(&checkout, &["rev-parse", "HEAD"])?)
        .trim()
        .to_string();

    let staged = work.join("staged");
    for part in &entry.skills {
        let from = checkout.join(&part.path);
        let skill_md = std::fs::symlink_metadata(from.join("SKILL.md"));
        ensure!(
            skill_md.is_ok_and(|m| m.is_file()),
            "{} has no {}/SKILL.md at {}",
            entry.source,
            part.path,
            release.version
        );
        copy_tree(&from, &staged.join(&part.name))?;
    }
    std::fs::create_dir_all(skills_dir).context("Creating the skills folder")?;
    // Each folder placed, with where its earlier version waits until all are.
    let mut placed: Vec<(PathBuf, Option<PathBuf>)> = Vec::new();
    for part in &entry.skills {
        let step = (|| -> Result<()> {
            let target = skills::safe_file(skills_dir, &part.name)?;
            let old = work.join(format!("old-{}", part.name));
            let backup = if target.exists() {
                std::fs::rename(&target, &old)
                    .with_context(|| format!("Replacing skill {}", part.name))?;
                Some(old)
            } else {
                None
            };
            placed.push((target.clone(), backup));
            move_dir(&staged.join(&part.name), &target)
                .with_context(|| format!("Installing skill {}", part.name))
        })();
        if let Err(error) = step {
            restore(&placed);
            return Err(error);
        }
    }
    Ok(commit)
}

/// Undoes placing `placed`, latest first: each folder goes, and the
/// earlier version, if there was one, comes back.
fn restore(placed: &[(PathBuf, Option<PathBuf>)]) {
    for (target, backup) in placed.iter().rev() {
        if target.exists()
            && let Err(error) = std::fs::remove_dir_all(target)
        {
            tracing::warn!("Cannot remove {}: {error}", target.display());
        }
        if let Some(backup) = backup
            && let Err(error) = std::fs::rename(backup, target)
        {
            tracing::warn!("Cannot put back {}: {error}", target.display());
        }
    }
}

/// Renames `from` to `to`, copying when they are on different file systems.
fn move_dir(from: &Path, to: &Path) -> Result<()> {
    if std::fs::rename(from, to).is_ok() {
        return Ok(());
    }
    copy_tree(from, to).inspect_err(|_| {
        let _ = std::fs::remove_dir_all(to);
    })
}

/// Copies the folder `from` to `to`, leaving out symlinks and `.git`.
fn copy_tree(from: &Path, to: &Path) -> Result<()> {
    std::fs::create_dir_all(to).with_context(|| format!("Creating {}", to.display()))?;
    for entry in std::fs::read_dir(from).with_context(|| format!("Reading {}", from.display()))? {
        let entry = entry?;
        let name = entry.file_name();
        if name == ".git" {
            continue;
        }
        let kind = entry.file_type()?;
        let target = to.join(&name);
        if kind.is_dir() {
            copy_tree(&entry.path(), &target)?;
        } else if kind.is_file() {
            std::fs::copy(entry.path(), &target)
                .with_context(|| format!("Copying {}", entry.path().display()))?;
        }
    }
    Ok(())
}

/// Removes what marketplace entry `id` installed.
pub fn remove(id: &str) -> Result<()> {
    let skills_dir = skills::dir();
    let mut saved = skills::saved();
    let Some(record) = saved.marketplace.remove(id) else {
        return Ok(());
    };
    for name in &record.skills {
        let folder = skills::safe_file(&skills_dir, name)?;
        if folder.exists() {
            std::fs::remove_dir_all(&folder).with_context(|| format!("Removing skill {name}"))?;
        }
    }
    saved.notified.remove(id);
    skills::write_saved(&saved)?;
    write_exclude(&skills_dir)
}

/// Records that marketplace skill `old` is now named `new`, and keeps it out
/// of the skills sync under that name. Called before the folder moves, so no
/// sync sees it unlisted; called again with the names swapped to undo.
pub fn rename_skill(old: &str, new: &str) -> Result<()> {
    let mut saved = skills::saved();
    let mut changed = false;
    for record in saved.marketplace.values_mut() {
        for skill in record.skills.iter_mut().filter(|s| *s == old) {
            *skill = new.to_string();
            changed = true;
        }
    }
    if !changed {
        return Ok(());
    }
    skills::write_saved(&saved)?;
    write_exclude(&skills::dir())
}

/// Forgets that skill `name` came from the marketplace, after it was deleted.
pub fn forget_skill(name: &str) -> Result<()> {
    let mut saved = skills::saved();
    let before = saved.marketplace.clone();
    for record in saved.marketplace.values_mut() {
        record.skills.retain(|s| s != name);
    }
    saved.marketplace.retain(|_, r| !r.skills.is_empty());
    if saved.marketplace == before {
        return Ok(());
    }
    let dropped: Vec<String> = before
        .keys()
        .filter(|id| !saved.marketplace.contains_key(*id))
        .cloned()
        .collect();
    for id in dropped {
        saved.notified.remove(&id);
    }
    skills::write_saved(&saved)?;
    write_exclude(&skills::dir())
}

const EXCLUDE_START: &str = "# Girard marketplace skills: installed per computer, not synced";
const EXCLUDE_END: &str = "# End of Girard marketplace skills";

/// Lists the marketplace skills in the skills repository's own
/// `.git/info/exclude`, which isn't synced, so `git add --all` leaves them
/// out. Does nothing when the skills folder isn't a repository.
pub fn write_exclude(skills_dir: &Path) -> Result<()> {
    write_exclude_with(skills_dir, &[])
}

/// [`write_exclude`], also listing `extra` skills about to be installed.
fn write_exclude_with(skills_dir: &Path, extra: &[String]) -> Result<()> {
    if !skills::is_repo(skills_dir) {
        return Ok(());
    }
    let mut names: Vec<String> = skills::saved()
        .marketplace
        .into_values()
        .flat_map(|r| r.skills)
        .chain(extra.iter().cloned())
        .collect();
    names.sort();
    names.dedup();
    let path = skills_dir.join(".git").join("info").join("exclude");
    let current = std::fs::read_to_string(&path).unwrap_or_default();
    let updated = with_block(&current, &names);
    if updated != current {
        std::fs::create_dir_all(path.parent().context("exclude folder")?)?;
        store::write_atomic(&path, updated.as_bytes())?;
    }
    Ok(())
}

/// `text` with the managed block listing `names`, and without it when
/// there are none; lines outside the block are kept.
fn with_block(text: &str, names: &[String]) -> String {
    let mut kept = Vec::new();
    let mut inside = false;
    for line in text.lines() {
        if line == EXCLUDE_START {
            inside = true;
        } else if line == EXCLUDE_END {
            inside = false;
        } else if !inside {
            kept.push(line.to_string());
        }
    }
    while kept.last().is_some_and(|l| l.trim().is_empty()) {
        kept.pop();
    }
    if !names.is_empty() {
        if !kept.is_empty() {
            kept.push(String::new());
        }
        kept.push(EXCLUDE_START.to_string());
        kept.extend(names.iter().map(|n| format!("/{n}/")));
        kept.push(EXCLUDE_END.to_string());
    }
    if kept.is_empty() {
        String::new()
    } else {
        kept.join("\n") + "\n"
    }
}

#[cfg(test)]
mod tests;
