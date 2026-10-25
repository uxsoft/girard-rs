//! The "Agents" settings tab: presets of a harness, model and effort that
//! limit a session's Girard tools, MCP servers and skills, listed beside an
//! editor for the chosen one, and the agent that reviews tickets in Code
//! Review.

use std::{collections::BTreeSet, path::PathBuf};

use agent_core::HarnessKind;
use gpui_kit::component::{
    ActiveTheme as _, IconName, Side, Sizable as _, Theme,
    button::ButtonVariants as _,
    h_flex,
    input::{Input, InputEvent, InputState},
    menu::{DropdownMenu as _, PopupMenuItem},
    v_flex,
};
use gpui_kit::component::{Disableable as _, Selectable as _, StyledExt as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

mod isolation;

use crate::{
    agent_picker::{AgentPicker, agent_icon},
    agents::{self, Agent, AgentConfig, AgentHub, Icon, IconChange},
    allow_list::Item,
    code_review,
    containers::images,
    harness_picker::HarnessPicker,
    harnesses,
    local_server::TOOL_GROUPS,
    mcp::McpHub,
    model_picker::ModelPicker,
    provider_hub::ProviderHub,
    sandboxes::{self, SandboxHub},
    skills,
};

/// One of the form's allow-lists.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Section {
    Tools,
    Mcp,
    Skills,
}

/// Adding or editing an agent.
struct AgentForm {
    /// The agent being edited; `None` when adding one.
    editing: Option<String>,
    name: Entity<InputState>,
    harness: HarnessKind,
    provider: String,
    model: Option<String>,
    effort: Option<String>,
    girard_tools: Option<BTreeSet<String>>,
    mcp_servers: Option<BTreeSet<String>>,
    skills: Option<BTreeSet<String>>,
    /// What saving does to the icon.
    icon: IconChange,
    /// The icon shown in the form: the chosen one, or the saved one.
    icon_preview: Option<PathBuf>,
    /// The sandbox the agent runs in; `None` runs it on this computer.
    sandbox: Option<String>,
    error: Option<String>,
    _subscriptions: Vec<Subscription>,
}

impl AgentForm {
    fn list(&mut self, section: Section) -> &mut Option<BTreeSet<String>> {
        match section {
            Section::Tools => &mut self.girard_tools,
            Section::Mcp => &mut self.mcp_servers,
            Section::Skills => &mut self.skills,
        }
    }
}

pub struct AgentSettings {
    hub: Entity<AgentHub>,
    sandboxes: Entity<SandboxHub>,
    providers: Entity<ProviderHub>,
    mcp: Entity<McpHub>,
    form: Option<AgentForm>,
    /// The agent whose Delete button was pressed once and awaits confirmation.
    confirm_delete: Option<String>,
    /// The allow-list shown as a checklist; the others are one line each.
    open_access: Option<Section>,
    error: Option<String>,
    _subscriptions: Vec<Subscription>,
}

/// The ids of the Girard tools an agent can allow: those of project sessions,
/// and groups without tools of their own.
fn tool_ids(group: &crate::local_server::ToolGroup) -> Vec<String> {
    if group.tools.is_empty() {
        vec![group.id.to_string()]
    } else {
        group.tools.iter().map(|t| t.name.to_string()).collect()
    }
}

/// "All Girard tools", "No Girard tools", "1 Girard tool", "3 Girard tools".
fn count(list: &Option<BTreeSet<String>>, one: &str, many: &str) -> String {
    match list {
        None => format!("All {many}"),
        Some(list) if list.is_empty() => format!("No {many}"),
        Some(list) if list.len() == 1 => format!("1 {one}"),
        Some(list) => format!("{} {many}", list.len()),
    }
}

fn capitalize(text: &str) -> String {
    let mut chars = text.chars();
    chars
        .next()
        .map(|c| c.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
}

impl AgentSettings {
    pub fn new(
        providers: Entity<ProviderHub>,
        mcp: Entity<McpHub>,
        cx: &mut Context<Self>,
    ) -> Self {
        let hub = agents::hub(cx);
        // Agent folders may have been edited since the hub last looked.
        hub.update(cx, |hub, cx| hub.reload(cx));
        let sandboxes = sandboxes::hub(cx);
        sandboxes.update(cx, |hub, cx| hub.reload(cx));
        let images = images::hub(cx);
        // Images may have been built or removed outside Girard.
        images.update(cx, |images, cx| images.refresh(false, cx));
        let subscriptions = vec![
            cx.observe(&hub, |_, _, cx| cx.notify()),
            cx.observe(&sandboxes, |_, _, cx| cx.notify()),
            cx.observe(&providers, |_, _, cx| cx.notify()),
            cx.observe(&mcp, |_, _, cx| cx.notify()),
            cx.observe(&images, |_, _, cx| cx.notify()),
            cx.observe_global::<code_review::CodeReviewPrefs>(|_, cx| cx.notify()),
        ];
        Self {
            hub,
            sandboxes,
            providers,
            mcp,
            form: None,
            confirm_delete: None,
            open_access: None,
            error: None,
            _subscriptions: subscriptions,
        }
    }

    #[cfg(test)]
    pub(crate) fn selected(&self) -> Option<Option<String>> {
        self.form.as_ref().map(|f| f.editing.clone())
    }

    #[cfg(test)]
    pub(crate) fn form_error(&self) -> Option<String> {
        self.form.as_ref().and_then(|f| f.error.clone())
    }

    #[cfg(test)]
    pub(crate) fn rename(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(form) = &self.form {
            form.name
                .update(cx, |i, cx| i.set_value(name.to_string(), window, cx));
        }
    }

    #[cfg(test)]
    pub(crate) fn try_select(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.select(Some(id.to_string()), window, cx);
    }

    fn open_form(&mut self, id: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let existing = id
            .as_deref()
            .and_then(|id| self.hub.read(cx).get(id))
            .cloned();
        let config = existing.as_ref().and_then(|a| a.config.clone().ok());
        let name = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Code Reviewer")
                .default_value(config.as_ref().map(|c| c.name.clone()).unwrap_or_default())
        });
        let subscriptions = vec![cx.subscribe(&name, |this, _, e: &InputEvent, cx| {
            if let InputEvent::Change = e
                && let Some(form) = &mut this.form
                && form.error.take().is_some()
            {
                cx.notify();
            }
        })];
        let form = match config {
            Some(config) => AgentForm {
                editing: id,
                name,
                harness: config.harness,
                provider: config.provider,
                model: Some(config.model),
                effort: config.effort,
                girard_tools: config.girard_tools,
                mcp_servers: config.mcp_servers,
                skills: config.skills,
                icon: IconChange::Keep,
                icon_preview: existing.and_then(|a| a.icon),
                sandbox: config.sandbox,
                error: None,
                _subscriptions: subscriptions,
            },
            None => {
                let providers = self.providers.read(cx);
                let harness = HarnessKind::ALL
                    .into_iter()
                    .find(|&h| harnesses::binary(h).is_some() && providers.harness_usable(h))
                    .unwrap_or_default();
                let choice = providers.default_choice(harness, None, None);
                AgentForm {
                    editing: None,
                    name,
                    harness,
                    provider: choice
                        .as_ref()
                        .map(|c| c.provider_id.clone())
                        .unwrap_or_default(),
                    model: choice.map(|c| c.model.id),
                    effort: None,
                    girard_tools: None,
                    mcp_servers: None,
                    skills: None,
                    icon: IconChange::Keep,
                    icon_preview: None,
                    sandbox: None,
                    error: None,
                    _subscriptions: subscriptions,
                }
            }
        };
        self.form = Some(form);
        self.confirm_delete = None;
        self.open_access = None;
        cx.notify();
    }

    /// Opens agent `id` (a new one for `None`) in the editor, unless it
    /// holds changes: those are saved or reverted first.
    fn select(&mut self, id: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        if self.dirty(cx) {
            if let Some(form) = &mut self.form
                && form.editing != id
            {
                form.error = Some("Save or revert your changes first.".into());
                cx.notify();
            }
            return;
        }
        self.open_form(id, window, cx);
    }

    /// The agent the editor would save, once a model is chosen.
    fn draft(&self, form: &AgentForm, cx: &App) -> Option<AgentConfig> {
        Some(AgentConfig {
            name: form.name.read(cx).value().to_string(),
            harness: form.harness,
            provider: form.provider.clone(),
            model: form.model.clone()?,
            effort: form.effort.clone(),
            girard_tools: form.girard_tools.clone(),
            mcp_servers: form.mcp_servers.clone(),
            skills: form.skills.clone(),
            sandbox: form.sandbox.clone(),
        })
    }

    /// Whether the editor holds changes its agent doesn't have yet. A new
    /// agent counts once it has a name or an icon.
    fn dirty(&self, cx: &App) -> bool {
        let Some(form) = &self.form else {
            return false;
        };
        if form.icon != IconChange::Keep {
            return true;
        }
        match &form.editing {
            None => !form.name.read(cx).value().trim().is_empty(),
            Some(id) => {
                let saved = self
                    .hub
                    .read(cx)
                    .get(id)
                    .and_then(|a| a.config.as_ref().ok().cloned());
                saved != self.draft(form, cx)
            }
        }
    }

    fn update_form(&mut self, cx: &mut Context<Self>, f: impl FnOnce(&mut AgentForm)) {
        if let Some(form) = &mut self.form {
            f(form);
            form.error = None;
            cx.notify();
        }
    }

    fn select_harness(&mut self, harness: HarnessKind, cx: &mut Context<Self>) {
        let choice = self.providers.read(cx).default_choice(harness, None, None);
        self.update_form(cx, |form| {
            if form.harness == harness {
                return;
            }
            form.harness = harness;
            form.effort = None;
            match choice {
                Some(c) => {
                    form.provider = c.provider_id;
                    form.model = Some(c.model.id);
                }
                None => form.model = None,
            }
        });
    }

    fn pick_icon(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Choose icon".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = paths.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let read = Icon::read(&path).and_then(|icon| Ok((icon.preview()?, icon)));
            this.update(cx, |this, cx| {
                if let Some(form) = &mut this.form {
                    match read {
                        Ok((preview, icon)) => {
                            form.icon = IconChange::Set(icon);
                            form.icon_preview = Some(preview);
                            form.error = None;
                        }
                        Err(err) => form.error = Some(format!("{err:#}")),
                    }
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// Every id `section` can list, for turning "All" off.
    fn all_ids(&self, section: Section, cx: &App) -> BTreeSet<String> {
        match section {
            Section::Tools => TOOL_GROUPS.iter().flat_map(tool_ids).collect(),
            Section::Mcp => self
                .mcp
                .read(cx)
                .servers()
                .iter()
                .map(|s| s.id.clone())
                .collect(),
            Section::Skills => skills::load().into_iter().map(|s| s.name).collect(),
        }
    }

    fn set_all(&mut self, section: Section, all: bool, cx: &mut Context<Self>) {
        // Turning "All" off starts from everything there is, to narrow down.
        let ids = (!all).then(|| self.all_ids(section, cx));
        self.update_form(cx, |form| *form.list(section) = ids);
    }

    fn set_items(&mut self, section: Section, ids: Vec<String>, on: bool, cx: &mut Context<Self>) {
        self.update_form(cx, |form| {
            if let Some(list) = form.list(section) {
                for id in ids {
                    if on {
                        list.insert(id);
                    } else {
                        list.remove(&id);
                    }
                }
            }
        });
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        let Some(form) = &self.form else {
            return;
        };
        let Some(config) = self.draft(form, cx) else {
            if let Some(form) = &mut self.form {
                form.error = Some("Choose a model.".into());
            }
            cx.notify();
            return;
        };
        let sandbox = form.sandbox.clone();
        let (editing, icon) = (form.editing.clone(), form.icon.clone());
        let result = agents::change(cx, || match &editing {
            Some(id) => agents::update(id, config, icon).map(|()| id.clone()),
            None => agents::create(
                config,
                match icon {
                    IconChange::Set(icon) => Some(icon),
                    _ => None,
                },
            ),
        });
        match result {
            Ok(id) => {
                // The editor stays on the agent it saved.
                if let Some(form) = &mut self.form {
                    form.editing = Some(id);
                    form.icon = IconChange::Keep;
                    form.error = None;
                }
                // Built ahead, so the agent's first session starts at once.
                let sandbox = sandbox.and_then(|id| self.sandboxes.read(cx).get(&id).cloned());
                if let Some(sandbox) = sandbox
                    && let Ok(config) = &sandbox.config
                    && let Some(dockerfile) = &sandbox.dockerfile
                {
                    images::hub(cx).update(cx, |hub, cx| {
                        if hub.status(&sandbox.id, dockerfile) == images::ImageStatus::NotBuilt {
                            hub.build(&sandbox.id, dockerfile, config.runtime, false, cx);
                        }
                    });
                }
            }
            Err(err) => {
                if let Some(form) = &mut self.form {
                    form.error = Some(format!("{err:#}"));
                }
            }
        }
        cx.notify();
    }

    fn report(&mut self, result: anyhow::Result<()>, cx: &mut Context<Self>) {
        self.error = result.err().map(|e| format!("{e:#}"));
        cx.notify();
    }

    /// "Codex · GPT-5 · High effort".
    fn describe(&self, config: &AgentConfig, cx: &App) -> String {
        let providers = self.providers.read(cx);
        let model = providers
            .models_for(config.harness)
            .iter()
            .find(|c| c.provider_id == config.provider && c.model.id == config.model)
            .map_or_else(
                || config.model.clone(),
                |c| c.model.display_name().to_string(),
            );
        let effort = match &config.effort {
            Some(effort) => {
                let label = providers
                    .effort_capabilities(config.harness, &config.provider, Some(&config.model))
                    .map_or_else(|| capitalize(effort), |caps| caps.label(effort));
                format!("{label} effort")
            }
            None => "Default effort".into(),
        };
        format!("{} · {model} · {effort}", config.harness.label())
    }

    /// The agents, an icon and a name each (the reviewer marked), and under
    /// them the agent that reviews tickets in Code Review.
    fn render_list(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let agents = self.hub.read(cx).agents().to_vec();
        let reviewer = code_review::agent_id(cx);
        let selected = self.form.as_ref().and_then(|f| f.editing.clone());
        let adding = self.form.as_ref().is_some_and(|f| f.editing.is_none());
        let picker = AgentPicker::new("review-agent", reviewer.clone(), Some(&self.hub), cx)
            .none_label("Not set")
            .tooltip("Reviews a ticket's changes when it moves to Code Review")
            .on_select(code_review::set);
        let rows: Vec<AnyElement> = agents
            .iter()
            .map(|agent| {
                let on = selected.as_deref() == Some(agent.id.as_str());
                let id = agent.id.clone();
                let summary = match &agent.config {
                    Ok(config) => self.describe(config, cx),
                    Err(err) => err.clone(),
                };
                crate::design::button(SharedString::from(format!("agent-edit-{}", agent.id)))
                    .ghost()
                    .w_full()
                    .h(px(36.))
                    .px_2()
                    .justify_start()
                    .when(on, |b| b.selected(true))
                    .tooltip(summary)
                    .child(
                        h_flex()
                            .w_full()
                            .gap_2()
                            .child(agent_icon(agent.icon.clone(), px(20.)))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_sm()
                                    .when(on, |d| d.font_medium())
                                    .child(agent.name().to_string()),
                            )
                            .when(agent.config.is_err(), |d| {
                                d.child(
                                    gpui_kit::component::Icon::new(IconName::TriangleAlert)
                                        .size(px(14.))
                                        .text_color(theme.danger),
                                )
                            })
                            .when(reviewer.as_deref() == Some(agent.id.as_str()), |d| {
                                d.child(
                                    gpui_kit::component::Icon::new(
                                        gpui_kit::assets::IconName::GitPullRequest,
                                    )
                                    .size(px(14.))
                                    .text_color(theme.muted_foreground),
                                )
                            }),
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.select(Some(id.clone()), window, cx)
                    }))
                    .into_any_element()
            })
            .collect();
        v_flex()
            .w(px(200.))
            .flex_shrink_0()
            .gap_0p5()
            .child(
                h_flex()
                    .pb_1()
                    .justify_between()
                    .child(
                        div()
                            .text_xs()
                            .font_medium()
                            .text_color(theme.muted_foreground)
                            .child("Agents"),
                    )
                    .child(
                        crate::design::compact_button("agent-add")
                            .icon(IconName::Plus)
                            .xsmall()
                            .ghost()
                            .tooltip("New agent")
                            .on_click(
                                cx.listener(|this, _, window, cx| this.select(None, window, cx)),
                            ),
                    ),
            )
            .children(rows)
            .when(adding, |d| {
                d.child(
                    h_flex()
                        .h(px(36.))
                        .px_2()
                        .gap_2()
                        .rounded(theme.radius)
                        .bg(theme.sidebar_accent)
                        .text_sm()
                        .font_medium()
                        .child(gpui_kit::component::Icon::new(IconName::Plus).size(px(12.)))
                        .child("New agent"),
                )
            })
            .child(
                v_flex()
                    .pt_4()
                    .gap_1()
                    .child(
                        h_flex()
                            .gap_1()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(
                                gpui_kit::component::Icon::new(
                                    gpui_kit::assets::IconName::GitPullRequest,
                                )
                                .size(px(12.)),
                            )
                            .child("Code review"),
                    )
                    .child(h_flex().child(picker)),
            )
            .into_any_element()
    }

    fn render_effort(&self, form: &AgentForm, cx: &mut Context<Self>) -> Option<AnyElement> {
        let caps = self
            .providers
            .read(cx)
            .effort_capabilities(form.harness, &form.provider, form.model.as_deref())
            .filter(|c| !c.levels.is_empty())?;
        let selected = form.effort.clone();
        let label = selected
            .as_deref()
            .map(|e| caps.label(e))
            .unwrap_or_else(|| "Default".into());
        let weak = cx.entity().downgrade();
        Some(
            crate::design::button("agent-effort")
                .secondary()
                .small()
                .label(format!("Effort: {label}"))
                .dropdown_caret(true)
                .tooltip("Model effort")
                .dropdown_menu(move |mut menu, _, _| {
                    menu = menu.check_side(Side::Right);
                    let levels = std::iter::once((None, "Default".to_string())).chain(
                        caps.levels
                            .iter()
                            .map(|l| (Some(l.id.clone()), l.label.clone())),
                    );
                    for (id, label) in levels {
                        let weak = weak.clone();
                        menu =
                            menu.item(PopupMenuItem::new(label).checked(selected == id).on_click(
                                move |_, _, cx| {
                                    let id = id.clone();
                                    weak.update(cx, |this, cx| {
                                        this.update_form(cx, |form| form.effort = id)
                                    })
                                    .ok();
                                },
                            ));
                    }
                    menu
                })
                .into_any_element(),
        )
    }

    /// A section's "All" switch and, when it is off, its checklist of `items`.
    #[allow(clippy::too_many_arguments)]
    fn render_section(
        &self,
        section: Section,
        title: &'static str,
        all_label: &'static str,
        list: &Option<BTreeSet<String>>,
        items: Vec<Item>,
        empty: &'static str,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let key = match section {
            Section::Tools => "tools",
            Section::Mcp => "mcp",
            Section::Skills => "skills",
        };
        crate::allow_list::render(
            crate::allow_list::AllowList {
                id: "agent",
                key,
                title,
                all_label,
                list,
                empty,
                disabled: false,
            },
            items,
            theme,
            cx,
            move |this: &mut Self, all, _, cx| this.set_all(section, all, cx),
            move |this: &mut Self, ids, on, _, cx| this.set_items(section, ids, on, cx),
        )
    }

    /// The checklist items of `section`.
    fn items(&self, section: Section, cx: &mut Context<Self>) -> Vec<Item> {
        match section {
            Section::Tools => TOOL_GROUPS
                .iter()
                .flat_map(|group| {
                    let group_note = (!crate::girard_tools::enabled(group.id, cx))
                        .then_some("Off in Girard tools");
                    let mut rows = vec![Item {
                        ids: tool_ids(group),
                        label: group.name.to_string(),
                        detail: None,
                        note: group_note,
                        indented: false,
                    }];
                    rows.extend(group.tools.iter().map(|tool| {
                        let note = (group_note.is_none()
                            && !crate::girard_tools::enabled(tool.name, cx))
                        .then_some("Off in Girard tools");
                        Item {
                            ids: vec![tool.name.to_string()],
                            label: tool.name.to_string(),
                            detail: None,
                            note: note.or(group_note),
                            indented: true,
                        }
                    }));
                    rows
                })
                .collect(),
            Section::Mcp => self
                .mcp
                .read(cx)
                .servers()
                .iter()
                .map(|s| Item {
                    ids: vec![s.id.clone()],
                    label: s.name.clone(),
                    detail: (s.name != s.id).then(|| s.id.clone()),
                    note: (!s.enabled).then_some("Off in MCP servers"),
                    indented: false,
                })
                .collect(),
            Section::Skills => skills::hub(cx)
                .read(cx)
                .skills()
                .iter()
                .map(|s| Item {
                    ids: vec![s.name.clone()],
                    label: s.name.clone(),
                    detail: None,
                    note: (!s.enabled).then_some("Off in Skills"),
                    indented: false,
                })
                .collect(),
        }
    }

    /// An allow-list as one line (what it allows, and Change…), or as its
    /// checklist while it's the open one.
    fn render_access(
        &self,
        form: &AgentForm,
        section: Section,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (key, title, all_label, one, many, empty) = match section {
            Section::Tools => (
                "tools",
                "Girard tools",
                "All tools",
                "tool",
                "tools",
                "Girard offers no tools to project sessions.",
            ),
            Section::Mcp => (
                "mcp",
                "MCP servers",
                "All servers",
                "server",
                "servers",
                "No MCP servers are set up. Add them in the MCP servers section.",
            ),
            Section::Skills => (
                "skills",
                "Skills",
                "All skills",
                "skill",
                "skills",
                "No global skills yet. Add them in the Skills section.",
            ),
        };
        let list = match section {
            Section::Tools => &form.girard_tools,
            Section::Mcp => &form.mcp_servers,
            Section::Skills => &form.skills,
        };
        let open = self.open_access == Some(section);
        let checklist = open.then(|| {
            let items = self.items(section, cx);
            self.render_section(section, title, all_label, list, items, empty, theme, cx)
        });
        v_flex()
            .gap_2()
            .py_2()
            .border_t_1()
            .border_color(theme.border)
            .child(
                h_flex()
                    .gap_3()
                    .child(div().flex_1().text_sm().font_medium().child(title))
                    .child(
                        div()
                            .text_sm()
                            .text_color(theme.muted_foreground)
                            .child(count(list, one, many)),
                    )
                    .child(
                        crate::design::compact_button(SharedString::from(format!(
                            "agent-access-{key}"
                        )))
                        .label(if open { "Done" } else { "Change…" })
                        .xsmall()
                        .ghost()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.open_access =
                                (this.open_access != Some(section)).then_some(section);
                            cx.notify();
                        })),
                    ),
            )
            .children(checklist)
            .into_any_element()
    }

    /// The chosen agent, editable in place: icon and name, what it runs on,
    /// its isolation and what it may use.
    fn render_editor(&self, form: &AgentForm, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let providers = self.providers.read(cx);
        let weak = cx.entity().downgrade();
        let harness = HarnessPicker::new("agent-harness", Some(form.harness), providers)
            .tooltip("Harness")
            .on_select({
                let weak = weak.clone();
                move |kind, _, cx| {
                    weak.update(cx, |this, cx| this.select_harness(kind, cx))
                        .ok();
                }
            });
        let model = ModelPicker::new(
            "agent-model",
            providers.models_for(form.harness),
            &form.provider,
            form.model.as_deref(),
        )
        .placeholder("Choose model")
        .max_w(px(280.))
        .tooltip("Model")
        .on_select({
            let weak = weak.clone();
            move |choice, _, cx| {
                let (provider, model) = (choice.provider_id.clone(), choice.model.id.clone());
                weak.update(cx, |this, cx| {
                    let caps = this.providers.read(cx).effort_capabilities(
                        this.form
                            .as_ref()
                            .map_or_else(HarnessKind::default, |f| f.harness),
                        &provider,
                        Some(&model),
                    );
                    this.update_form(cx, |form| {
                        form.provider = provider;
                        form.model = Some(model);
                        if form
                            .effort
                            .as_deref()
                            .is_some_and(|e| !caps.as_ref().is_some_and(|c| c.supports(e)))
                        {
                            form.effort = None;
                        }
                    })
                })
                .ok();
            }
        });
        let effort = self.render_effort(form, cx);
        let dirty = self.dirty(cx);
        let editing = form.editing.clone();

        let menu = editing.clone().map(|id| {
            let this = weak.clone();
            let has_icon = form.icon_preview.is_some();
            crate::design::compact_button("agent-menu")
                .icon(IconName::Ellipsis)
                .xsmall()
                .ghost()
                .dropdown_menu(move |menu, _, _| {
                    let (remove_icon, delete) = (this.clone(), this.clone());
                    let id = id.clone();
                    menu.when(has_icon, |menu| {
                        menu.item(PopupMenuItem::new("Remove icon").on_click(move |_, _, cx| {
                            remove_icon
                                .update(cx, |this, cx| {
                                    this.update_form(cx, |form| {
                                        form.icon = IconChange::Remove;
                                        form.icon_preview = None;
                                    })
                                })
                                .ok();
                        }))
                        .separator()
                    })
                    .item(
                        PopupMenuItem::new("Delete agent…")
                            .icon(gpui_kit::component::Icon::new(
                                gpui_kit::assets::IconName::Trash,
                            ))
                            .on_click(move |_, _, cx| {
                                let id = id.clone();
                                delete
                                    .update(cx, |this, cx| {
                                        this.confirm_delete = Some(id);
                                        cx.notify();
                                    })
                                    .ok();
                            }),
                    )
                })
        });
        let confirm = editing
            .as_ref()
            .filter(|id| self.confirm_delete.as_ref() == Some(*id))
            .map(|id| {
                let delete = id.clone();
                h_flex()
                    .gap_2()
                    .px_2()
                    .py_1p5()
                    .rounded(theme.radius)
                    .bg(theme.danger.opacity(0.08))
                    .border_1()
                    .border_color(theme.danger.opacity(0.5))
                    .text_sm()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child("Delete this agent? Sessions using it keep running."),
                    )
                    .child(
                        crate::design::compact_button("agent-keep")
                            .label("Keep")
                            .xsmall()
                            .secondary()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.confirm_delete = None;
                                cx.notify();
                            })),
                    )
                    .child(
                        crate::design::compact_button("agent-delete")
                            .label("Delete")
                            .xsmall()
                            .danger()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.confirm_delete = None;
                                let result = agents::change(cx, || agents::delete(&delete));
                                if result.is_ok() {
                                    images::hub(cx).read(cx).remove_home(&delete);
                                    this.form = None;
                                }
                                this.report(result, cx);
                            })),
                    )
            });
        let label = |text: &'static str| div().text_sm().font_medium().child(text);

        v_flex()
            .flex_1()
            .min_w_0()
            .gap_4()
            .pl_4()
            .border_l_1()
            .border_color(theme.border)
            .child(
                h_flex()
                    .gap_3()
                    .child(agent_icon(form.icon_preview.clone(), px(40.)))
                    .child(div().flex_1().child(Input::new(&form.name).small()))
                    .child(
                        crate::design::compact_button("agent-icon-choose")
                            .label("Change icon…")
                            .xsmall()
                            .ghost()
                            .tooltip("An SVG or PNG file")
                            .on_click(
                                cx.listener(|this, _, window, cx| this.pick_icon(window, cx)),
                            ),
                    )
                    .children(menu),
            )
            .children(confirm)
            .child(
                v_flex().gap_1().child(label("Runs on")).child(
                    h_flex()
                        .gap_2()
                        .flex_wrap()
                        .child(harness)
                        .child(model)
                        .children(effort),
                ),
            )
            .child(self.render_isolation(form, theme, cx))
            .children(
                editing
                    .as_ref()
                    .and_then(|id| self.hub.read(cx).get(id).cloned())
                    .and_then(|agent| self.render_card_sandbox(&agent, theme, cx)),
            )
            .child(
                v_flex()
                    .child(
                        div()
                            .pb_1()
                            .text_xs()
                            .font_medium()
                            .text_color(theme.muted_foreground)
                            .child("What it may use"),
                    )
                    .child(self.render_access(form, Section::Tools, theme, cx))
                    .child(self.render_access(form, Section::Mcp, theme, cx))
                    .child(self.render_access(form, Section::Skills, theme, cx)),
            )
            .when_some(form.error.clone(), |d, err| {
                d.child(div().text_xs().text_color(theme.danger).child(err))
            })
            .child(
                h_flex()
                    .gap_2()
                    .justify_end()
                    .when(dirty, |d| {
                        d.child(
                            div()
                                .flex_1()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child("Unsaved changes"),
                        )
                    })
                    .child(
                        crate::design::button("agent-cancel")
                            .label(if editing.is_some() {
                                "Revert"
                            } else {
                                "Cancel"
                            })
                            .small()
                            .secondary()
                            .disabled(editing.is_some() && !dirty)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                if editing.is_some() {
                                    this.open_form(editing.clone(), window, cx)
                                } else {
                                    this.form = None;
                                    cx.notify();
                                }
                            })),
                    )
                    .child(
                        crate::design::button("agent-save")
                            .label(if form.editing.is_some() {
                                "Save"
                            } else {
                                "Add agent"
                            })
                            .small()
                            .primary()
                            .disabled(form.editing.is_some() && !dirty)
                            .on_click(cx.listener(|this, _, _, cx| this.save(cx))),
                    ),
            )
            .into_any_element()
    }
}

impl Render for AgentSettings {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        // The editor shows an agent whenever there is one to show.
        let first = self.hub.read(cx).agents().first().map(|a| a.id.clone());
        if self.form.is_none() && first.is_some() {
            cx.defer_in(window, move |this, window, cx| {
                if this.form.is_none() {
                    this.open_form(first.clone(), window, cx);
                }
            });
        }
        let pane = match &self.form {
            Some(form) => self.render_editor(form, &theme, cx),
            None => div()
                .flex_1()
                .pl_4()
                .border_l_1()
                .border_color(theme.border)
                .text_sm()
                .text_color(theme.muted_foreground)
                .child("No agents yet. Start one with +.")
                .into_any_element(),
        };
        let list = self.render_list(&theme, cx);
        v_flex()
            .gap_3()
            .child(div().text_sm().text_color(theme.muted_foreground).child(
                "Presets for sessions and tickets: a harness and model, where it runs, \
                         and what the agent may use. Pick one in the composer or the ticket form.",
            ))
            .when_some(self.error.clone(), |d, err| {
                d.child(div().text_xs().text_color(theme.danger).child(err))
            })
            .child(h_flex().items_start().gap_4().child(list).child(pane))
    }
}
