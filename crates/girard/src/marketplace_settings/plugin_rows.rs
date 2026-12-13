//! The Marketplace tab's plugins: each with the CLIs it supports and where
//! it is installed, installed into the CLIs picked in its form, updated or
//! removed, and its Codex hooks approved.

use crate::design::px;
use std::collections::HashMap;

use agent_core::HarnessKind;
use gpui_kit::component::checkbox::Checkbox;

use super::*;
use crate::plugins::{PluginHook, Status};

/// Which plugins the list shows.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum PluginFilter {
    All,
    Installed,
    /// Those that support the CLI.
    For(HarnessKind),
}

impl PluginFilter {
    pub(super) const ALL: [PluginFilter; 5] = [
        Self::All,
        Self::Installed,
        Self::For(HarnessKind::ClaudeCode),
        Self::For(HarnessKind::Codex),
        Self::For(HarnessKind::CopilotCli),
    ];

    fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Installed => "Installed",
            Self::For(kind) => kind.label(),
        }
    }

    fn keeps(self, entry: &PluginEntry, installed: bool) -> bool {
        match self {
            Self::All => true,
            Self::Installed => installed,
            Self::For(kind) => entry.harnesses.contains(&kind),
        }
    }
}

/// What a plugin's form does.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Action {
    Install,
    Update,
    Remove,
}

impl Action {
    fn running(self) -> &'static str {
        match self {
            Self::Install => "Installing",
            Self::Update => "Updating",
            Self::Remove => "Removing",
        }
    }

    fn done(self) -> &'static str {
        match self {
            Self::Install => "installed",
            Self::Update => "updated",
            Self::Remove => "removed",
        }
    }
}

/// A plugin's form, under its row: the CLIs to install it into, then what
/// installing, updating or removing it did in each.
pub(crate) struct PluginForm {
    id: String,
    action: Action,
    /// The CLIs it acts on.
    chosen: Vec<HarnessKind>,
    running: bool,
    /// What it did, per CLI, once it has run.
    results: Option<Vec<(HarnessKind, Result<(), String>)>>,
}

impl MarketplaceSettings {
    #[cfg(test)]
    pub(crate) fn preview_plugins(
        &mut self,
        plugins: Vec<PluginEntry>,
        overview: plugins::Overview,
        open: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.plugins = plugins;
        self.overview = overview;
        self.sync = SyncState::Synced;
        self.set_kind(Kind::Plugins, window, cx);
        if let Some(id) = open {
            self.open_install(id.to_string(), cx);
        }
    }

    #[cfg(test)]
    pub(crate) fn set_plugin_filter(&mut self, filter: PluginFilter, cx: &mut Context<Self>) {
        self.plugin_filter = filter;
        cx.notify();
    }

    #[cfg(test)]
    pub(crate) fn shown_plugins(&self, cx: &App) -> Vec<String> {
        self.plugin_rows(cx).into_iter().map(|e| e.id).collect()
    }

    fn status_of(&self, id: &str) -> &[(HarnessKind, Status)] {
        self.overview.status.get(id).map_or(&[], Vec::as_slice)
    }

    fn installed_in(&self, id: &str) -> Vec<HarnessKind> {
        self.status_of(id)
            .iter()
            .filter(|(_, s)| s.is_installed())
            .map(|(kind, _)| *kind)
            .collect()
    }

    /// The CLIs it supports that are there and don't have it yet.
    fn installable_in(&self, entry: &PluginEntry) -> Vec<HarnessKind> {
        let status = self.status_of(&entry.id);
        entry
            .harnesses
            .iter()
            .copied()
            .filter(|kind| {
                status
                    .iter()
                    .find(|(k, _)| k == kind)
                    .is_none_or(|(_, s)| matches!(s, Status::NotInstalled | Status::Failed(_)))
            })
            .filter(|kind| crate::harnesses::binary(*kind).is_some())
            .collect()
    }

    /// The plugins the search and filter keep.
    fn plugin_rows(&self, cx: &App) -> Vec<PluginEntry> {
        let query = self.search.read(cx).value().trim().to_lowercase();
        self.plugins
            .iter()
            .filter(|e| {
                query.is_empty()
                    || [&e.name, &e.description, &e.id]
                        .iter()
                        .any(|text| text.to_lowercase().contains(&query))
            })
            .filter(|e| {
                self.plugin_filter
                    .keeps(e, !self.installed_in(&e.id).is_empty())
            })
            .cloned()
            .collect()
    }

    /// Asks the CLIs what they have installed, looking for the CLIs again
    /// first (one may have been installed since Girard started). Asked while
    /// a check is out, it checks again once that one ends, and the earlier
    /// answer, which may predate a change, is dropped.
    pub(super) fn check_plugins(&mut self, cx: &mut Context<Self>) {
        if self.plugins.is_empty() {
            return;
        }
        if self.checking {
            self.recheck = true;
            return;
        }
        self.checking = true;
        self.recheck = false;
        let entries = self.plugins.clone();
        cx.spawn(async move |this, cx| {
            let overview = crate::runtime::on_tokio(async move {
                crate::harnesses::rescan();
                Ok(crate::plugins::overview(entries).await)
            })
            .await;
            this.update(cx, |this, cx| {
                this.checking = false;
                if this.recheck {
                    this.check_plugins(cx);
                    return;
                }
                match overview {
                    Ok(overview) => this.overview = overview,
                    Err(err) => tracing::warn!("Checking plugins: {err:#}"),
                }
                cx.notify();
            })
        })
        .detach();
        cx.notify();
    }

    /// An install, update or removal is running, for any plugin.
    pub(super) fn plugin_busy(&self) -> bool {
        self.plugin_form.as_ref().is_some_and(|f| f.running)
    }

    fn open_install(&mut self, id: String, cx: &mut Context<Self>) {
        // A running action keeps its form until it ends.
        if self.plugin_busy() {
            return;
        }
        let Some(entry) = self.plugins.iter().find(|e| e.id == id) else {
            return;
        };
        let chosen = self.installable_in(entry);
        self.plugin_form = Some(PluginForm {
            id,
            action: Action::Install,
            chosen,
            running: false,
            results: None,
        });
        cx.notify();
    }

    fn toggle_choice(&mut self, kind: HarnessKind, on: bool, cx: &mut Context<Self>) {
        if let Some(form) = self.plugin_form.as_mut().filter(|f| !f.running) {
            form.chosen.retain(|k| *k != kind);
            if on {
                form.chosen.push(kind);
                form.chosen
                    .sort_by_key(|k| HarnessKind::ALL.iter().position(|a| a == k));
            }
            cx.notify();
        }
    }

    /// Runs `action` on plugin `id` in `kinds`, one CLI after another, then
    /// asks the CLIs again.
    fn run_action(
        &mut self,
        id: String,
        action: Action,
        kinds: Vec<HarnessKind>,
        cx: &mut Context<Self>,
    ) {
        let Some(entry) = self.plugins.iter().find(|e| e.id == id).cloned() else {
            return;
        };
        if self.plugin_busy() || kinds.is_empty() {
            return;
        }
        self.plugin_form = Some(PluginForm {
            id: id.clone(),
            action,
            chosen: kinds.clone(),
            running: true,
            results: None,
        });
        let chosen = kinds.clone();
        cx.spawn(async move |this, cx| {
            let results = crate::runtime::on_tokio(async move {
                let mut results = Vec::new();
                for kind in kinds {
                    let done = match action {
                        Action::Install => crate::plugins::install(kind, &entry).await,
                        Action::Update => crate::plugins::update(kind, &entry).await,
                        Action::Remove => crate::plugins::remove(kind, &entry).await,
                    };
                    results.push((kind, done.map_err(|err| format!("{err:#}"))));
                }
                Ok(results)
            })
            .await
            .unwrap_or_else(|err| {
                let err = format!("{err:#}");
                chosen
                    .into_iter()
                    .map(|kind| (kind, Err(err.clone())))
                    .collect()
            });
            this.update(cx, |this, cx| {
                if let Some(form) = this
                    .plugin_form
                    .as_mut()
                    .filter(|f| f.id == id && f.running && f.action == action)
                {
                    form.running = false;
                    form.results = Some(results);
                }
                this.check_plugins(cx);
                cx.notify();
            })
        })
        .detach();
        cx.notify();
    }

    fn confirm_remove(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(entry) = self.plugins.iter().find(|e| e.id == id) else {
            return;
        };
        let kinds = self.installed_in(&id);
        let labels: Vec<_> = kinds.iter().map(|k| k.label()).collect();
        let this = cx.entity().downgrade();
        crate::confirm::Confirm::new(format!("Remove “{}”?", entry.name), "Remove")
            .item(
                Lucide::SquareTerminal,
                format!("Uninstalls it from {}.", crate::text::join_and(&labels)),
            )
            .item(
                Lucide::Info,
                "This changes these CLIs' own settings, also outside Girard.",
            )
            .open(window, cx, move |_, cx| {
                this.update(cx, |this, cx| {
                    this.run_action(id.clone(), Action::Remove, kinds.clone(), cx)
                })
                .ok();
                true
            });
    }

    fn approve_hooks(&mut self, id: String, cx: &mut Context<Self>) {
        let Some(hooks) = self.overview.untrusted.get(&id).cloned() else {
            return;
        };
        if self.approving.is_some() {
            return;
        }
        self.approving = Some(id.clone());
        cx.spawn(async move |this, cx| {
            let trusted = crate::runtime::on_tokio(crate::plugins::trust_codex_hooks(hooks)).await;
            this.update(cx, |this, cx| {
                this.approving = None;
                match trusted {
                    Ok(()) => {
                        this.overview.untrusted.remove(&id);
                    }
                    // A running action's form stays; the failure is logged.
                    Err(err) if this.plugin_busy() => {
                        tracing::warn!("Trusting Codex hooks of {id}: {err:#}");
                    }
                    Err(err) => {
                        tracing::warn!("Trusting Codex hooks of {id}: {err:#}");
                        this.plugin_form = Some(PluginForm {
                            id: id.clone(),
                            action: Action::Install,
                            chosen: vec![HarnessKind::Codex],
                            running: false,
                            results: Some(vec![(
                                HarnessKind::Codex,
                                Err(format!("Couldn't approve its hooks: {err:#}")),
                            )]),
                        });
                    }
                }
                this.check_plugins(cx);
                cx.notify();
            })
        })
        .detach();
        cx.notify();
    }

    // MARK: Rendering

    pub(super) fn render_plugins(
        &self,
        query: &str,
        syncing: bool,
        theme: &Theme,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let installed: HashMap<&str, bool> = self
            .plugins
            .iter()
            .map(|e| (e.id.as_str(), !self.installed_in(&e.id).is_empty()))
            .collect();
        let chips = h_flex()
            .gap_1()
            .flex_wrap()
            .children(PluginFilter::ALL.into_iter().map(|filter| {
                let count = self
                    .plugins
                    .iter()
                    .filter(|e| filter.keeps(e, installed[e.id.as_str()]))
                    .count();
                chip(
                    SharedString::from(format!("plugin-filter-{}", filter.label())),
                    filter.label(),
                    count,
                    self.plugin_filter == filter,
                    theme,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.plugin_filter = filter;
                    cx.notify();
                }))
            }));
        let rows = self.plugin_rows(cx);
        let mut list = v_flex().gap_3().child(chips);
        if self.plugins.is_empty() && syncing {
            list = list.child(
                h_flex()
                    .gap_1p5()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child(Spinner::new().xsmall())
                    .child("Loading the marketplace…"),
            );
        } else if rows.is_empty() {
            let empty = if self.plugins.is_empty() {
                "No plugins in the marketplace yet.".to_string()
            } else if !query.is_empty() {
                format!("No plugins match “{query}”.")
            } else {
                match self.plugin_filter {
                    PluginFilter::For(kind) => format!("No plugins for {}.", kind.label()),
                    _ => "No plugins are installed.".to_string(),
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
                .map(|(ix, entry)| self.render_plugin(entry, ix > 0, theme, cx))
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
                    crate::design::compact_button("plugin-suggest")
                        .label("Suggest a plugin")
                        .xsmall()
                        .link()
                        .on_click(|_, _, _| crate::launch::open_url(marketplace::PAGE_URL)),
                ),
        )
        .into_any_element()
    }

    /// A plugin's row: icon, name, what it lacks, its description, a badge
    /// per CLI it supports, then its actions; its form below.
    fn render_plugin(
        &self,
        entry: &PluginEntry,
        divided: bool,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let btn = |suffix: &str| SharedString::from(format!("plugin-{suffix}-{}", entry.id));
        let form = self.plugin_form.as_ref().filter(|f| f.id == entry.id);
        let running = form.is_some_and(|f| f.running);
        // One action at a time, across plugins.
        let busy = self.plugin_busy();
        let installed = self.installed_in(&entry.id);
        let installable = self.installable_in(entry);
        let missing = self.overview.missing.get(&entry.id);
        let untrusted = self.overview.untrusted.get(&entry.id);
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
                    Icon::new(Lucide::Puzzle)
                        .size(px(16.))
                        .text_color(theme.muted_foreground),
                )
                .into_any_element(),
        };
        let lacks = missing.map(|names| format!("Needs {}", names.join(", ")));
        let mut about = format!("{}\n\nFrom {}", entry.description, entry.source);
        if !entry.requires.is_empty() {
            about.push_str(&format!("\nNeeds {}", entry.requires.join(", ")));
        }
        let badges = h_flex().gap_1().flex_wrap().children(
            entry
                .harnesses
                .iter()
                .map(|kind| self.render_badge(entry, *kind, theme)),
        );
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
        let choosing = form.is_some_and(|f| f.action == Action::Install && f.results.is_none());
        if choosing && !running {
            actions = actions.child(
                crate::design::compact_button(btn("cancel"))
                    .label("Cancel")
                    .xsmall()
                    .ghost()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.plugin_form = None;
                        cx.notify();
                    })),
            );
        } else if installed.is_empty() {
            actions = actions.child(
                crate::design::compact_button(btn("add"))
                    .icon(IconName::Plus)
                    .label("Add")
                    .xsmall()
                    .secondary()
                    .loading(running)
                    .disabled(busy || installable.is_empty())
                    .when(installable.is_empty(), |b| {
                        b.tooltip("None of the CLIs it supports is installed")
                    })
                    .on_click(cx.listener(move |this, _, _, cx| this.open_install(id.clone(), cx))),
            );
        } else {
            if !installable.is_empty() {
                let id = id.clone();
                let more = installable.iter().map(|k| k.label()).collect::<Vec<_>>();
                actions = actions.child(
                    crate::design::compact_button(btn("more"))
                        .icon(IconName::Plus)
                        .xsmall()
                        .ghost()
                        .disabled(busy)
                        .tooltip(format!("Add to {}", crate::text::join_and(&more)))
                        .on_click(
                            cx.listener(move |this, _, _, cx| this.open_install(id.clone(), cx)),
                        ),
                );
            }
            let update_id = id.clone();
            let update_in = installed.clone();
            let updating = running && form.is_some_and(|f| f.action == Action::Update);
            actions = actions
                .child(
                    crate::design::compact_button(btn("update"))
                        .icon(IconName::RefreshCw)
                        .label("Update")
                        .xsmall()
                        .ghost()
                        .loading(updating)
                        .disabled(busy)
                        .tooltip("Bring it up to its latest version")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.run_action(
                                update_id.clone(),
                                Action::Update,
                                update_in.clone(),
                                cx,
                            )
                        })),
                )
                .child(
                    crate::design::compact_button(btn("remove"))
                        .label("Remove")
                        .xsmall()
                        .secondary()
                        .loading(running && form.is_some_and(|f| f.action == Action::Remove))
                        .disabled(busy)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.confirm_remove(id.clone(), window, cx)
                        })),
                );
        }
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
                            .child(div().pt_1().child(badges)),
                    )
                    .child(actions),
            )
            .when_some(untrusted.filter(|_| form.is_none()), |d, hooks| {
                d.child(self.render_hooks(entry, hooks, theme, cx))
            })
            .when_some(form, |d, form| {
                d.child(
                    div()
                        .px_3()
                        .pb_3()
                        .child(self.render_plugin_form(entry, form, theme, cx)),
                )
            })
            .into_any_element()
    }

    /// One CLI the plugin supports: checked where it is installed, faded
    /// where the CLI isn't.
    fn render_badge(&self, entry: &PluginEntry, kind: HarnessKind, theme: &Theme) -> AnyElement {
        let status = self
            .status_of(&entry.id)
            .iter()
            .find(|(k, _)| *k == kind)
            .map(|(_, s)| s.clone());
        let (icon, color, tip) = match &status {
            Some(Status::Installed(installed)) if installed.enabled => (
                Some(IconName::Check),
                theme.foreground,
                match &installed.version {
                    Some(v) => format!("Installed, version {v}"),
                    None => "Installed".to_string(),
                },
            ),
            Some(Status::Installed(_)) => (
                Some(IconName::Check),
                theme.muted_foreground,
                format!("Installed but turned off in {}", kind.label()),
            ),
            Some(Status::NoCli) => (
                None,
                theme.muted_foreground.opacity(0.6),
                format!("{} isn't installed", kind.label()),
            ),
            Some(Status::Failed(err)) => (None, theme.warning, err.clone()),
            Some(Status::NotInstalled) => (None, theme.muted_foreground, "Not installed".into()),
            None => (
                None,
                theme.muted_foreground,
                if self.checking {
                    "Checking…".to_string()
                } else {
                    String::new()
                },
            ),
        };
        let installed = matches!(status, Some(Status::Installed(_)));
        h_flex()
            .id(SharedString::from(format!(
                "plugin-badge-{}-{}",
                entry.id,
                kind.id()
            )))
            .h(px(20.))
            .px_1p5()
            .gap_1()
            .rounded(theme.radius)
            .border_1()
            .border_color(if installed {
                theme.border
            } else {
                theme.border.opacity(0.6)
            })
            .when(installed, |d| d.bg(theme.muted))
            .text_xs()
            .text_color(color)
            .when_some(icon, |d, icon| d.child(Icon::new(icon).size(px(12.))))
            .child(kind.label())
            .when(!tip.is_empty(), |d| {
                d.tooltip(move |window, cx| {
                    gpui_kit::component::tooltip::Tooltip::new(tip.clone()).build(window, cx)
                })
            })
            .into_any_element()
    }

    /// Codex runs a plugin's hooks only once they are approved: what they
    /// run, and the button that approves them.
    fn render_hooks(
        &self,
        entry: &PluginEntry,
        hooks: &[PluginHook],
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = entry.id.clone();
        let commands: Vec<String> = {
            let mut commands: Vec<String> = hooks
                .iter()
                .map(|h| {
                    if h.command.is_empty() {
                        h.event.clone()
                    } else {
                        format!("{}: {}", h.event, h.command)
                    }
                })
                .collect();
            commands.dedup();
            commands
        };
        div()
            .px_3()
            .pb_3()
            .child(
                v_flex()
                    .gap_1p5()
                    .p_2p5()
                    .rounded(theme.radius)
                    .border_1()
                    .border_color(theme.warning.opacity(0.5))
                    .bg(theme.warning.opacity(0.08))
                    .child(
                        h_flex()
                            .gap_2()
                            .child(
                                Icon::new(Lucide::ShieldAlert)
                                    .size(px(14.))
                                    .text_color(theme.warning),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_xs()
                                    .whitespace_normal()
                                    .child(format!(
                                        "Codex runs its {} only once approved. They run on your computer:",
                                        crate::text::count(hooks.len(), "hook", "hooks")
                                    )),
                            )
                            .child(
                                crate::design::compact_button(SharedString::from(format!(
                                    "plugin-approve-{}",
                                    entry.id
                                )))
                                .label("Approve hooks")
                                .xsmall()
                                .primary()
                                .loading(self.approving.as_deref() == Some(entry.id.as_str()))
                                .disabled(self.approving.is_some())
                                .on_click(
                                    cx.listener(move |this, _, _, cx| {
                                        this.approve_hooks(id.clone(), cx)
                                    }),
                                ),
                            ),
                    )
                    .children(commands.into_iter().map(|line| {
                        div()
                            .pl(px(22.))
                            .text_xs()
                            .font_family(cx.theme().mono_font_family.clone())
                            .text_color(theme.muted_foreground)
                            .truncate()
                            .child(line)
                    })),
            )
            .into_any_element()
    }

    fn render_plugin_form(
        &self,
        entry: &PluginEntry,
        form: &PluginForm,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let body = v_flex()
            .gap_3()
            .pt_3()
            .border_t_1()
            .border_color(theme.border);
        let note = |text: String, color: Hsla| {
            div()
                .text_xs()
                .text_color(color)
                .whitespace_normal()
                .child(text)
        };
        if form.running {
            let labels: Vec<_> = form.chosen.iter().map(|k| k.label()).collect();
            return body
                .child(
                    h_flex()
                        .gap_1p5()
                        .text_sm()
                        .text_color(theme.muted_foreground)
                        .child(Spinner::new().xsmall())
                        .child(format!(
                            "{} in {}…",
                            form.action.running(),
                            crate::text::join_and(&labels)
                        )),
                )
                .into_any_element();
        }
        if let Some(results) = &form.results {
            let mut body = body.children(results.iter().map(|(kind, result)| {
                let (icon, color, text) = match result {
                    Ok(()) => (
                        IconName::Check,
                        theme.foreground,
                        format!("{}: {}", kind.label(), form.action.done()),
                    ),
                    Err(err) => (IconName::CircleX, theme.danger, err.clone()),
                };
                h_flex()
                    .items_start()
                    .gap_2()
                    .text_xs()
                    .text_color(color)
                    .child(div().pt(px(1.)).child(Icon::new(icon).size(px(13.))))
                    .child(div().flex_1().min_w_0().whitespace_normal().child(text))
            }));
            if form.action == Action::Install {
                for (kind, result) in results {
                    if let (Ok(()), Some(text)) = (result, entry.note(*kind)) {
                        body = body.child(note(
                            format!("{}: {text}", kind.label()),
                            theme.muted_foreground,
                        ));
                    }
                }
                if results.iter().any(|(_, r)| r.is_ok()) {
                    body = body.child(note(
                        "It takes effect in each CLI's next session.".into(),
                        theme.muted_foreground,
                    ));
                }
            }
            if let Some(hooks) = self.overview.untrusted.get(&entry.id) {
                body = body.child(self.render_hooks(entry, hooks, theme, cx));
            }
            return body
                .child(
                    h_flex().justify_end().child(
                        crate::design::button(SharedString::from(format!(
                            "plugin-done-{}",
                            entry.id
                        )))
                        .label("Done")
                        .small()
                        .ghost()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.plugin_form = None;
                            cx.notify();
                        })),
                    ),
                )
                .into_any_element();
        }
        // Choosing the CLIs to install it into.
        let status = self.status_of(&entry.id);
        let checkboxes =
            entry.harnesses.iter().map(|kind| {
                let kind = *kind;
                let state = status.iter().find(|(k, _)| *k == kind).map(|(_, s)| s);
                let no_cli = crate::harnesses::binary(kind).is_none();
                let installed = state.is_some_and(Status::is_installed);
                let detail = if no_cli {
                    Some("not installed on this computer")
                } else if installed {
                    Some("already has it")
                } else {
                    None
                };
                h_flex()
                    .gap_2()
                    .child(
                        Checkbox::new(SharedString::from(format!(
                            "plugin-cli-{}-{}",
                            entry.id,
                            kind.id()
                        )))
                        .label(kind.label())
                        .checked(installed || form.chosen.contains(&kind))
                        .disabled(no_cli || installed)
                        .on_click(cx.listener(
                            move |this, on: &bool, _, cx| this.toggle_choice(kind, *on, cx),
                        )),
                    )
                    .when_some(detail, |d, detail| {
                        d.child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(detail),
                        )
                    })
            });
        let id = entry.id.clone();
        let kinds = form.chosen.clone();
        body.child(div().text_sm().font_medium().child("Install it for"))
            .child(v_flex().gap_1p5().children(checkboxes))
            .when_some(self.overview.missing.get(&entry.id), |d, missing| {
                d.child(note(
                    format!(
                        "{} isn't on PATH. Without it the plugin does nothing; sandboxed sessions need it in their image too.",
                        crate::text::join_and(missing)
                    ),
                    theme.warning,
                ))
            })
            .child(note(
                "Installed with each CLI's own plugin manager, so it is also active when you run the CLI in a terminal.".into(),
                theme.muted_foreground,
            ))
            .child(
                h_flex().justify_end().child(
                    crate::design::button(SharedString::from(format!(
                        "plugin-install-{}",
                        entry.id
                    )))
                    .label("Install plugin")
                    .small()
                    .primary()
                    .disabled(kinds.is_empty())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.run_action(id.clone(), Action::Install, kinds.clone(), cx)
                    })),
                ),
            )
            .into_any_element()
    }
}
