//! The "Marketplace" settings tab: ready-made MCP servers from the
//! marketplace repository, added in a click or after entering their keys,
//! agent CLI plugins, installed with each CLI's own plugin manager
//! ([`plugin_rows`]), and Agent Skills copied into the global skills, kept
//! up to date with their releases ([`skill_rows`]).

mod plugin_rows;
mod skill_rows;

use crate::design::px;
use gpui_kit::assets::IconName as Lucide;
use gpui_kit::component::{
    ActiveTheme as _, Icon, IconName, Sizable as _, Theme,
    button::ButtonVariants as _,
    h_flex,
    input::{Input, InputEvent, InputState},
    spinner::Spinner,
    v_flex,
};
use gpui_kit::component::{Disableable as _, StyledExt as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::marketplace::{self, Entry, PluginEntry};
use crate::mcp::{McpHub, McpKind};
use crate::plugins;
pub(crate) use plugin_rows::PluginFilter;
use plugin_rows::PluginForm;
use skill_rows::SkillState;

/// A server was added; Settings shows it under MCP servers.
pub enum MarketplaceEvent {
    Added,
}

/// Where the clone stands against the marketplace repository.
enum SyncState {
    /// Not synced since the tab was opened.
    Idle,
    Syncing,
    Synced,
    Failed(String),
}

/// Adding a server: the values it asks for, by `Entry::inputs` and
/// `Entry::secrets` order.
struct AddForm {
    id: String,
    inputs: Vec<Entity<InputState>>,
    secrets: Vec<Entity<InputState>>,
    error: Option<String>,
    saving: bool,
    _subscriptions: Vec<Subscription>,
}

/// What the tab lists.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Kind {
    Servers,
    Plugins,
    Skills,
}

/// Which servers the list shows.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Filter {
    All,
    /// Added with one click: nothing to enter, no sign-in.
    Ready,
    Local,
    Remote,
    Added,
}

impl Filter {
    const ALL: [Filter; 5] = [
        Self::All,
        Self::Ready,
        Self::Local,
        Self::Remote,
        Self::Added,
    ];

    fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Ready => "Ready in a click",
            Self::Local => "Local",
            Self::Remote => "Remote",
            Self::Added => "Added",
        }
    }

    fn keeps(self, entry: &Entry, added: bool) -> bool {
        match self {
            Self::All => true,
            Self::Ready => !entry.needs_form() && !entry.oauth,
            Self::Local => entry.kind == McpKind::Stdio,
            Self::Remote => entry.kind == McpKind::Http,
            Self::Added => added,
        }
    }
}

/// A filter chip: its label and how many entries it keeps, filled when on.
fn chip(id: SharedString, label: &str, count: usize, on: bool, theme: &Theme) -> Stateful<Div> {
    h_flex()
        .id(id)
        .h(px(26.))
        .px_2p5()
        .gap_1p5()
        .rounded_full()
        .border_1()
        .text_xs()
        .cursor_pointer()
        .when(on, |d| {
            d.bg(theme.foreground)
                .text_color(theme.background)
                .border_color(theme.foreground)
        })
        .when(!on, |d| {
            d.border_color(theme.border)
                .text_color(theme.muted_foreground)
                .hover(|d| d.bg(theme.muted))
        })
        .child(label.to_string())
        .child(div().opacity(0.7).child(count.to_string()))
}

/// What adding `entry` asks of you.
fn takes(entry: &Entry) -> &'static str {
    if entry.needs_form() {
        "Needs a key or path"
    } else if entry.oauth {
        "Sign in after adding"
    } else {
        "Ready in a click"
    }
}

pub struct MarketplaceSettings {
    hub: Entity<McpHub>,
    kind: Kind,
    entries: Vec<Entry>,
    plugins: Vec<PluginEntry>,
    /// What the CLIs say about the plugins; empty until they answer.
    overview: plugins::Overview,
    /// Asking the CLIs.
    checking: bool,
    /// Asked to check again while a check was out.
    recheck: bool,
    /// The plugin whose Codex hooks are being approved.
    approving: Option<String>,
    sync: SyncState,
    search: Entity<InputState>,
    filter: Filter,
    plugin_filter: PluginFilter,
    form: Option<AddForm>,
    plugin_form: Option<PluginForm>,
    skill_state: SkillState,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<MarketplaceEvent> for MarketplaceSettings {}

impl MarketplaceSettings {
    pub fn new(hub: Entity<McpHub>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search servers"));
        let searched = cx.subscribe(&search, |_, _, event: &InputEvent, cx| {
            if let InputEvent::Change = event {
                cx.notify();
            }
        });
        // Added servers show as added.
        let observe = cx.observe(&hub, |_, _, cx| cx.notify());
        // Versions found upstream show on the skills.
        let updates = crate::skill_install::updates(cx);
        let updated = cx.observe(&updates, |_, _, cx| cx.notify());
        Self {
            hub,
            kind: Kind::Servers,
            entries: Vec::new(),
            plugins: Vec::new(),
            overview: plugins::Overview::default(),
            checking: false,
            recheck: false,
            approving: None,
            sync: SyncState::Idle,
            search,
            filter: Filter::All,
            plugin_filter: PluginFilter::All,
            form: None,
            plugin_form: None,
            skill_state: SkillState::default(),
            _subscriptions: vec![searched, observe, updated],
        }
    }

    fn set_kind(&mut self, kind: Kind, window: &mut Window, cx: &mut Context<Self>) {
        if self.kind == kind {
            return;
        }
        self.kind = kind;
        let placeholder = match kind {
            Kind::Servers => "Search servers",
            Kind::Plugins => "Search plugins",
            Kind::Skills => "Search skills",
        };
        self.search.update(cx, |search, cx| {
            search.set_value("", window, cx);
            search.set_placeholder(placeholder, window, cx);
        });
        cx.notify();
    }

    #[cfg(test)]
    pub(crate) fn preview(
        &mut self,
        entries: Vec<Entry>,
        open: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.entries = entries;
        self.sync = SyncState::Synced;
        if let Some(entry) = open.and_then(|id| self.entries.iter().find(|e| e.id == id)) {
            let entry = entry.clone();
            self.open_form(&entry, window, cx);
        }
    }

    #[cfg(test)]
    pub(crate) fn set_filter(&mut self, filter: Filter, cx: &mut Context<Self>) {
        self.filter = filter;
        cx.notify();
    }

    #[cfg(test)]
    pub(crate) fn shown(&self, cx: &App) -> Vec<String> {
        self.rows(cx).into_iter().map(|(e, _)| e.id).collect()
    }

    /// The entries the search and filter keep, with whether each is added.
    fn rows(&self, cx: &App) -> Vec<(Entry, bool)> {
        let query = self.search.read(cx).value().trim().to_lowercase();
        let hub = self.hub.read(cx);
        self.entries
            .iter()
            .filter(|e| {
                query.is_empty()
                    || [&e.name, &e.description, &e.id]
                        .iter()
                        .any(|text| text.to_lowercase().contains(&query))
            })
            .map(|e| (e.clone(), hub.server(&e.id).is_some()))
            .filter(|(e, added)| self.filter.keeps(e, *added))
            .collect()
    }

    /// Shows the cached clone, then syncs it with the repository and shows
    /// that; `force` syncs even when it was synced a moment ago.
    fn refresh(&mut self, force: bool, cx: &mut Context<Self>) {
        if matches!(self.sync, SyncState::Syncing) {
            return;
        }
        self.sync = SyncState::Syncing;
        cx.spawn(async move |this, cx| {
            let dir = marketplace::dir();
            if this.read_with(cx, |this, _| this.entries.is_empty())? {
                let (cached, plugins, skills) = cx
                    .background_executor()
                    .spawn({
                        let dir = dir.clone();
                        async move {
                            (
                                marketplace::load(&dir),
                                marketplace::load_plugins(&dir),
                                marketplace::load_skills(&dir),
                            )
                        }
                    })
                    .await;
                this.update(cx, |this, cx| {
                    this.entries = cached;
                    this.plugins = plugins;
                    this.skill_state.entries = skills;
                    cx.notify();
                })?;
            }
            let synced = cx
                .background_executor()
                .spawn(async move {
                    let synced = marketplace::sync(&dir, force);
                    // The cached skills still show when the sync failed.
                    let skills = marketplace::load_skills(&dir);
                    (
                        synced.map(|_| (marketplace::load(&dir), marketplace::load_plugins(&dir))),
                        skills,
                    )
                })
                .await;
            this.update(cx, |this, cx| {
                let (synced, skills) = synced;
                match synced {
                    Ok((entries, plugins)) => {
                        this.entries = entries;
                        this.plugins = plugins;
                        this.sync = SyncState::Synced;
                    }
                    Err(err) => this.sync = SyncState::Failed(format!("{err:#}")),
                }
                this.set_skills(skills, cx);
                // Asked even when the sync failed: the cached plugins show.
                this.check_plugins(cx);
                cx.notify();
            })
        })
        .detach();
        cx.notify();
    }

    fn open_form(&mut self, entry: &Entry, window: &mut Window, cx: &mut Context<Self>) {
        let inputs: Vec<_> = entry
            .inputs
            .iter()
            .map(|i| crate::form::input(&i.placeholder, "", false, window, cx))
            .collect();
        let secrets: Vec<_> = entry
            .secrets
            .iter()
            .map(|s| {
                // The env var or header it becomes.
                crate::form::input(&s.name, "", true, window, cx)
            })
            .collect();
        let subscriptions = inputs
            .iter()
            .chain(&secrets)
            .map(|state| {
                crate::form::watch(
                    state,
                    |this: &mut Self| this.form.as_mut().is_some_and(|f| f.error.take().is_some()),
                    Some(
                        |this: &mut Self, window: &mut Window, cx: &mut Context<Self>| {
                            if let Some(id) = this.form.as_ref().map(|f| f.id.clone()) {
                                this.add(id, window, cx);
                            }
                        },
                    ),
                    window,
                    cx,
                )
            })
            .collect();
        if let Some(first) = inputs.first().or(secrets.first()) {
            first.update(cx, |i, cx| i.focus(window, cx));
        }
        self.form = Some(AddForm {
            id: entry.id.clone(),
            inputs,
            secrets,
            error: None,
            saving: false,
            _subscriptions: subscriptions,
        });
        cx.notify();
    }

    /// Adds server `id`; one that asks for values opens its form first.
    fn add(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(entry) = self.entries.iter().find(|e| e.id == id).cloned() else {
            return;
        };
        if self.form.as_ref().map(|f| &f.id) != Some(&id) {
            self.open_form(&entry, window, cx);
            if entry.needs_form() {
                return;
            }
        }
        let Some(form) = &mut self.form else {
            return;
        };
        if form.saving {
            return;
        }
        let values = |states: &[Entity<InputState>]| {
            states
                .iter()
                .map(|s| s.read(cx).value().to_string())
                .collect::<Vec<_>>()
        };
        let draft = match marketplace::draft(&entry, &values(&form.inputs), &values(&form.secrets))
        {
            Ok(draft) => draft,
            Err(err) => {
                form.error = Some(err);
                cx.notify();
                return;
            }
        };
        form.saving = true;
        let task = self.hub.update(cx, |hub, cx| hub.save(Some(id), draft, cx));
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(_) => {
                        this.form = None;
                        cx.emit(MarketplaceEvent::Added);
                    }
                    Err(err) => {
                        if let Some(form) = &mut this.form {
                            form.saving = false;
                            form.error = Some(format!("{err:#}"));
                        }
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    // MARK: Rendering

    /// A server's row: icon, name, what adding it takes, a line of its
    /// description, then Add (gray: the form's own button is the main one).
    fn render_entry(
        &self,
        entry: &Entry,
        added: bool,
        divided: bool,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let form = self.form.as_ref().filter(|f| f.id == entry.id);
        let saving = form.is_some_and(|f| f.saving);
        let open = form.is_some() && entry.needs_form();
        let btn = |suffix: &str| SharedString::from(format!("market-{suffix}-{}", entry.id));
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
                    Icon::new(match entry.kind {
                        McpKind::Stdio => Lucide::SquareTerminal,
                        McpKind::Http => Lucide::Globe,
                    })
                    .size(px(16.))
                    .text_color(theme.muted_foreground),
                )
                .into_any_element(),
        };
        let homepage = entry.homepage.clone();
        let add_id = entry.id.clone();
        let config = self
            .hub
            .read(cx)
            .server(&entry.id)
            .cloned()
            .filter(|_| added);
        // The entry gained or changed its instructions since it was added.
        let update = config
            .as_ref()
            .and_then(|c| marketplace::instructions_update(entry, c));
        // What agents are told, shown before adding so nothing reaches them
        // unseen: the new text, the stored one, or the entry's own.
        let told = match (&update, &config) {
            (Some(new), _) => Some(format!("New instructions for agents: {new}")),
            (None, Some(c)) => Some(c.instructions.trim().to_string())
                .filter(|t| !t.is_empty())
                .map(|t| format!("Tells agents: {t}")),
            (None, None) => Some(entry.instructions.trim().to_string())
                .filter(|t| !t.is_empty())
                .map(|t| format!("Tells agents: {t}")),
        };
        let action = if let Some(new) = update.clone() {
            let id = entry.id.clone();
            crate::design::compact_button(btn("update"))
                .icon(IconName::Check)
                .label("Update")
                .xsmall()
                .secondary()
                .tooltip("Tell agents its new instructions, shown below")
                .on_click(cx.listener(move |this, _, _, cx| {
                    let saved = this
                        .hub
                        .update(cx, |hub, cx| hub.set_instructions(&id, &new, cx));
                    if saved.is_ok() {
                        cx.notify();
                    }
                }))
        } else if added {
            crate::design::compact_button(btn("added"))
                .icon(IconName::Check)
                .label("Added")
                .xsmall()
                .ghost()
                .disabled(true)
        } else if open {
            // The form's own button adds it.
            crate::design::compact_button(btn("cancel"))
                .label("Cancel")
                .xsmall()
                .ghost()
                .on_click(cx.listener(|this, _, _, cx| {
                    this.form = None;
                    cx.notify();
                }))
        } else {
            crate::design::compact_button(btn("add"))
                .icon(IconName::Plus)
                .label("Add")
                .xsmall()
                .secondary()
                .loading(saving)
                .on_click(
                    cx.listener(move |this, _, window, cx| this.add(add_id.clone(), window, cx)),
                )
        };
        // The tooltip has the whole description and what it runs.
        let description = format!("{}\n\nRuns {}", entry.description, entry.summary());
        v_flex()
            .when(divided, |d| d.border_t_1().border_color(theme.border))
            .child(
                h_flex()
                    .px_3()
                    .py_2p5()
                    .gap_3()
                    .child(icon)
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(
                                h_flex()
                                    .gap_2()
                                    .child(
                                        div().text_sm().font_semibold().child(entry.name.clone()),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(theme.muted_foreground)
                                            .child(takes(entry)),
                                    ),
                            )
                            .child(
                                div()
                                    .id(btn("about"))
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .truncate()
                                    .child(entry.description.clone())
                                    .tooltip(move |window, cx| {
                                        gpui_kit::component::tooltip::Tooltip::new(
                                            description.clone(),
                                        )
                                        .build(window, cx)
                                    }),
                            )
                            .when_some(told, |d, told| {
                                let tip = told.clone();
                                d.child(
                                    div()
                                        .id(btn("told"))
                                        .text_xs()
                                        .text_color(if update.is_some() {
                                            theme.warning
                                        } else {
                                            theme.muted_foreground
                                        })
                                        .truncate()
                                        .child(told)
                                        .tooltip(move |window, cx| {
                                            gpui_kit::component::tooltip::Tooltip::new(tip.clone())
                                                .build(window, cx)
                                        }),
                                )
                            }),
                    )
                    .child(
                        h_flex()
                            .gap_1()
                            .flex_shrink_0()
                            .when(!homepage.is_empty(), |d| {
                                d.child(
                                    crate::design::compact_button(btn("docs"))
                                        .icon(IconName::ExternalLink)
                                        .xsmall()
                                        .ghost()
                                        .tooltip("Open its documentation")
                                        .on_click(move |_, _, _| {
                                            crate::launch::open_url(&homepage)
                                        }),
                                )
                            })
                            .child(action),
                    ),
            )
            .when_some(form.filter(|_| open), |d, form| {
                d.child(
                    div()
                        .px_3()
                        .pb_3()
                        .child(self.render_form(entry, form, theme, cx)),
                )
            })
            .when_some(
                form.filter(|_| !open).and_then(|f| f.error.clone()),
                |d, err| {
                    d.child(
                        div()
                            .px_3()
                            .pb_2()
                            .text_xs()
                            .text_color(theme.danger)
                            .child(err),
                    )
                },
            )
            .into_any_element()
    }

    fn render_form(
        &self,
        entry: &Entry,
        form: &AddForm,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let field = |label: String,
                     note: Option<&'static str>,
                     description: &str,
                     input: AnyElement,
                     link: Option<(SharedString, String)>| {
            v_flex()
                .gap_1()
                .child(
                    h_flex()
                        .gap_2()
                        .child(div().text_sm().font_medium().child(label))
                        .when_some(note, |d, note| {
                            d.child(
                                div()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(note),
                            )
                        })
                        .child(div().flex_1())
                        .when_some(link, |d, (id, url)| {
                            d.child(
                                crate::design::compact_button(id)
                                    .icon(IconName::ExternalLink)
                                    .label("Get a key")
                                    .xsmall()
                                    .ghost()
                                    .on_click(move |_, _, _| crate::launch::open_url(&url)),
                            )
                        }),
                )
                .when(!description.is_empty(), |d| {
                    d.child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .whitespace_normal()
                            .child(description.to_string()),
                    )
                })
                .child(input)
        };
        let inputs = entry.inputs.iter().zip(&form.inputs).map(|(input, state)| {
            field(
                input.label.clone(),
                None,
                &input.description,
                Input::new(state)
                    .small()
                    .h(px(crate::design::CONTROL))
                    .into_any_element(),
                None,
            )
        });
        let secrets =
            entry
                .secrets
                .iter()
                .zip(&form.secrets)
                .enumerate()
                .map(|(ix, (secret, state))| {
                    let link = (!secret.link.is_empty()).then(|| {
                        (
                            SharedString::from(format!("market-key-{}-{ix}", entry.id)),
                            secret.link.clone(),
                        )
                    });
                    field(
                        secret.label.clone(),
                        secret.optional.then_some("Optional"),
                        &secret.description,
                        Input::new(state)
                            .small()
                            .h(px(crate::design::CONTROL))
                            .mask_toggle()
                            .into_any_element(),
                        link,
                    )
                });
        let add_id = entry.id.clone();
        v_flex()
            .gap_3()
            .pt_3()
            .border_t_1()
            .border_color(theme.border)
            .children(inputs)
            .children(secrets)
            .when(!entry.secrets.is_empty(), |d| {
                d.child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child("Keys are kept in the system keychain."),
                )
            })
            .children(crate::form::editor_footer(
                form.error.clone(),
                false,
                None,
                crate::form::save_button(
                    SharedString::from(format!("market-save-{}", entry.id)),
                    "Add server",
                )
                .loading(form.saving)
                .on_click(
                    cx.listener(move |this, _, window, cx| this.add(add_id.clone(), window, cx)),
                ),
                theme,
            ))
            .into_any_element()
    }
}

impl Render for MarketplaceSettings {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Synced when the tab is first shown, not when Settings opens.
        if matches!(self.sync, SyncState::Idle) {
            cx.defer_in(window, |this, _, cx| this.refresh(false, cx));
        }
        let theme = cx.theme().clone();
        let query = self.search.read(cx).value().trim().to_string();
        let syncing = matches!(self.sync, SyncState::Syncing);
        let switch = crate::design::segmented(cx)
            .child(
                crate::design::segment("market-kind-servers", self.kind == Kind::Servers, cx)
                    .label("Servers")
                    .on_click(
                        cx.listener(|this, _, window, cx| this.set_kind(Kind::Servers, window, cx)),
                    ),
            )
            .child(
                crate::design::segment("market-kind-plugins", self.kind == Kind::Plugins, cx)
                    .label("Plugins")
                    .on_click(
                        cx.listener(|this, _, window, cx| this.set_kind(Kind::Plugins, window, cx)),
                    ),
            )
            .child(
                crate::design::segment("market-kind-skills", self.kind == Kind::Skills, cx)
                    .label("Skills")
                    .on_click(
                        cx.listener(|this, _, window, cx| this.set_kind(Kind::Skills, window, cx)),
                    ),
            );
        let intro = match self.kind {
            Kind::Servers => "Ready-made MCP servers. Added ones appear under MCP servers.",
            Kind::Plugins => {
                "Plugins add hooks and commands to Claude Code, Codex and Copilot CLI, also outside Girard."
            }
            Kind::Skills => {
                "Skills for every agent in Girard, kept up to date with their releases. They stay on this computer."
            }
        };
        let skill_checking = crate::hub::try_get::<crate::skill_install::SkillUpdates>(cx)
            .is_some_and(|u| u.read(cx).checking());
        let busy = syncing
            || (self.kind == Kind::Plugins && self.checking)
            || (self.kind == Kind::Skills && skill_checking);
        let mut list = v_flex()
            .gap_3()
            .child(
                h_flex().gap_3().child(switch).child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_sm()
                        .text_color(theme.muted_foreground)
                        .child(intro),
                ),
            )
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        div().flex_1().child(
                            Input::new(&self.search)
                                .small()
                                .prefix(
                                    Icon::new(IconName::Search).text_color(theme.muted_foreground),
                                )
                                .cleanable(true),
                        ),
                    )
                    .child(
                        crate::design::compact_button("market-refresh")
                            .icon(IconName::RefreshCw)
                            .xsmall()
                            .ghost()
                            .tooltip(match self.kind {
                                Kind::Servers => "Check for new servers",
                                Kind::Plugins => "Check for new plugins and what is installed",
                                Kind::Skills => "Check for new skills and updates",
                            })
                            .loading(busy)
                            .disabled(busy)
                            .on_click(cx.listener(|this, _, _, cx| {
                                if this.kind == Kind::Skills {
                                    crate::skill_install::updates(cx)
                                        .update(cx, |u, cx| u.check(false, cx));
                                }
                                this.refresh(true, cx)
                            })),
                    ),
            );
        if self.kind != Kind::Servers {
            if let SyncState::Failed(err) = &self.sync {
                list = list.child(
                    div()
                        .text_xs()
                        .text_color(theme.danger)
                        .whitespace_normal()
                        .child(format!("Couldn't update the marketplace · {err}")),
                );
            }
            if self.kind == Kind::Skills {
                return list.child(self.render_skills(&query, syncing, &theme, cx));
            }
            return list.child(self.render_plugins(&query, syncing, &theme, window, cx));
        }
        let hub = self.hub.read(cx);
        let counts: Vec<usize> = Filter::ALL
            .iter()
            .map(|f| {
                self.entries
                    .iter()
                    .filter(|e| f.keeps(e, hub.server(&e.id).is_some()))
                    .count()
            })
            .collect();
        let rows = self.rows(cx);
        let chips = h_flex()
            .gap_1()
            .flex_wrap()
            .children(Filter::ALL.into_iter().zip(counts).map(|(filter, count)| {
                chip(
                    SharedString::from(format!("market-filter-{}", filter.label())),
                    filter.label(),
                    count,
                    self.filter == filter,
                    &theme,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.filter = filter;
                    cx.notify();
                }))
            }));
        list = list.child(chips);
        if let SyncState::Failed(err) = &self.sync {
            list = list.child(
                div()
                    .text_xs()
                    .text_color(theme.danger)
                    .whitespace_normal()
                    .child(format!("Couldn't update the marketplace · {err}")),
            );
        }
        if self.entries.is_empty() && syncing {
            list = list.child(
                h_flex()
                    .gap_1p5()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child(Spinner::new().xsmall())
                    .child("Loading the marketplace…"),
            );
        } else if rows.is_empty() && !self.entries.is_empty() {
            list = list.child(div().text_sm().text_color(theme.muted_foreground).child(
                if query.is_empty() {
                    format!("No servers are {}.", self.filter.label().to_lowercase())
                } else {
                    format!("No servers match “{query}”.")
                },
            ));
        }
        if !rows.is_empty() {
            let rendered: Vec<AnyElement> = rows
                .iter()
                .enumerate()
                .map(|(ix, (entry, added))| self.render_entry(entry, *added, ix > 0, &theme, cx))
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
                    crate::design::compact_button("market-suggest")
                        .label("Suggest a server")
                        .xsmall()
                        .link()
                        .on_click(|_, _, _| crate::launch::open_url(marketplace::PAGE_URL)),
                ),
        )
    }
}
