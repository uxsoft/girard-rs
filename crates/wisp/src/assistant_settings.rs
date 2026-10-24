//! Assistant configuration editor; files are the source of truth.
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use anyhow::Context as _;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Sizable as _, StyledExt as _,
    button::ButtonVariants as _,
    h_flex,
    input::{Input, InputState},
    spinner::Spinner,
    tab::{Tab, TabBar},
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::{
    assistants::{self, AssistantConfig, AssistantHub},
    code_editor::{self, CodeEditor, CodeEditorEvent},
    harness_picker::HarnessPicker,
    mcp::{McpHub, McpServerConfig},
    mcp_settings::McpSettings,
    model_picker::ModelPicker,
    provider_hub::ProviderHub,
    session::Session,
    wakeups::{self, WakeupStore},
};

const TABS: [&str; 7] = [
    "Identity",
    "Instructions",
    "Skills",
    "MCP",
    "Memory",
    "Repository",
    "Wake-ups",
];
/// The index of the "Wake-ups" tab.
const WAKEUPS_TAB: usize = 6;

pub enum AssistantSettingsEvent {
    /// Ask the assistant for icon options (see [`icon_request`]).
    GenerateIcon(String),
    Remove,
    /// Cancel the wake-up call with this id.
    CancelWakeup(String),
    /// Switch the assistant to this harness.
    SetHarness(agent_core::HarnessKind),
    /// Switch the assistant to `provider`'s `model`.
    SetModel {
        provider: String,
        model: String,
    },
}

/// Where the assistant writes icon options, inside its repository. Kept out of
/// Git through `.git/info/exclude`, so sync never commits them.
pub const ICON_OPTIONS_DIR: &str = ".icon-options";
const ICON_OPTIONS: usize = 4;

/// The request that makes the assistant draw icon options without touching
/// its current icon.
pub fn icon_request(prompt: &str) -> String {
    format!(
        "Design {ICON_OPTIONS} distinctly different options for my icon based on this \
         description: {prompt}. Write them as {ICON_OPTIONS_DIR}/1.svg to \
         {ICON_OPTIONS_DIR}/{ICON_OPTIONS}.svg in this repository. Each must be a \
         self-contained SVG with a square viewBox, using only vector paths and shapes: no \
         external resources, embedded images, scripts or text. Do not create, modify or \
         delete icon.svg; the user picks one of the options themselves."
    )
}

/// Generating icon options and picking one.
enum IconGen {
    Idle,
    /// Waiting for the assistant's turn; `started` once it went busy.
    Generating {
        started: bool,
    },
    /// SVG files and their PNG previews.
    Options(Vec<(PathBuf, PathBuf)>),
    Failed(String),
}

/// The assistant's chat, whose harness and model the Identity tab picks,
/// and the providers its models come from.
pub struct AssistantChat {
    pub session: Entity<Session>,
    pub providers: Entity<ProviderHub>,
}

pub struct AssistantSettings {
    hub: Entity<AssistantHub>,
    global_mcp: Entity<McpHub>,
    wakeups: Entity<WakeupStore>,
    chat: Option<AssistantChat>,
    id: String,
    tab: usize,
    name: Entity<InputState>,
    filename: Entity<InputState>,
    icon_prompt: Entity<InputState>,
    icon_gen: IconGen,
    chosen_icon: Option<usize>,
    editor: Entity<CodeEditor>,
    file: String,
    original: String,
    error: Option<String>,
    saving: bool,
    show_source: bool,
    /// The skills list just picked, shown until the repository has it.
    skills_draft: Option<Option<BTreeSet<String>>>,
    mcp: Entity<McpSettings>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<AssistantSettingsEvent> for AssistantSettings {}

impl Drop for AssistantSettings {
    /// Closing the dialog with options on show discards them. Options still
    /// being generated stay, to be picked when the dialog opens again.
    fn drop(&mut self) {
        if let IconGen::Options(options) = &self.icon_gen
            && let Some(dir) = options.first().and_then(|(svg, _)| svg.parent())
        {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
}

fn assistant_busy(hub: &Entity<AssistantHub>, id: &str, cx: &App) -> bool {
    hub.read(cx).entry_for(id).is_some_and(|a| a.busy)
}

/// Empties the options folder and keeps it out of Git.
fn prepare_options_dir(dir: &Path) -> anyhow::Result<()> {
    if dir.exists() {
        std::fs::remove_dir_all(dir)?;
    }
    let repo = dir.parent().context("assistant repository")?;
    let exclude = repo.join(".git/info/exclude");
    if repo.join(".git").is_dir() {
        let current = std::fs::read_to_string(&exclude).unwrap_or_default();
        let entry = format!("/{ICON_OPTIONS_DIR}/");
        if !current.lines().any(|l| l.trim() == entry) {
            let mut text = current;
            if !text.is_empty() && !text.ends_with('\n') {
                text.push('\n');
            }
            text.push_str(&entry);
            text.push('\n');
            std::fs::create_dir_all(exclude.parent().context("git info")?)?;
            std::fs::write(&exclude, text)?;
        }
    }
    Ok(())
}

impl AssistantSettings {
    pub fn new(
        hub: Entity<AssistantHub>,
        global_mcp: Entity<McpHub>,
        wakeups: Entity<WakeupStore>,
        chat: Option<AssistantChat>,
        id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        // Callers check the assistant is registered (see Workspace::open_assistant_settings).
        let assistant = hub.read(cx).entry_for(&id).expect("registered assistant");
        let name = assistant
            .snapshot
            .as_ref()
            .map(|s| s.config.name.clone())
            .unwrap_or_default();
        let original = std::fs::read_to_string(assistant.record.path.join("assistant.json"))
            .unwrap_or_default();
        let mcp_hub = assistant.mcp.clone();
        let mcp = cx.new(|cx| McpSettings::new(mcp_hub.clone(), cx));
        let global_checks = global_mcp.read(cx).checks().clone();
        let skills = crate::skills::hub(cx);
        let mut subscriptions = vec![
            cx.observe(&skills, |_, _, cx| cx.notify()),
            cx.observe(&hub, |this, _, cx| {
                this.watch_icon_turn(cx);
                cx.notify()
            }),
            cx.observe(&global_mcp, |_, _, cx| cx.notify()),
            cx.observe(&global_checks, |_, _, cx| cx.notify()),
            cx.observe(&mcp_hub, |_, _, cx| cx.notify()),
            cx.observe(&wakeups, |_, _, cx| cx.notify()),
        ];
        if let Some(chat) = &chat {
            subscriptions.push(cx.observe(&chat.session, |_, _, cx| cx.notify()));
            subscriptions.push(cx.observe(&chat.providers, |_, _, cx| cx.notify()));
        }
        let mut this = Self {
            name: cx.new(|cx| InputState::new(window, cx).default_value(name)),
            filename: cx.new(|cx| InputState::new(window, cx).placeholder("memory/notes.md")),
            icon_prompt: cx.new(|cx| {
                InputState::new(window, cx).placeholder("Describe your assistant’s icon")
            }),
            icon_gen: IconGen::Idle,
            chosen_icon: None,
            editor: cx.new(|cx| {
                CodeEditor::new(
                    original.clone(),
                    code_editor::Options::for_path("assistant.json").lines(18),
                    window,
                    cx,
                )
            }),
            file: "assistant.json".into(),
            original,
            error: None,
            saving: false,
            show_source: false,
            skills_draft: None,
            hub,
            global_mcp,
            wakeups,
            chat,
            id,
            tab: 0,
            mcp,
            _subscriptions: subscriptions,
        };
        let save = cx.subscribe_in(
            &this.editor,
            window,
            |this, _, event: &CodeEditorEvent, window, cx| {
                if let CodeEditorEvent::Save = event {
                    this.save(window, cx);
                }
            },
        );
        this._subscriptions.push(save);
        // Options generated while the dialog was closed are still waiting.
        if this
            .options_dir(cx)
            .is_some_and(|dir| std::fs::read_dir(dir).is_ok_and(|mut d| d.next().is_some()))
            && !assistant_busy(&this.hub, &this.id, cx)
        {
            this.load_icon_options(cx);
        }
        this
    }

    fn options_dir(&self, cx: &App) -> Option<PathBuf> {
        let assistant = self.hub.read(cx).entry_for(&self.id)?;
        Some(assistant.record.path.join(ICON_OPTIONS_DIR))
    }

    fn generate_icon(&mut self, cx: &mut Context<Self>) {
        let prompt = self.icon_prompt.read(cx).value().trim().to_string();
        if prompt.is_empty() {
            self.icon_gen = IconGen::Failed("Describe the icon first.".into());
            cx.notify();
            return;
        }
        let Some(dir) = self.options_dir(cx) else {
            return;
        };
        if let Err(e) = prepare_options_dir(&dir) {
            self.icon_gen = IconGen::Failed(format!("{e:#}"));
            cx.notify();
            return;
        }
        self.icon_gen = IconGen::Generating { started: false };
        self.chosen_icon = None;
        cx.emit(AssistantSettingsEvent::GenerateIcon(prompt));
        // The workspace marks the assistant busy as it sends.
        self.watch_icon_turn(cx);
        cx.notify();
    }

    /// Called by the workspace when the request couldn't be sent.
    pub fn icon_failed(&mut self, message: String, cx: &mut Context<Self>) {
        self.icon_gen = IconGen::Failed(message);
        cx.notify();
    }

    /// Picks up the options once the assistant's turn is over.
    fn watch_icon_turn(&mut self, cx: &mut Context<Self>) {
        let IconGen::Generating { started } = self.icon_gen else {
            return;
        };
        if assistant_busy(&self.hub, &self.id, cx) {
            self.icon_gen = IconGen::Generating { started: true };
        } else if started {
            self.load_icon_options(cx);
        }
    }

    fn load_icon_options(&mut self, cx: &mut Context<Self>) {
        let Some(dir) = self.options_dir(cx) else {
            return;
        };
        let mut files: Vec<PathBuf> = std::fs::read_dir(&dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|e| e == "svg"))
            .collect();
        files.sort();
        let options: Vec<(PathBuf, PathBuf)> = files
            .into_iter()
            .filter_map(|svg| {
                let png = assistants::preview_icon(&std::fs::read(&svg).ok()?).ok()?;
                Some((svg, png))
            })
            .take(ICON_OPTIONS)
            .collect();
        self.chosen_icon = None;
        self.icon_gen = if options.is_empty() {
            let _ = std::fs::remove_dir_all(&dir);
            IconGen::Failed("The assistant didn't produce any valid icons. Try again.".into())
        } else {
            IconGen::Options(options)
        };
        cx.notify();
    }

    fn discard_icon_options(&mut self, cx: &mut Context<Self>) {
        if let Some(dir) = self.options_dir(cx) {
            let _ = std::fs::remove_dir_all(dir);
        }
        self.icon_gen = IconGen::Idle;
        self.chosen_icon = None;
        cx.notify();
    }

    /// Replaces icon.svg with the chosen option.
    fn confirm_icon(&mut self, cx: &mut Context<Self>) {
        let (IconGen::Options(options), Some(ix)) = (&self.icon_gen, self.chosen_icon) else {
            return;
        };
        let Some((svg, _)) = options.get(ix) else {
            return;
        };
        let Some(assistant) = self.hub.read(cx).entry_for(&self.id) else {
            return;
        };
        let text = match std::fs::read_to_string(svg) {
            Ok(text) => text,
            Err(e) => {
                self.error = Some(format!("Reading the icon: {e}"));
                cx.notify();
                return;
            }
        };
        let original =
            std::fs::read_to_string(assistant.record.path.join("icon.svg")).unwrap_or_default();
        self.saving = true;
        self.error = None;
        let task = self.hub.update(cx, |h, cx| {
            h.save_file(&self.id, "icon.svg".into(), text, Some(original), cx)
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.saving = false;
                match result {
                    Ok(()) => this.discard_icon_options(cx),
                    Err(e) => this.error = Some(format!("{e:#}")),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn icon_section(&self, busy: bool, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        match &self.icon_gen {
            IconGen::Generating { .. } => h_flex()
                .gap_2()
                .text_sm()
                .text_color(theme.muted_foreground)
                .child(Spinner::new().small())
                .child(format!("Generating {ICON_OPTIONS} icon options…"))
                .into_any_element(),
            IconGen::Options(options) => {
                let accent = crate::design::brand(cx).accent;
                let tiles = options.iter().enumerate().map(|(ix, (_, png))| {
                    let chosen = self.chosen_icon == Some(ix);
                    div()
                        .id(("icon-option", ix))
                        .p_1()
                        .rounded(theme.radius)
                        .border_2()
                        .border_color(if chosen { accent } else { theme.border })
                        .cursor_pointer()
                        .hover(|d| d.bg(theme.accent.opacity(0.5)))
                        .child(img(png.clone()).size(px(64.)))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.chosen_icon = Some(ix);
                            cx.notify();
                        }))
                });
                v_flex()
                    .gap_2()
                    .child(div().text_sm().child("Pick an icon"))
                    .child(h_flex().gap_2().children(tiles))
                    .child(
                        h_flex()
                            .gap_2()
                            .child(
                                crate::design::button("use-icon")
                                    .label("Use this icon")
                                    .small()
                                    .primary()
                                    .disabled(busy || self.chosen_icon.is_none())
                                    .on_click(cx.listener(|this, _, _, cx| this.confirm_icon(cx))),
                            )
                            .child(
                                crate::design::button("regenerate-icon")
                                    .label("Regenerate")
                                    .small()
                                    .secondary()
                                    .disabled(busy)
                                    .on_click(cx.listener(|this, _, _, cx| this.generate_icon(cx))),
                            )
                            .child(
                                crate::design::button("discard-icons")
                                    .label("Discard")
                                    .small()
                                    .ghost()
                                    .disabled(self.saving)
                                    .on_click(
                                        cx.listener(|this, _, _, cx| this.discard_icon_options(cx)),
                                    ),
                            ),
                    )
                    .into_any_element()
            }
            IconGen::Idle | IconGen::Failed(_) => v_flex()
                .gap_1()
                .child(
                    h_flex()
                        .gap_2()
                        .child(Input::new(&self.icon_prompt).disabled(busy))
                        .child(
                            crate::design::button("generate-icon")
                                .label("Generate icon")
                                .small()
                                .secondary()
                                .disabled(busy)
                                .on_click(cx.listener(|this, _, _, cx| this.generate_icon(cx))),
                        ),
                )
                .when_some(
                    match &self.icon_gen {
                        IconGen::Failed(message) => Some(message.clone()),
                        _ => None,
                    },
                    |d, message| d.child(div().text_xs().text_color(theme.danger).child(message)),
                )
                .into_any_element(),
        }
    }

    fn load(&mut self, file: String, window: &mut Window, cx: &mut Context<Self>) {
        if file != self.file && self.has_edits(cx) {
            self.error = Some("Save your changes or reload before opening another file.".into());
            cx.notify();
            return;
        }
        let Some(assistant) = self.hub.read(cx).entry_for(&self.id) else {
            return;
        };
        let result = assistants::safe_file(&assistant.record.path, &file).and_then(|path| {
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
                if self.file == "assistant.json"
                    && let Ok(config) = serde_json::from_str::<AssistantConfig>(&text)
                {
                    self.name
                        .update(cx, |n, cx| n.set_value(config.name, window, cx));
                }
                let language = code_editor::language_for_path(&self.file);
                self.editor.update(cx, |e, cx| {
                    e.set_text(text, window, cx);
                    e.set_language(language.as_deref(), cx);
                });
                self.error = None;
            }
            Err(e) => self.error = Some(format!("{e:#}")),
        }
        cx.notify();
    }

    fn has_edits(&self, cx: &App) -> bool {
        if self.editor.read(cx).text(cx) != self.original {
            return true;
        }
        if self.file == "assistant.json"
            && let Ok(config) = serde_json::from_str::<AssistantConfig>(&self.original)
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
        if self.has_edits(cx) && matches!(self.tab, 0 | 1 | 4) {
            self.error = Some("Save your changes or reload the file before switching tabs.".into());
            cx.notify();
            return;
        }
        self.tab = tab;
        self.show_source = tab != 0;
        match tab {
            0 => self.load("assistant.json".into(), window, cx),
            1 => self.load("instructions.md".into(), window, cx),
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
        let Some(assistant) = self.hub.read(cx).entry_for(&self.id) else {
            return;
        };
        let Some(snapshot) = &assistant.snapshot else {
            return;
        };
        let mut file = snapshot.mcp.clone();
        server.enabled = enabled;
        file.servers.retain(|s| s.id != server.id);
        file.servers.push(server);
        let original =
            std::fs::read_to_string(assistant.record.path.join("mcp.json")).unwrap_or_default();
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

    /// The global skills the assistant may use, as picked or as saved.
    fn skills_list(&self, cx: &App) -> Option<Option<BTreeSet<String>>> {
        if let Some(draft) = &self.skills_draft {
            return Some(draft.clone());
        }
        let snapshot = self.hub.read(cx).entry_for(&self.id)?.snapshot.as_ref()?;
        Some(snapshot.config.skills.clone())
    }

    /// Saves `skills` as the global skills the assistant may use.
    fn set_skills(
        &mut self,
        skills: Option<BTreeSet<String>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(assistant) = self.hub.read(cx).entry_for(&self.id) else {
            return;
        };
        let original = std::fs::read_to_string(assistant.record.path.join("assistant.json"))
            .unwrap_or_default();
        let text = serde_json::from_str::<AssistantConfig>(&original).and_then(|mut config| {
            config.skills = skills.clone();
            serde_json::to_string_pretty(&config)
        });
        let text = match text {
            Ok(text) => text + "\n",
            Err(e) => {
                self.error = Some(format!("Invalid assistant.json: {e}"));
                cx.notify();
                return;
            }
        };
        self.saving = true;
        self.error = None;
        self.skills_draft = Some(skills);
        let task = self.hub.update(cx, |h, cx| {
            h.save_file(&self.id, "assistant.json".into(), text, Some(original), cx)
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            this.update_in(cx, |this, window, cx| {
                this.saving = false;
                this.skills_draft = None;
                match result {
                    // The open assistant.json is stale now, unless it was edited.
                    Ok(()) if this.file == "assistant.json" && !this.has_edits(cx) => {
                        this.load("assistant.json".into(), window, cx)
                    }
                    Ok(()) => {}
                    Err(e) => this.error = Some(format!("{e:#}")),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn render_skills(
        &self,
        busy: bool,
        theme: &gpui_kit::component::Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let list = self.skills_list(cx).unwrap_or(Some(BTreeSet::new()));
        let items = crate::skills::hub(cx)
            .read(cx)
            .skills()
            .iter()
            .map(|s| crate::allow_list::Item {
                ids: vec![s.name.clone()],
                label: s.name.clone(),
                detail: Some(s.description.clone()),
                note: (!s.enabled).then_some("Off in Skills"),
                indented: false,
            })
            .collect();
        v_flex()
            .gap_2()
            .child(div().text_xs().text_color(theme.muted_foreground).child(
                "Pick the global skills this assistant may use; they are listed in its context. \
Skills live in Settings → Skills. A skill the assistant creates is added here until you untick it.",
            ))
            .child(crate::allow_list::render(
                crate::allow_list::AllowList {
                    id: "assistant",
                    key: "skills",
                    title: "Skills",
                    all_label: "All skills",
                    list: &list,
                    empty: "No global skills yet. Add them in Settings → Skills.",
                    disabled: busy,
                },
                items,
                theme,
                cx,
                |this: &mut Self, all, window, cx| {
                    // Turning "All" off starts from every skill there is, to narrow down.
                    let skills =
                        (!all).then(|| crate::skills::load().into_iter().map(|s| s.name).collect());
                    this.set_skills(skills, window, cx);
                },
                |this: &mut Self, ids, on, window, cx| {
                    let Some(Some(mut skills)) = this.skills_list(cx) else {
                        return;
                    };
                    for id in ids {
                        if on {
                            skills.insert(id);
                        } else {
                            skills.remove(&id);
                        }
                    }
                    this.set_skills(Some(skills), window, cx);
                },
            ))
            .into_any_element()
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
                        this.editor.update(cx, |e, cx| e.set_text("", window, cx));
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
        let mut text = self.editor.read(cx).text(cx);
        if self.file == "assistant.json" {
            let parsed = serde_json::from_str::<AssistantConfig>(&text).and_then(|mut config| {
                let name = self.name.read(cx).value().trim().to_string();
                let original_name = serde_json::from_str::<AssistantConfig>(&self.original)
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
                        if let Some(assistant) = this.hub.read(cx).entry_for(&this.id) {
                            this.original =
                                std::fs::read_to_string(assistant.record.path.join(&this.file))
                                    .unwrap_or_default();
                            let original = this.original.clone();
                            this.editor
                                .update(cx, |e, cx| e.set_text(original, window, cx));
                            if this.file == "assistant.json"
                                && let Ok(config) =
                                    serde_json::from_str::<AssistantConfig>(&this.original)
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

impl AssistantSettings {
    /// Harness and model dropdowns for the assistant's chat, once it loaded.
    fn agent_pickers(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let chat = self.chat.as_ref()?;
        let setup = chat.session.read(cx).record.setup.clone();
        let hub = chat.providers.read(cx);
        let weak = cx.entity().downgrade();
        let harness = HarnessPicker::new("assistant-harness", Some(setup.harness), hub)
            .tooltip("Harness")
            .on_select({
                let weak = weak.clone();
                move |kind, _, cx| {
                    weak.update(cx, |_, cx| {
                        cx.emit(AssistantSettingsEvent::SetHarness(kind))
                    })
                    .ok();
                }
            });
        let model = ModelPicker::new(
            "assistant-model",
            hub.models_for(setup.harness),
            &setup.provider,
            setup.model.as_deref(),
        )
        .max_w(px(280.))
        .tooltip("Model")
        .on_select(move |c, _, cx| {
            let event = AssistantSettingsEvent::SetModel {
                provider: c.provider_id.clone(),
                model: c.model.id.clone(),
            };
            weak.update(cx, |_, cx| cx.emit(event)).ok();
        });
        let label = |text: &'static str| div().w(px(64.)).text_sm().font_semibold().child(text);
        Some(
            v_flex()
                .gap_2()
                .child(h_flex().gap_2().child(label("Harness")).child(harness))
                .child(h_flex().gap_2().child(label("Model")).child(model))
                .into_any_element(),
        )
    }
}

impl Render for AssistantSettings {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let content_height = (window.viewport_size().height - px(264.))
            .min(crate::design::layout_px(490.))
            .max(px(120.));
        let editing_busy = self.saving
            || self
                .hub
                .read(cx)
                .entry_for(&self.id)
                .is_some_and(|a| a.busy);
        self.editor
            .update(cx, |editor, cx| editor.set_disabled(editing_busy, cx));
        let Some(assistant) = self.hub.read(cx).entry_for(&self.id) else {
            return div().child("Assistant removed").into_any_element();
        };
        let path = assistant.record.path.clone();
        let session_id = assistant.record.session_id.clone();
        let busy = assistant.busy || assistant.syncing || self.saving;
        let editing_busy = assistant.busy || self.saving;
        let snapshot = assistant.snapshot.clone();
        let status = assistant.sync_status.clone();
        let problem = assistant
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
            if self.global_mcp.read(cx).has_unchecked(cx) {
                let global = self.global_mcp.clone();
                cx.defer(move |cx| global.update(cx, |h, cx| h.check_unchecked(cx)));
            }
            content = content.child(div().text_xs().text_color(theme.muted_foreground).child("Global servers are inherited. An assistant server with the same ID replaces the global definition, including when disabled. Secret values are stored separately for this assistant."));
            for server in self.global_mcp.read(cx).servers().to_vec() {
                let override_server = server.clone();
                let disable_server = server.clone();
                let overridden = own.contains(&server.id);
                let status = if overridden || !server.enabled {
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(if overridden {
                            "Overridden"
                        } else {
                            "Global disabled"
                        })
                        .into_any_element()
                } else {
                    crate::mcp_settings::status_line(self.global_mcp.read(cx), &server, &theme, cx)
                };
                content =
                    content.child(
                        h_flex()
                            .gap_2()
                            .text_sm()
                            .child(div().flex_1().child(server.name.clone()))
                            .child(div().min_w_0().child(status))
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
                                    .label("Disable for assistant")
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
        } else if self.tab == WAKEUPS_TAB {
            let pending = self.wakeups.read(cx).for_session(&session_id);
            content = content.child(div().text_xs().text_color(theme.muted_foreground).child(
                "The assistant schedules wake-up calls with the schedule_wakeup tool to \
continue work later. Each arrives in its chat at the scheduled time, or when Wisp next starts if \
it was closed then.",
            ));
            if pending.is_empty() {
                content = content.child(div().text_sm().child("No wake-up calls."));
            }
            for wakeup in pending {
                let id = wakeup.id.clone();
                content =
                    content.child(
                        v_flex()
                            .gap_1()
                            .p_2()
                            .border_1()
                            .border_color(theme.border)
                            .rounded(theme.radius)
                            .child(
                                h_flex()
                                    .gap_2()
                                    .child(
                                        div()
                                            .flex_1()
                                            .text_sm()
                                            .font_semibold()
                                            .child(wakeups::format_local(wakeup.due_at)),
                                    )
                                    .child(
                                        crate::design::compact_button(SharedString::from(format!(
                                            "cancel-wakeup-{id}"
                                        )))
                                        .label("Cancel")
                                        .xsmall()
                                        .ghost()
                                        .on_click(
                                            cx.listener(move |_, _, _, cx| {
                                                cx.emit(AssistantSettingsEvent::CancelWakeup(
                                                    id.clone(),
                                                ))
                                            }),
                                        ),
                                    ),
                            )
                            .child(div().text_xs().text_color(theme.muted_foreground).child(
                                format!("Scheduled {}", wakeups::format_local(wakeup.created_at)),
                            ))
                            .child(div().text_sm().child(wakeup.message)),
                    );
            }
        } else if self.tab == 5 {
            content = content.child(div().text_sm().child(path.display().to_string()))
                .child(div().text_sm().child(status))
                .child(div().text_xs().text_color(theme.muted_foreground).child("All non-ignored repository changes are committed and pushed automatically. Chat history stays on this machine. Sync uses the current branch and origin, and only applies fast-forward updates."))
                .child(h_flex().gap_2()
                    .child(crate::design::button("retry-sync").label("Retry sync").small().secondary().disabled(busy)
                        .on_click(cx.listener(|this, _, _, cx| this.hub.update(cx, |h, cx| h.request_sync(&this.id, true, cx)))))
                    .child(crate::design::button("open-repo").label("Open repository").small().ghost().on_click(move |_, _, _| { crate::launch::open_url(&path); })))
                .child(crate::design::button("remove-assistant").label("Remove from Wisp").small().ghost().disabled(busy)
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(AssistantSettingsEvent::Remove))));
        } else {
            if self.tab == 0 {
                content = content.child(div().text_sm().font_semibold().child("Name"))
                    .child(Input::new(&self.name).disabled(editing_busy || self.file != "assistant.json"))
                    .when_some(snapshot.and_then(|s| s.icon), |d, path| d.child(img(path).size(px(52.))))
                    .child(h_flex().gap_2()
                        .child(crate::design::button("identity-config").label("Edit defaults").small().secondary().disabled(busy)
                            .on_click(cx.listener(|this, _, window, cx| { if this.file != "assistant.json" { this.load("assistant.json".into(), window, cx); } this.show_source = true; })))
                        .child(crate::design::button("identity-icon").label("SVG source").small().secondary().disabled(busy)
                            .on_click(cx.listener(|this, _, window, cx| { this.load("icon.svg".into(), window, cx); this.show_source = true; }))))
                    .when_some(self.agent_pickers(cx), |d, pickers| d.child(pickers))
                    .child(div().text_xs().text_color(theme.muted_foreground).child("Harness and model apply after the current turn. Switching harness starts a new harness conversation that gets the recent chat as context; the full transcript and repository memory are kept."))
                    .child(self.icon_section(busy, cx));
            }
            if self.tab == 2 {
                content = content.child(self.render_skills(busy, &theme, cx));
            }
            if self.tab == 4 {
                let prefix = "memory/";
                content = content.child(div().text_xs().text_color(theme.muted_foreground).child("Keep durable knowledge in Markdown files. memory/index.md is included in each turn’s repository context."));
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
                                    let prefix = "memory/";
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
            if self.tab != 2 && (self.tab != 0 || self.show_source) {
                content = content
                    .child(div().text_xs().font_semibold().child(self.file.clone()))
                    .child(self.editor.clone());
            }
        }
        let editor_actions = h_flex()
            .gap_2()
            .child(
                crate::design::button("save-assistant-file")
                    .label(if self.saving { "Saving…" } else { "Save" })
                    .small()
                    .primary()
                    .disabled(busy)
                    .on_click(cx.listener(|this, _, window, cx| this.save(window, cx))),
            )
            .child(
                crate::design::button("reload-assistant-file")
                    .label("Reload file")
                    .small()
                    .ghost()
                    .disabled(busy)
                    .on_click(
                        cx.listener(|this, _, window, cx| this.load(this.file.clone(), window, cx)),
                    ),
            )
            .when(
                self.file.starts_with("memory/")
                    && self
                        .hub
                        .read(cx)
                        .entry_for(&self.id)
                        .is_some_and(|e| e.record.path.join(&self.file).is_file()),
                |d| {
                    d.child(
                        crate::design::button("delete-assistant-file")
                            .label("Delete file")
                            .small()
                            .ghost()
                            .disabled(busy)
                            .on_click(cx.listener(|this, _, window, cx| this.delete(window, cx))),
                    )
                },
            );
        // Fills a dialog resized taller or shorter; otherwise as tall as its
        // content's starting height.
        v_flex()
            .size_full()
            .gap_3()
            .child(
                TabBar::new("assistant-settings-tabs")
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
                    .id("assistant-settings-content")
                    .h(content_height)
                    .flex_grow(1.)
                    .flex_shrink(1.)
                    .min_h(px(120.))
                    .overflow_y_scroll()
                    .pr_1()
                    .child(content),
            )
            .when(matches!(self.tab, 0 | 1 | 4), |d| d.child(editor_actions))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{AssistantSettings, ICON_OPTIONS_DIR, IconGen, icon_request};
    use crate::{assistants, mcp::McpHub, store};
    use gpui_kit::{AppContext as _, TestAppContext};

    #[test]
    fn request_asks_for_options_and_spares_the_icon() {
        let request = icon_request("a blue fox");
        assert!(request.contains("a blue fox"));
        assert!(request.contains(".icon-options/1.svg") && request.contains(".icon-options/4.svg"));
        assert!(request.contains("Do not create, modify or delete icon.svg"));
    }

    fn svg(color: &str) -> String {
        format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64"><rect width="64" height="64" fill="{color}"/></svg>"#
        )
    }

    #[gpui_kit::test]
    fn icon_changes_only_when_an_option_is_confirmed(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            crate::design::init(cx);
        });
        let temp = tempfile::tempdir().unwrap();
        let _data = store::TestDataDir::new(temp.path().join("data"));
        let repo = temp.path().join("assistant");
        std::fs::create_dir_all(&repo).unwrap();
        let git = |args: &[&str]| {
            assert!(
                std::process::Command::new("git")
                    .args(args)
                    .current_dir(&repo)
                    .output()
                    .unwrap()
                    .status
                    .success()
            )
        };
        git(&["init", "-q"]);
        let config = serde_json::from_value(serde_json::json!({
            "name": "Fox", "harness": "claude-code"
        }))
        .unwrap();
        assistants::initialize(&repo, &config).unwrap();
        let original = std::fs::read_to_string(repo.join("icon.svg")).unwrap();
        let hub = cx.new(assistants::AssistantHub::new);
        let mcp = cx.new(McpHub::new);
        hub.update(cx, |h, cx| {
            h.add(
                assistants::AssistantRecord {
                    id: "fox".into(),
                    path: repo.clone(),
                    session_id: "s".into(),
                    removed: false,
                },
                cx,
            )
            .unwrap()
        });
        cx.run_until_parked();

        let mut settings = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let wakeups = cx.new(crate::wakeups::WakeupStore::new);
            let view = cx.new(|cx| {
                AssistantSettings::new(
                    hub.clone(),
                    mcp.clone(),
                    wakeups,
                    None,
                    "fox".into(),
                    window,
                    cx,
                )
            });
            settings = Some(view.clone());
            gpui_kit::base::Root::new(view, window, cx)
        });
        let settings = settings.unwrap();
        cx.update(|window, cx| {
            settings.update(cx, |s, cx| {
                s.icon_prompt
                    .update(cx, |i, cx| i.set_value("a blue fox", window, cx));
                s.generate_icon(cx);
            })
        });
        assert_eq!(
            settings.read_with(cx, |s, _| s.icon_gen_state()),
            "generating"
        );
        let exclude = std::fs::read_to_string(repo.join(".git/info/exclude")).unwrap();
        assert!(
            exclude
                .lines()
                .any(|l| l == format!("/{ICON_OPTIONS_DIR}/"))
        );

        // The assistant's turn: it writes three good options and a broken one.
        hub.update(cx, |h, cx| h.set_busy("fox", true, cx));
        let dir = repo.join(ICON_OPTIONS_DIR);
        std::fs::create_dir_all(&dir).unwrap();
        for (i, color) in ["red", "green", "blue"].iter().enumerate() {
            std::fs::write(dir.join(format!("{}.svg", i + 1)), svg(color)).unwrap();
        }
        std::fs::write(dir.join("4.svg"), "not an svg").unwrap();
        hub.update(cx, |h, cx| h.set_busy("fox", false, cx));
        cx.run_until_parked();
        assert_eq!(
            settings.read_with(cx, |s, _| s.icon_gen_state()),
            "options:3"
        );
        assert_eq!(
            std::fs::read_to_string(repo.join("icon.svg")).unwrap(),
            original
        );

        settings.update(cx, |s, cx| {
            s.chosen_icon = Some(1);
            s.confirm_icon(cx);
        });
        cx.run_until_parked();
        assert_eq!(
            std::fs::read_to_string(repo.join("icon.svg")).unwrap(),
            svg("green")
        );
        assert!(!dir.exists());
        assert_eq!(settings.read_with(cx, |s, _| s.icon_gen_state()), "idle");
    }

    impl AssistantSettings {
        fn icon_gen_state(&self) -> String {
            match &self.icon_gen {
                IconGen::Idle => "idle".into(),
                IconGen::Generating { .. } => "generating".into(),
                IconGen::Options(o) => format!("options:{}", o.len()),
                IconGen::Failed(m) => format!("failed:{m}"),
            }
        }
    }
}
