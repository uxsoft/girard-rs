//! The "Agents" settings tab: presets of a harness, model and effort that
//! limit a session's Wisp tools, MCP servers and skills, with a form to add
//! or edit one, and the agent that reviews tickets in Code Review.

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
use gpui_kit::component::{Disableable as _, StyledExt as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

mod isolation;

use crate::{
    agent_picker::{AgentPicker, agent_icon},
    agents::{self, Agent, AgentConfig, AgentHub, Icon, IconChange},
    allow_list::Item,
    code_editor::{self, CodeEditor, CodeEditorEvent},
    code_review,
    containers::{self, ContainerConfig, ContainerRuntime, images},
    harness_picker::HarnessPicker,
    harnesses,
    local_server::TOOL_GROUPS,
    mcp::McpHub,
    model_picker::ModelPicker,
    provider_hub::ProviderHub,
    skills,
};

/// One of the form's allow-lists.
#[derive(Clone, Copy, PartialEq, Eq)]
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
    wisp_tools: Option<BTreeSet<String>>,
    mcp_servers: Option<BTreeSet<String>>,
    skills: Option<BTreeSet<String>>,
    /// What saving does to the icon.
    icon: IconChange,
    /// The icon shown in the form: the chosen one, or the saved one.
    icon_preview: Option<PathBuf>,
    /// How the agent is isolated; `None` runs it on this computer.
    container: Option<ContainerRuntime>,
    dockerfile: Entity<CodeEditor>,
    /// The image build's log is open.
    show_log: bool,
    error: Option<String>,
    _subscriptions: Vec<Subscription>,
}

impl AgentForm {
    fn list(&mut self, section: Section) -> &mut Option<BTreeSet<String>> {
        match section {
            Section::Tools => &mut self.wisp_tools,
            Section::Mcp => &mut self.mcp_servers,
            Section::Skills => &mut self.skills,
        }
    }
}

pub struct AgentSettings {
    hub: Entity<AgentHub>,
    providers: Entity<ProviderHub>,
    mcp: Entity<McpHub>,
    form: Option<AgentForm>,
    /// The agent whose Delete button was pressed once and awaits confirmation.
    confirm_delete: Option<String>,
    error: Option<String>,
    /// Podman, which isolating agents needs, and whether it runs MicroVMs.
    podman: Option<PathBuf>,
    krun: bool,
    _subscriptions: Vec<Subscription>,
}

/// The ids of the Wisp tools an agent can allow: those of project sessions,
/// and groups without tools of their own.
fn tool_ids(group: &crate::local_server::ToolGroup) -> Vec<String> {
    if group.tools.is_empty() {
        vec![group.id.to_string()]
    } else {
        group.tools.iter().map(|t| t.name.to_string()).collect()
    }
}

/// "All Wisp tools", "No Wisp tools", "1 Wisp tool", "3 Wisp tools".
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

/// What an agent's allow-lists come to, for its card.
fn limits(config: &AgentConfig) -> String {
    [
        count(&config.wisp_tools, "Wisp tool", "Wisp tools"),
        count(&config.mcp_servers, "MCP server", "MCP servers"),
        count(&config.skills, "skill", "skills"),
    ]
    .join(" · ")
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
        let images = images::hub(cx);
        // Images may have been built or removed outside Wisp.
        images.update(cx, |images, cx| images.refresh(false, cx));
        let subscriptions = vec![
            cx.observe(&hub, |_, _, cx| cx.notify()),
            cx.observe(&providers, |_, _, cx| cx.notify()),
            cx.observe(&mcp, |_, _, cx| cx.notify()),
            cx.observe(&images, |_, _, cx| cx.notify()),
            cx.observe_global::<code_review::CodeReviewPrefs>(|_, cx| cx.notify()),
        ];
        Self {
            hub,
            providers,
            mcp,
            form: None,
            confirm_delete: None,
            error: None,
            podman: containers::podman_path(),
            krun: containers::krun_available(),
            _subscriptions: subscriptions,
        }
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
        let harness = config.as_ref().map(|c| c.harness);
        let dockerfile_text = existing
            .as_ref()
            .and_then(|a| a.dockerfile.clone())
            .unwrap_or_else(|| {
                containers::templates::default_dockerfile(harness.unwrap_or_default())
            });
        let dockerfile = cx.new(|cx| {
            CodeEditor::new(
                dockerfile_text,
                code_editor::Options::language(code_editor::DOCKERFILE).lines(16),
                window,
                cx,
            )
        });
        let subscriptions = vec![
            cx.subscribe(&name, |this, _, e: &InputEvent, cx| {
                if let InputEvent::Change = e
                    && let Some(form) = &mut this.form
                    && form.error.take().is_some()
                {
                    cx.notify();
                }
            }),
            cx.subscribe(&dockerfile, |this, _, e: &CodeEditorEvent, cx| match e {
                CodeEditorEvent::Changed => {
                    if let Some(form) = &mut this.form {
                        form.error = None;
                    }
                    cx.notify();
                }
                CodeEditorEvent::Save => this.save(cx),
            }),
        ];
        let form = match config {
            Some(config) => AgentForm {
                editing: id,
                name,
                harness: config.harness,
                provider: config.provider,
                model: Some(config.model),
                effort: config.effort,
                wisp_tools: config.wisp_tools,
                mcp_servers: config.mcp_servers,
                skills: config.skills,
                icon: IconChange::Keep,
                icon_preview: existing.and_then(|a| a.icon),
                container: config.container.map(|c| c.runtime),
                dockerfile,
                show_log: false,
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
                let template = containers::templates::default_dockerfile(harness);
                dockerfile.update(cx, |editor, cx| editor.set_text(template, window, cx));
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
                    wisp_tools: None,
                    mcp_servers: None,
                    skills: None,
                    icon: IconChange::Keep,
                    icon_preview: None,
                    container: None,
                    dockerfile,
                    show_log: false,
                    error: None,
                    _subscriptions: subscriptions,
                }
            }
        };
        self.form = Some(form);
        self.confirm_delete = None;
        cx.notify();
    }

    fn update_form(&mut self, cx: &mut Context<Self>, f: impl FnOnce(&mut AgentForm)) {
        if let Some(form) = &mut self.form {
            f(form);
            form.error = None;
            cx.notify();
        }
    }

    fn select_harness(
        &mut self,
        harness: HarnessKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // An untouched template follows the harness.
        if let Some(form) = &self.form
            && form.harness != harness
            && form.dockerfile.read(cx).text(cx)
                == containers::templates::default_dockerfile(form.harness)
        {
            let template = containers::templates::default_dockerfile(harness);
            form.dockerfile
                .update(cx, |editor, cx| editor.replace_text(template, window, cx));
        }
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
        let Some(model) = form.model.clone() else {
            if let Some(form) = &mut self.form {
                form.error = Some("Choose a model.".into());
            }
            cx.notify();
            return;
        };
        let config = AgentConfig {
            name: form.name.read(cx).value().to_string(),
            harness: form.harness,
            provider: form.provider.clone(),
            model,
            effort: form.effort.clone(),
            wisp_tools: form.wisp_tools.clone(),
            mcp_servers: form.mcp_servers.clone(),
            skills: form.skills.clone(),
            container: form.container.map(|runtime| ContainerConfig { runtime }),
        };
        let runtime = form.container;
        let dockerfile = form.dockerfile.read(cx).text(cx);
        if runtime.is_some() && dockerfile.trim().is_empty() {
            if let Some(form) = &mut self.form {
                form.error = Some("Write a Dockerfile for the container.".into());
            }
            cx.notify();
            return;
        }
        let (editing, icon) = (form.editing.clone(), form.icon.clone());
        let result = agents::change(cx, || {
            let id = match &editing {
                Some(id) => {
                    agents::update(id, config, icon)?;
                    id.clone()
                }
                None => agents::create(
                    config,
                    match icon {
                        IconChange::Set(icon) => Some(icon),
                        _ => None,
                    },
                )?,
            };
            // Kept when the container is turned off, for turning it back on.
            if runtime.is_some() {
                agents::set_dockerfile(&id, Some(&dockerfile))?;
            }
            Ok(id)
        });
        match result {
            Ok(id) => {
                self.form = None;
                // Built ahead, so the agent's first session starts at once.
                if let Some(runtime) = runtime
                    && self.podman.is_some()
                {
                    images::hub(cx).update(cx, |hub, cx| {
                        let status = hub.status(&id, &dockerfile);
                        if matches!(
                            status,
                            images::ImageStatus::NotBuilt
                                | images::ImageStatus::Unknown
                                | images::ImageStatus::Failed(_)
                                | images::ImageStatus::Cancelled
                        ) {
                            hub.build(&id, &dockerfile, runtime, false, cx);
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

    /// The agent that reviews tickets in Code Review.
    fn render_code_review(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let picker = AgentPicker::new(
            "review-agent",
            code_review::agent_id(cx),
            Some(&self.hub),
            cx,
        )
        .none_label("Not set")
        .tooltip("Code review agent")
        .on_select(code_review::set);
        v_flex()
            .gap_2()
            .pb_4()
            .border_b_1()
            .border_color(theme.border)
            .child(div().text_sm().font_medium().child("Code review"))
            .child(
                div()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child("Reviews a ticket's changes when it moves to Code Review."),
            )
            .child(h_flex().child(picker))
            .into_any_element()
    }

    fn render_agent(
        &self,
        agent: &Agent,
        busy: bool,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = agent.id.clone();
        let btn = |suffix: &str| SharedString::from(format!("agent-{suffix}-{id}"));
        let (edit, delete) = (id.clone(), id.clone());
        let confirming = self.confirm_delete.as_deref() == Some(id.as_str());
        let details = match &agent.config {
            Ok(config) => v_flex()
                .gap_0p5()
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(self.describe(config, cx)),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(limits(config)),
                )
                .children(self.render_card_container(agent, busy, theme, cx)),
            Err(err) => v_flex().child(div().text_xs().text_color(theme.danger).child(err.clone())),
        };
        h_flex()
            .gap_3()
            .p_3()
            .rounded(theme.radius)
            .border_1()
            .border_color(theme.border)
            .child(agent_icon(agent.icon.clone(), px(32.)))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_0p5()
                    .child(
                        div()
                            .font_semibold()
                            .text_sm()
                            .child(agent.name().to_string()),
                    )
                    .child(details)
                    .when_some(agent.icon_error.clone(), |d, err| {
                        d.child(
                            div()
                                .text_xs()
                                .text_color(theme.danger)
                                .child(format!("Icon: {err}")),
                        )
                    }),
            )
            .child(
                h_flex()
                    .gap_1()
                    .flex_shrink_0()
                    .when(agent.config.is_ok(), |d| {
                        d.child(
                            crate::design::compact_button(btn("edit"))
                                .label("Edit")
                                .xsmall()
                                .ghost()
                                .disabled(busy)
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.open_form(Some(edit.clone()), window, cx)
                                })),
                        )
                    })
                    .child(
                        crate::design::compact_button(btn("remove"))
                            .map(|b| {
                                if confirming {
                                    b.label("Confirm delete").danger()
                                } else {
                                    b.icon(IconName::Delete).ghost().tooltip("Delete agent")
                                }
                            })
                            .xsmall()
                            .disabled(busy)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if this.confirm_delete.as_deref() == Some(delete.as_str()) {
                                    this.confirm_delete = None;
                                    let result = agents::change(cx, || agents::delete(&delete));
                                    if result.is_ok() {
                                        images::hub(cx)
                                            .update(cx, |hub, cx| hub.remove_agent(&delete, cx));
                                    }
                                    this.report(result, cx);
                                } else {
                                    this.confirm_delete = Some(delete.clone());
                                    cx.notify();
                                }
                            })),
                    ),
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

    fn render_form(&self, form: &AgentForm, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let label = |text: &'static str| {
            div()
                .w(crate::design::layout_px(88.))
                .flex_shrink_0()
                .text_sm()
                .text_color(theme.muted_foreground)
                .child(text)
        };
        let providers = self.providers.read(cx);
        let weak = cx.entity().downgrade();
        let harness = HarnessPicker::new("agent-harness", Some(form.harness), providers)
            .tooltip("Harness")
            .on_select({
                let weak = weak.clone();
                move |kind, window, cx| {
                    weak.update(cx, |this, cx| this.select_harness(kind, window, cx))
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

        let tool_items = TOOL_GROUPS
            .iter()
            .flat_map(|group| {
                let group_note =
                    (!crate::wisp_tools::enabled(group.id, cx)).then_some("Off in Wisp tools");
                let mut rows = vec![Item {
                    ids: tool_ids(group),
                    label: group.name.to_string(),
                    detail: None,
                    note: group_note,
                    indented: false,
                }];
                rows.extend(group.tools.iter().map(|tool| {
                    let note = (group_note.is_none() && !crate::wisp_tools::enabled(tool.name, cx))
                        .then_some("Off in Wisp tools");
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
            .collect();
        let mcp_items = self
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
            .collect();
        let skill_items = skills::hub(cx)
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
            .collect();

        v_flex()
            .gap_3()
            .p_3()
            .rounded(theme.radius)
            .border_1()
            .border_color(theme.ring)
            .child(
                div()
                    .font_semibold()
                    .text_sm()
                    .child(if form.editing.is_some() {
                        "Edit agent"
                    } else {
                        "Add agent"
                    }),
            )
            .child(
                h_flex()
                    .gap_1()
                    .child(label("Name"))
                    .child(Input::new(&form.name).small().h(px(crate::design::CONTROL))),
            )
            .child(
                h_flex().gap_1().child(label("Icon")).child(
                    h_flex()
                        .gap_2()
                        .child(agent_icon(form.icon_preview.clone(), px(48.)))
                        .child(
                            crate::design::button("agent-icon-choose")
                                .label("Choose image…")
                                .small()
                                .secondary()
                                .tooltip("An SVG or PNG file")
                                .on_click(
                                    cx.listener(|this, _, window, cx| this.pick_icon(window, cx)),
                                ),
                        )
                        .when(form.icon_preview.is_some(), |d| {
                            d.child(
                                crate::design::button("agent-icon-remove")
                                    .label("Remove")
                                    .small()
                                    .ghost()
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.update_form(cx, |form| {
                                            form.icon = IconChange::Remove;
                                            form.icon_preview = None;
                                        })
                                    })),
                            )
                        }),
                ),
            )
            .child(
                h_flex().gap_1().child(label("Runs on")).child(
                    h_flex()
                        .gap_2()
                        .flex_wrap()
                        .child(harness)
                        .child(model)
                        .children(effort),
                ),
            )
            .child(self.render_isolation(form, theme, cx))
            .child(self.render_section(
                Section::Tools,
                "Wisp tools",
                "All tools",
                &form.wisp_tools,
                tool_items,
                "Wisp offers no tools to project sessions.",
                theme,
                cx,
            ))
            .child(self.render_section(
                Section::Mcp,
                "MCP servers",
                "All servers",
                &form.mcp_servers,
                mcp_items,
                "No MCP servers are set up. Add them in the MCP servers tab.",
                theme,
                cx,
            ))
            .child(self.render_section(
                Section::Skills,
                "Skills",
                "All skills",
                &form.skills,
                skill_items,
                "No global skills yet. Add them in the Skills tab.",
                theme,
                cx,
            ))
            .when_some(form.error.clone(), |d, err| {
                d.child(div().text_xs().text_color(theme.danger).child(err))
            })
            .child(
                h_flex()
                    .gap_2()
                    .justify_end()
                    .child(
                        crate::design::button("agent-cancel")
                            .label("Cancel")
                            .small()
                            .ghost()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.form = None;
                                cx.notify();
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
                            .on_click(cx.listener(|this, _, _, cx| this.save(cx))),
                    ),
            )
            .into_any_element()
    }
}

impl Render for AgentSettings {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let agents = self.hub.read(cx).agents().to_vec();
        let form = self.form.take();
        let mut list = v_flex()
            .gap_2()
            .child(self.render_code_review(&theme, cx))
            .child(
                div()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child(format!(
                        "Presets for new sessions and tickets: a harness, model and effort, and \
                         the Wisp tools, MCP servers and skills the agent may use. Pick one in \
                         the composer or the ticket form. Kept in {}.",
                        agents::dir().display()
                    )),
            )
            .when_some(self.error.clone(), |d, err| {
                d.child(div().text_xs().text_color(theme.danger).child(err))
            });
        for agent in &agents {
            list = list.child(match &form {
                Some(form) if form.editing.as_deref() == Some(agent.id.as_str()) => {
                    self.render_form(form, &theme, cx)
                }
                _ => self.render_agent(agent, form.is_some(), &theme, cx),
            });
        }
        match &form {
            Some(form) if form.editing.is_none() => {
                list = list.child(self.render_form(form, &theme, cx))
            }
            Some(_) => {}
            None => {
                list = list.child(
                    h_flex().child(
                        crate::design::button("agent-add")
                            .icon(IconName::Plus)
                            .label("Add agent")
                            .small()
                            .secondary()
                            .on_click(
                                cx.listener(|this, _, window, cx| this.open_form(None, window, cx)),
                            ),
                    ),
                )
            }
        }
        self.form = form;
        list
    }
}
