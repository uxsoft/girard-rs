//! The main window: session sidebar, transcript and composer.

use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    rc::Rc,
    sync::Arc,
};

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
    v_flex,
};
use gpui_kit::component::{StyledExt as _, WindowExt as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

#[path = "kanban_ui.rs"]
mod kanban_ui;

use crate::{
    assets::{app_logo, harness_icon},
    assistant_settings::{AssistantChat, AssistantSettings, AssistantSettingsEvent},
    assistants::{self, AssistantConfig, AssistantEvent, AssistantHub, AssistantRecord},
    chat,
    clone_dialog::{CloneDialog, CloneDialogEvent},
    commands::{self, Query},
    context_panel::ContextPanel,
    design, harnesses,
    mcp::McpHub,
    movable_dialog::{MovableDialogExt as _, open_name_dialog},
    provider_hub::{HubEvent, ModelChoice, ProviderHub},
    send_button::SendButton,
    session::{Session, SessionEvent, SpawnContext, Status},
    settings_dialog::SettingsDialog,
    store::{self, AgentSetup, ProjectRecord, SessionRecord, Settings},
    usage_panel::{UsagePanel, provider_icon},
};

// MARK: Pickers

/// A model of a particular provider.
#[derive(Clone, Debug, PartialEq)]
pub struct ModelKey {
    provider: SharedString,
    model: SharedString,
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

/// Compact age of a timestamp for the sidebar: "now", "5m", "3h", "2d", "4w".
pub(crate) fn ago(at: chrono::DateTime<chrono::Utc>) -> String {
    let secs = (chrono::Utc::now() - at).num_seconds().max(0);
    match secs {
        0..60 => "now".into(),
        60..3_600 => format!("{}m", secs / 60),
        3_600..86_400 => format!("{}h", secs / 3_600),
        86_400..604_800 => format!("{}d", secs / 86_400),
        _ => format!("{}w", secs / 604_800),
    }
}

/// Compact time until `at` for the sidebar: "soon", "in 5m", "in 3h", "in 2d".
pub(crate) fn until(at: chrono::DateTime<chrono::Utc>) -> String {
    let secs = (at - chrono::Utc::now()).num_seconds().max(0);
    match secs {
        0..60 => "soon".into(),
        60..3_600 => format!("in {}m", secs / 60),
        3_600..86_400 => format!("in {}h", secs / 3_600),
        86_400..604_800 => format!("in {}d", secs / 86_400),
        _ => format!("in {}w", secs / 604_800),
    }
}

/// How to use the composer, after whom it addresses.
const COMPOSER_HINT: &str = "/ for commands · Shift+Enter for a new line";

/// `path` as headers show it, with the home folder as `~`.
pub(crate) fn display_path(path: &std::path::Path) -> String {
    abbreviate_home(path, dirs::home_dir().as_deref())
}

fn abbreviate_home(path: &std::path::Path, home: Option<&std::path::Path>) -> String {
    match home.and_then(|home| path.strip_prefix(home).ok()) {
        Some(rest) if rest.as_os_str().is_empty() => "~".into(),
        Some(rest) => format!("~{}{}", std::path::MAIN_SEPARATOR, rest.display()),
        None => path.display().to_string(),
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
    assistants: Entity<AssistantHub>,
    assistant_revisions: HashMap<String, (u64, u64, u64)>,
    /// The global MCP revision project sessions' processes were last restarted for.
    mcp_revision: u64,
    pending_assistant_defaults: HashMap<String, AgentSetup>,
    /// Plan usage popovers of the sidebar's provider logos.
    usage_panels: HashMap<String, Entity<UsagePanel>>,
    /// The context window popover of the active session.
    context_panel: Option<Entity<ContextPanel>>,
    projects: Vec<ProjectRecord>,
    workflow: kanban_ui::WorkflowState,
    sessions: Vec<Entity<Session>>,
    /// What each session last showed outside its transcript, by entity.
    session_summaries: HashMap<EntityId, crate::session::SessionSummary>,
    /// The sidebar, drawn as a cached view of its own.
    sidebar: Entity<sidebar::SidebarView>,
    /// Whether the sidebar drew a working session's spinner.
    sidebar_spinning: bool,
    /// Projects whose Done tickets the sidebar lists.
    done_expanded: std::collections::HashSet<String>,
    /// Counts the workspace's notifications; derived state built in render
    /// remembers the revision it was built at.
    revision: u64,
    /// The revision `workflow.ticket_delete_reasons` was built at.
    delete_reasons_revision: Option<u64>,
    active: Option<Entity<Session>>,
    /// The search box over the active conversation, while open.
    chat_search: Option<chat_search::ChatSearch>,
    /// The command palette, alive while its dialog is open.
    palette: Option<WeakEntity<command_palette::PaletteView>>,
    settings: Settings,
    composer: Entity<TextareaState>,
    /// Pictures and files attached to the composer draft.
    composer_attachments: Vec<store::SavedAttachment>,
    /// The session whose draft the composer holds.
    composer_owner: Option<String>,
    /// Drafts of the other sessions, by session id.
    drafts: HashMap<String, composer::Draft>,
    /// Highlighted row of the slash-command popup.
    completion_ix: usize,
    /// Escape hides the popup until the composer text changes.
    completion_dismissed: bool,
    completion_scroll: ScrollHandle,
    /// Sessions whose task list above the composer is expanded.
    todos_expanded: HashSet<String>,
    /// Markdown viewers of open canvas tabs, by tab id.
    markdown_viewers: HashMap<String, Entity<crate::canvas::markdown_viewer::MarkdownViewer>>,
    /// Editors of open Editor tabs, by tab id.
    file_editors: HashMap<String, Entity<crate::canvas::file_editor::FileEditor>>,
    /// Close requests from Markdown and Editor tabs, by tab id.
    canvas_file_events: HashMap<String, Subscription>,
    diff_viewers: HashMap<String, Entity<crate::canvas::diff_viewer::DiffViewer>>,
    /// File explorers of open Files tabs, by tab id.
    file_explorers: HashMap<String, canvas_panel::ExplorerTab>,
    /// Shells of open terminal tabs, by tab id; dropping one ends its shell.
    terminals: HashMap<String, canvas_panel::TerminalTab>,
    /// The terminal tab each session's Launch button opened, by session id.
    launch_terminals: HashMap<String, String>,
    /// Sessions whose Launch button is still checking for a `dev` task.
    launch_probes: HashSet<String>,
    /// Views of browser tabs drawn so far, by tab id.
    browsers: HashMap<String, canvas_panel::BrowserTab>,
    /// Pages opened for browser tabs not drawn yet, by tab id: their scope
    /// and page.
    browser_targets: HashMap<String, (String, Entity<gpui_web::WebView>)>,
    /// Lets project sessions and assistants list and message their peers.
    peers: Option<crate::local_server::LocalServer>,
    /// Wake-up calls sessions scheduled for themselves.
    wakeups: Entity<crate::wakeups::WakeupStore>,
    /// Failed deliveries, by wake-up call id.
    wakeup_retries: HashMap<String, wakeups::WakeupRetry>,
    /// Agents that run on a schedule, each in a chat of its own.
    automations: Entity<crate::automations::AutomationStore>,
    /// Failed starts of due runs, by automation id.
    automation_retries: HashMap<String, automations::AutomationRetry>,
    /// Agents' MCP requests waiting for the user, by request id.
    pending_mcp: HashMap<String, peer_mcp::PendingMcp>,
    /// The placeholder last given to the composer.
    composer_placeholder: String,
    /// The send button's ring while the agent works, a view of its own.
    busy_ring: Entity<crate::send_button::BusyRing>,
    /// The session whose conversation was shown last.
    shown_session: Option<EntityId>,
    _subscriptions: Vec<Subscription>,
}

impl Workspace {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let hub = cx.new(ProviderHub::new);
        let mcp = cx.new(McpHub::new);
        let assistants = cx.new(AssistantHub::new);
        let wakeup_store = cx.new(crate::wakeups::WakeupStore::new);
        let automation_store = cx.new(crate::automations::AutomationStore::new);
        let composer = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(2, 12)
                .placeholder(COMPOSER_HINT)
                .submit_on_enter(true)
        });
        let browser_hub = crate::canvas::browser::hub::hub(cx);
        let skill_hub = crate::skills::hub(cx);
        let mut subs = vec![
            cx.observe_in(&mcp, window, |this, _, window, cx| {
                this.refresh_project_mcp(cx);
                this.refresh_assistants(window, cx);
                cx.notify();
            }),
            cx.observe_in(&assistants, window, |this, _, window, cx| {
                this.refresh_assistants(window, cx);
                cx.notify();
            }),
            cx.subscribe_in(
                &assistants,
                window,
                |this, _, event: &AssistantEvent, window, cx| match event {
                    AssistantEvent::Conflict { id, branch } => {
                        this.resolve_assistant_conflict(id, branch, window, cx)
                    }
                },
            ),
            cx.subscribe_in(
                &skill_hub,
                window,
                |this, _, event: &crate::skills::SkillSyncEvent, window, cx| match event {
                    crate::skills::SkillSyncEvent::Conflict { branch, requested } => {
                        this.resolve_skills_conflict(branch, *requested, window, cx)
                    }
                },
            ),
            // Blocks inside the callback: GPUI only waits 200 ms for the returned future.
            cx.on_app_quit(|this, cx| {
                store::flush_session_saves();
                this.assistants
                    .read(cx)
                    .sync_on_quit(std::time::Duration::from_secs(10));
                crate::skills::hub(cx)
                    .read(cx)
                    .sync_on_quit(std::time::Duration::from_secs(10));
                // Pages save their cookies as they close.
                crate::canvas::browser::hub::hub(cx)
                    .update(cx, |hub, _| hub.shutdown(std::time::Duration::from_secs(3)));
                async {}
            }),
            cx.subscribe_in(&browser_hub, window, |this, _, event, window, cx| {
                this.browser_hub_event(event, window, cx)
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

        let agent_hub = crate::agents::hub(cx);
        subs.push(cx.subscribe(
            &agent_hub,
            |this, _, event: &crate::agents::AgentsChanged, cx| this.sync_agents(&event.ids, cx),
        ));
        subs.push(cx.observe(&agent_hub, |_, _, cx| cx.notify()));
        subs.push(Self::start_wakeups(&wakeup_store, window, cx));
        subs.push(cx.observe(&automation_store, |_, _, cx| cx.notify()));
        Self::start_usage_checks(cx);
        Self::start_price_loading(cx);
        Self::start_issue_sync(cx);
        // Whatever the workspace notifies for may change the board's cards
        // and the deletion checks.
        subs.push(cx.observe_self(|this, _| {
            crate::perf::count(crate::perf::Counter::WorkspaceNotify);
            this.revision += 1
        }));

        let initialization::Restored {
            settings,
            projects,
            records,
            tickets,
            workflow_error,
        } = initialization::restore();
        let sessions_new = crate::perf::span("sessions_new");
        let sessions: Vec<Entity<Session>> = records
            .into_iter()
            .map(|r| cx.new(|cx| Session::new(r, cx)))
            .collect();
        drop(sessions_new);
        crate::perf::mark("sessions_new");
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
        // Startup read only the active session's transcript (or none).
        if let Some(active) = &active {
            active.update(cx, |s, cx| s.ensure_transcript(cx));
        }
        Self::start_unloading(cx);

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

        let peers = Self::start_peers(cx);
        if let Some(peers) = &peers {
            Self::serve_browser_connections(peers, cx);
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
        let this = Self {
            hub,
            mcp,
            assistants,
            assistant_revisions: HashMap::new(),
            mcp_revision: 0,
            pending_assistant_defaults: HashMap::new(),
            usage_panels: HashMap::new(),
            context_panel: None,
            projects,
            workflow: kanban_ui::WorkflowState {
                tickets,
                workflow_error,
                board_orders,
                ..Default::default()
            },
            sessions,
            session_summaries: HashMap::new(),
            sidebar: {
                let workspace = cx.entity();
                cx.new(|cx| sidebar::SidebarView::new(&workspace, cx))
            },
            sidebar_spinning: false,
            done_expanded: Default::default(),
            revision: 0,
            delete_reasons_revision: None,
            active,
            chat_search: None,
            palette: None,
            settings,
            composer,
            composer_attachments: Vec::new(),
            composer_owner: None,
            drafts: HashMap::new(),
            completion_ix: 0,
            completion_dismissed: false,
            completion_scroll: ScrollHandle::new(),
            todos_expanded: HashSet::new(),
            markdown_viewers: HashMap::new(),
            file_editors: HashMap::new(),
            canvas_file_events: HashMap::new(),
            diff_viewers: HashMap::new(),
            file_explorers: HashMap::new(),
            terminals: HashMap::new(),
            launch_terminals: HashMap::new(),
            launch_probes: HashSet::new(),
            browsers: HashMap::new(),
            browser_targets: HashMap::new(),
            peers,
            wakeups: wakeup_store,
            wakeup_retries: HashMap::new(),
            automations: automation_store,
            automation_retries: HashMap::new(),
            pending_mcp: HashMap::new(),
            composer_placeholder: COMPOSER_HINT.into(),
            busy_ring: cx.new(|_| crate::send_button::BusyRing),
            shown_session: None,
            _subscriptions: subs,
        };
        crate::perf::mark("workspace_new");
        this
    }

    /// When another conversation shows, the last one drops what showing
    /// it built, and the new one is read back if it was let go.
    fn follow_shown_session(&mut self, cx: &mut Context<Self>) {
        let shown = self.active.as_ref().map(Entity::entity_id);
        if shown == self.shown_session {
            return;
        }
        if let Some(previous) = self
            .shown_session
            .and_then(|id| self.sessions.iter().find(|s| s.entity_id() == id).cloned())
        {
            previous.update(cx, |s, cx| s.release_view_state(cx));
        }
        if let Some(active) = self.active.clone() {
            active.update(cx, |s, cx| s.request_transcript(cx));
        }
        self.shown_session = shown;
    }

    /// Lets go of transcripts not shown for a while; see
    /// the session's `UNLOAD_IDLE`.
    fn start_unloading(cx: &mut Context<Self>) {
        const CHECK: std::time::Duration = std::time::Duration::from_secs(60);
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(CHECK).await;
                let unloaded = this.update(cx, |this, cx| {
                    let now = cx.background_executor().now();
                    let active = this.active.as_ref().map(Entity::entity_id);
                    for session in this.sessions.clone() {
                        if Some(session.entity_id()) == active {
                            continue;
                        }
                        session.update(cx, |s, cx| {
                            if s.can_unload(now) {
                                s.unload_transcript(cx);
                            }
                        });
                    }
                });
                if unloaded.is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    fn watch_session(
        session: &Entity<Session>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> [Subscription; 2] {
        // Restored sessions start from their current status, so opening Wisp
        // doesn't notify about them.
        let mut last_status = session.read(cx).status();
        [
            cx.observe_in(session, window, move |this, session, window, cx| {
                // Streaming, the turn clock and transcript scrolling notify the
                // session many times a second; only redraw for what's shown here.
                // Status is part of the summary, so status alerts still fire.
                let summary = session.read(cx).summary();
                if this.session_summaries.get(&session.entity_id()) == Some(&summary) {
                    return;
                }
                let before = this.session_summaries.insert(session.entity_id(), summary);
                this.show_first_todos(before.as_ref(), &session, cx);
                this.sync_ticket_effort(&session, cx);
                let (id, busy, status) = {
                    let s = session.read(cx);
                    (s.record.assistant_id.clone(), s.is_busy(), s.status())
                };
                if let Some(id) = id {
                    this.assistants
                        .update(cx, |h, cx| h.set_busy(&id, busy, cx));
                }
                let previous = std::mem::replace(&mut last_status, status);
                if let Some(alert) = crate::notifications::alert(previous, status) {
                    this.notify_status(alert, &session, window, cx);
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
                            .workflow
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
                        if session.read(cx).record.review_of.is_some() {
                            this.review_turn_finished(session, window, cx);
                        }
                        this.ticket_turn_finished(session, window, cx);
                        // Repository sync waits until the assistant has been idle a while.
                        if let Some(id) = session.read(cx).record.assistant_id.clone() {
                            this.assistants
                                .update(cx, |h, cx| h.set_busy(&id, false, cx));
                        }
                        // The skills chat may have finished a rebase: sync again.
                        if session.read(cx).record.skills_sync {
                            crate::skills::hub(cx).update(cx, |h, cx| h.refresh(cx));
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
                            (s.record.setup.harness, s.commands.clone())
                        };
                        if !commands.is_empty()
                            && this.settings.commands.get(&harness) != Some(&commands)
                        {
                            this.settings.commands.insert(harness, commands);
                            this.save_settings();
                        }
                        cx.notify();
                    }
                    SessionEvent::McpDecision {
                        request_id,
                        allow,
                        values,
                    } => this.mcp_decided(request_id, *allow, values.clone(), cx),
                    SessionEvent::McpSignIn { server } => this.notice_sign_in(session, server, cx),
                    SessionEvent::ReviewDecided { item, send } => {
                        this.review_decided(session, *item, *send, window, cx)
                    }
                    SessionEvent::OpenReview => this.open_review(session, window, cx),
                    SessionEvent::UsageChanged => this.session_usage_changed(session, cx),
                    SessionEvent::WorktreeSetup(action) => {
                        this.setup_action(session, *action, window, cx)
                    }
                    SessionEvent::ContainerReady => match this.spawn_context(session, cx) {
                        Ok(ctx) => {
                            this.mark_assistant_busy(session, true, cx);
                            session.update(cx, |s, cx| s.continue_after_container(&ctx, cx));
                            this.mark_assistant_busy(session, session.read(cx).is_busy(), cx);
                        }
                        Err(err) => window.push_notification(err, cx),
                    },
                    SessionEvent::SendQueued => match this.spawn_context(session, cx) {
                        Ok(ctx) => {
                            this.mark_assistant_busy(session, true, cx);
                            session.update(cx, |s, cx| s.send_queued(&ctx, cx));
                            this.mark_assistant_busy(session, session.read(cx).is_busy(), cx);
                        }
                        Err(err) => {
                            if session.read(cx).record.assistant_id.is_none() {
                                window.push_notification(err, cx);
                            }
                        }
                    },
                },
            ),
        ]
    }

    /// The session's name in the header: its assistant's, else its title.
    pub(super) fn session_title(&self, session: &Session, cx: &App) -> String {
        session
            .record
            .assistant_id
            .as_ref()
            .and_then(|id| self.assistants.read(cx).entry_for(id))
            .and_then(|e| e.snapshot.as_ref())
            .map(|s| s.config.name.clone())
            .unwrap_or_else(|| session.record.title.clone())
    }

    /// A desktop notification for `alert`, unless the session is in view in
    /// the focused window.
    fn notify_status(
        &self,
        alert: crate::notifications::Alert,
        session: &Entity<Session>,
        window: &Window,
        cx: &App,
    ) {
        if !crate::notifications::preference(cx).enabled {
            return;
        }
        let in_view = self.active.as_ref() == Some(session) && self.settings.active_board.is_none();
        if in_view && window.is_window_active() {
            return;
        }
        let s = session.read(cx);
        if s.read_only() {
            return;
        }
        let (title, body) = crate::notifications::message(
            alert,
            &self.session_title(s, cx),
            &s.record.items,
            s.error(),
        );
        crate::notifications::show(title, body);
    }

    pub fn toggle_sidebar(&mut self, cx: &mut Context<Self>) {
        self.settings.sidebar_collapsed = !self.settings.sidebar_collapsed;
        self.save_settings();
        cx.notify();
    }

    fn save_settings(&self) {
        if let Err(err) = store::save_settings(&self.settings) {
            tracing::warn!("{err:#}");
        }
    }

    /// Dev-only: with `WISP_DEV_UPSTREAM` set, auto-sends `WISP_DEV_PROMPT`
    /// to the active session once, for scripted UI checks.
    fn send_dev_prompt(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if std::env::var_os("WISP_DEV_UPSTREAM").is_none()
            || self.hub.read(cx).connected_count() == 0
        {
            return;
        }
        let Some(prompt) = std::env::var("WISP_DEV_PROMPT")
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
        window.open_movable_dialog(cx, "Settings", move |dialog, _, _| {
            dialog.w(crate::design::layout_px(760.)).child(view.clone())
        });
    }
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::perf::count(crate::perf::Counter::WorkspaceRender);
        static FIRST_RENDER: std::sync::Once = std::sync::Once::new();
        FIRST_RENDER.call_once(|| crate::perf::mark("first_render"));
        self.follow_shown_session(cx);
        self.sync_composer_draft(window, cx);
        self.sync_composer_placeholder(window, cx);
        // Only what the workspace notifies for changes these; redraws for
        // streaming and spinners reuse them.
        if self.delete_reasons_revision != Some(self.revision) {
            self.refresh_ticket_delete_reasons(cx);
            self.delete_reasons_revision = Some(self.revision);
        }
        let theme = cx.theme().clone();
        // The background leaves holes where web pages show through from
        // under the window.
        let root = div()
            .size_full()
            .relative()
            .text_color(theme.foreground)
            .child(gpui_web::HoleBackground::new(theme.background));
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
                    // Resize handles carry their payload as an `Rc`.
                    .on_drag_move(cx.listener(
                        |this, event: &DragMoveEvent<Rc<sidebar::SidebarResize>>, window, cx| {
                            let pointer = event.event.position.x - event.bounds.left();
                            this.resize_sidebar(f32::from(pointer), window, cx)
                        },
                    ))
                    .on_drop(cx.listener(|this, _: &Rc<sidebar::SidebarResize>, _, _| {
                        this.save_settings()
                    }))
                    .on_drag_move(cx.listener(
                        |this,
                         event: &DragMoveEvent<Rc<canvas_panel::CanvasResize>>,
                         window,
                         cx| {
                            let width = event.bounds.right() - event.event.position.x;
                            let row = event.bounds.size.width;
                            this.resize_canvas(f32::from(width), f32::from(row), window, cx)
                        },
                    ))
                    .on_drop(
                        cx.listener(|this, _: &Rc<canvas_panel::CanvasResize>, _, _| {
                            this.save_settings()
                        }),
                    )
                    .child(
                        self.sidebar.clone().cached(
                            StyleRefinement::default()
                                .w(px(if self.settings.sidebar_collapsed {
                                    design::SIDEBAR_RAIL
                                } else {
                                    self.sidebar_width()
                                }))
                                .h_full()
                                .flex_shrink_0(),
                        ),
                    )
                    .child(self.render_main(cx))
                    .children(self.render_canvas(window, cx)),
            ),
        )
    }
}

impl Workspace {
    /// The open session with id `id`.
    pub(crate) fn session_by_id(&self, id: &str, cx: &App) -> Option<Entity<Session>> {
        self.sessions
            .iter()
            .find(|s| s.read(cx).id() == id)
            .cloned()
    }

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
                    harness.spec().install_hint()
                ),
                true,
            ));
        }
        None
    }
}

mod assistant_integration;
#[cfg(all(test, target_os = "linux"))]
mod assistant_ui_tests;
mod attachments;
mod automations;
mod canvas_panel;
mod chat_search;
pub(crate) use chat_search::register_find_actions;
mod command_palette;
mod composer;
mod flags;
mod launch_dev;
mod main_view;
#[cfg(all(test, target_os = "linux"))]
mod perf_bench;
mod projects;
mod resize_band;
mod selection;
mod sidebar;
mod skills_sync;

mod initialization;
mod issue_sync;

mod usage;

mod completion;

mod pickers;

mod peer_assistants;
mod peer_browser;
mod peer_mcp;
mod peer_tickets;
mod peers;
mod wakeups;

#[cfg(test)]
mod path_tests {
    use std::path::Path;

    #[test]
    fn home_is_abbreviated_to_a_tilde() {
        let home = Some(Path::new("/home/me"));
        let sep = std::path::MAIN_SEPARATOR;
        assert_eq!(super::abbreviate_home(Path::new("/home/me"), home), "~");
        assert_eq!(
            super::abbreviate_home(Path::new("/home/me/code/wisp"), home),
            format!("~{sep}code/wisp")
        );
        assert_eq!(
            super::abbreviate_home(Path::new("/home/meg"), home),
            "/home/meg"
        );
        assert_eq!(super::abbreviate_home(Path::new("/srv/x"), None), "/srv/x");
    }
}
