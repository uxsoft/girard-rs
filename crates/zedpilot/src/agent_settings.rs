//! Agent configuration editor; files are the source of truth.
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Sizable as _, StyledExt as _, WindowExt as _,
    button::ButtonVariants as _,
    h_flex,
    input::{Input, InputState, Textarea, TextareaState},
    tab::{Tab, TabBar},
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::{
    agents::{self, AgentConfig, AgentHub},
    mcp::{McpHub, McpServerConfig},
    mcp_settings::McpSettings,
};

const TABS: [&str; 6] = [
    "Identity",
    "Instructions",
    "Skills",
    "MCP",
    "Memory",
    "Repository",
];

pub enum AgentSettingsEvent {
    GenerateIcon(String),
    Remove,
}

pub struct AgentSettings {
    hub: Entity<AgentHub>,
    global_mcp: Entity<McpHub>,
    id: String,
    tab: usize,
    name: Entity<InputState>,
    filename: Entity<InputState>,
    icon_prompt: Entity<InputState>,
    editor: Entity<TextareaState>,
    file: String,
    original: String,
    error: Option<String>,
    saving: bool,
    show_source: bool,
    mcp: Entity<McpSettings>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<AgentSettingsEvent> for AgentSettings {}

impl AgentSettings {
    pub fn new(
        hub: Entity<AgentHub>,
        global_mcp: Entity<McpHub>,
        id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        // Callers check the agent is registered (see Workspace::open_agent_settings).
        let agent = hub.read(cx).entry_for(&id).expect("registered agent");
        let name = agent
            .snapshot
            .as_ref()
            .map(|s| s.config.name.clone())
            .unwrap_or_default();
        let original =
            std::fs::read_to_string(agent.record.path.join("agent.json")).unwrap_or_default();
        let mcp_hub = agent.mcp.clone();
        let mcp = cx.new(|cx| McpSettings::new(mcp_hub.clone(), cx));
        let subscriptions = vec![
            cx.observe(&hub, |_, _, cx| cx.notify()),
            cx.observe(&global_mcp, |_, _, cx| cx.notify()),
            cx.observe(&mcp_hub, |_, _, cx| cx.notify()),
        ];
        Self {
            name: cx.new(|cx| InputState::new(window, cx).default_value(name)),
            filename: cx
                .new(|cx| InputState::new(window, cx).placeholder("skills/my-skill/SKILL.md")),
            icon_prompt: cx
                .new(|cx| InputState::new(window, cx).placeholder("Describe your agent’s icon")),
            editor: cx.new(|cx| {
                TextareaState::new(window, cx)
                    .auto_grow(12, 20)
                    .default_value(original.clone())
            }),
            file: "agent.json".into(),
            original,
            error: None,
            saving: false,
            show_source: false,
            hub,
            global_mcp,
            id,
            tab: 0,
            mcp,
            _subscriptions: subscriptions,
        }
    }

    fn load(&mut self, file: String, window: &mut Window, cx: &mut Context<Self>) {
        if file != self.file && self.has_edits(cx) {
            self.error = Some("Save your changes or reload before opening another file.".into());
            cx.notify();
            return;
        }
        let Some(agent) = self.hub.read(cx).entry_for(&self.id) else {
            return;
        };
        let result = agents::safe_file(&agent.record.path, &file).and_then(|path| {
            match std::fs::read_to_string(path) {
                Ok(text) => Ok(text),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
                Err(e) => Err(e.into()),
            }
        });
        match result {
            Ok(text) => {
                self.file = file;
                self.original = text.clone();
                if self.file == "agent.json"
                    && let Ok(config) = serde_json::from_str::<AgentConfig>(&text)
                {
                    self.name
                        .update(cx, |n, cx| n.set_value(config.name, window, cx));
                }
                self.editor
                    .update(cx, |e, cx| e.set_value(text, window, cx));
                self.error = None;
            }
            Err(e) => self.error = Some(format!("{e:#}")),
        }
        cx.notify();
    }

    fn has_edits(&self, cx: &App) -> bool {
        if self.editor.read(cx).value().as_ref() != self.original {
            return true;
        }
        if self.file == "agent.json"
            && let Ok(config) = serde_json::from_str::<AgentConfig>(&self.original)
        {
            return self.name.read(cx).value().trim() != config.name;
        }
        false
    }

    #[cfg(test)]
    pub(crate) fn preview_tab(&mut self, tab: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.change_tab(tab, window, cx);
    }

    fn change_tab(&mut self, tab: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.has_edits(cx) && matches!(self.tab, 0 | 1 | 2 | 4) {
            self.error = Some("Save your changes or reload the file before switching tabs.".into());
            cx.notify();
            return;
        }
        self.tab = tab;
        self.show_source = tab != 0;
        match tab {
            0 => self.load("agent.json".into(), window, cx),
            1 => self.load("instructions.md".into(), window, cx),
            2 => {
                self.filename.update(cx, |f, cx| {
                    f.set_value("skills/my-skill/SKILL.md", window, cx)
                });
                self.load("skills/README.md".into(), window, cx);
            }
            4 => {
                self.filename
                    .update(cx, |f, cx| f.set_value("memory/notes.md", window, cx));
                self.load("memory/README.md".into(), window, cx);
            }
            _ => {}
        }
        cx.notify();
    }

    fn override_global(
        &mut self,
        mut server: McpServerConfig,
        enabled: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(agent) = self.hub.read(cx).entry_for(&self.id) else {
            return;
        };
        let Some(snapshot) = &agent.snapshot else {
            return;
        };
        let mut file = snapshot.mcp.clone();
        server.enabled = enabled;
        file.servers.retain(|s| s.id != server.id);
        file.servers.push(server);
        let original =
            std::fs::read_to_string(agent.record.path.join("mcp.json")).unwrap_or_default();
        let text = serde_json::to_string_pretty(&file).expect("MCP serialization");
        self.saving = true;
        let task = self.hub.update(cx, |h, cx| {
            h.save_file(&self.id, "mcp.json".into(), text, Some(original), cx)
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.saving = false;
                if let Err(e) = result {
                    this.error = Some(format!("{e:#}"));
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn delete(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.saving {
            return;
        }
        self.saving = true;
        let task = self.hub.update(cx, |h, cx| {
            h.delete_file(&self.id, self.file.clone(), Some(self.original.clone()), cx)
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            this.update_in(cx, |this, window, cx| {
                this.saving = false;
                match result {
                    Ok(()) => {
                        this.original.clear();
                        this.editor.update(cx, |e, cx| e.set_value("", window, cx));
                        this.error = None;
                    }
                    Err(e) => this.error = Some(format!("{e:#}")),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.saving {
            return;
        }
        let mut text = self.editor.read(cx).value().to_string();
        if self.file == "agent.json" {
            let parsed = serde_json::from_str::<AgentConfig>(&text).and_then(|mut config| {
                let name = self.name.read(cx).value().trim().to_string();
                let original_name = serde_json::from_str::<AgentConfig>(&self.original)
                    .map(|c| c.name)
                    .unwrap_or_default();
                if name != original_name {
                    config.name = name;
                }
                serde_json::to_string_pretty(&config)
            });
            match parsed {
                Ok(json) => text = json,
                Err(e) => {
                    self.error = Some(e.to_string());
                    cx.notify();
                    return;
                }
            }
        }
        self.saving = true;
        self.error = None;
        let task = self.hub.update(cx, |h, cx| {
            h.save_file(
                &self.id,
                self.file.clone(),
                text,
                Some(self.original.clone()),
                cx,
            )
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            this.update_in(cx, |this, window, cx| {
                this.saving = false;
                match result {
                    Ok(()) => {
                        if let Some(agent) = this.hub.read(cx).entry_for(&this.id) {
                            this.original =
                                std::fs::read_to_string(agent.record.path.join(&this.file))
                                    .unwrap_or_default();
                            this.editor
                                .update(cx, |e, cx| e.set_value(this.original.clone(), window, cx));
                            if this.file == "agent.json"
                                && let Ok(config) =
                                    serde_json::from_str::<AgentConfig>(&this.original)
                            {
                                this.name
                                    .update(cx, |n, cx| n.set_value(config.name, window, cx));
                            }
                        }
                    }
                    Err(e) => this.error = Some(format!("{e:#}")),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }
}

impl Render for AgentSettings {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let content_height = (window.viewport_size().height - px(264.))
            .min(crate::design::layout_px(490.))
            .max(px(120.));
        let Some(agent) = self.hub.read(cx).entry_for(&self.id) else {
            return div().child("Agent removed").into_any_element();
        };
        let path = agent.record.path.clone();
        let busy = agent.busy || agent.syncing || self.saving;
        let editing_busy = agent.busy || self.saving;
        let snapshot = agent.snapshot.clone();
        let status = agent.sync_status.clone();
        let problem = agent
            .error
            .clone()
            .or_else(|| snapshot.as_ref().and_then(|s| s.icon_error.clone()));
        let files = snapshot
            .as_ref()
            .map(|s| s.files.clone())
            .unwrap_or_default();
        let mut content = v_flex().gap_3();
        self.mcp.update(cx, |m, _| m.read_only = busy);
        if self.tab == 3 {
            let own: Vec<_> = snapshot
                .as_ref()
                .map(|s| s.mcp.servers.iter().map(|s| s.id.clone()).collect())
                .unwrap_or_default();
            content = content.child(div().text_xs().text_color(theme.muted_foreground).child("Global servers are inherited. An agent server with the same ID replaces the global definition, including when disabled. Secret values are stored separately for this agent."));
            for server in self.global_mcp.read(cx).servers().to_vec() {
                let override_server = server.clone();
                let disable_server = server.clone();
                let overridden = own.contains(&server.id);
                content =
                    content.child(
                        h_flex()
                            .gap_2()
                            .text_sm()
                            .child(div().flex_1().child(server.name.clone()))
                            .child(div().text_xs().text_color(theme.muted_foreground).child(
                                if own.contains(&server.id) {
                                    "Overridden"
                                } else if server.enabled {
                                    "Inherited"
                                } else {
                                    "Global disabled"
                                },
                            ))
                            .when(!overridden, |d| {
                                d.child(
                                    crate::design::compact_button(SharedString::from(format!(
                                        "override-{}",
                                        server.id
                                    )))
                                    .label("Override")
                                    .xsmall()
                                    .secondary()
                                    .disabled(busy)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.override_global(override_server.clone(), true, cx)
                                    })),
                                )
                                .child(
                                    crate::design::compact_button(SharedString::from(format!(
                                        "disable-{}",
                                        server.id
                                    )))
                                    .label("Disable for agent")
                                    .xsmall()
                                    .ghost()
                                    .disabled(busy)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.override_global(disable_server.clone(), false, cx)
                                    })),
                                )
                            }),
                    );
            }
            content = content.child(
                crate::design::button("edit-mcp-json")
                    .label("Edit definitions as JSON")
                    .small()
                    .secondary()
                    .disabled(busy)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.load("mcp.json".into(), window, cx);
                        this.tab = 1;
                    })),
            );
            content = content.child(self.mcp.clone());
        } else if self.tab == 5 {
            content = content.child(div().text_sm().child(path.display().to_string()))
                .child(div().text_sm().child(status))
                .child(div().text_xs().text_color(theme.muted_foreground).child("All non-ignored repository changes are committed and pushed automatically. Chat history stays on this machine. Sync uses the current branch and origin, and only applies fast-forward updates."))
                .child(h_flex().gap_2()
                    .child(crate::design::button("retry-sync").label("Retry sync").small().secondary().disabled(busy)
                        .on_click(cx.listener(|this, _, _, cx| this.hub.update(cx, |h, cx| h.request_sync(&this.id, true, cx)))))
                    .child(crate::design::button("open-repo").label("Open repository").small().ghost().on_click(move |_, _, _| { crate::launch::open_url(&path); })))
                .child(crate::design::button("remove-agent").label("Remove from Wisp").small().ghost().disabled(busy)
                    .on_click(cx.listener(|_, _, window, cx| { cx.emit(AgentSettingsEvent::Remove); window.close_dialog(cx); })));
        } else {
            if self.tab == 0 {
                content = content.child(div().text_sm().font_semibold().child("Name"))
                    .child(Input::new(&self.name).disabled(editing_busy || self.file != "agent.json"))
                    .when_some(snapshot.and_then(|s| s.icon), |d, path| d.child(img(path).size(px(52.))))
                    .child(h_flex().gap_2()
                        .child(crate::design::button("identity-config").label("Edit defaults").small().secondary().disabled(busy)
                            .on_click(cx.listener(|this, _, window, cx| { if this.file != "agent.json" { this.load("agent.json".into(), window, cx); } this.show_source = true; })))
                        .child(crate::design::button("identity-icon").label("SVG source").small().secondary().disabled(busy)
                            .on_click(cx.listener(|this, _, window, cx| { this.load("icon.svg".into(), window, cx); this.show_source = true; }))))
                    .child(div().text_xs().text_color(theme.muted_foreground).child("Defaults apply between turns. Changing the harness starts a new harness conversation while preserving the full transcript and repository memory."))
                    .child(h_flex().gap_2().child(Input::new(&self.icon_prompt).disabled(editing_busy))
                        .child(crate::design::button("generate-icon").label("Generate icon").small().secondary().disabled(busy)
                            .on_click(cx.listener(|this, _, window, cx| {
                                let prompt = this.icon_prompt.read(cx).value().trim().to_string();
                                if !prompt.is_empty() { cx.emit(AgentSettingsEvent::GenerateIcon(prompt)); window.close_dialog(cx); }
                            }))));
            }
            if self.tab == 2 || self.tab == 4 {
                let prefix = if self.tab == 2 { "skills/" } else { "memory/" };
                content = content.child(div().text_xs().text_color(theme.muted_foreground).child(if self.tab == 2 { "Create skills/<name>/SKILL.md with name and description in YAML front matter. Agents discover and read these skills through repository context." } else { "Keep durable knowledge in Markdown files. memory/index.md is included in each turn’s repository context." }));
                for file in files.into_iter().filter(|f| f.starts_with(prefix)) {
                    let name = file.clone();
                    content = content.child(
                        h_flex().child(
                            crate::design::button(SharedString::from(format!("file-{file}")))
                                .label(file)
                                .small()
                                .ghost()
                                .disabled(busy)
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.load(name.clone(), window, cx)
                                })),
                        ),
                    );
                }
                content = content.child(
                    h_flex()
                        .gap_2()
                        .child(Input::new(&self.filename).disabled(editing_busy))
                        .child(
                            crate::design::button("new-file")
                                .label("Open or create")
                                .small()
                                .secondary()
                                .disabled(busy)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    let file = this.filename.read(cx).value().trim().to_string();
                                    let prefix = if this.tab == 2 { "skills/" } else { "memory/" };
                                    if file.starts_with(prefix) && file.ends_with(".md") {
                                        this.load(file, window, cx);
                                    } else {
                                        this.error =
                                            Some(format!("Use a Markdown path under {prefix}."));
                                        cx.notify();
                                    }
                                })),
                        ),
                );
            }
            if self.tab != 0 || self.show_source {
                content = content
                    .child(div().text_xs().font_semibold().child(self.file.clone()))
                    .child(Textarea::new(&self.editor).disabled(editing_busy));
            }
        }
        let editor_actions = h_flex()
            .gap_2()
            .child(
                crate::design::button("save-agent-file")
                    .label(if self.saving { "Saving…" } else { "Save" })
                    .small()
                    .primary()
                    .disabled(busy)
                    .on_click(cx.listener(|this, _, window, cx| this.save(window, cx))),
            )
            .child(
                crate::design::button("reload-agent-file")
                    .label("Reload file")
                    .small()
                    .ghost()
                    .disabled(busy)
                    .on_click(
                        cx.listener(|this, _, window, cx| this.load(this.file.clone(), window, cx)),
                    ),
            )
            .when(
                (self.file.starts_with("skills/") || self.file.starts_with("memory/"))
                    && self
                        .hub
                        .read(cx)
                        .entry_for(&self.id)
                        .is_some_and(|e| e.record.path.join(&self.file).is_file()),
                |d| {
                    d.child(
                        crate::design::button("delete-agent-file")
                            .label("Delete file")
                            .small()
                            .ghost()
                            .disabled(busy)
                            .on_click(cx.listener(|this, _, window, cx| this.delete(window, cx))),
                    )
                },
            );
        v_flex()
            .gap_3()
            .child(
                TabBar::new("agent-settings-tabs")
                    .underline()
                    .selected_index(self.tab)
                    .children(TABS.iter().map(|label| Tab::new().label(*label)))
                    .on_click(cx.listener(|this, tab: &usize, window, cx| {
                        this.change_tab(*tab, window, cx)
                    })),
            )
            .when_some(problem, |d, error| {
                d.child(div().text_xs().text_color(theme.danger).child(error))
            })
            .when_some(self.error.clone(), |d, error| {
                d.child(div().text_xs().text_color(theme.danger).child(error))
            })
            .child(
                div()
                    .id("agent-settings-content")
                    .h(content_height)
                    .overflow_y_scroll()
                    .pr_1()
                    .child(content),
            )
            .when(matches!(self.tab, 0 | 1 | 2 | 4), |d| {
                d.child(editor_actions)
            })
            .into_any_element()
    }
}
