//! The main window: session sidebar, transcript and composer.

use std::{collections::HashMap, path::PathBuf, sync::Arc};

use agent_core::{HarnessKind, SlashCommand};
use gpui_kit::assets::IconName as Lucide;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, IconName, Side, Sizable as _, Theme,
    button::{ButtonVariant, ButtonVariants as _},
    h_flex,
    input::{
        Enter, Escape, IndentInline, InlineToken, Input, InputEvent, InputState, InputToken,
        MoveDown, MoveUp, Textarea, TextareaState,
    },
    menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenu, PopupMenuItem},
    popover::Popover,
    scroll::ScrollableElement as _,
    spinner::Spinner,
    v_flex,
};
use gpui_kit::component::{StyledExt as _, WindowExt as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

#[path = "kanban_ui.rs"]
mod kanban_ui;

use crate::{
    agent_settings::{AgentSettings, AgentSettingsEvent},
    agents::{self, AgentConfig, AgentHub, AgentRecord},
    assets::{BrandIcon, app_logo},
    chat,
    clone_dialog::{CloneDialog, CloneDialogEvent},
    commands::{self, Query},
    design, harnesses,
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
    agents: Entity<AgentHub>,
    agent_revisions: HashMap<String, (u64, u64, u64)>,
    pending_agent_defaults: HashMap<String, SessionDefaults>,
    /// Plan usage popovers of the sidebar's provider logos.
    usage_panels: HashMap<String, Entity<UsagePanel>>,
    projects: Vec<ProjectRecord>,
    tickets: Vec<crate::kanban::Ticket>,
    workflow_error: Option<String>,
    board_views: HashMap<String, Entity<kanban_ui::Board>>,
    /// Shared render-only permission results. Actions still validate live state.
    ticket_delete_reasons: HashMap<String, Option<&'static str>>,
    board_orders: HashMap<String, crate::kanban::order::BoardOrder>,
    pending_board_moves: HashMap<String, kanban_ui::PendingBoardMove>,
    background_tickets: std::collections::HashSet<String>,
    ticket_operations: std::collections::HashSet<String>,
    merge_assisting: std::collections::HashSet<String>,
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
        let agents = cx.new(AgentHub::new);
        let composer = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(2, 12)
                .placeholder(
                    "Ask the agent to do something…  (Enter to send, Shift+Enter for a new line)",
                )
                .submit_on_enter(true)
        });
        let mut subs = vec![
            cx.observe_in(&mcp, window, |this, _, window, cx| {
                this.refresh_agents(window, cx);
                cx.notify();
            }),
            cx.observe_in(&agents, window, |this, _, window, cx| {
                this.refresh_agents(window, cx);
                cx.notify();
            }),
            cx.observe_in(&hub, window, |this, _, window, cx| {
                this.fill_missing_model(cx);
                this.revalidate_efforts(cx);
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
        let registry = agents::load_registry();
        for agent in registry.iter().filter(|a| !a.removed) {
            if !records.iter().any(|r| r.id == agent.session_id) {
                let project =
                    ProjectRecord::new(store::folder_name(&agent.path), agent.path.clone());
                let mut recovered = SessionRecord::new(
                    &project,
                    SessionDefaults {
                        effort: None,
                        harness: settings.last_harness.unwrap_or_default(),
                        provider: settings
                            .last_provider
                            .clone()
                            .unwrap_or_else(|| providers::COPILOT_ID.into()),
                        model: settings.last_model.clone(),
                        mode: String::new(),
                    },
                );
                recovered.id = agent.session_id.clone();
                recovered.project_id = None;
                recovered.agent_id = Some(agent.id.clone());
                recovered.mode = harnesses::get(recovered.harness).default_mode();
                recovered.title = project.name;
                if let Err(e) = store::save_session(&recovered) {
                    tracing::warn!("Cannot recover agent chat: {e:#}");
                }
                records.push(recovered);
            }
        }
        // Removed agents retain their transcript without appearing as orphan projects.
        records.retain(|r| {
            r.agent_id
                .as_ref()
                .is_none_or(|id| registry.iter().any(|a| &a.id == id && !a.removed))
        });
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
        let (mut tickets, mut workflow_error) = match crate::kanban::load() {
            Ok(tickets) => (tickets, None),
            Err(error) => (
                Vec::new(),
                Some(format!("Cannot load Kanban records: {error:#}")),
            ),
        };
        let defaults = SessionDefaults {
            effort: None,
            harness: settings.last_harness.unwrap_or_default(),
            provider: settings
                .last_provider
                .clone()
                .unwrap_or_else(|| providers::COPILOT_ID.into()),
            model: settings.last_model.clone(),
            mode: harnesses::get(settings.last_harness.unwrap_or_default()).default_mode(),
        };
        if workflow_error.is_none()
            && let Err(error) =
                crate::kanban::migrate(&mut projects, &mut records, &mut tickets, defaults)
        {
            workflow_error = Some(format!("Kanban migration failed: {error:#}"));
        }
        // Finished tickets keep only their card; drop chats left by older versions.
        records.retain(|r| {
            let done = tickets
                .iter()
                .any(|t| t.session_id == r.id && t.stage == crate::kanban::Stage::Done);
            if done && let Err(e) = store::delete_session(&r.id) {
                tracing::warn!("Cannot delete finished ticket session: {e:#}");
            }
            !done
        });
        for record in &mut records {
            if record.project_master {
                record.workflow_blocked = false;
            }
            if let Some(ticket) = tickets.iter().find(|t| t.session_id == record.id) {
                record.ticket_stage = Some(ticket.stage);
                record.workflow_blocked = ticket.deletion_pending
                    || !ticket.prepared
                    || ticket.stage == crate::kanban::Stage::Done;
            }
        }
        if workflow_error.is_some() {
            for record in &mut records {
                if record.project_id.is_some() {
                    record.workflow_blocked = true;
                }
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
            .filter(|_| settings.active_board.is_none())
            .cloned();

        for kind in HarnessKind::ALL {
            if harnesses::binary(kind).is_none() {
                tracing::info!("{} not found", kind.label());
            }
        }

        cx.spawn_in(window, async move |this, cx| {
            this.update_in(cx, |this, window, cx| {
                this.prepare_migrated_tickets(window, cx)
            })
            .ok();
        })
        .detach();

        if crate::crash::take_pending() {
            let message = format!(
                "Wisp closed unexpectedly last time. Details: {}",
                crate::crash::log_path().display()
            );
            // Workspace is constructed before the window's Root exists.
            cx.defer_in(window, move |_, window, cx| {
                window.push_notification(message, cx)
            });
        }

        let board_orders = projects
            .iter()
            .map(|project| {
                let mut order =
                    crate::kanban::order::BoardOrder::load(&project.id).unwrap_or_else(|error| {
                        let message = format!("Cannot load board order: {error:#}");
                        // Workspace is constructed before the window's Root exists.
                        cx.defer_in(window, move |_, window, cx| {
                            window.push_notification(message, cx)
                        });
                        Default::default()
                    });
                order.reconcile(&project.id, &tickets);
                (project.id.clone(), order)
            })
            .collect();
        Self {
            hub,
            mcp,
            agents,
            agent_revisions: HashMap::new(),
            pending_agent_defaults: HashMap::new(),
            usage_panels: HashMap::new(),
            projects,
            tickets,
            workflow_error,
            board_views: HashMap::new(),
            ticket_delete_reasons: HashMap::new(),
            board_orders,
            pending_board_moves: HashMap::new(),
            background_tickets: Default::default(),
            ticket_operations: Default::default(),
            merge_assisting: Default::default(),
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
            cx.observe(session, |this, session, cx| {
                this.sync_ticket_effort(&session, cx);
                let (id, busy) = {
                    let s = session.read(cx);
                    (s.record.agent_id.clone(), s.is_busy())
                };
                if let Some(id) = id {
                    this.agents.update(cx, |h, cx| h.set_busy(&id, busy, cx));
                }
                cx.notify();
            }),
            cx.subscribe_in(
                session,
                window,
                |this, session, event: &SessionEvent, window, cx| match event {
                    SessionEvent::ApprovePlan { item } => {
                        let s = session.read(cx);
                        if s.plan_approval_item() != Some(*item) || !s.plan_ready() {
                            return;
                        }
                        if let Some(id) = this
                            .tickets
                            .iter()
                            .find(|ticket| ticket.session_id == s.id())
                            .map(|ticket| ticket.id.clone())
                        {
                            this.transition_ticket(
                                &id,
                                crate::kanban::Stage::InProgress,
                                window,
                                cx,
                            );
                        }
                    }
                    SessionEvent::TurnFinished => {
                        this.ticket_turn_finished(session, window, cx);
                        if let Some(id) = session.read(cx).record.agent_id.clone() {
                            this.agents.update(cx, |h, cx| {
                                h.set_busy(&id, false, cx);
                                h.request_sync(&id, false, cx);
                            });
                        }
                    }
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
                        Ok(ctx) => {
                            this.mark_agent_busy(session, true, cx);
                            session.update(cx, |s, cx| s.send_queued(&ctx, cx));
                            this.mark_agent_busy(session, session.read(cx).is_busy(), cx);
                        }
                        Err(err) => {
                            if session.read(cx).record.agent_id.is_none() {
                                window.push_notification(err, cx);
                            }
                        }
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

    fn mark_agent_busy(&mut self, session: &Entity<Session>, busy: bool, cx: &mut Context<Self>) {
        if let Some(id) = session.read(cx).record.agent_id.clone() {
            self.agents.update(cx, |h, cx| h.set_busy(&id, busy, cx));
        }
    }

    fn remember_agent_defaults(&mut self, cx: &mut Context<Self>) {
        if let Some(session) = &self.active {
            let r = &session.read(cx).record;
            if let Some(id) = &r.agent_id {
                self.pending_agent_defaults.insert(
                    id.clone(),
                    SessionDefaults {
                        effort: None,
                        harness: r.harness,
                        provider: r.provider.clone(),
                        model: r.model.clone(),
                        mode: r.mode.clone(),
                    },
                );
            }
        }
    }

    fn flush_agent_defaults(&mut self, cx: &mut Context<Self>) {
        let updates = self
            .pending_agent_defaults
            .iter()
            .filter_map(|(id, defaults)| {
                let agent = self.agents.read(cx).entry_for(id)?;
                if agent.busy || agent.syncing {
                    return None;
                }
                let mut config = agent.snapshot.as_ref()?.config.clone();
                config.harness = defaults.harness;
                config.provider = Some(defaults.provider.clone());
                config.model = defaults.model.clone();
                config.mode = Some(defaults.mode.clone());
                let original =
                    std::fs::read_to_string(agent.record.path.join("agent.json")).ok()?;
                Some((id.clone(), config, original))
            })
            .collect::<Vec<_>>();
        for (id, config, original) in updates {
            self.pending_agent_defaults.remove(&id);
            let Ok(text) = serde_json::to_string_pretty(&config) else {
                continue;
            };
            let task = self.agents.update(cx, |h, cx| {
                h.save_file(&id, "agent.json".into(), text, Some(original), cx)
            });
            cx.spawn(async move |_, _| {
                if let Err(e) = task.await {
                    tracing::error!("Cannot save agent defaults: {e:#}");
                }
            })
            .detach();
        }
    }

    fn refresh_agents(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.flush_agent_defaults(cx);
        let updates: Vec<_> = self
            .agents
            .read(cx)
            .entries
            .iter()
            .filter_map(|e| {
                e.snapshot.as_ref().map(|s| {
                    (
                        e.record.clone(),
                        s.clone(),
                        e.syncing,
                        e.busy,
                        e.mcp.read(cx).revision(),
                    )
                })
            })
            .collect();
        for (agent, snapshot, syncing, busy, mcp_revision) in updates {
            let revision = (
                snapshot.revision,
                mcp_revision,
                self.mcp.read(cx).revision(),
            );
            let Some(session) = self
                .sessions
                .iter()
                .find(|s| s.read(cx).id() == agent.session_id)
                .cloned()
            else {
                continue;
            };
            if !syncing && !busy && self.agent_revisions.get(&agent.id) != Some(&revision) {
                self.agent_revisions.insert(agent.id.clone(), revision);
                session.update(cx, |s, cx| {
                    let config = &snapshot.config;
                    if s.record.harness != config.harness {
                        // Different CLIs cannot share a harness conversation ID.
                        s.stop(cx);
                        s.record.harness_session_id = None;
                        s.record.harness = config.harness;
                        s.record.mode = harnesses::get(config.harness).default_mode();
                    }
                    if let Some(provider) = &config.provider {
                        s.record.provider = provider.clone();
                    }
                    if let Some(model) = &config.model {
                        s.record.model = Some(model.clone());
                    }
                    if let Some(mode) = &config.mode {
                        s.record.mode = mode.clone();
                    }
                    s.record.title = config.name.clone();
                    s.configuration_changed(cx);
                    s.save();
                });
            }
            if !syncing
                && !busy
                && session.read(cx).can_continue_queue()
                && let Ok(ctx) = self.spawn_context(&session, cx)
            {
                self.mark_agent_busy(&session, true, cx);
                session.update(cx, |s, cx| s.send_queued(&ctx, cx));
                self.mark_agent_busy(&session, session.read(cx).is_busy(), cx);
            }
        }
        let _ = window;
    }

    fn open_agent_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let parent = store::data_dir().join("agents");
        let view = cx.new(|cx| CloneDialog::for_agent(parent, window, cx));
        self._subscriptions.push(
            cx.subscribe_in(&view, window, |this, _, event, window, cx| {
                let CloneDialogEvent::Done { name, path, .. } = event;
                window.close_dialog(cx);
                this.add_agent(name.clone(), path.clone(), window, cx);
            }),
        );
        window.open_dialog(cx, move |d, _, _| {
            d.title("New agent · choose a repository")
                .w(crate::design::layout_px(600.))
                .child(view.clone())
        });
    }

    fn add_agent(
        &mut self,
        name: String,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(id) = self
            .agents
            .read(cx)
            .entries
            .iter()
            .find(|a| a.record.path == path)
            .map(|a| a.record.session_id.clone())
        {
            if let Some(s) = self
                .sessions
                .iter()
                .find(|s| s.read(cx).id() == id)
                .cloned()
            {
                self.activate(s, window, cx);
            }
            return;
        }
        let defaults = self.defaults(cx);
        let config = AgentConfig {
            name,
            harness: defaults.harness,
            provider: Some(defaults.provider.clone()),
            model: defaults.model.clone(),
            mode: Some(defaults.mode.clone()),
        };
        cx.spawn_in(window, async move |this, cx| {
            let folder = path.clone();
            let result = cx
                .background_executor()
                .spawn(async move { agents::initialize(&folder, &config) })
                .await;
            this.update_in(cx, |this, window, cx| {
                let snapshot = match result {
                    Ok(s) => s,
                    Err(e) => {
                        window.push_notification(format!("Cannot create agent: {e:#}"), cx);
                        return;
                    }
                };
                let existing = agents::load_registry().into_iter().find(|a| a.path == path);
                let id = existing
                    .as_ref()
                    .map(|a| a.id.clone())
                    .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
                let record = existing
                    .as_ref()
                    .and_then(|a| {
                        store::load_sessions()
                            .into_iter()
                            .find(|s| s.id == a.session_id)
                    })
                    .unwrap_or_else(|| {
                        let project =
                            ProjectRecord::new(snapshot.config.name.clone(), path.clone());
                        let mut r = SessionRecord::new(&project, defaults);
                        r.project_id = None;
                        r.agent_id = Some(id.clone());
                        r.title = snapshot.config.name.clone();
                        r
                    });
                let agent = AgentRecord {
                    id,
                    path,
                    session_id: record.id.clone(),
                    removed: false,
                };
                if let Err(e) = store::save_session(&record) {
                    window.push_notification(format!("Cannot save agent chat: {e:#}"), cx);
                    return;
                }
                if let Err(e) = this.agents.update(cx, |h, cx| h.add(agent, cx)) {
                    window.push_notification(format!("Cannot register agent: {e:#}"), cx);
                    return;
                }
                let session = cx.new(|cx| Session::new(record, cx));
                this._subscriptions
                    .extend(Self::watch_session(&session, window, cx));
                this.sessions.insert(0, session.clone());
                this.activate(session, window, cx);
            })
            .ok();
        })
        .detach();
    }

    fn open_agent_settings(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        // AgentSettings::new requires a registered agent.
        if self.agents.read(cx).entry_for(&id).is_none() {
            window.push_notification("This agent no longer exists.", cx);
            return;
        }
        let view = cx.new(|cx| {
            AgentSettings::new(
                self.agents.clone(),
                self.mcp.clone(),
                id.clone(),
                window,
                cx,
            )
        });
        self._subscriptions.push(cx.subscribe_in(&view, window, move |this, _, event: &AgentSettingsEvent, window, cx| {
            let session_id = this.agents.read(cx).entry_for(&id).map(|a| a.record.session_id.clone());
            let session = session_id.and_then(|sid| this.sessions.iter().find(|s| s.read(cx).id() == sid).cloned());
            match event {
                AgentSettingsEvent::GenerateIcon(prompt) => {
                    if let Some(s) = session {
                        this.activate(s.clone(), window, cx);
                        let request = format!("Generate or replace my icon.svg with a self-contained SVG icon based on this description: {prompt}. Use a square viewBox and vector paths/shapes. Do not use external resources or embedded images. Write icon.svg in this repository.");
                        this.send_text(request, &s, window, cx);
                    }
                }
                AgentSettingsEvent::Remove => {
                    if let Some(s) = session {
                        s.update(cx, |s, cx| s.stop(cx));
                        if let Err(e) = this.agents.update(cx, |h, cx| h.remove(&id, cx)) { window.push_notification(format!("Cannot remove agent: {e:#}"), cx); return; }
                        this.sessions.retain(|candidate| candidate != &s);
                        if this.active.as_ref() == Some(&s) {
                            this.active = None;
                            this.settings.active_session = None;
                            if let Some(next) = this.sessions.first().cloned() { this.activate(next, window, cx); }
                            else { this.save_settings(); }
                        }
                    }
                }
            }
            cx.notify();
        }));
        window.open_dialog(cx, move |d, _, _| {
            d.title("Agent settings")
                .w(crate::design::layout_px(760.))
                .child(view.clone())
        });
    }

    pub fn open_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let view = cx.new(|cx| SettingsDialog::new(self.hub.clone(), self.mcp.clone(), window, cx));
        window.open_dialog(cx, move |dialog, _, _| {
            dialog
                .title("Settings")
                .w(crate::design::layout_px(760.))
                .child(view.clone())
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
            effort: None,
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
        self.revalidate_active_effort(cx);
        self.remember_agent_defaults(cx);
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
        self.revalidate_active_effort(cx);
        self.remember_agent_defaults(cx);
        cx.notify();
    }

    fn sync_ticket_effort(&mut self, session: &Entity<Session>, cx: &App) {
        let r = &session.read(cx).record;
        if let Some(ticket) = self.tickets.iter_mut().find(|t| t.session_id == r.id)
            && ticket.effort != r.effort
        {
            ticket.effort = r.effort.clone();
            if let Err(e) = ticket.save() {
                tracing::warn!("Could not save ticket effort: {e:#}");
            }
        }
    }

    fn revalidate_efforts(&mut self, cx: &mut Context<Self>) {
        for session in self.sessions.clone() {
            let r = &session.read(cx).record;
            if r.effort.is_none() || !self.hub.read(cx).provider_connected(&r.provider) {
                continue;
            }
            let caps =
                self.hub
                    .read(cx)
                    .effort_capabilities(r.harness, &r.provider, r.model.as_deref());
            // Missing discovery data can be transient; validate known capabilities only.
            if let Some(caps) = caps {
                session.update(cx, |s, cx| s.revalidate_effort(Some(&caps), cx));
            }
        }
    }

    fn revalidate_active_effort(&mut self, cx: &mut Context<Self>) {
        if let Some(session) = self.active.clone() {
            let r = &session.read(cx).record;
            let caps =
                self.hub
                    .read(cx)
                    .effort_capabilities(r.harness, &r.provider, r.model.as_deref());
            session.update(cx, |s, cx| s.revalidate_effort(caps.as_ref(), cx));
        }
    }

    fn apply_effort(&mut self, effort: Option<String>, cx: &mut Context<Self>) {
        if let Some(session) = self.active.clone() {
            let r = &session.read(cx).record;
            let caps =
                self.hub
                    .read(cx)
                    .effort_capabilities(r.harness, &r.provider, r.model.as_deref());
            if effort
                .as_deref()
                .is_some_and(|e| !caps.as_ref().is_some_and(|c| c.supports(e)))
            {
                return;
            }
            session.update(cx, |s, cx| s.set_effort(effort, cx));
            self.sync_ticket_effort(&session, cx);
        }
    }

    /// Use `mode` for the active session and as the default for new ones.
    fn apply_mode(&mut self, mode: String, cx: &mut Context<Self>) {
        let harness = self.active_harness(cx);
        self.settings.last_modes.insert(harness, mode.clone());
        self.save_settings();
        if let Some(s) = &self.active {
            s.update(cx, |s, cx| s.set_mode(mode, cx));
        }
        self.remember_agent_defaults(cx);
        cx.notify();
    }

    fn activate(&mut self, session: Entity<Session>, window: &mut Window, cx: &mut Context<Self>) {
        self.settings.active_board = None;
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
        self.ensure_master(&id, window, cx);
        self.open_board(&id, cx);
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
                .w(crate::design::layout_px(420.))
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
        if self.tickets.iter().any(|t| {
            t.project_id == project_id
                && (self.ticket_operations.contains(&t.id) || self.merge_assisting.contains(&t.id))
        }) {
            window.push_notification("Wait for project operations to finish.", cx);
            return;
        }
        for session in self.project_sessions(project_id, cx) {
            session.update(cx, |s, cx| s.stop(cx));
            let _ = store::delete_session(session.read(cx).id());
            self.sessions.retain(|s| s != &session);
            if self.active.as_ref() == Some(&session) {
                self.active = None;
            }
        }
        for ticket in self.tickets.iter().filter(|t| t.project_id == project_id) {
            let _ = crate::kanban::remove(&ticket.id);
        }
        self.tickets.retain(|t| t.project_id != project_id);
        self.board_views.remove(project_id);
        self.board_orders.remove(project_id);
        self.pending_board_moves
            .retain(|id, _| self.tickets.iter().any(|ticket| &ticket.id == id));
        self.background_tickets
            .retain(|id| self.tickets.iter().any(|ticket| &ticket.id == id));
        if self.settings.active_board.as_deref() == Some(project_id) {
            self.settings.active_board = None;
            self.save_settings();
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
                .w(crate::design::layout_px(600.))
                .child(view.clone())
        });
    }

    fn delete_session(
        &mut self,
        session: Entity<Session>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.session_is_master(session.read(cx)) {
            window.push_notification("Master cannot be deleted", cx);
            return;
        }
        if let Some(ticket) = self
            .tickets
            .iter()
            .find(|t| t.session_id == session.read(cx).id())
        {
            let id = ticket.id.clone();
            self.delete_ticket(&id, window, cx);
            return;
        }
        if !session.read(cx).deletion_idle() {
            window.push_notification(
                "Stop the agent and resolve pending input or queued messages before deleting",
                cx,
            );
            return;
        }
        let title = session.read(cx).record.title.clone();
        let this = cx.entity().downgrade();
        window.open_alert_dialog(cx, move |dialog, _, _| {
            let this = this.clone();
            let session = session.clone();
            dialog
                .title(format!("Delete “{title}”?"))
                .description(
                    "Permanently deletes this session and its chat history. This cannot be undone.",
                )
                .ok_text("Delete")
                .ok_variant(ButtonVariant::Danger)
                .show_cancel(true)
                .on_ok(move |_, window, cx| {
                    this.update(cx, |this, cx| {
                        this.delete_unlinked_session_now(session.clone(), window, cx)
                    })
                    .ok();
                    true
                })
        });
    }

    fn delete_unlinked_session_now(
        &mut self,
        session: Entity<Session>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.sessions.contains(&session) {
            return;
        }
        if self.session_is_master(session.read(cx))
            || !session.read(cx).deletion_idle()
            || self
                .tickets
                .iter()
                .any(|t| t.session_id == session.read(cx).id())
        {
            window.push_notification(
                "Session changed; reopen Delete to check its current state.",
                cx,
            );
            return;
        }
        session.update(cx, |s, cx| s.detach_for_deletion(cx));
        let (id, project_id) = {
            let r = &session.read(cx).record;
            (r.id.clone(), r.project_id.clone())
        };
        if let Err(error) = store::delete_session(&id) {
            session.update(cx, |s, cx| s.restore_after_delete_failure(cx));
            window.push_notification(format!("Could not delete session: {error:#}"), cx);
            return;
        }
        self.sessions.retain(|s| s != &session);
        if self.settings.active_session.as_deref() == Some(&id) {
            self.settings.active_session = None;
        }
        if self.active.as_ref() == Some(&session) {
            self.active = None;
            if let Some(project) = project_id.filter(|p| self.project(p).is_some()) {
                self.open_board(&project, cx);
            } else if let Some(next) = self.sessions.first().cloned() {
                self.activate(next, window, cx);
            }
        }
        self.save_settings();
        cx.notify();
    }

    /// How to launch `session`'s harness with its provider and model.
    fn spawn_context(&self, session: &Entity<Session>, cx: &App) -> Result<SpawnContext, String> {
        let r = &session.read(cx).record;
        if session.read(cx).read_only() {
            return Err("This session is locked. Open Kanban to continue its workflow.".into());
        }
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
        if let Some(id) = &r.agent_id {
            let agent = self
                .agents
                .read(cx)
                .entry_for(id)
                .ok_or("Agent is no longer registered.")?;
            if agent.syncing {
                return Err("Repository sync is in progress. Send again when it finishes.".into());
            }
            if !agent.mcp.read(cx).ready() || !self.mcp.read(cx).ready() {
                return Err(
                    "MCP secret values are still loading. Send again when they are ready.".into(),
                );
            }
            let snapshot = agent.snapshot.as_ref().ok_or_else(|| {
                agent
                    .error
                    .clone()
                    .unwrap_or("Agent configuration is loading.".into())
            })?;
            let excluded = snapshot
                .mcp
                .servers
                .iter()
                .map(|s| s.id.clone())
                .collect::<Vec<_>>();
            (ctx.mcp_servers, ctx.mcp_skipped) = self.mcp.read(cx).resolved_excluding(&excluded);
            let (own, skipped) = agent.mcp.read(cx).resolved();
            ctx.mcp_servers.extend(own);
            ctx.mcp_skipped.extend(skipped);
            ctx.agent_context = Some(snapshot.context.clone());
        } else {
            (ctx.mcp_servers, ctx.mcp_skipped) = self.mcp.read(cx).resolved();
        }
        if r.ticket_stage == Some(crate::kanban::Stage::Planning) {
            ctx.agent_context = Some(crate::kanban::PLAN_INSTRUCTIONS.into());
        } else if r.ticket_stage == Some(crate::kanban::Stage::Merge) {
            ctx.agent_context = Some(crate::kanban::MERGE_INSTRUCTIONS.into());
        }
        if r.ticket_stage.is_some() && r.harness_session_id.is_none() && !r.items.is_empty() {
            let history = r
                .items
                .iter()
                .filter_map(|i| match i {
                    store::ChatItem::User { text, .. }
                    | store::ChatItem::ImplementationRequest { text } => {
                        Some(format!("User: {text}"))
                    }
                    store::ChatItem::Assistant { text, .. } => Some(format!("Assistant: {text}")),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join("\n\n");
            ctx.agent_context = Some(format!(
                "{}\nPrevious conversation (historical context):\n{}",
                ctx.agent_context.unwrap_or_default(),
                history
            ));
        }
        Ok(ctx)
    }

    fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(session) = self.active.clone() else {
            return;
        };
        if session.read(cx).read_only() {
            return;
        }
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
        self.mark_agent_busy(session, true, cx);
        session.update(cx, |s, cx| s.send(text, &ctx, cx));
        self.mark_agent_busy(session, session.read(cx).is_busy(), cx);
    }

    /// Sends queued message `ix` now, steering the turn in progress.
    fn steer_queued(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(session) = self.active.clone() else {
            return;
        };
        match self.spawn_context(&session, cx) {
            Ok(ctx) => {
                self.mark_agent_busy(&session, true, cx);
                session.update(cx, |s, cx| s.steer(ix, &ctx, cx));
                self.mark_agent_busy(&session, session.read(cx).is_busy(), cx);
            }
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
        queue: &[crate::session::QueuedMessage],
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
                    .rounded(px(9.))
                    .bg(theme.muted)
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
                                    .child(text.text.clone()),
                            ),
                    )
                    .child(
                        h_flex()
                            .gap_1()
                            .child(
                                crate::design::compact_button(SharedString::from(format!(
                                    "steer-{ix}"
                                )))
                                .icon(Icon::new(Lucide::CornerDownRight))
                                .label("Steer")
                                .xsmall()
                                .primary()
                                .tooltip("Send now, into the running turn")
                                .on_click(cx.listener(
                                    move |this, _, window, cx| this.steer_queued(ix, window, cx),
                                )),
                            )
                            .child(
                                crate::design::compact_button(SharedString::from(format!(
                                    "edit-{ix}"
                                )))
                                .icon(Icon::new(Lucide::Pencil))
                                .label("Edit")
                                .xsmall()
                                .ghost()
                                .on_click(cx.listener(
                                    move |this, _, window, cx| this.edit_queued(ix, window, cx),
                                )),
                            )
                            .child(
                                crate::design::compact_button(SharedString::from(format!(
                                    "unqueue-{ix}"
                                )))
                                .icon(Icon::new(Lucide::X))
                                .label("Cancel")
                                .xsmall()
                                .ghost()
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        if let Some(s) = &this.active {
                                            s.update(cx, |s, cx| s.unqueue(ix, cx));
                                        }
                                    },
                                )),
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
                .h(px(design::CONTROL))
                .px_2()
                .items_center()
                .justify_between()
                .text_xs()
                .font_medium()
                .text_color(theme.muted_foreground)
                .child(label.to_string())
        };
        let hint = |text: &str| {
            div()
                .px_2()
                .py_1()
                .text_xs()
                .text_color(theme.muted_foreground)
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

        let mut list = v_flex().gap_0p5().p_2().child(
            section("Agents").child(
                crate::design::compact_button("add-agent")
                    .icon(IconName::Plus)
                    .xsmall()
                    .ghost()
                    .tooltip("New agent")
                    .on_click(
                        cx.listener(|this, _, window, cx| this.open_agent_picker(window, cx)),
                    ),
            ),
        );
        let entries: Vec<_> = self
            .agents
            .read(cx)
            .entries
            .iter()
            .map(|e| {
                (
                    e.record.id.clone(),
                    e.record.session_id.clone(),
                    e.snapshot.clone(),
                    e.error.clone(),
                    e.sync_status.clone(),
                )
            })
            .collect();
        if entries.is_empty() {
            list = list.child(hint("Pick a repository to create an agent"));
        }
        for (id, session_id, snapshot, error, sync_status) in entries {
            let session = self
                .sessions
                .iter()
                .find(|s| s.read(cx).id() == session_id)
                .cloned();
            let name = snapshot
                .as_ref()
                .map(|s| s.config.name.clone())
                .unwrap_or_else(|| "Loading agent…".into());
            let active = session
                .as_ref()
                .is_some_and(|s| self.active.as_ref() == Some(s));
            let status = session
                .as_ref()
                .map(|s| s.read(cx).status())
                .unwrap_or(Status::Idle);
            let has_error =
                error.is_some() || snapshot.as_ref().is_some_and(|s| s.icon_error.is_some());
            let detail = error
                .or_else(|| snapshot.as_ref().and_then(|s| s.icon_error.clone()))
                .unwrap_or(sync_status);
            let settings_id = id.clone();
            let agent_tooltip = format!("{name} · {detail}");
            list = list.child(
                h_flex()
                    .id(SharedString::from(format!("agent-{id}")))
                    .h(px(design::CONTROL))
                    .tooltip(move |window, cx| {
                        gpui_kit::component::tooltip::Tooltip::new(agent_tooltip.clone())
                            .build(window, cx)
                    })
                    .gap_2()
                    .px_2()
                    .flex_shrink_0()
                    .rounded(theme.radius)
                    .cursor_pointer()
                    .when(active, |d| d.bg(theme.sidebar_accent))
                    .when(!active, |d| {
                        d.hover(|d| d.bg(theme.sidebar_accent.opacity(0.5)))
                    })
                    .child(match snapshot.and_then(|s| s.icon) {
                        Some(path) => img(path).size(px(24.)).flex_shrink_0().into_any_element(),
                        None => Icon::new(Lucide::Bot).size(px(24.)).into_any_element(),
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_sm()
                            .truncate()
                            .child(name.clone()),
                    )
                    .child(
                        div()
                            .w(px(44.))
                            .flex_shrink_0()
                            .flex()
                            .justify_end()
                            .when(status == Status::Working && !has_error, |d| {
                                d.child(Spinner::new().xsmall().color(design::brand(cx).accent))
                            })
                            .when(status == Status::NeedsInput && !has_error, |d| {
                                d.child(div().text_xs().child("Review"))
                            })
                            .when(status == Status::Error || has_error, |d| {
                                d.child(div().text_xs().text_color(theme.danger).child("Error"))
                            }),
                    )
                    .child(
                        crate::design::compact_button(SharedString::from(format!("settings-{id}")))
                            .icon(IconName::Settings)
                            .xsmall()
                            .ghost()
                            .tooltip("Agent settings")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.open_agent_settings(settings_id.clone(), window, cx);
                            })),
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if let Some(session) = &session {
                            this.activate(session.clone(), window, cx);
                        }
                    })),
            );
        }
        list = list.child(
            section("Projects").child(
                crate::design::compact_button("add-project")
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
            let board_id = project.id.clone();
            list = list.child(
                crate::design::button(SharedString::from(format!("board-{}", project.id)))
                    .ghost()
                    .small()
                    .w_full()
                    .justify_start()
                    .pl(px(design::CHILD_INDENT))
                    .accessibility_label("Kanban")
                    .child(
                        h_flex()
                            .w_full()
                            .gap_2()
                            .child(Icon::new(Lucide::Columns3).size(px(design::ROW_ICON)))
                            .child("Kanban"),
                    )
                    .when(
                        self.settings.active_board.as_deref() == Some(&project.id),
                        |b| b.bg(theme.sidebar_accent),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| this.open_board(&board_id, cx))),
            );
            let mut sessions = self.project_sessions(&project.id, cx);
            sessions.sort_by_key(|s| !s.read(cx).record.project_master);
            if sessions.is_empty() {
                list = list.child(hint("No sessions").pl(px(30.)));
            }
            for session in &sessions {
                list = list.child(self.render_session_row(session, &theme, cx));
            }
        }

        v_flex()
            .w(px(design::SIDEBAR_WIDTH))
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
                    .child(app_logo(px(20.)))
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
            .children(self.render_active_usage(&theme, cx))
            .child(self.render_sidebar_footer(&theme, cx))
    }

    fn render_active_usage(&mut self, theme: &Theme, cx: &mut Context<Self>) -> Option<AnyElement> {
        let record = &self.active.as_ref()?.read(cx).record;
        let id = record.provider.clone();
        let hub = self.hub.read(cx);
        let provider = hub.providers().iter().find(|p| p.id() == id)?.clone();
        let model = hub
            .models_for(record.harness)
            .iter()
            .find(|c| c.provider_id == id && Some(&c.model.id) == record.model.as_ref())
            .map(|c| c.model.display_name().to_string())
            .or_else(|| record.model.clone())
            .unwrap_or_else(|| "Default model".into());
        let connected = hub.connection(&id).is_some();
        let entry = hub.usage(&id).cloned().unwrap_or_default();
        let hub_entity = self.hub.clone();
        if connected {
            let id = id.clone();
            let hub = hub_entity.clone();
            cx.defer(move |cx| hub.update(cx, |hub, cx| hub.refresh_usage(&id, false, cx)));
        }
        let panel = self
            .usage_panels
            .entry(id.clone())
            .or_insert_with(|| cx.new(|cx| UsagePanel::new(hub_entity.clone(), id.clone(), cx)))
            .clone();
        let title = match entry.usage.as_ref().and_then(|u| u.plan.as_ref()) {
            Some(plan) => format!("{} · {plan}", provider.name()),
            None => provider.name().to_string(),
        };
        let mut card = v_flex()
            .gap_2()
            .p_3()
            .rounded(theme.radius)
            .bg(theme.background)
            .border_1()
            .border_color(theme.border)
            .child(
                Popover::new("active-usage-details")
                    .anchor(Anchor::BottomLeft)
                    .w(crate::design::layout_px(300.))
                    .on_open_change(move |open, _, cx| {
                        if *open {
                            hub_entity.update(cx, |hub, cx| hub.refresh_usage(&id, false, cx));
                        }
                    })
                    .trigger(
                        crate::design::button("active-usage")
                            .small()
                            .ghost()
                            .w_full()
                            .px_0()
                            .accessibility_label(format!("{title}: quota and usage details"))
                            .child(
                                h_flex()
                                    .w_full()
                                    .min_w_0()
                                    .gap_1()
                                    .child(provider_icon(&*provider).small())
                                    .child(div().min_w_0().truncate().child(title)),
                            )
                            .tooltip("Provider quota and usage details"),
                    )
                    .content(move |_, _, _| panel.clone()),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .truncate()
                    .child(model),
            );
        if let Some(usage) = &entry.usage {
            // Keep the sidebar compact; every limit remains available in details.
            for (ix, meter) in usage.meters.iter().take(2).enumerate() {
                let color = if meter.used_percent >= 90. {
                    theme.danger
                } else if meter.used_percent >= 75. {
                    theme.warning
                } else {
                    design::brand(cx).accent
                };
                card = card.child(
                    v_flex()
                        .gap_1()
                        .child(
                            h_flex()
                                .gap_2()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .child(meter.label.clone()),
                                )
                                .child(format!("{:.0}% used", meter.used_percent)),
                        )
                        .child(
                            gpui_kit::component::progress::Progress::new(("active-quota", ix))
                                .value(meter.used_percent.clamp(0., 100.))
                                .accessibility_label(meter.label.clone())
                                .color(color)
                                .h(px(3.)),
                        ),
                );
            }
            if usage.meters.is_empty() {
                card = card.child(
                    div().text_xs().text_color(theme.muted_foreground).child(
                        usage
                            .spend
                            .as_ref()
                            .map(|s| s.summary())
                            .unwrap_or_else(|| "No quota reported".into()),
                    ),
                );
            }
        }
        let status = if !connected {
            Some("Provider disconnected")
        } else if entry.error.is_some() && entry.usage.is_some() {
            Some("Update failed · showing saved usage")
        } else if entry.error.is_some() {
            Some("Usage unavailable · open details to retry")
        } else if entry.unsupported {
            Some("Provider doesn't report usage")
        } else if entry.usage.is_none() {
            Some("Loading usage…")
        } else {
            None
        };
        if let Some(status) = status {
            card = card.child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(status),
            );
        }
        Some(
            div()
                .px_2()
                .pb_2()
                .flex_shrink_0()
                .child(card)
                .into_any_element(),
        )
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
            .h(px(design::SIDEBAR_FOOTER))
            .flex_shrink_0()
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
        let has_providers = !connected.is_empty();
        let mut logos = h_flex()
            .id("provider-shortcuts")
            .flex_1()
            .min_w_0()
            .h(px(40.))
            .gap_0p5()
            .overflow_x_scrollbar();
        for (provider, account) in connected {
            let id = provider.id().to_string();
            let hub = self.hub.clone();
            let panel = self
                .usage_panels
                .entry(id.clone())
                .or_insert_with(|| cx.new(|cx| UsagePanel::new(hub.clone(), id.clone(), cx)))
                .clone();
            logos = logos.child(
                Popover::new(SharedString::from(format!("usage-{id}")))
                    .anchor(Anchor::BottomLeft)
                    .w(crate::design::layout_px(300.))
                    .on_open_change(move |open, _, cx| {
                        if *open {
                            hub.update(cx, |hub, cx| hub.refresh_usage(&id, false, cx));
                        }
                    })
                    .trigger(
                        crate::design::button(SharedString::from(format!(
                            "provider-{}",
                            provider.id()
                        )))
                        .child(provider_icon(&*provider).size(px(design::FOOTER_ICON)))
                        .w(px(design::CONTROL))
                        .p_0()
                        .small()
                        .ghost()
                        .accessibility_label(format!("{} usage", provider.name()))
                        .tooltip(format!("{} · {account}", provider.name())),
                    )
                    .content(move |_, _, _| panel.clone()),
            );
        }
        row.when(has_providers, |row| row.child(logos))
            .child(
                crate::design::button("appearance-toggle")
                    .accessibility_label("Switch appearance")
                    .child(
                        Icon::new(if theme.is_dark() {
                            Lucide::Sun
                        } else {
                            Lucide::Moon
                        })
                        .size(px(design::FOOTER_ICON)),
                    )
                    .w(px(design::CONTROL))
                    .p_0()
                    .small()
                    .ghost()
                    .tooltip(if theme.is_dark() {
                        "Switch to light mode"
                    } else {
                        "Switch to dark mode"
                    })
                    .on_click(|_, window, cx| design::toggle_appearance(window, cx)),
            )
            .child(
                crate::design::button("settings")
                    .accessibility_label("Settings")
                    .child(Icon::new(IconName::Settings).size(px(design::FOOTER_ICON)))
                    .w(px(design::CONTROL))
                    .p_0()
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
                PopupMenuItem::new("Open Kanban")
                    .icon(IconName::Plus)
                    .on_click(action(|this, id, _window, cx| this.open_board(&id, cx))),
            )
            .item(PopupMenuItem::new("Rename…").on_click(action(Workspace::rename_project)))
            .item(
                PopupMenuItem::new("Reveal in Finder")
                    .icon(IconName::FolderOpen)
                    .on_click(move |_, _, _| {
                        crate::launch::open_url(&path);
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
            .h(px(design::CONTROL))
            .flex_shrink_0()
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
                        crate::design::compact_button(SharedString::from(format!(
                            "project-new-{id}"
                        )))
                        .icon(IconName::Plus)
                        .xsmall()
                        .ghost()
                        .tooltip("Open Kanban")
                        .on_click(cx.listener({
                            let id = id.clone();
                            move |this, _, _window, cx| this.open_board(&id, cx)
                        })),
                    )
                    .child(
                        crate::design::compact_button(SharedString::from(format!(
                            "project-more-{id}"
                        )))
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
        let delete_reason = self
            .ticket_delete_reasons
            .get(s.id())
            .copied()
            .unwrap_or_else(|| {
                (!s.deletion_idle()).then_some(
                    "Stop the agent and resolve pending input or queued messages before deleting",
                )
            });
        let status = s.status();
        let brand = design::brand(cx);
        // Orange means "live": a spinner while working, a ring when the
        // session waits for you. Idle sessions show nothing.
        let indicator: AnyElement = match status {
            Status::Working => Spinner::new()
                .xsmall()
                .color(brand.accent)
                .into_any_element(),
            Status::NeedsInput => div()
                .size(px(7.))
                .rounded_full()
                .border_1()
                .border_color(brand.accent)
                .into_any_element(),
            Status::Error => div()
                .size(px(7.))
                .rounded_full()
                .bg(theme.danger)
                .into_any_element(),
            Status::Idle => div().size(px(7.)).into_any_element(),
        };
        let needs_input = status == Status::NeedsInput;
        let title = s.record.title.clone();
        let age = ago(s.record.updated_at);
        let key = session.entity_id().as_u64();
        let group = SharedString::from(format!("session-{key}"));
        h_flex()
            .id(group.clone())
            .group(group.clone())
            .h(px(design::CONTROL))
            .flex_shrink_0()
            .w_full()
            .gap_2()
            .pl(px(design::CHILD_INDENT))
            .pr_1()
            .rounded(theme.radius)
            .cursor_pointer()
            .when(active, |d| {
                d.bg(theme.sidebar_accent)
                    .text_color(theme.sidebar_accent_foreground)
            })
            .when(!active, |d| {
                d.hover(|d| d.bg(theme.sidebar_accent.opacity(0.5)))
            })
            .child(
                div()
                    .w(px(design::ROW_ICON))
                    .flex()
                    .justify_center()
                    .child(indicator),
            )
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
                    .min_w(px(44.))
                    .flex_shrink_0()
                    .child(
                        div()
                            .when(!self.session_is_master(s), |d| {
                                d.group_hover(group.clone(), |d| d.invisible())
                            })
                            .map(|d| {
                                if needs_input {
                                    d.px_1p5()
                                        .rounded(px(4.))
                                        .bg(brand.accent_soft)
                                        .text_color(brand.accent_text)
                                        .text_xs()
                                        .font_semibold()
                                        .child("Review")
                                } else {
                                    d.text_xs().text_color(theme.muted_foreground).child(age)
                                }
                            }),
                    )
                    .when(!self.session_is_master(s), |d| {
                        d.child(
                            div()
                                .absolute()
                                .right_0()
                                .invisible()
                                .group_hover(group, |d| d.visible())
                                .child(
                                    crate::design::compact_button(SharedString::from(format!(
                                        "delete-{key}"
                                    )))
                                    .icon(
                                        Icon::new(gpui_kit::assets::IconName::Trash)
                                            .text_color(theme.danger),
                                    )
                                    .xsmall()
                                    .ghost()
                                    .disabled(delete_reason.is_some())
                                    .tooltip(delete_reason.unwrap_or(
                                        if s.record.ticket_stage.is_some() {
                                            "Delete ticket and session"
                                        } else {
                                            "Delete session"
                                        },
                                    ))
                                    .on_click(cx.listener({
                                        let session = session.clone();
                                        move |this, _, window, cx| {
                                            cx.stop_propagation();
                                            this.delete_session(session.clone(), window, cx)
                                        }
                                    })),
                                ),
                        )
                    }),
            )
            .on_click(cx.listener({
                let session = session.clone();
                move |this, _, window, cx| this.activate(session.clone(), window, cx)
            }))
            .into_any_element()
    }

    fn render_main(&mut self, cx: &mut Context<Self>) -> AnyElement {
        if let Some(id) = self
            .settings
            .active_board
            .clone()
            .filter(|id| self.project(id).is_some())
        {
            return self.render_board(&id, cx);
        }
        let theme = cx.theme().clone();
        let Some(session) = self.active.clone() else {
            return v_flex()
                .flex_1()
                .items_center()
                .justify_center()
                .gap_3()
                .text_color(theme.muted_foreground)
                .child(app_logo(px(80.)))
                .child("Create an agent or project to start chatting")
                .child(
                    h_flex()
                        .gap_2()
                        .child(
                            crate::design::button("empty-agent")
                                .label("New agent")
                                .secondary()
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.open_agent_picker(window, cx)
                                })),
                        )
                        .child(
                            crate::design::button("empty-folder")
                                .primary()
                                .icon(IconName::FolderOpen)
                                .label("New project from folder")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.new_project_from_folder(window, cx)
                                })),
                        )
                        .child(
                            crate::design::button("empty-clone")
                                .icon(IconName::Github)
                                .label("Clone from GitHub")
                                .secondary()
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
        let agent_id = s.record.agent_id.clone();
        let title = agent_id
            .as_ref()
            .and_then(|id| self.agents.read(cx).entry_for(id))
            .and_then(|e| e.snapshot.as_ref())
            .map(|s| s.config.name.clone())
            .unwrap_or_else(|| s.record.title.clone());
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
        let ticket = self
            .tickets
            .iter()
            .find(|ticket| ticket.session_id == s.id());
        let status_text = match status {
            Status::Idle => "Idle",
            Status::Working => "Working",
            Status::NeedsInput => "Needs input",
            Status::Error => "Error",
        };

        let header = h_flex()
            .flex_wrap()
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
            .when(ticket.is_none(), |header| {
                header.child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(status_text),
                )
            })
            .when_some(agent_id, |d, id| {
                d.child(
                    crate::design::button("agent-config")
                        .icon(IconName::Settings)
                        .small()
                        .ghost()
                        .tooltip("Agent settings")
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.open_agent_settings(id.clone(), window, cx)
                        })),
                )
            })
            .child(
                crate::design::button("reveal")
                    .icon(IconName::FolderOpen)
                    .small()
                    .ghost()
                    .tooltip("Open folder")
                    .on_click(move |_, _, _| {
                        crate::launch::open_url(&cwd);
                    }),
            )
            .when_some(ticket, |header, ticket| {
                header.child(self.ticket_activity_badge(ticket, cx))
            });

        let transcript = chat::transcript(&session);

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
                    .max_w(px(crate::design::CONTENT_WIDTH))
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
                                    let brand = design::brand(cx);
                                    InputToken::new(token)
                                        .font_family(cx.theme().mono_font_family.clone())
                                        .when(!token.is_selected(), |t| {
                                            t.text_color(brand.accent_text)
                                                .bg(brand.accent_soft)
                                                .border_color(brand.accent_soft)
                                        })
                                },
                            ))
                            .child(
                                h_flex()
                                    .gap_1()
                                    .items_end()
                                    .child(
                                        h_flex()
                                            .flex_1()
                                            .min_w_0()
                                            .flex_wrap()
                                            .gap_1()
                                            .children(self.render_pickers(cx)),
                                    )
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
            .child(if session.read(cx).read_only() {
                div()
                    .p_3()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child("Session is read-only. Open Kanban for workflow status and recovery.")
                    .into_any_element()
            } else {
                composer.into_any_element()
            })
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

        let harness_button = crate::design::button("harness-picker")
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

        let model_button = crate::design::button("model-picker")
            .max_w(px(200.))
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
                        .max_h(crate::design::layout_px(420.))
                        .min_w(crate::design::layout_px(260.));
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

        let mode_button = crate::design::button("mode-picker")
            .disabled(record.ticket_stage == Some(crate::kanban::Stage::Planning))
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

        let mut pickers = vec![
            harness_button.into_any_element(),
            model_button.into_any_element(),
        ];
        if let Some(caps) = hub
            .effort_capabilities(harness, &record.provider, record.model.as_deref())
            .filter(|c| !c.levels.is_empty())
        {
            let selected = record.effort.clone();
            let label = selected
                .as_deref()
                .map(|e| caps.label(e))
                .unwrap_or_else(|| "Default".into());
            let weak = cx.entity().downgrade();
            let busy = session.read(cx).is_busy();
            pickers.push(
                crate::design::button("effort-picker")
                    .ghost()
                    .small()
                    .label(format!("Effort: {label}"))
                    .dropdown_caret(true)
                    .tooltip(if busy {
                        "Applies to next turn"
                    } else {
                        "Model effort"
                    })
                    .dropdown_menu(move |mut menu, _, _| {
                        let weak_default = weak.clone();
                        menu = menu.check_side(Side::Right).item(
                            PopupMenuItem::new("Default")
                                .checked(selected.is_none())
                                .on_click(move |_, _, cx| {
                                    weak_default
                                        .update(cx, |this, cx| this.apply_effort(None, cx))
                                        .ok();
                                }),
                        );
                        for level in &caps.levels {
                            let weak = weak.clone();
                            let id = level.id.clone();
                            menu = menu.item(
                                PopupMenuItem::new(level.label.clone())
                                    .checked(selected.as_deref() == Some(level.id.as_str()))
                                    .on_click(move |_, _, cx| {
                                        weak.update(cx, |this, cx| {
                                            this.apply_effort(Some(id.clone()), cx)
                                        })
                                        .ok();
                                    }),
                            );
                        }
                        menu
                    })
                    .into_any_element(),
            );
            if busy {
                pickers.push(
                    div()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child("Applies to next turn")
                        .into_any_element(),
                );
            }
        }
        pickers.push(mode_button.into_any_element());
        pickers
    }

    fn render_completion(
        &self,
        completion: Completion,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let selected = self.completion_ix.min(completion.len() - 1);
        let mono = theme.mono_font_family.clone();
        let accent_text = design::brand(cx).accent_text;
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
            .max_h(px(8. * design::CONTROL + 12.))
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
                            .h(px(design::CONTROL))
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
                                                d.font_family(mono.clone()).text_color(accent_text)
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
        self.refresh_ticket_delete_reasons(cx);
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
                    crate::design::compact_button("banner-settings")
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

#[cfg(all(test, target_os = "linux"))]
mod agent_ui_tests {
    use super::Workspace;
    use crate::{agent_settings::AgentSettings, assets::Assets, design};
    use gpui_kit::component::{Theme, ThemeMode, WindowExt as _};
    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{AppContext as _, HeadlessAppContext, ParentElement as _, px, size};
    use std::{path::PathBuf, sync::Arc, time::Duration};

    #[test]
    #[ignore = "requires Vulkan; writes isolated screenshots under target/effort-ui-test"]
    fn effort_ui_preview() {
        use crate::{kanban::Ticket, session::Session, store, ticket_dialog::TicketDialog};
        use agent_core::HarnessKind;
        let output = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/effort-ui-test");
        std::fs::create_dir_all(&output).unwrap();
        let temp = tempfile::tempdir().unwrap();
        let _data = store::TestDataDir::new(temp.path().join("data"));
        let project = store::ProjectRecord::new("Effort preview".into(), temp.path().into());
        store::save_projects(std::slice::from_ref(&project)).unwrap();
        for (width, height) in [(1240., 820.), (760., 600.)] {
            for (appearance, mode) in [("light", ThemeMode::Light), ("dark", ThemeMode::Dark)] {
                let mut cx = HeadlessAppContext::with_platform(
                    Arc::new(gpui_wgpu::CosmicTextSystem::new("DejaVu Sans")),
                    Arc::new(Assets),
                    gpui_kit::platform::current_headless_renderer,
                );
                cx.update(|cx| {
                    gpui_kit::init(cx);
                    design::init(cx);
                    Theme::change(mode, None, cx);
                });
                let mut workspace = None;
                let handle = cx
                    .open_window(size(px(width), px(height)), |window, cx| {
                        let view = cx.new(|cx| Workspace::new(window, cx));
                        view.update(cx, |w, cx| {
                            w.hub.update(cx, |h, _| h.seed_effort_preview());
                            let mut record = store::SessionRecord::new(
                                &project,
                                store::SessionDefaults {
                                    harness: HarnessKind::Codex,
                                    provider: providers::CHATGPT_ID.into(),
                                    model: Some("effort-model".into()),
                                    mode: "auto".into(),
                                    effort: None,
                                },
                            );
                            record.project_master = true;
                            record.title = "Model effort".into();
                            let mut ticket = Ticket::new(
                                &project,
                                "Effort ticket".into(),
                                "Prompt".into(),
                                store::SessionDefaults::default(),
                            );
                            ticket.session_id = record.id.clone();
                            ticket.save().unwrap();
                            w.tickets.push(ticket);
                            let session = cx.new(|cx| Session::new(record, cx));
                            w._subscriptions
                                .extend(Workspace::watch_session(&session, window, cx));
                            w.sessions.push(session.clone());
                            w.active = Some(session);
                            w.settings.active_board = None;
                            cx.notify();
                        });
                        workspace = Some(view.clone());
                        cx.new(|cx| gpui_kit::base::Root::new(view, window, cx))
                    })
                    .unwrap();
                let workspace = workspace.unwrap();
                cx.run_until_parked();
                cx.update_window(handle.into(), |_, window, cx| {
                    window.render_frame(cx);
                    assert_eq!(
                        window.find("effort-picker").label(),
                        Some("Effort: Default")
                    );
                    window.click("effort-picker", cx);
                })
                .unwrap();
                cx.run_until_parked();
                cx.capture_screenshot(handle.into())
                    .unwrap()
                    .save(output.join(format!("composer-menu-{appearance}-{width}.png")))
                    .unwrap();
                cx.update_window(handle.into(), |_, window, cx| {
                    // A menu opening above its trigger can already have a hovered row.
                    let mut menu = window.within("popup-menu");
                    assert_eq!(menu.find(2usize).label(), Some("High"));
                    menu.click(2usize, cx);
                })
                .unwrap();
                cx.run_until_parked();
                cx.update_window(handle.into(), |_, window, cx| {
                    workspace.update(cx, |w, cx| {
                        assert_eq!(
                            w.active.as_ref().unwrap().read(cx).record.effort.as_deref(),
                            Some("high")
                        );
                        let id = &w.active.as_ref().unwrap().read(cx).record.id;
                        assert_eq!(
                            w.tickets
                                .iter()
                                .find(|t| &t.session_id == id)
                                .unwrap()
                                .effort
                                .as_deref(),
                            Some("high")
                        );
                        assert_eq!(
                            crate::kanban::load()
                                .unwrap()
                                .iter()
                                .find(|t| &t.session_id == id)
                                .unwrap()
                                .effort
                                .as_deref(),
                            Some("high")
                        );
                        assert!(w.defaults(cx).effort.is_none());
                    });
                    window.render_frame(cx);
                    assert_eq!(window.find("effort-picker").label(), Some("Effort: High"));
                })
                .unwrap();
                cx.capture_screenshot(handle.into())
                    .unwrap()
                    .save(output.join(format!("composer-{appearance}-{width}.png")))
                    .unwrap();
                cx.update_window(handle.into(), |_, window, cx| {
                    workspace.update(cx, |w, cx| {
                        let ticket = Ticket::new(
                            &project,
                            "Configure model effort".into(),
                            "Plan and implement this ticket.".into(),
                            store::SessionDefaults {
                                harness: HarnessKind::Codex,
                                provider: providers::CHATGPT_ID.into(),
                                model: Some("effort-model".into()),
                                mode: "auto".into(),
                                effort: Some("high".into()),
                            },
                        );
                        let view = cx
                            .new(|cx| TicketDialog::new(ticket, false, w.hub.clone(), window, cx));
                        window.open_dialog(cx, move |dialog, _, _| {
                            dialog.title("New ticket").w(px(640.)).child(view.clone())
                        });
                    });
                    window.render_frame(cx);
                })
                .unwrap();
                cx.run_until_parked();
                cx.update_window(handle.into(), |_, window, cx| {
                    window.render_frame(cx);
                    assert_eq!(window.find("ticket-effort").label(), Some("Effort: High"));
                    window.click("ticket-effort", cx);
                })
                .unwrap();
                cx.run_until_parked();
                cx.capture_screenshot(handle.into())
                    .unwrap()
                    .save(output.join(format!("ticket-menu-{appearance}-{width}.png")))
                    .unwrap();
                cx.update_window(handle.into(), |_, window, cx| {
                    let mut menu = window.within("popup-menu");
                    assert_eq!(menu.find(0usize).label(), Some("Default"));
                    menu.click(0usize, cx);
                })
                .unwrap();
                cx.run_until_parked();
                cx.update_window(handle.into(), |_, window, cx| {
                    window.render_frame(cx);
                    assert_eq!(
                        window.find("ticket-effort").label(),
                        Some("Effort: Default")
                    );
                    window.close_dialog(cx);
                    workspace.update(cx, |w, cx| {
                        w.apply_model(
                            super::ModelKey {
                                provider: providers::CHATGPT_ID.into(),
                                model: "basic-model".into(),
                            },
                            cx,
                        );
                        assert!(w.active.as_ref().unwrap().read(cx).record.effort.is_none());
                    });
                })
                .unwrap();
                cx.run_until_parked();
                cx.update_window(handle.into(), |_, window, cx| {
                    window.render_frame(cx);
                    assert!(window.try_find("effort-picker").is_none());
                })
                .unwrap();
            }
        }
    }

    /// Run against an isolated, seeded data directory; never touch real app data.
    #[test]
    #[ignore = "requires Vulkan and ZEDPILOT_DATA_DIR with an isolated agent fixture"]
    fn agent_ui_preview() {
        let data = PathBuf::from(
            std::env::var("ZEDPILOT_DATA_DIR").expect("Set isolated ZEDPILOT_DATA_DIR"),
        );
        assert!(data.to_string_lossy().contains("target/agent-ui-test"));
        crate::agents::seed_preview(&data).unwrap();
        let mut project = crate::store::ProjectRecord::new("Wisp".into(), data.join("checkout"));
        project.id = "preview-project".into();
        crate::store::save_projects(std::slice::from_ref(&project)).unwrap();
        for (ix, title) in [
            "Master",
            "Improve the sidebar",
            "Fix local Markdown links",
            "A long session title that should truncate neatly",
        ]
        .into_iter()
        .enumerate()
        {
            let mut session = crate::store::SessionRecord::new(
                &project,
                crate::store::SessionDefaults::default(),
            );
            session.id = format!("preview-project-session-{ix}");
            session.title = title.into();
            session.project_master = ix == 0;
            crate::store::save_session(&session).unwrap();
        }
        let output = data.join("screenshots");
        std::fs::create_dir_all(&output).unwrap();
        for (width, height) in [(1240., 820.), (760., 480.)] {
            for (appearance, mode) in [("light", ThemeMode::Light), ("dark", ThemeMode::Dark)] {
                let mut cx = HeadlessAppContext::with_platform(
                    Arc::new(gpui_wgpu::CosmicTextSystem::new("DejaVu Sans")),
                    Arc::new(Assets),
                    gpui_kit::platform::current_headless_renderer,
                );
                cx.update(|cx| {
                    gpui_kit::init(cx);
                    design::init(cx);
                    Theme::change(mode, None, cx);
                });
                let mut workspace = None;
                let handle = cx
                    .open_window(size(px(width), px(height)), |window, cx| {
                        let view = cx.new(|cx| Workspace::new(window, cx));
                        workspace = Some(view.clone());
                        cx.new(|cx| gpui_kit::base::Root::new(view, window, cx))
                    })
                    .unwrap();
                let workspace = workspace.unwrap();
                cx.run_until_parked();
                cx.advance_clock(Duration::from_secs(4));
                cx.run_until_parked();
                cx.update_window(handle.into(), |_, window, cx| window.render_frame(cx))
                    .unwrap();
                cx.run_until_parked();
                cx.update_window(handle.into(), |_, window, cx| {
                    workspace.update(cx, |w, cx| {
                        let id = w.active.as_ref().unwrap().read(cx).record.provider.clone();
                        w.hub.update(cx, |h, _| h.seed_usage_preview(&id));
                    });
                    window.render_frame(cx);
                    let settings = window.find("settings").bounds();
                    let appearance_bounds = window.find("appearance-toggle").bounds();
                    assert_eq!(settings.size, size(px(32.), px(32.)));
                    assert_eq!(appearance_bounds.size, settings.size);
                    assert_eq!(appearance_bounds.top(), settings.top());
                    let board = window.find("board-preview-project").bounds();
                    assert_eq!(board.size.height, px(32.));
                    // Exercise the actual footer control in both directions.
                    window.click("appearance-toggle", cx);
                    assert_eq!(cx.global::<Theme>().is_dark(), appearance == "light");
                    window.render_frame(cx);
                    window.click("appearance-toggle", cx);
                    assert_eq!(cx.global::<Theme>().is_dark(), appearance == "dark");
                    design::init(cx);
                    assert_eq!(cx.global::<Theme>().is_dark(), appearance == "dark");
                    window.render_frame(cx);
                })
                .unwrap();
                cx.run_until_parked();
                cx.update_window(handle.into(), |_, window, cx| window.render_frame(cx))
                    .unwrap();
                cx.capture_screenshot(handle.into())
                    .unwrap()
                    .save(output.join(format!("agents-{appearance}-{width}.png")))
                    .unwrap();
                cx.update_window(handle.into(), |_, window, cx| {
                    workspace.update(cx, |w, cx| {
                        let settings = cx.new(|cx| {
                            crate::settings_dialog::SettingsDialog::new(
                                w.hub.clone(),
                                w.mcp.clone(),
                                window,
                                cx,
                            )
                        });
                        settings.update(cx, |s, _| s.preview_general());
                        window.open_dialog(cx, move |d, _, _| {
                            d.title("Settings").w(px(680.)).child(settings.clone())
                        });
                    });
                    window.render_frame(cx);
                })
                .unwrap();
                cx.run_until_parked();
                cx.update_window(handle.into(), |_, window, cx| window.render_frame(cx))
                    .unwrap();
                cx.capture_screenshot(handle.into())
                    .unwrap()
                    .save(output.join(format!("general-{appearance}-{width}.png")))
                    .unwrap();
                cx.update_window(handle.into(), |_, window, cx| {
                    window.click("System", cx);
                    assert_eq!(design::preference(cx), design::Appearance::System);
                    window.close_dialog(cx);
                    Theme::change(mode, Some(window), cx);
                })
                .unwrap();
                let settings = cx
                    .update_window(handle.into(), |_, window, cx| {
                        workspace.update(cx, |w, cx| {
                            let id = w
                                .agents
                                .read(cx)
                                .entries
                                .first()
                                .expect("Seed an agent fixture")
                                .record
                                .id
                                .clone();
                            cx.new(|cx| {
                                AgentSettings::new(w.agents.clone(), w.mcp.clone(), id, window, cx)
                            })
                        })
                    })
                    .unwrap();
                cx.update_window(handle.into(), |_, window, cx| {
                    let settings = settings.clone();
                    window.open_dialog(cx, move |d, _, _| {
                        d.title("Agent settings")
                            .w(px(720.))
                            .child(settings.clone())
                    });
                })
                .unwrap();
                for tab in 0..6 {
                    cx.update_window(handle.into(), |_, window, cx| {
                        settings.update(cx, |s, cx| s.preview_tab(tab, window, cx));
                        window.render_frame(cx);
                    })
                    .unwrap();
                    cx.run_until_parked();
                    cx.advance_clock(Duration::from_millis(250));
                    cx.update_window(handle.into(), |_, window, cx| window.render_frame(cx))
                        .unwrap();
                    cx.capture_screenshot(handle.into())
                        .unwrap()
                        .save(output.join(format!("settings-{tab}-{appearance}-{width}.png")))
                        .unwrap();
                }
            }
        }
    }
}
