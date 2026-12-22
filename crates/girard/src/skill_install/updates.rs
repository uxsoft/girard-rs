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
                // Nothing installed, nothing to look for: the marketplace
                // isn't fetched for people who never use it.
                let any = cx
                    .background_executor()
                    .spawn(async { !crate::skills::saved().marketplace.is_empty() })
                    .await;
                let checked = this.update(cx, |this, cx| {
                    if any {
                        this.check(false, cx)
                    }
                });
                if checked.is_err() {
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
        // An install or update may have finished while the check ran, from
        // the record it read before: only what is newer than now counts.
        let installs = skills::saved().marketplace;
        self.available = still_newer(found, &entries, &installs);
        self.entries = entries;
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

/// The releases in `found` still newer than what `installs` has now.
fn still_newer(
    found: BTreeMap<String, Release>,
    entries: &[SkillEntry],
    installs: &BTreeMap<String, crate::skills::MarketInstall>,
) -> BTreeMap<String, Release> {
    found
        .into_iter()
        .filter(|(id, release)| {
            let entry = entries.iter().find(|e| &e.id == id);
            match (entry, installs.get(id)) {
                (Some(entry), Some(have)) => is_newer(&entry.track, release, have),
                _ => false,
            }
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
    use super::{BTreeMap, Release, still_newer, to_announce};
    use crate::marketplace::{SkillEntry, SkillPart, Track};
    use crate::skills::MarketInstall;

    fn release(version: &str) -> Release {
        Release {
            version: version.into(),
            git_ref: version.into(),
            commit: "abc".into(),
        }
    }

    #[test]
    fn an_update_installed_during_a_check_is_not_offered_again() {
        let entry = |id: &str| SkillEntry {
            id: id.into(),
            name: id.into(),
            description: String::new(),
            homepage: String::new(),
            source: "https://x.test/r.git".into(),
            track: Track::Releases,
            skills: vec![SkillPart {
                path: id.into(),
                name: id.into(),
            }],
            requires: Vec::new(),
            notes_url: None,
            icon: None,
        };
        let have = |version: &str| MarketInstall {
            source: String::new(),
            skills: Vec::new(),
            version: version.into(),
            commit: String::new(),
        };
        let found = BTreeMap::from([
            ("updated".to_string(), release("v3.5.0")),
            ("behind".to_string(), release("v2.0.0")),
            ("removed".to_string(), release("v1.0.0")),
        ]);
        // `updated` got v3.5.0 while the check ran; `removed` went.
        let installs = BTreeMap::from([
            ("updated".to_string(), have("v3.5.0")),
            ("behind".to_string(), have("v1.0.0")),
        ]);
        let entries = [entry("updated"), entry("behind"), entry("removed")];
        let left = still_newer(found, &entries, &installs);
        assert_eq!(left.keys().collect::<Vec<_>>(), ["behind"]);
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
