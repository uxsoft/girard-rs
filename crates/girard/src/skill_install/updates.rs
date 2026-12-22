//! Watching upstream for newer versions of installed marketplace skills: a
//! check a minute after start and then daily, or when the Marketplace tab
//! asks. Each new version is announced once, with a desktop notification
//! when notifications are on, and counted on Settings → Marketplace.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use gpui_kit::*;

use super::{Release, installed, is_newer, latest};
use crate::marketplace::{self, SkillEntry};
use crate::skills;

/// How long after start the first check waits.
const FIRST: Duration = Duration::from_secs(60);
/// How often installed skills are checked after that.
const EVERY: Duration = Duration::from_secs(24 * 60 * 60);
/// How recent a check spares the Marketplace tab another.
const STALE: Duration = Duration::from_secs(10 * 60);
/// Notifications about marketplace skills carry this before the entry id.
pub const NOTIFICATION_TAG: &str = "marketplace-skill:";

pub struct SkillUpdates {
    /// The marketplace's skill entries, as last read.
    entries: Vec<SkillEntry>,
    /// Newer versions upstream, by entry id.
    available: BTreeMap<String, Release>,
    checking: bool,
    last_check: Option<Instant>,
    _timer: Option<Task<()>>,
}

impl SkillUpdates {
    fn new(cx: &mut Context<Self>) -> Self {
        let timer = cx.spawn(async move |this, cx| {
            let mut wait = FIRST;
            loop {
                cx.background_executor().timer(wait).await;
                wait = EVERY;
                if this.update(cx, |this, cx| this.check(false, cx)).is_err() {
                    break;
                }
            }
        });
        Self {
            entries: Vec::new(),
            available: BTreeMap::new(),
            checking: false,
            last_check: None,
            _timer: Some(timer),
        }
    }

    /// The newer version of entry `id` upstream, if there is one.
    pub fn available(&self, id: &str) -> Option<&Release> {
        self.available.get(id)
    }

    pub fn count(&self) -> usize {
        self.available.len()
    }

    pub fn checking(&self) -> bool {
        self.checking
    }

    #[cfg(test)]
    pub(crate) fn preview_available(&mut self, id: &str, release: Release, cx: &mut Context<Self>) {
        self.available.insert(id.to_string(), release);
        cx.notify();
    }

    /// Entry `id` was updated or removed.
    pub fn clear(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.available.remove(id).is_some() {
            cx.notify();
        }
    }

    /// Checks unless a check ran in the last few minutes.
    pub fn check_if_stale(&mut self, cx: &mut Context<Self>) {
        if self.last_check.is_none_or(|at| at.elapsed() >= STALE) {
            self.check(false, cx);
        }
    }

    /// Looks upstream for newer versions of the installed skills, updating
    /// the marketplace first (`force`: even if it was just synced).
    pub fn check(&mut self, force: bool, cx: &mut Context<Self>) {
        if self.checking {
            return;
        }
        self.checking = true;
        self.last_check = Some(Instant::now());
        cx.notify();
        // Resolved here: tests keep their data directory per thread.
        let dir = marketplace::dir();
        cx.spawn(async move |this, cx| {
            let (entries, found) = cx
                .background_executor()
                .spawn(async move {
                    if let Err(error) = marketplace::sync(&dir, force) {
                        tracing::warn!("Cannot update the marketplace: {error:#}");
                    }
                    let entries = marketplace::load_skills(&dir);
                    let found = newer_versions(&entries);
                    (entries, found)
                })
                .await;
            this.update(cx, |this, cx| this.finish(entries, found, cx))
                .ok();
        })
        .detach();
    }

    fn finish(
        &mut self,
        entries: Vec<SkillEntry>,
        found: BTreeMap<String, Release>,
        cx: &mut Context<Self>,
    ) {
        self.checking = false;
        self.entries = entries;
        self.available = found;
        self.announce(cx);
        cx.notify();
    }

    /// Announces each version not announced before, once.
    fn announce(&self, cx: &mut Context<Self>) {
        let mut saved = skills::saved();
        let news = to_announce(&self.available, &saved.notified);
        if news.is_empty() {
            return;
        }
        let notify = crate::notifications::preference(cx).enabled;
        for (id, version) in news {
            if notify && let Some(entry) = self.entries.iter().find(|e| e.id == id) {
                cx.show_system_notification(SystemNotification {
                    tag: format!("{NOTIFICATION_TAG}{id}").into(),
                    title: format!("{} {version} is available", entry.name).into(),
                    body: "Update it in Settings → Marketplace → Skills.".into(),
                    actions: Vec::new(),
                });
            }
            // Announced, or kept quiet by the user's choice: either way not again.
            saved.notified.insert(id, version);
        }
        if let Err(error) = skills::write_saved(&saved) {
            tracing::warn!("Cannot record announced skill updates: {error:#}");
        }
    }
}

/// The installed `entries` with a newer version upstream. Blocks on the
/// network; an entry that can't be checked is skipped.
fn newer_versions(entries: &[SkillEntry]) -> BTreeMap<String, Release> {
    entries
        .iter()
        .filter_map(|entry| {
            let have = installed(&entry.id)?;
            let release = latest(entry)
                .inspect_err(|e| tracing::warn!("Cannot check {} for updates: {e:#}", entry.id))
                .ok()?;
            is_newer(&entry.track, &release, &have).then(|| (entry.id.clone(), release))
        })
        .collect()
}

/// The versions in `available` that `notified` doesn't have yet.
fn to_announce(
    available: &BTreeMap<String, Release>,
    notified: &BTreeMap<String, String>,
) -> Vec<(String, String)> {
    available
        .iter()
        .filter(|(id, release)| notified.get(*id) != Some(&release.version))
        .map(|(id, release)| (id.clone(), release.version.clone()))
        .collect()
}

pub fn init(cx: &mut App) {
    let hub = cx.new(SkillUpdates::new);
    crate::hub::set(cx, hub);
}

/// The shared watcher; created on first use when [`init`] wasn't called (tests).
pub fn updates(cx: &mut App) -> Entity<SkillUpdates> {
    crate::hub::get_or_init(cx, |cx| cx.new(SkillUpdates::new))
}

#[cfg(test)]
mod tests {
    // Not `super::*`: it brings in gpui's `test` macro, which shadows the built-in one.
    use super::{BTreeMap, Release, to_announce};

    fn release(version: &str) -> Release {
        Release {
            version: version.into(),
            git_ref: version.into(),
            commit: "abc".into(),
        }
    }

    #[test]
    fn each_version_is_announced_once() {
        let available = BTreeMap::from([
            ("archify".to_string(), release("v3.5.0")),
            ("other".to_string(), release("v1.1.0")),
        ]);
        let notified = BTreeMap::from([
            ("archify".to_string(), "v3.4.0".to_string()),
            ("other".to_string(), "v1.1.0".to_string()),
        ]);
        assert_eq!(
            to_announce(&available, &notified),
            [("archify".to_string(), "v3.5.0".to_string())]
        );
        let notified = BTreeMap::from([("archify".to_string(), "v3.5.0".to_string())]);
        assert_eq!(
            to_announce(&available, &notified),
            [("other".to_string(), "v1.1.0".to_string())],
            "an entry never announced is"
        );
    }
}
