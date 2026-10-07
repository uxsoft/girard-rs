//! The main window: session sidebar, transcript and composer.

use std::{collections::HashMap, path::PathBuf, sync::Arc};

use agent_core::{HarnessKind, SlashCommand};
use gpui_kit::assets::IconName as Lucide;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, IconName, Side, Sizable as _, Theme,
    button::{Button, ButtonVariant, ButtonVariants as _},
    h_flex,
    input::{
        Enter, Escape, IndentInline, InlineToken, Input, InputEvent, InputState, InputToken,
        MoveDown, MoveUp, Textarea, TextareaState,
    },
    menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenu, PopupMenuItem},
    message_scroller::MessageScroller,
    popover::Popover,
    scroll::ScrollableElement as _,
    spinner::Spinner,
    v_flex,
};
use gpui_kit::component::{StyledExt as _, WindowExt as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::{
    assets::{BrandIcon, app_logo},
    chat,
    clone_dialog::{CloneDialog, CloneDialogEvent},
    commands::{self, Query},
    harnesses,
    mcp::McpHub,
    provider_hub::{HubEvent, ModelChoice, ProviderHub},
    send_button::SendButton,
    session::{Session, SessionEvent, SpawnContext, Status},
    settings_dialog::SettingsDialog,
    store::{self, ProjectRecord, SessionDefaults, SessionRecord, Settings},
    usage_panel::{UsagePanel, provider_icon},
};

// MARK: Pickers

/// A model of a particular provider.
#[derive(Clone, Debug, PartialEq)]
pub struct ModelKey {
    provider: SharedString,
    model: SharedString,
}

fn harness_icon(kind: HarnessKind) -> Icon {
    Icon::new(match kind {
        HarnessKind::ClaudeCode => BrandIcon::Claude,
        HarnessKind::Codex => BrandIcon::OpenAi,
        HarnessKind::CopilotCli => BrandIcon::Copilot,
    })
}

/// The logo of the model's maker, or a generic chip.
fn model_icon(id: &str) -> Icon {
    match BrandIcon::for_model(id) {
        Some(brand) => Icon::new(brand),
        None => Icon::new(Lucide::Cpu),
    }
}

fn mode_icon(id: &str) -> Icon {
    Icon::new(match id {
        "plan" => Lucide::ListTodo,
        "acceptEdits" => Lucide::FilePen,
        "auto" | "autopilot" => Lucide::Zap,
        "full-access" => Lucide::ShieldOff,
        "read-only" => Lucide::Eye,
        _ => Lucide::Hand,
    })
}

fn model_title(model: &agent_core::ModelInfo) -> String {
    match model.multiplier {
        Some(x) if x != 1.0 => format!("{} · {x}x", model.display_name()),
        _ => model.display_name().to_string(),
    }
}

/// Compact age of a timestamp for the sidebar: "now", "5m", "3h", "2d", "4w".
fn ago(at: chrono::DateTime<chrono::Utc>) -> String {
    let secs = (chrono::Utc::now() - at).num_seconds().max(0);
    match secs {
        0..60 => "now".into(),
        60..3_600 => format!("{}m", secs / 60),
        3_600..86_400 => format!("{}h", secs / 3_600),
        86_400..604_800 => format!("{}d", secs / 86_400),
        _ => format!("{}w", secs / 604_800),
    }
}

/// What the slash-command popup above the composer offers.
enum Completion {
    Commands(Vec<SlashCommand>),
    /// Arguments of `/model`, standing in for the harness's model picker.
    Models(Vec<ModelChoice>),
}

impl Completion {
    fn len(&self) -> usize {
        match self {
            Self::Commands(c) => c.len(),
            Self::Models(m) => m.len(),
        }
    }
}

pub struct Workspace {
    hub: Entity<ProviderHub>,
    mcp: Entity<McpHub>,
    /// Plan usage popovers of the sidebar's provider logos.
    usage_panels: HashMap<String, Entity<UsagePanel>>,
    projects: Vec<ProjectRecord>,
    sessions: Vec<Entity<Session>>,
    active: Option<Entity<Session>>,
    settings: Settings,
    composer: Entity<TextareaState>,
    /// Highlighted row of the slash-command popup.
    completion_ix: usize,
    /// Escape hides the popup until the composer text changes.
    completion_dismissed: bool,
    completion_scroll: ScrollHandle,
    _subscriptions: Vec<Subscription>,
}

impl Workspace {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let hub = cx.new(ProviderHub::new);
        let mcp = cx.new(McpHub::new);
        let composer = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(2, 12)
                .placeholder(
                    "Ask the agent to do something…  (Enter to send, Shift+Enter for a new line)",
                )
                .submit_on_enter(true)
        });
        let mut subs = vec![
            cx.observe_in(&hub, window, |this, _, window, cx| {
                this.fill_missing_model(cx);
                this.send_dev_prompt(window, cx);
                cx.notify();
            }),
            cx.subscribe(&hub, |this, _, event: &HubEvent, cx| match event {
                HubEvent::Disconnected(id) => this.provider_disconnected(id, cx),
            }),
            cx.subscribe_in(
                &composer,
                window,
                |this, _, event: &InputEvent, window, cx| match event {
                    InputEvent::PressEnter { shift: false, .. } => this.send(window, cx),
                    InputEvent::Change => this.composer_changed(window, cx),
                    _ => {}
                },
            ),
        ];

        let settings = store::load_settings();
        let mut projects = store::load_projects();
        let mut records = store::load_sessions();
        let changed = store::assign_projects(&mut projects, &mut records);
        if !changed.is_empty() {
            for &ix in &changed {
                if let Err(err) = store::save_session(&records[ix]) {
                    tracing::warn!("{err:#}");
                }
            }
            if let Err(err) = store::save_projects(&projects) {
                tracing::warn!("{err:#}");
            }
        }
        let sessions: Vec<Entity<Session>> = records
            .into_iter()
            .map(|r| cx.new(|cx| Session::new(r, cx)))
            .collect();
        for s in &sessions {
            subs.extend(Self::watch_session(s, window, cx));
        }
        let active = settings
            .active_session
            .as_ref()
            .and_then(|id| sessions.iter().find(|s| s.read(cx).id() == id))
            .or(sessions.first())
            .cloned();

        for kind in HarnessKind::ALL {
            if harnesses::binary(kind).is_none() {
                tracing::info!("{} not found", kind.label());
            }
        }

        Self {
            hub,
            mcp,
            usage_panels: HashMap::new(),
            projects,
            sessions,
            active,
            settings,
            composer,
            completion_ix: 0,
            completion_dismissed: false,
            completion_scroll: ScrollHandle::new(),
            _subscriptions: subs,
        }
    }

    fn watch_session(
        session: &Entity<Session>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> [Subscription; 2] {
        [
            cx.observe(session, |_, _, cx| cx.notify()),
            cx.subscribe_in(
                session,
                window,
                |this, session, event: &SessionEvent, window, cx| match event {
                    SessionEvent::ModeChanged => {
                        if this.active.as_ref() == Some(session) {
                            cx.notify();
                        }
                    }
                    SessionEvent::CommandsChanged => {
                        let (harness, commands) = {
                            let s = session.read(cx);
                            (s.record.harness, s.commands.clone())
                        };
                        if !commands.is_empty()
                            && this.settings.commands.get(&harness) != Some(&commands)
                        {
                            this.settings.commands.insert(harness, commands);
                            this.save_settings();
                        }
                        cx.notify();
                    }
                    SessionEvent::SendQueued => match this.spawn_context(session, cx) {
                        Ok(ctx) => session.update(cx, |s, cx| s.send_queued(&ctx, cx)),
                        Err(err) => window.push_notification(err, cx),
                    },
                },
            ),
        ]
    }

    fn save_settings(&self) {
        if let Err(err) = store::save_settings(&self.settings) {
            tracing::warn!("{err:#}");
        }
    }

    /// Dev-only: with `ZEDPILOT_DEV_UPSTREAM` set, auto-sends `ZEDPILOT_DEV_PROMPT`
    /// to the active session once, for scripted UI checks.
    fn send_dev_prompt(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if std::env::var_os("ZEDPILOT_DEV_UPSTREAM").is_none()
            || self.hub.read(cx).connected_count() == 0
        {
            return;
        }
        let Some(prompt) = std::env::var("ZEDPILOT_DEV_PROMPT")
            .ok()
            .filter(|p| !p.is_empty())
        else {
            return;
        };
        static SENT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        if SENT.swap(true, std::sync::atomic::Ordering::SeqCst) {
            return;
        }
        self.composer
            .update(cx, |c, cx| c.set_value(prompt, window, cx));
        self.send(window, cx);
    }

    pub fn open_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let view = cx.new(|cx| SettingsDialog::new(self.hub.clone(), self.mcp.clone(), window, cx));
        window.open_dialog(cx, move |dialog, _, _| {
            dialog.title("Settings").w(px(760.)).child(view.clone())
        });
    }

    /// Stops the sessions using provider `id`, which was signed out of.
    fn provider_disconnected(&mut self, id: &str, cx: &mut Context<Self>) {
        for s in &self.sessions {
            if s.read(cx).record.provider == id && s.read(cx).has_process() {
                s.update(cx, |s, cx| s.stop(cx));
            }
        }
    }

    // MARK: Harness, model, mode

    /// The harness of the active session, or the one new sessions get.
    fn active_harness(&self, cx: &App) -> HarnessKind {
        match &self.active {
            Some(s) => s.read(cx).record.harness,
            None => self.default_harness(cx),
        }
    }

    fn default_harness(&self, cx: &App) -> HarnessKind {
        let hub = self.hub.read(cx);
        let ready = |h: HarnessKind| harnesses::binary(h).is_some() && hub.harness_usable(h);
        self.settings
            .last_harness
            .filter(|&h| ready(h))
            .or_else(|| HarnessKind::ALL.into_iter().find(|&h| ready(h)))
            .or(self.settings.last_harness)
            .unwrap_or_default()
    }

    /// The last mode used with `harness`, or its default.
    fn mode_for(&self, harness: HarnessKind) -> String {
        let h = harnesses::get(harness);
        self.settings
            .last_modes
            .get(&harness)
            .filter(|m| h.modes().iter().any(|x| &x.id == *m))
            .cloned()
            .unwrap_or_else(|| h.default_mode())
    }

    /// Harness, model and mode for a new session: the last ones used, when
    /// still available.
    fn defaults(&self, cx: &App) -> SessionDefaults {
        let harness = self.default_harness(cx);
        let choice = self.hub.read(cx).default_choice(
            harness,
            self.settings.last_provider.as_deref(),
            self.settings.last_model.as_deref(),
        );
        let (provider, model) = match choice {
            Some(c) => (c.provider_id, Some(c.model.id)),
            None => (
                self.settings
                    .last_provider
                    .clone()
                    .unwrap_or_else(|| providers::COPILOT_ID.into()),
                None,
            ),
        };
        SessionDefaults {
            harness,
            provider,
            model,
            mode: self.mode_for(harness),
        }
    }

    /// Gives the active session a model once a provider for it is connected.
    fn fill_missing_model(&mut self, cx: &mut Context<Self>) {
        let Some(session) = self.active.clone() else {
            return;
        };
        let (harness, provider, missing) = {
            let r = &session.read(cx).record;
            (r.harness, r.provider.clone(), r.model.is_none())
        };
        if !missing {
            return;
        }
        let choice = self.hub.read(cx).default_choice(
            harness,
            Some(provider.as_str()).or(self.settings.last_provider.as_deref()),
            self.settings.last_model.as_deref(),
        );
        if let Some(c) = choice {
            session.update(cx, |s, cx| s.set_model(c.provider_id, c.model.id, cx));
        }
    }

    /// Use `kind` for the active session (before it started) and as the
    /// default for new ones.
    fn apply_harness(&mut self, kind: HarnessKind, cx: &mut Context<Self>) {
        self.settings.last_harness = Some(kind);
        self.save_settings();
        if let Some(session) = self.active.clone() {
            let (started, provider, model) = {
                let r = &session.read(cx).record;
                (r.started(), r.provider.clone(), r.model.clone())
            };
            if !started {
                let mode = self.mode_for(kind);
                let choice = self.hub.read(cx).default_choice(
                    kind,
                    Some(provider.as_str()),
                    model.as_deref(),
                );
                session.update(cx, |s, cx| {
                    s.set_harness(kind, mode, cx);
                    if let Some(c) = choice {
                        s.set_model(c.provider_id, c.model.id, cx);
                    }
                });
            }
        }
        cx.notify();
    }

    /// Use `key` for the active session and as the default for new ones.
    fn apply_model(&mut self, key: ModelKey, cx: &mut Context<Self>) {
        let (provider, model) = (key.provider.to_string(), key.model.to_string());
        self.settings.last_provider = Some(provider.clone());
        self.settings.last_model = Some(model.clone());
        self.save_settings();
        if let Some(s) = &self.active {
            s.update(cx, |s, cx| s.set_model(provider, model, cx));
        }
        cx.notify();
    }

    /// Use `mode` for the active session and as the default for new ones.
    fn apply_mode(&mut self, mode: String, cx: &mut Context<Self>) {
        let harness = self.active_harness(cx);
        self.settings.last_modes.insert(harness, mode.clone());
        self.save_settings();
        if let Some(s) = &self.active {
            s.update(cx, |s, cx| s.set_mode(mode, cx));
        }
        cx.notify();
    }

    fn activate(&mut self, session: Entity<Session>, window: &mut Window, cx: &mut Context<Self>) {
        self.settings.active_session = Some(session.read(cx).id().to_string());
        self.save_settings();
        self.active = Some(session);
        self.fill_missing_model(cx);
        self.composer.update(cx, |c, cx| c.focus(window, cx));
        cx.notify();
    }

    // MARK: Projects

    fn save_projects(&self) {
        if let Err(err) = store::save_projects(&self.projects) {
            tracing::warn!("{err:#}");
        }
    }

    fn project(&self, id: &str) -> Option<&ProjectRecord> {
        self.projects.iter().find(|p| p.id == id)
    }

    fn project_sessions(&self, project_id: &str, cx: &App) -> Vec<Entity<Session>> {
        let mut sessions: Vec<_> = self
            .sessions
            .iter()
            .filter(|s| s.read(cx).record.project_id.as_deref() == Some(project_id))
            .cloned()
            .collect();
        sessions.sort_by_key(|s| std::cmp::Reverse(s.read(cx).record.updated_at));
        sessions
    }

    fn new_project_from_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Create project".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = paths.await else {
                return;
            };
            let Some(dir) = paths.into_iter().next() else {
                return;
            };
            this.update_in(cx, |this, window, cx| {
                let name = store::folder_name(&dir);
                this.add_project(name, dir, window, cx)
            })
            .ok();
        })
        .detach();
    }

    /// Adds a project for `path` (or reuses the one already there) and opens a
    /// new session in it.
    fn add_project(
        &mut self,
        name: String,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let id = match self.projects.iter_mut().find(|p| p.path == path) {
            Some(p) => {
                p.collapsed = false;
                p.id.clone()
            }
            None => {
                let p = ProjectRecord::new(name, path);
                let id = p.id.clone();
                self.projects.push(p);
                id
            }
        };
        self.save_projects();
        self.new_session_in(&id, window, cx);
    }

    fn new_session_in(&mut self, project_id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(project) = self.project(project_id) else {
            return;
        };
        let record = SessionRecord::new(project, self.defaults(cx));
        if let Some(p) = self.projects.iter_mut().find(|p| p.id == project_id)
            && p.collapsed
        {
            p.collapsed = false;
            self.save_projects();
        }
        let session = cx.new(|cx| Session::new(record, cx));
        session.read(cx).save();
        let subs = Self::watch_session(&session, window, cx);
        self._subscriptions.extend(subs);
        self.sessions.insert(0, session.clone());
        self.activate(session, window, cx);
    }

    fn toggle_project(&mut self, project_id: &str, cx: &mut Context<Self>) {
        if let Some(p) = self.projects.iter_mut().find(|p| p.id == project_id) {
            p.collapsed = !p.collapsed;
            self.save_projects();
            cx.notify();
        }
    }

    fn rename_project(&mut self, project_id: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(name) = self.project(&project_id).map(|p| p.name.clone()) else {
            return;
        };
        let input = cx.new(|cx| InputState::new(window, cx).default_value(name));
        input.update(cx, |i, cx| i.focus(window, cx));
        let this = cx.entity().downgrade();
        let submit = {
            let input = input.clone();
            move |window: &mut Window, cx: &mut App| -> bool {
                let name = input.read(cx).value().trim().to_string();
                if name.is_empty() {
                    return false;
                }
                this.update(cx, |this, cx| {
                    if let Some(p) = this.projects.iter_mut().find(|p| p.id == project_id) {
                        p.name = name;
                        this.save_projects();
                        cx.notify();
                    }
                })
                .ok();
                window.close_dialog(cx);
                true
            }
        };
        let on_enter = submit.clone();
        let sub = cx.subscribe_in(
            &input,
            window,
            move |_, _, event: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { .. } = event {
                    on_enter(window, cx);
                }
            },
        );
        self._subscriptions.push(sub);
        window.open_dialog(cx, move |dialog, _, _| {
            let submit = submit.clone();
            dialog
                .title("Rename project")
                .w(px(420.))
                .child(Input::new(&input))
                .on_ok(move |_, window, cx| {
                    submit(window, cx);
                    // `submit` closes the dialog itself when the name is valid.
                    false
                })
        });
    }

    fn remove_project(&mut self, project_id: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(name) = self.project(&project_id).map(|p| p.name.clone()) else {
            return;
        };
        let count = self.project_sessions(&project_id, cx).len();
        let this = cx.entity().downgrade();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let this = this.clone();
            let project_id = project_id.clone();
            alert
                .title(format!("Remove “{name}”?"))
                .description(format!(
                    "Removes the project and its {count} session{} from Wisp. Files on disk are not touched.",
                    if count == 1 { "" } else { "s" }
                ))
                .ok_text("Remove")
                .ok_variant(ButtonVariant::Danger)
                .show_cancel(true)
                .on_ok(move |_, window, cx| {
                    this.update(cx, |this, cx| this.remove_project_now(&project_id, window, cx))
                        .ok();
                    true
                })
        });
    }

    fn remove_project_now(
        &mut self,
        project_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        for session in self.project_sessions(project_id, cx) {
            self.delete_session(session, window, cx);
        }
        self.projects.retain(|p| p.id != project_id);
        self.save_projects();
        cx.notify();
    }

    fn open_clone_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let parent = self.settings.clone_dir.clone().unwrap_or_else(|| {
            dirs::home_dir()
                .unwrap_or_else(std::env::temp_dir)
                .join("Repos")
        });
        let view = cx.new(|cx| CloneDialog::new(parent, window, cx));
        let sub = cx.subscribe_in(&view, window, |this, _, event, window, cx| match event {
            CloneDialogEvent::Done { name, path, parent } => {
                this.settings.clone_dir = Some(parent.clone());
                this.save_settings();
                window.close_dialog(cx);
                this.add_project(name.clone(), path.clone(), window, cx);
            }
        });
        self._subscriptions.push(sub);
        window.open_dialog(cx, move |dialog, _, _| {
            dialog
                .title("Clone from GitHub")
                .w(px(600.))
                .child(view.clone())
        });
    }

    fn delete_session(
        &mut self,
        session: Entity<Session>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        session.update(cx, |s, cx| s.stop(cx));
        let (id, project_id) = {
            let r = &session.read(cx).record;
            (r.id.clone(), r.project_id.clone())
        };
        if let Err(err) = store::delete_session(&id) {
            tracing::warn!("{err:#}");
        }
        self.sessions.retain(|s| s != &session);
        if self.active.as_ref() == Some(&session) {
            self.active = None;
            // Prefer another session of the same project.
            let next = project_id
                .and_then(|p| self.project_sessions(&p, cx).into_iter().next())
                .or_else(|| self.sessions.first().cloned());
            if let Some(next) = next {
                self.activate(next, window, cx);
            }
        }
        cx.notify();
    }

    /// How to launch `session`'s harness with its provider and model.
    fn spawn_context(&self, session: &Entity<Session>, cx: &App) -> Result<SpawnContext, String> {
        let r = &session.read(cx).record;
        if r.model.is_none() {
            return Err(match self.hub.read(cx).connected_count() {
                0 => "Connect a provider in Settings → Providers first.".to_string(),
                _ => format!("Pick a model {} can use.", r.harness.label()),
            });
        }
        let mut ctx =
            self.hub
                .read(cx)
                .spawn_context(r.harness, &r.provider, r.model.as_deref())?;
        (ctx.mcp_servers, ctx.mcp_skipped) = self.mcp.read(cx).resolved();
        Ok(ctx)
    }

    fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(session) = self.active.clone() else {
            return;
        };
        let text = self.composer.read(cx).value().trim().to_string();
        if text.is_empty() {
            return;
        }
        if let Some((name, args)) = commands::parse(&text)
            && commands::is_local(name)
        {
            let (name, args) = (name.to_string(), args.to_string());
            self.run_local_command(&name, args, &session, window, cx);
            return;
        }
        self.send_text(text, &session, window, cx);
    }

    /// Sends `text` as a prompt; the harness itself runs any slash command in it.
    fn send_text(
        &mut self,
        text: String,
        session: &Entity<Session>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.fill_missing_model(cx);
        let ctx = match self.spawn_context(session, cx) {
            Ok(ctx) => ctx,
            Err(err) => {
                window.push_notification(err, cx);
                return;
            }
        };
        self.composer
            .update(cx, |c, cx| c.set_value("", window, cx));
        session.update(cx, |s, cx| s.send(text, &ctx, cx));
    }

    /// Sends queued message `ix` now, steering the turn in progress.
    fn steer_queued(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(session) = self.active.clone() else {
            return;
        };
        match self.spawn_context(&session, cx) {
            Ok(ctx) => session.update(cx, |s, cx| s.steer(ix, &ctx, cx)),
            Err(err) => window.push_notification(err, cx),
        }
    }

    /// Takes queued message `ix` back into the composer, ahead of any draft.
    fn edit_queued(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(session) = self.active.clone() else {
            return;
        };
        let Some(text) = session.update(cx, |s, cx| s.unqueue(ix, cx)) else {
            return;
        };
        self.composer.update(cx, |c, cx| {
            let draft = c.value().trim().to_string();
            let value = if draft.is_empty() {
                text
            } else {
                format!("{text}\n\n{draft}")
            };
            c.set_value(value, window, cx);
            c.focus(window, cx);
        });
    }

    fn render_queue(
        &self,
        queue: &[String],
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        queue
            .iter()
            .enumerate()
            .map(|(ix, text)| {
                v_flex()
                    .id(SharedString::from(format!("queued-{ix}")))
                    .gap_1()
                    .px_3()
                    .py_2()
                    .rounded(theme.radius_lg)
                    .border_1()
                    .border_dashed()
                    .border_color(theme.border)
                    .bg(theme.muted.opacity(0.4))
                    .child(
                        h_flex()
                            .gap_2()
                            .items_start()
                            .child(
                                Icon::new(Lucide::Clock)
                                    .xsmall()
                                    .mt_0p5()
                                    .text_color(theme.muted_foreground),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_sm()
                                    .line_clamp(3)
                                    .child(text.clone()),
                            ),
                    )
                    .child(
                        h_flex()
                            .gap_1()
                            .child(
                                Button::new(SharedString::from(format!("steer-{ix}")))
                                    .icon(Icon::new(Lucide::CornerDownRight))
                                    .label("Steer")
                                    .xsmall()
                                    .ghost()
                                    .tooltip("Send now, into the running turn")
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.steer_queued(ix, window, cx)
                                    })),
                            )
                            .child(
                                Button::new(SharedString::from(format!("edit-{ix}")))
                                    .icon(Icon::new(Lucide::Pencil))
                                    .label("Edit")
                                    .xsmall()
                                    .ghost()
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.edit_queued(ix, window, cx)
                                    })),
                            )
                            .child(
                                Button::new(SharedString::from(format!("unqueue-{ix}")))
                                    .icon(Icon::new(Lucide::X))
                                    .label("Cancel")
                                    .xsmall()
                                    .ghost()
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if let Some(s) = &this.active {
                                            s.update(cx, |s, cx| s.unqueue(ix, cx));
                                        }
                                    })),
                            ),
                    )
                    .into_any_element()
            })
            .collect()
    }

    /// The commands Wisp handles so its pickers stay in sync with them.
    fn run_local_command(
        &mut self,
        name: &str,
        args: String,
        session: &Entity<Session>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match name {
            "plan" => {
                let harness = session.read(cx).record.harness;
                let Some(plan) = harnesses::get(harness).plan_mode() else {
                    window.push_notification(format!("{} has no plan mode.", harness.label()), cx);
                    return;
                };
                self.apply_mode(plan, cx);
                session.update(cx, |s, cx| s.info("Enabled plan mode".into(), cx));
                if args.is_empty() {
                    self.composer
                        .update(cx, |c, cx| c.set_value("", window, cx));
                } else {
                    self.send_text(args, session, window, cx);
                }
            }
            "model" => {
                let (harness, provider) = {
                    let r = &session.read(cx).record;
                    (r.harness, r.provider.clone())
                };
                let models = self.hub.read(cx).models_for(harness);
                let choices = || {
                    let mut ids: Vec<&str> = models.iter().map(|m| m.model.id.as_str()).collect();
                    ids.dedup();
                    ids.join(", ")
                };
                if models.is_empty() {
                    window.push_notification(
                        format!(
                            "No connected provider has models {} can use. Connect one in Settings.",
                            harness.label()
                        ),
                        cx,
                    );
                    return;
                }
                if args.is_empty() {
                    window.push_notification(
                        format!("Usage: /model <name>. Available: {}", choices()),
                        cx,
                    );
                    return;
                }
                let Some(choice) = commands::resolve_model(&models, &provider, &args).cloned()
                else {
                    window.push_notification(
                        format!("No model matches \"{args}\". Available: {}", choices()),
                        cx,
                    );
                    return;
                };
                self.select_model(&choice, session, window, cx);
            }
            _ => {}
        }
    }

    /// Switches `session` to `choice`, noting it in the transcript.
    fn select_model(
        &mut self,
        choice: &ModelChoice,
        session: &Entity<Session>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let label = format!(
            "Set model to {} ({})",
            choice.model.display_name(),
            choice.provider_name
        );
        self.apply_model(
            ModelKey {
                provider: choice.provider_id.clone().into(),
                model: choice.model.id.clone().into(),
            },
            cx,
        );
        session.update(cx, |s, cx| s.info(label, cx));
        self.composer
            .update(cx, |c, cx| c.set_value("", window, cx));
    }

    // MARK: Slash commands

    /// Wisp's commands plus the active session's harness commands (or the
    /// last list that harness reported, until the session has its own).
    fn available_commands(&self, cx: &App) -> Vec<SlashCommand> {
        let Some(session) = &self.active else {
            return commands::merged(&[]);
        };
        let s = session.read(cx);
        let harness = if s.commands.is_empty() {
            self.settings
                .commands
                .get(&s.record.harness)
                .map(Vec::as_slice)
                .unwrap_or_default()
        } else {
            &s.commands
        };
        commands::merged(harness)
    }

    fn completion(&self, cx: &App) -> Option<Completion> {
        if self.completion_dismissed || self.active.is_none() {
            return None;
        }
        let text = self.composer.read(cx).value();
        let completion = match commands::query(&text)? {
            Query::Command(query) => {
                let all = self.available_commands(cx);
                Completion::Commands(
                    commands::matching(&all, query)
                        .into_iter()
                        .cloned()
                        .collect(),
                )
            }
            Query::Argument {
                command: "model",
                arg,
            } => {
                let models = self.hub.read(cx).models_for(self.active_harness(cx));
                Completion::Models(
                    commands::matching_models(&models, arg)
                        .into_iter()
                        .cloned()
                        .collect(),
                )
            }
            Query::Argument { .. } => return None,
        };
        (completion.len() > 0).then_some(completion)
    }

    fn composer_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.completion_ix = 0;
        self.completion_dismissed = false;
        self.completion_scroll.scroll_to_item(0);
        let (text, has_tokens) = {
            let c = self.composer.read(cx);
            (c.value(), !c.tokens().is_empty())
        };
        if text.starts_with('/') {
            // Starting the harness makes no model request and reports the
            // folder's own commands (project commands, skills).
            if let Some(session) = self.active.clone()
                && !session.read(cx).has_process()
                && let Ok(ctx) = self.spawn_context(&session, cx)
            {
                session.update(cx, |s, cx| {
                    if let Err(err) = s.ensure_started(&ctx, cx) {
                        tracing::warn!("prestarting the harness: {err:#}");
                    }
                });
            }
            // Highlight a command typed out by hand once it's complete.
            if !has_tokens
                && let Some(Query::Argument { command, .. }) = commands::query(&text)
                && self
                    .available_commands(cx)
                    .iter()
                    .any(|c| c.name == command)
            {
                let command = command.to_string();
                self.composer.update(cx, |c, cx| {
                    let cursor = c.cursor_position();
                    let token = InlineToken::new(command.clone(), format!("/{command}"));
                    if c.replace_range_with_token(0..command.len() + 1, token, window, cx)
                        .is_ok()
                    {
                        c.set_cursor_position(cursor, window, cx);
                    }
                });
            }
        }
        cx.notify();
    }

    fn move_completion(&mut self, delta: isize, cx: &mut Context<Self>) -> bool {
        let Some(len) = self.completion(cx).map(|c| c.len()) else {
            return false;
        };
        self.completion_ix =
            (self.completion_ix as isize + delta).rem_euclid(len as isize) as usize;
        self.completion_scroll.scroll_to_item(self.completion_ix);
        cx.notify();
        true
    }

    /// Takes the highlighted suggestion. With `run`, the command is executed
    /// right away (Enter); otherwise it is completed for arguments (Tab).
    fn accept_completion(
        &mut self,
        run: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(completion) = self.completion(cx) else {
            return false;
        };
        let ix = self.completion_ix.min(completion.len() - 1);
        match completion {
            Completion::Commands(commands) => {
                let name = commands[ix].name.clone();
                // A bare `/model` opens the model list, like Claude Code's picker.
                if run && name != "model" {
                    self.composer
                        .update(cx, |c, cx| c.set_value(format!("/{name}"), window, cx));
                    self.send(window, cx);
                } else {
                    self.set_command(&name, "", window, cx);
                }
            }
            Completion::Models(models) => {
                let choice = models[ix].clone();
                if let Some(session) = self.active.clone() {
                    self.select_model(&choice, &session, window, cx);
                }
            }
        }
        true
    }

    /// Replaces the composer text with `/name ` (highlighted) and `args`.
    fn set_command(&mut self, name: &str, args: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.composer.update(cx, |c, cx| {
            c.set_value("", window, cx);
            let token = InlineToken::new(name.to_string(), format!("/{name}"));
            if c.replace_with_token(token, window, cx).is_err() {
                c.insert(format!("/{name}"), window, cx);
            }
            c.insert(format!(" {args}"), window, cx);
            c.focus(window, cx);
        });
        self.completion_ix = 0;
        cx.notify();
    }

    // MARK: Render

    fn render_sidebar(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let section = |label: &str| {
            h_flex()
                .h(px(28.))
                .px_2()
                .pt_2()
                .justify_between()
                .text_xs()
                .font_semibold()
                .text_color(theme.muted_foreground)
                .child(label.to_uppercase())
        };
        let hint = |text: &str| {
            div()
                .px_2()
                .py_1()
                .text_xs()
                .text_color(theme.muted_foreground.opacity(0.7))
                .child(text.to_string())
        };
        let this = cx.entity().downgrade();
        let add_menu = move |menu: PopupMenu, _: &mut Window, _: &mut Context<PopupMenu>| {
            let (folder, clone) = (this.clone(), this.clone());
            menu.item(
                PopupMenuItem::new("New project from folder…")
                    .icon(IconName::FolderOpen)
                    .on_click(move |_, window, cx| {
                        folder
                            .update(cx, |this, cx| this.new_project_from_folder(window, cx))
                            .ok();
                    }),
            )
            .item(
                PopupMenuItem::new("Clone from GitHub…")
                    .icon(IconName::Github)
                    .on_click(move |_, window, cx| {
                        clone
                            .update(cx, |this, cx| this.open_clone_dialog(window, cx))
                            .ok();
                    }),
            )
        };

        let mut list = v_flex()
            .gap_0p5()
            .p_2()
            .child(section("Agents"))
            .child(hint("Coming soon"))
            .child(
                section("Projects").child(
                    Button::new("add-project")
                        .icon(IconName::Plus)
                        .xsmall()
                        .ghost()
                        .tooltip("Add project")
                        .dropdown_menu(add_menu),
                ),
            );
        let mut projects = self.projects.clone();
        projects.sort_by_key(|p| p.name.to_lowercase());
        if projects.is_empty() {
            list = list.child(hint("No projects yet"));
        }
        for project in &projects {
            list = list.child(self.render_project_row(project, &theme, cx));
            if project.collapsed {
                continue;
            }
            let sessions = self.project_sessions(&project.id, cx);
            if sessions.is_empty() {
                list = list.child(hint("No sessions").pl(px(30.)));
            }
            for session in &sessions {
                list = list.child(self.render_session_row(session, &theme, cx));
            }
        }

        v_flex()
            .w(px(272.))
            .h_full()
            .flex_shrink_0()
            .bg(theme.sidebar)
            .text_color(theme.sidebar_foreground)
            .border_r_1()
            .border_color(theme.sidebar_border)
            .child(
                h_flex()
                    .px_3()
                    .py_2()
                    .gap_2()
                    .child(app_logo(px(18.)))
                    .child(div().font_semibold().child("Wisp")),
            )
            .child(
                div()
                    .id("session-list")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scrollbar()
                    .child(list),
            )
            .child(self.render_sidebar_footer(&theme, cx))
    }

    /// A logo per connected provider, opening its plan usage, and the way to
    /// settings.
    fn render_sidebar_footer(&mut self, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let hub = self.hub.read(cx);
        let connected: Vec<(Arc<dyn providers::Provider>, String)> = hub
            .providers()
            .iter()
            .filter_map(|p| Some((p.clone(), hub.connection(p.id())?.account.clone())))
            .collect();
        let empty = match connected.is_empty() {
            true if hub.checking() => Some(("Connecting…", None)),
            true => Some(("No provider connected", Some("Open settings to sign in"))),
            false => None,
        };
        let mut row = h_flex()
            .px_2()
            .py_1p5()
            .gap_0p5()
            .border_t_1()
            .border_color(theme.sidebar_border);
        if let Some((title, detail)) = empty {
            row = row.child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .px_1()
                    .child(div().text_sm().truncate().child(title))
                    .when_some(detail, |d, detail| {
                        d.child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .truncate()
                                .child(detail),
                        )
                    }),
            );
        }
        for (provider, account) in connected {
            let id = provider.id().to_string();
            let hub = self.hub.clone();
            let panel = self
                .usage_panels
                .entry(id.clone())
                .or_insert_with(|| cx.new(|cx| UsagePanel::new(hub.clone(), id.clone(), cx)))
                .clone();
            row = row.child(
                Popover::new(SharedString::from(format!("usage-{id}")))
                    .anchor(Anchor::BottomLeft)
                    .w(px(300.))
                    .on_open_change(move |open, _, cx| {
                        if *open {
                            hub.update(cx, |hub, cx| hub.refresh_usage(&id, false, cx));
                        }
                    })
                    .trigger(
                        Button::new(SharedString::from(format!("provider-{}", provider.id())))
                            .icon(provider_icon(&*provider))
                            .small()
                            .ghost()
                            .tooltip(format!("{} · {account}", provider.name())),
                    )
                    .content(move |_, _, _| panel.clone()),
            );
        }
        row.child(div().flex_1()).child(
            Button::new("settings")
                .icon(IconName::Settings)
                .small()
                .ghost()
                .tooltip("Settings (⌘,)")
                .on_click(cx.listener(|this, _, window, cx| this.open_settings(window, cx))),
        )
    }

    /// The actions offered for a project, both in its `⋯` menu and on right-click.
    fn project_menu(
        &self,
        project: &ProjectRecord,
        cx: &mut Context<Self>,
    ) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static {
        let this = cx.entity().downgrade();
        let id = project.id.clone();
        let path = project.path.clone();
        move |menu, _, _| {
            let action = |f: fn(&mut Workspace, String, &mut Window, &mut Context<Workspace>)| {
                let (this, id) = (this.clone(), id.clone());
                move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
                    this.update(cx, |this, cx| f(this, id.clone(), window, cx))
                        .ok();
                }
            };
            let path = path.clone();
            menu.item(
                PopupMenuItem::new("New session")
                    .icon(IconName::Plus)
                    .on_click(action(|this, id, window, cx| {
                        this.new_session_in(&id, window, cx)
                    })),
            )
            .item(PopupMenuItem::new("Rename…").on_click(action(Workspace::rename_project)))
            .item(
                PopupMenuItem::new("Reveal in Finder")
                    .icon(IconName::FolderOpen)
                    .on_click(move |_, _, _| {
                        let _ = open::that(&path);
                    }),
            )
            .separator()
            .item(
                PopupMenuItem::new("Remove project…")
                    .icon(Icon::new(gpui_kit::assets::IconName::Trash))
                    .on_click(action(Workspace::remove_project)),
            )
        }
    }

    fn render_project_row(
        &self,
        project: &ProjectRecord,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = project.id.clone();
        let group = SharedString::from(format!("project-{id}"));
        h_flex()
            .id(group.clone())
            .group(group.clone())
            .w_full()
            .gap_1()
            .pl_1()
            .pr_1()
            .rounded(theme.radius)
            .hover(|d| d.bg(theme.sidebar_accent.opacity(0.5)))
            .child(
                h_flex()
                    .id(SharedString::from(format!("project-toggle-{id}")))
                    .flex_1()
                    .min_w_0()
                    .gap_1p5()
                    .py_1()
                    .cursor_pointer()
                    .child(
                        Icon::new(if project.collapsed {
                            IconName::ChevronRight
                        } else {
                            IconName::ChevronDown
                        })
                        .xsmall()
                        .text_color(theme.muted_foreground),
                    )
                    .child(
                        Icon::new(if project.collapsed {
                            IconName::FolderClosed
                        } else {
                            IconName::FolderOpen
                        })
                        .small()
                        .text_color(theme.muted_foreground),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_sm()
                            .font_medium()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .overflow_hidden()
                            .child(project.name.clone()),
                    )
                    .on_click(cx.listener({
                        let id = id.clone();
                        move |this, _, _, cx| this.toggle_project(&id, cx)
                    })),
            )
            .child(
                h_flex()
                    .invisible()
                    .group_hover(group, |d| d.visible())
                    .child(
                        Button::new(SharedString::from(format!("project-new-{id}")))
                            .icon(IconName::Plus)
                            .xsmall()
                            .ghost()
                            .tooltip("New session")
                            .on_click(cx.listener({
                                let id = id.clone();
                                move |this, _, window, cx| this.new_session_in(&id, window, cx)
                            })),
                    )
                    .child(
                        Button::new(SharedString::from(format!("project-more-{id}")))
                            .icon(IconName::Ellipsis)
                            .xsmall()
                            .ghost()
                            .dropdown_menu(self.project_menu(project, cx)),
                    ),
            )
            .context_menu(self.project_menu(project, cx))
            .into_any_element()
    }

    fn render_session_row(
        &self,
        session: &Entity<Session>,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let s = session.read(cx);
        let active = self.active.as_ref() == Some(session);
        let status = s.status();
        let dot = match status {
            Status::Idle => theme.muted_foreground.opacity(0.4),
            Status::Working => theme.info,
            Status::NeedsInput => theme.warning,
            Status::Error => theme.danger,
        };
        let indicator: AnyElement = if status == Status::Working {
            Spinner::new().xsmall().color(theme.info).into_any_element()
        } else {
            div().size(px(7.)).rounded_full().bg(dot).into_any_element()
        };
        let title = s.record.title.clone();
        let age = ago(s.record.updated_at);
        let key = session.entity_id().as_u64();
        let group = SharedString::from(format!("session-{key}"));
        h_flex()
            .id(group.clone())
            .group(group.clone())
            .w_full()
            .gap_2()
            .pl(px(26.))
            .pr_1()
            .py_1()
            .rounded(theme.radius)
            .cursor_pointer()
            .when(active, |d| {
                d.bg(theme.sidebar_accent)
                    .text_color(theme.sidebar_accent_foreground)
            })
            .when(!active, |d| {
                d.hover(|d| d.bg(theme.sidebar_accent.opacity(0.5)))
            })
            .child(div().w(px(12.)).flex().justify_center().child(indicator))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_sm()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .overflow_hidden()
                    .child(title),
            )
            // Swap the age for a delete button on hover. Toggle visibility, not
            // display: GPUI resolves hover styles only at paint time, so a
            // display change would paint children that were never prepainted.
            .child(
                div()
                    .relative()
                    .flex()
                    .items_center()
                    .justify_end()
                    .min_w(px(20.))
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .group_hover(group.clone(), |d| d.invisible())
                            .child(age),
                    )
                    .child(
                        div()
                            .absolute()
                            .right_0()
                            .invisible()
                            .group_hover(group, |d| d.visible())
                            .child(
                                Button::new(SharedString::from(format!("delete-{key}")))
                                    .icon(
                                        Icon::new(gpui_kit::assets::IconName::Trash)
                                            .text_color(theme.danger),
                                    )
                                    .xsmall()
                                    .ghost()
                                    .tooltip("Delete session")
                                    .on_click(cx.listener({
                                        let session = session.clone();
                                        move |this, _, window, cx| {
                                            cx.stop_propagation();
                                            this.delete_session(session.clone(), window, cx)
                                        }
                                    })),
                            ),
                    ),
            )
            .on_click(cx.listener({
                let session = session.clone();
                move |this, _, window, cx| this.activate(session.clone(), window, cx)
            }))
            .into_any_element()
    }

    fn render_main(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let Some(session) = self.active.clone() else {
            return v_flex()
                .flex_1()
                .items_center()
                .justify_center()
                .gap_3()
                .text_color(theme.muted_foreground)
                .child(app_logo(px(72.)))
                .child("Create a project to start an agent session")
                .child(
                    h_flex()
                        .gap_2()
                        .child(
                            Button::new("empty-folder")
                                .primary()
                                .icon(IconName::FolderOpen)
                                .label("New project from folder")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.new_project_from_folder(window, cx)
                                })),
                        )
                        .child(
                            Button::new("empty-clone")
                                .icon(IconName::Github)
                                .label("Clone from GitHub")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.open_clone_dialog(window, cx)
                                })),
                        ),
                )
                .into_any_element();
        };

        let s = session.read(cx);
        let busy = s.is_busy();
        let queue = s.queue.clone();
        let status = s.status();
        let title = s.record.title.clone();
        let cwd = s.record.cwd.clone();
        let location = match s
            .record
            .project_id
            .as_deref()
            .and_then(|id| self.project(id))
        {
            Some(p) => format!("{} · {}", p.name, cwd.display()),
            None => cwd.display().to_string(),
        };
        let empty = s.record.items.is_empty();
        let harness_label = s.record.harness.label();
        let count = s.record.items.len();
        let scroller_state = s.scroller.clone();
        let sid = s.record.id.clone();
        let status_text = match status {
            Status::Idle => "Idle",
            Status::Working => "Working",
            Status::NeedsInput => "Needs input",
            Status::Error => "Error",
        };

        let header = h_flex()
            .px_4()
            .py_2()
            .gap_3()
            .border_b_1()
            .border_color(theme.border)
            .child(
                v_flex()
                    .flex_1()
                    .overflow_hidden()
                    .child(
                        div()
                            .font_semibold()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .overflow_hidden()
                            .child(title),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .overflow_hidden()
                            .child(location),
                    ),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(status_text),
            )
            .child(
                Button::new("reveal")
                    .icon(IconName::FolderOpen)
                    .small()
                    .ghost()
                    .tooltip("Open folder")
                    .on_click(move |_, _, _| {
                        let _ = open::that(&cwd);
                    }),
            );

        let transcript: AnyElement = if empty {
            v_flex()
                .flex_1()
                .items_center()
                .justify_center()
                .gap_3()
                .text_sm()
                .text_color(theme.muted_foreground)
                .child(app_logo(px(48.)).opacity(0.6))
                .child(format!(
                    "Describe a task and {harness_label} will work on it in this folder."
                ))
                .into_any_element()
        } else {
            let renderer_session = session.clone();
            div()
                .flex_1()
                .min_h_0()
                .child(
                    MessageScroller::new(
                        SharedString::from(format!("scroller-{sid}")),
                        scroller_state,
                        move |ix, window, cx| {
                            let gap = chat::gap_before(&renderer_session, ix, cx);
                            div().w_full().flex().justify_center().px_4().pt(gap).child(
                                div().w_full().max_w(px(860.)).child(chat::render_item(
                                    &renderer_session,
                                    ix,
                                    window,
                                    cx,
                                )),
                            )
                        },
                    )
                    // Rows space themselves (see `chat::gap_before`).
                    .with_row_style(StyleRefinement::default().pb_0())
                    .size_full(),
                )
                .into_any_element()
        };
        let _ = count;

        let completion = self
            .completion(cx)
            .map(|c| self.render_completion(c, &theme, cx));
        let queued = self.render_queue(&queue, &theme, cx);
        let has_draft = !self.composer.read(cx).value().trim().is_empty();
        let composer = div()
            .w_full()
            .flex()
            .justify_center()
            .px_4()
            .pb_3()
            .pt_2()
            .child(
                v_flex()
                    .w_full()
                    .max_w(px(860.))
                    .gap_2()
                    .children(queued)
                    .child(
                        v_flex()
                            .relative()
                            .w_full()
                            .gap_2()
                            .p_2()
                            .rounded(theme.radius_lg)
                            .border_1()
                            .border_color(theme.border)
                            .bg(theme.background)
                            // While the slash-command popup is open it owns these keys.
                            .capture_action(cx.listener(|this, _: &MoveUp, _, cx| {
                                if this.move_completion(-1, cx) {
                                    cx.stop_propagation();
                                }
                            }))
                            .capture_action(cx.listener(|this, _: &MoveDown, _, cx| {
                                if this.move_completion(1, cx) {
                                    cx.stop_propagation();
                                }
                            }))
                            .capture_action(cx.listener(|this, _: &IndentInline, window, cx| {
                                if this.accept_completion(false, window, cx) {
                                    cx.stop_propagation();
                                }
                            }))
                            .capture_action(cx.listener(|this, action: &Enter, window, cx| {
                                if !action.shift && this.accept_completion(true, window, cx) {
                                    cx.stop_propagation();
                                }
                            }))
                            .capture_action(cx.listener(|this, _: &Escape, _, cx| {
                                if this.completion(cx).is_some() {
                                    this.completion_dismissed = true;
                                    cx.stop_propagation();
                                    cx.notify();
                                }
                            }))
                            .when_some(completion, |d, popup| d.child(popup))
                            .child(Textarea::new(&self.composer).appearance(false).token(
                                |token, _, cx| {
                                    let primary = cx.theme().primary;
                                    InputToken::new(token)
                                        .font_family(cx.theme().mono_font_family.clone())
                                        .when(!token.is_selected(), |t| {
                                            t.text_color(primary)
                                                .bg(primary.opacity(0.12))
                                                .border_color(primary.opacity(0.35))
                                        })
                                },
                            ))
                            .child(
                                h_flex()
                                    .gap_0p5()
                                    .children(self.render_pickers(cx))
                                    .child(div().flex_1())
                                    .child(
                                        SendButton::new("send", busy)
                                            .queue(busy && has_draft)
                                            .on_send(cx.listener(|this, _, window, cx| {
                                                this.send(window, cx)
                                            }))
                                            .on_stop(cx.listener(|this, _, _, cx| {
                                                if let Some(s) = &this.active {
                                                    s.update(cx, |s, _| s.interrupt());
                                                }
                                            })),
                                    ),
                            ),
                    ),
            );

        v_flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .child(header)
            .child(transcript)
            .child(composer)
            .into_any_element()
    }

    /// Ghost buttons picking the active session's harness, model and mode.
    fn render_pickers(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let Some(session) = &self.active else {
            return Vec::new();
        };
        let record = &session.read(cx).record;
        let (harness, started) = (record.harness, record.started());
        let current = ModelKey {
            provider: record.provider.clone().into(),
            model: record.model.clone().unwrap_or_default().into(),
        };
        let mode = record.mode.clone();
        let hub = self.hub.read(cx);
        let harnesses: Vec<(HarnessKind, String, bool)> = HarnessKind::ALL
            .into_iter()
            .map(|kind| {
                let installed = harnesses::binary(kind).is_some();
                let usable = hub.harness_usable(kind);
                let title = match (installed, usable) {
                    (false, _) => format!("{} (not installed)", kind.label()),
                    (true, false) => format!("{} (no provider)", kind.label()),
                    (true, true) => kind.label().to_string(),
                };
                (kind, title, installed && usable)
            })
            .collect();
        let models = hub.models_for(harness);
        let model_label = models
            .iter()
            .find(|c| c.provider_id == *current.provider && c.model.id == *current.model)
            .map(|c| c.model.display_name().to_string())
            .or_else(|| record.model.clone())
            .unwrap_or_else(|| "Model".into());
        let modes = harnesses::get(harness).modes();
        let mode_label = modes
            .iter()
            .find(|m| m.id == mode)
            .map(|m| m.label.clone())
            .unwrap_or_else(|| mode.clone());
        let this = cx.entity().downgrade();

        let harness_button = Button::new("harness-picker")
            .ghost()
            .small()
            .icon(harness_icon(harness))
            .label(harness.label())
            .dropdown_caret(true)
            .disabled(started)
            .tooltip(if started {
                "The agent can't change once the session started"
            } else {
                "Agent"
            })
            .dropdown_menu({
                let this = this.clone();
                move |mut menu, _, _| {
                    // Keep the logos; the check goes on the right.
                    menu = menu.check_side(Side::Right);
                    for (kind, title, enabled) in &harnesses {
                        let (this, kind) = (this.clone(), *kind);
                        menu = menu.item(
                            PopupMenuItem::new(title.clone())
                                .icon(harness_icon(kind))
                                .checked(kind == harness)
                                .disabled(!enabled)
                                .on_click(move |_, _, cx| {
                                    this.update(cx, |this, cx| this.apply_harness(kind, cx))
                                        .ok();
                                }),
                        );
                    }
                    menu
                }
            });

        let model_button = Button::new("model-picker")
            .ghost()
            .small()
            .icon(model_icon(&current.model))
            .label(model_label)
            .dropdown_caret(true)
            .tooltip("Model")
            .dropdown_menu({
                let this = this.clone();
                move |mut menu, _, _| {
                    menu = menu
                        .check_side(Side::Right)
                        .scrollable(true)
                        .max_h(px(420.))
                        .min_w(px(260.));
                    let mut provider: Option<&str> = None;
                    for c in &models {
                        if provider != Some(c.provider_id.as_str()) {
                            if provider.is_some() {
                                menu = menu.separator();
                            }
                            menu = menu.label(c.provider_name.clone());
                            provider = Some(&c.provider_id);
                        }
                        let key = ModelKey {
                            provider: c.provider_id.clone().into(),
                            model: c.model.id.clone().into(),
                        };
                        let this = this.clone();
                        menu = menu.item(
                            PopupMenuItem::new(model_title(&c.model))
                                .icon(model_icon(&c.model.id))
                                .checked(key == current)
                                .on_click(move |_, _, cx| {
                                    let key = key.clone();
                                    this.update(cx, |this, cx| this.apply_model(key, cx)).ok();
                                }),
                        );
                    }
                    menu
                }
            });

        let mode_button = Button::new("mode-picker")
            .ghost()
            .small()
            .icon(mode_icon(&mode))
            .label(mode_label)
            .dropdown_caret(true)
            .tooltip("Mode")
            .dropdown_menu(move |mut menu, _, _| {
                menu = menu.check_side(Side::Right);
                for m in &modes {
                    let (this, id) = (this.clone(), m.id.clone());
                    menu = menu.item(
                        PopupMenuItem::new(m.label.clone())
                            .icon(mode_icon(&m.id))
                            .checked(m.id == mode)
                            .on_click(move |_, _, cx| {
                                let id = id.clone();
                                this.update(cx, |this, cx| this.apply_mode(id, cx)).ok();
                            }),
                    );
                }
                menu
            });

        vec![
            harness_button.into_any_element(),
            model_button.into_any_element(),
            mode_button.into_any_element(),
        ]
    }

    fn render_completion(
        &self,
        completion: Completion,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let selected = self.completion_ix.min(completion.len() - 1);
        let mono = theme.mono_font_family.clone();
        let muted = |text: String| {
            div()
                .text_color(theme.muted_foreground)
                .whitespace_nowrap()
                .text_ellipsis()
                .overflow_hidden()
                .child(text)
        };
        let rows: Vec<(String, String, String)> = match &completion {
            Completion::Commands(commands) => commands
                .iter()
                .map(|c| {
                    (
                        format!("/{}", c.name),
                        c.argument_hint.clone(),
                        c.description.lines().next().unwrap_or("").to_string(),
                    )
                })
                .collect(),
            Completion::Models(models) => models
                .iter()
                .map(|m| {
                    (
                        m.model.display_name().to_string(),
                        m.provider_name.clone(),
                        m.model.id.clone(),
                    )
                })
                .collect(),
        };
        let is_commands = matches!(completion, Completion::Commands(_));
        div()
            .id("slash-completion")
            .absolute()
            .bottom_full()
            .left_0()
            .right_0()
            .mb_1()
            .max_h(px(8. * 28. + 10.))
            .overflow_y_scroll()
            .track_scroll(&self.completion_scroll)
            .p_1()
            .rounded(theme.radius_lg)
            .border_1()
            .border_color(theme.border)
            .bg(theme.popover)
            .text_color(theme.popover_foreground)
            .shadow_md()
            .text_sm()
            .children(
                rows.into_iter()
                    .enumerate()
                    .map(|(i, (title, hint, detail))| {
                        h_flex()
                            .id(("completion", i))
                            .w_full()
                            .h(px(28.))
                            .gap_3()
                            .px_2()
                            .rounded(theme.radius)
                            .cursor_pointer()
                            .when(i == selected, |d| {
                                d.bg(theme.accent).text_color(theme.accent_foreground)
                            })
                            .when(i != selected, |d| {
                                d.hover(|d| d.bg(theme.accent.opacity(0.5)))
                            })
                            .child(
                                h_flex()
                                    .flex_shrink_0()
                                    .gap_1()
                                    .child(
                                        div()
                                            .when(is_commands, |d| {
                                                d.font_family(mono.clone())
                                                    .text_color(theme.primary)
                                            })
                                            .child(title),
                                    )
                                    .when(!hint.is_empty(), |d| d.child(muted(hint))),
                            )
                            .child(div().flex_1().min_w_0().child(muted(detail)))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.completion_ix = i;
                                this.accept_completion(false, window, cx);
                            }))
                    }),
            )
            .into_any_element()
    }
}

impl Render for Workspace {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let root = div()
            .size_full()
            .bg(theme.background)
            .text_color(theme.foreground);
        let banner = self.banner(cx).map(|(text, danger)| {
            h_flex()
                .px_4()
                .py_1()
                .gap_3()
                .bg(if danger {
                    theme.danger.opacity(0.12)
                } else {
                    theme.warning.opacity(0.12)
                })
                .text_xs()
                .child(div().flex_1().child(text))
                .child(
                    Button::new("banner-settings")
                        .label("Open settings")
                        .xsmall()
                        .ghost()
                        .on_click(
                            cx.listener(|this, _, window, cx| this.open_settings(window, cx)),
                        ),
                )
        });
        root.child(
            v_flex().size_full().children(banner).child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .child(self.render_sidebar(cx))
                    .child(self.render_main(cx)),
            ),
        )
    }
}

impl Workspace {
    /// What keeps the active session from running, if anything; and whether
    /// it's an error rather than setup to do.
    fn banner(&self, cx: &App) -> Option<(String, bool)> {
        let hub = self.hub.read(cx);
        if let Some(err) = hub.gateway_error() {
            return Some((
                format!("The local model gateway failed to start: {err}"),
                true,
            ));
        }
        if hub.checking() && hub.connected_count() == 0 {
            return None;
        }
        if hub.connected_count() == 0 {
            return Some((
                "Connect a provider (Claude, ChatGPT, GitHub Copilot or an OpenAI-compatible endpoint) to start.".into(),
                false,
            ));
        }
        let harness = self.active_harness(cx);
        if harnesses::binary(harness).is_none() {
            return Some((
                format!(
                    "{} isn't installed. {}",
                    harness.label(),
                    harnesses::install_hint(harness)
                ),
                true,
            ));
        }
        None
    }
}
