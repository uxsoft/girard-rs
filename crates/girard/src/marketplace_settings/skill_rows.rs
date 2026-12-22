//! The Marketplace tab's skills: Agent Skills copied from a Git repository
//! into the global skills at their latest release, with the version
//! installed, a newer one when upstream published it, and Add, Update and
//! Remove.

use crate::design::px;
use std::collections::{BTreeMap, HashMap};

use super::*;
use crate::marketplace::SkillEntry;
use crate::skill_install::{self, SkillUpdates};
use crate::skills::MarketInstall;

/// Which skill entries the list shows.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum SkillFilter {
    All,
    Installed,
    Updates,
}

impl SkillFilter {
    const ALL: [SkillFilter; 3] = [Self::All, Self::Installed, Self::Updates];

    fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Installed => "Installed",
            Self::Updates => "Updates",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum SkillAction {
    Install,
    Update,
    Remove,
}

/// The action running on a skill entry, or how the last one failed.
pub(crate) struct SkillRun {
    id: String,
    action: SkillAction,
    running: bool,
    error: Option<String>,
}

/// What the skills tab knows beyond the entries.
#[derive(Default)]
pub(crate) struct SkillState {
    pub(super) entries: Vec<SkillEntry>,
    /// What each entry installed on this computer.
    installs: BTreeMap<String, MarketInstall>,
    /// Commands each entry needs that aren't on `PATH`.
    missing: HashMap<String, Vec<String>>,
    pub(super) filter: Option<SkillFilter>,
    run: Option<SkillRun>,
}

/// The commands `entry` needs that aren't on `PATH`. Looks at the file
/// system: run it off the UI thread.
fn missing_requirements(entry: &SkillEntry) -> Vec<String> {
    entry
        .requires
        .iter()
        .filter(|name| which::which(name).is_err())
        .cloned()
        .collect()
}

impl MarketplaceSettings {
    /// Shows the skills, as a skill update's notification asks.
    pub(crate) fn show_skills(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.set_kind(Kind::Skills, window, cx);
        // Straight to what needs updating, when something does.
        if updates_count(cx) > 0 {
            self.skill_state.filter = Some(SkillFilter::Updates);
        }
        cx.notify();
    }

    #[cfg(test)]
    pub(crate) fn preview_skills(
        &mut self,
        entries: Vec<SkillEntry>,
        installs: BTreeMap<String, MarketInstall>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.skill_state.entries = entries;
        self.skill_state.installs = installs;
        self.sync = SyncState::Synced;
        self.set_kind(Kind::Skills, window, cx);
    }

    /// Takes newly loaded skill entries, and reads what is installed and
    /// what each needs.
    pub(super) fn set_skills(&mut self, entries: Vec<SkillEntry>, cx: &mut Context<Self>) {
        self.skill_state.entries = entries.clone();
        self.skill_state.installs = crate::skills::saved().marketplace;
        cx.spawn(async move |this, cx| {
            let missing: HashMap<String, Vec<String>> = cx
                .background_executor()
                .spawn(async move {
                    entries
                        .iter()
                        .map(|e| (e.id.clone(), missing_requirements(e)))
                        .filter(|(_, m)| !m.is_empty())
                        .collect()
                })
                .await;
            this.update(cx, |this, cx| {
                this.skill_state.missing = missing;
                cx.notify();
            })
            .ok();
        })
        .detach();
        // Opening the tab looks upstream for updates, unless that was just done.
        if !self.skill_state.installs.is_empty() {
            skill_install::updates(cx).update(cx, |u, cx| u.check_if_stale(cx));
        }
    }

    fn skill_rows(&self, cx: &App) -> Vec<SkillEntry> {
        let query = self.search.read(cx).value().trim().to_lowercase();
        let filter = self.skill_state.filter.unwrap_or(SkillFilter::All);
        let updates = crate::hub::try_get::<SkillUpdates>(cx);
        self.skill_state
            .entries
            .iter()
            .filter(|e| {
                query.is_empty()
                    || [&e.name, &e.description, &e.id]
                        .iter()
                        .any(|text| text.to_lowercase().contains(&query))
                    || e.skills.iter().any(|s| s.name.contains(&query))
            })
            .filter(|e| match filter {
                SkillFilter::All => true,
                SkillFilter::Installed => self.skill_state.installs.contains_key(&e.id),
                SkillFilter::Updates => updates
                    .as_ref()
                    .is_some_and(|u| u.read(cx).available(&e.id).is_some()),
            })
            .cloned()
            .collect()
    }

    fn skill_busy(&self) -> bool {
        self.skill_state.run.as_ref().is_some_and(|r| r.running)
    }

    /// Installs, updates or removes skill entry `id` off the UI thread, then
    /// reloads the skills.
    fn run_skill(&mut self, id: String, action: SkillAction, cx: &mut Context<Self>) {
        let Some(entry) = self
            .skill_state
            .entries
            .iter()
            .find(|e| e.id == id)
            .cloned()
        else {
            return;
        };
        if self.skill_busy() {
            return;
        }
        self.skill_state.run = Some(SkillRun {
            id: id.clone(),
            action,
            running: true,
            error: None,
        });
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    match action {
                        SkillAction::Install | SkillAction::Update => {
                            let release = skill_install::latest(&entry)?;
                            skill_install::install(&entry, &release).map(|_| ())
                        }
                        SkillAction::Remove => skill_install::remove(&entry.id),
                    }
                })
                .await;
            this.update(cx, |this, cx| {
                this.skill_state.run = result.err().map(|err| SkillRun {
                    id: id.clone(),
                    action,
                    running: false,
                    error: Some(format!("{err:#}")),
                });
                this.skill_state.installs = crate::skills::saved().marketplace;
                skill_install::updates(cx).update(cx, |u, cx| u.clear(&id, cx));
                crate::skills::change(cx, || Ok(())).ok();
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn confirm_skill_remove(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(entry) = self.skill_state.entries.iter().find(|e| e.id == id) else {
            return;
        };
        let names = self
            .skill_state
            .installs
            .get(&id)
            .map(|i| i.skills.clone())
            .unwrap_or_default();
        let this = cx.entity().downgrade();
        crate::confirm::Confirm::new(format!("Remove “{}”?", entry.name), "Remove")
            .item(
                Lucide::BookOpen,
                format!(
                    "Deletes the {} {} from your global skills.",
                    if names.len() == 1 { "skill" } else { "skills" },
                    crate::text::join_and(&names.iter().map(String::as_str).collect::<Vec<_>>())
                ),
            )
            .open(window, cx, move |_, cx| {
                this.update(cx, |this, cx| {
                    this.run_skill(id.clone(), SkillAction::Remove, cx)
                })
                .ok();
                true
            });
    }

    // MARK: Rendering

    pub(super) fn render_skills(
        &self,
        query: &str,
        syncing: bool,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let state = &self.skill_state;
        let updates = crate::hub::try_get::<SkillUpdates>(cx);
        let has_update = |id: &str| {
            updates
                .as_ref()
                .is_some_and(|u| u.read(cx).available(id).is_some())
        };
        let current = state.filter.unwrap_or(SkillFilter::All);
        let chips = h_flex()
            .gap_1()
            .flex_wrap()
            .children(SkillFilter::ALL.into_iter().map(|filter| {
                let count = state
                    .entries
                    .iter()
                    .filter(|e| match filter {
                        SkillFilter::All => true,
                        SkillFilter::Installed => state.installs.contains_key(&e.id),
                        SkillFilter::Updates => has_update(&e.id),
                    })
                    .count();
                chip(
                    SharedString::from(format!("skill-filter-{}", filter.label())),
                    filter.label(),
                    count,
                    current == filter,
                    theme,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.skill_state.filter = Some(filter);
                    cx.notify();
                }))
            }));
        let rows = self.skill_rows(cx);
        let mut list = v_flex().gap_3().child(chips);
        if state.entries.is_empty() && syncing {
            list = list.child(
                h_flex()
                    .gap_1p5()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child(Spinner::new().xsmall())
                    .child("Loading the marketplace…"),
            );
        } else if rows.is_empty() {
            let empty = if state.entries.is_empty() {
                "No skills in the marketplace yet.".to_string()
            } else if !query.is_empty() {
                format!("No skills match “{query}”.")
            } else {
                match current {
                    SkillFilter::Updates => "Every installed skill is up to date.".to_string(),
                    _ => "No skills are installed.".to_string(),
                }
            };
            list = list.child(
                div()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child(empty),
            );
        }
        if !rows.is_empty() {
            let rendered: Vec<AnyElement> = rows
                .iter()
                .enumerate()
                .map(|(ix, entry)| self.render_skill(entry, ix > 0, theme, cx))
                .collect();
            list = list.child(
                v_flex()
                    .rounded(theme.radius_lg)
                    .border_1()
                    .border_color(theme.border)
                    .children(rendered),
            );
        }
        list.child(
            h_flex()
                .gap_1()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child("Missing one?")
                .child(
                    crate::design::compact_button("skill-suggest")
                        .label("Suggest a skill")
                        .xsmall()
                        .link()
                        .on_click(|_, _, _| crate::launch::open_url(marketplace::PAGE_URL)),
                ),
        )
        .into_any_element()
    }

    /// A skill entry's row: icon, name, the version installed or available,
    /// its description and skills, then its actions; a failure below.
    fn render_skill(
        &self,
        entry: &SkillEntry,
        divided: bool,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let btn = |suffix: &str| SharedString::from(format!("skill-{suffix}-{}", entry.id));
        let run = self.skill_state.run.as_ref().filter(|r| r.id == entry.id);
        let running = |action| run.is_some_and(|r| r.running && r.action == action);
        let busy = self.skill_busy();
        let installed = self.skill_state.installs.get(&entry.id);
        let update = crate::hub::try_get::<SkillUpdates>(cx)
            .and_then(|u| u.read(cx).available(&entry.id).cloned());
        let missing = self.skill_state.missing.get(&entry.id);
        let icon = match &entry.icon {
            Some(path) => img(path.clone())
                .size(px(28.))
                .flex_shrink_0()
                .into_any_element(),
            None => div()
                .size(px(28.))
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .rounded(theme.radius)
                .bg(theme.muted)
                .child(
                    Icon::new(Lucide::BookOpen)
                        .size(px(16.))
                        .text_color(theme.muted_foreground),
                )
                .into_any_element(),
        };
        let names: Vec<&str> = entry.skills.iter().map(|s| s.name.as_str()).collect();
        let mut about = format!(
            "{}\n\nFrom {}\nSkills: {}",
            entry.description,
            entry.source,
            names.join(", ")
        );
        if !entry.requires.is_empty() {
            about.push_str(&format!("\nNeeds {}", entry.requires.join(", ")));
        }
        about.push_str(
            "\nInstalled on this computer only: it doesn't sync with your skills remote.",
        );
        let status = match (installed, &update) {
            (Some(have), Some(new)) => {
                Some((format!("{} → {}", have.version, new.version), theme.link))
            }
            (Some(have), None) => Some((
                format!("Installed {}", have.version),
                theme.muted_foreground,
            )),
            (None, _) => None,
        };
        let lacks = missing.map(|names| format!("Needs {}", names.join(", ")));
        let id = entry.id.clone();
        let mut actions = h_flex().gap_1().flex_shrink_0();
        if !entry.homepage.is_empty() {
            let homepage = entry.homepage.clone();
            actions = actions.child(
                crate::design::compact_button(btn("docs"))
                    .icon(IconName::ExternalLink)
                    .xsmall()
                    .ghost()
                    .tooltip("Open its documentation")
                    .on_click(move |_, _, _| crate::launch::open_url(&homepage)),
            );
        }
        match (installed, &update) {
            (None, _) => {
                actions = actions.child(
                    crate::design::compact_button(btn("add"))
                        .icon(IconName::Plus)
                        .label("Add")
                        .xsmall()
                        .secondary()
                        .loading(running(SkillAction::Install))
                        .disabled(busy)
                        .tooltip(match entry.track {
                            marketplace::Track::Releases => "Install its latest release",
                            marketplace::Track::Branch(_) => "Install its latest version",
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.run_skill(id.clone(), SkillAction::Install, cx)
                        })),
                );
            }
            (Some(_), update) => {
                if let Some(new) = update {
                    if let Some(notes) = entry.notes_for(&new.version) {
                        actions = actions.child(
                            crate::design::compact_button(btn("notes"))
                                .label("What's new")
                                .xsmall()
                                .ghost()
                                .on_click(move |_, _, _| crate::launch::open_url(&notes)),
                        );
                    }
                    let update_id = id.clone();
                    actions = actions.child(
                        crate::design::compact_button(btn("update"))
                            .icon(IconName::RefreshCw)
                            .label(format!("Update to {}", new.version))
                            .xsmall()
                            .primary()
                            .loading(running(SkillAction::Update))
                            .disabled(busy)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.run_skill(update_id.clone(), SkillAction::Update, cx)
                            })),
                    );
                }
                actions = actions.child(
                    crate::design::compact_button(btn("remove"))
                        .label("Remove")
                        .xsmall()
                        .secondary()
                        .loading(running(SkillAction::Remove))
                        .disabled(busy)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.confirm_skill_remove(id.clone(), window, cx)
                        })),
                );
            }
        }
        let error = run.and_then(|r| r.error.clone());
        v_flex()
            .when(divided, |d| d.border_t_1().border_color(theme.border))
            .child(
                h_flex()
                    .px_3()
                    .py_2p5()
                    .gap_3()
                    .items_start()
                    .child(div().pt(px(2.)).child(icon))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_0p5()
                            .child(
                                h_flex()
                                    .gap_2()
                                    .child(
                                        div().text_sm().font_semibold().child(entry.name.clone()),
                                    )
                                    .when_some(status, |d, (status, color)| {
                                        d.child(div().text_xs().text_color(color).child(status))
                                    })
                                    .when_some(lacks, |d, lacks| {
                                        d.child(
                                            div().text_xs().text_color(theme.warning).child(lacks),
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .id(btn("about"))
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .truncate()
                                    .child(entry.description.clone())
                                    .tooltip(crate::design::multiline_tooltip(about)),
                            )
                            .child(
                                h_flex()
                                    .pt_1()
                                    .gap_1()
                                    .flex_wrap()
                                    .children(names.iter().map(|name| {
                                        h_flex()
                                            .h(px(20.))
                                            .px_1p5()
                                            .gap_1()
                                            .rounded(theme.radius)
                                            .border_1()
                                            .border_color(theme.border)
                                            .text_xs()
                                            .text_color(theme.muted_foreground)
                                            .child(Icon::new(Lucide::BookOpen).size(px(12.)))
                                            .child(name.to_string())
                                    })),
                            ),
                    )
                    .child(actions),
            )
            .when_some(error, |d, error| {
                d.child(
                    div()
                        .px_3()
                        .pb_2p5()
                        .text_xs()
                        .text_color(theme.danger)
                        .whitespace_normal()
                        .child(error),
                )
            })
            .into_any_element()
    }
}

fn updates_count(cx: &App) -> usize {
    crate::hub::try_get::<SkillUpdates>(cx).map_or(0, |u| u.read(cx).count())
}
