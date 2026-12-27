//! The main window: session sidebar, transcript and composer.

use crate::design::px;
use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    rc::Rc,
    sync::Arc,
};

use agent_core::{HarnessKind, SlashCommand};
use gpui_kit::assets::IconName as Lucide;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, IconName, Sizable as _, Theme,
    button::ButtonVariants as _,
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

mod kanban_ui;

use crate::{
    assets::{app_logo, harness_icon},
    chat,
    clone_dialog::{CloneDialog, CloneDialogEvent},
    commands::{self, Query},
    context_panel::ContextPanel,
    design, harnesses,
    mcp::McpHub,
    movable_dialog::{FitChildExt as _, MovableDialogExt as _},
    new_project_dialog::{NewProjectDialog, NewProjectEvent},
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

fn mode_icon(kind: agent_core::ModeKind) -> Icon {
    use agent_core::ModeKind;
    Icon::new(match kind {
        ModeKind::Plan => Lucide::ListTodo,
        ModeKind::AcceptEdits => Lucide::FilePen,
        ModeKind::Auto => Lucide::Zap,
        ModeKind::FullAccess => Lucide::ShieldOff,
        ModeKind::ReadOnly => Lucide::Eye,
        ModeKind::Ask => Lucide::Hand,
    })
}

/// The composer's placeholder before a conversation is in view.
const COMPOSER_PLACEHOLDER: &str = "Ask…";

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
    /// Files to name in the message, after an `@`.
    Files(crate::file_index::Hits),
}

impl Completion {
    fn len(&self) -> usize {
        match self {
            Self::Commands(c) => c.len(),
            Self::Models(m) => m.len(),
            Self::Files(f) => f.len(),
        }
    }
}

pub struct Workspace {
    /// The window this workspace fills, for work that comes in without one
    /// (remote devices).
    window_handle: AnyWindowHandle,
    hub: Entity<ProviderHub>,
    mcp: Entity<McpHub>,
    /// The global MCP revision project sessions' processes were last restarted for.
    mcp_revision: u64,
    /// Plan usage popovers of the sidebar's provider logos.
    usage_panels: HashMap<String, Entity<UsagePanel>>,
    /// The context window popover of the active session.
    context_panel: Option<Entity<ContextPanel>>,
    /// The band every view of the main pane has, with the resource meter.
    header: main_header::MainHeader,
    /// The card over a ticket's composer that follows its code review.
    review_peek: Option<Entity<kanban_ui::review_link::ReviewPeek>>,
    projects: Vec<ProjectRecord>,
    workflow: kanban_ui::WorkflowState,
    sessions: Vec<Entity<Session>>,
    /// What each session last showed outside its transcript, by entity.
    session_summaries: HashMap<EntityId, crate::session::SessionSummary>,
    /// The sidebar, drawn as a cached view of its own.
    sidebar: Entity<sidebar::SidebarView>,
    /// Whether the sidebar drew a working session's spinner.
    sidebar_spinning: bool,
    /// The open session, when it was chosen at its row below the top of the
    /// tree: what waits for you is drawn on top and again under its project,
    /// and the fill and the keys follow the copy chosen.
    sidebar_below_pick: Option<Entity<Session>>,
    /// What the sidebar's search field holds.
    sidebar_search: Entity<InputState>,
    /// The drag under way on a side panel's edge.
    panel_drag: Option<resize_band::PanelDrag>,
    /// How far out the sidebar's panel was last drawn, from 0 on the rail to
    /// 1, mid-slide included.
    sidebar_reveal: f32,
    /// The width the sidebar takes in the row, which holds while it slides.
    sidebar_slot: f32,
    /// The width a sidebar or canvas let go past its snap point slides
    /// away from, rather than the saved width it returns to; dimmed, as it
    /// was dropped.
    sidebar_closing_from: Option<f32>,
    canvas_closing_from: Option<f32>,
    /// The canvas's views of its open tabs and its strip's state.
    canvas: canvas_panel::CanvasViews,
    /// Counts the workspace's notifications; derived state built in render
    /// remembers the revision it was built at.
    revision: u64,
    /// The revision `workflow.ticket_delete_reasons` was built at.
    delete_reasons_revision: Option<u64>,
    active: Option<Entity<Session>>,
    /// The search box over the active conversation, while open.
    chat_search: Option<chat_search::ChatSearch>,
    /// The quick ticket bar, alive while its dialog is open.
    quick_ticket: Option<WeakEntity<quick_ticket::QuickTicket>>,
    /// This run's side chats (`/btw` and the palette's Chat); never saved.
    side_chats: side_chats::SideChats,
    /// The command palette, alive while its dialog is open.
    palette: Option<WeakEntity<command_palette::PaletteView>>,
    /// The cached PNGs of projects' icons, by project id.
    project_icons: HashMap<String, PathBuf>,
    /// The project whose name is being typed in its sidebar row.
    renaming_project: Option<(String, Entity<crate::inline_name::InlineName>, Subscription)>,
    settings: Settings,
    composer: Entity<TextareaState>,
    /// Pictures and files attached to the composer draft.
    composer_attachments: Vec<store::SavedAttachment>,
    /// The session whose draft the composer holds.
    composer_owner: Option<String>,
    /// Drafts of the other sessions, by session id.
    drafts: HashMap<String, composer::Draft>,
    /// Saves the drafts and queues in a moment; see [`drafts`].
    drafts_save: Option<Task<()>>,
    /// Highlighted row of the slash-command popup.
    completion_ix: usize,
    /// Escape hides the popup until the composer text changes.
    completion_dismissed: bool,
    completion_scroll: ScrollHandle,
    /// The file name being typed after an `@`; see [`mentions`].
    mention: Option<mentions::Mention>,
    /// Where the `@` is whose list Esc closed.
    mention_dismissed: Option<usize>,
    file_hits: Option<mentions::FileHits>,
    _file_search: Option<Task<()>>,
    /// Sessions whose task list above the composer is expanded.
    todos_expanded: HashSet<String>,
    /// Redraws the subagent chips while one runs, for their clocks.
    subagent_tick: Option<Task<()>>,
    /// The subagent chip whose peek card is open, by launch id.
    subagent_peek: Option<String>,
    /// What each session's Launch button runs, by session id.
    launches: HashMap<String, launch_dev::Launch>,
    /// Sessions whose Launch button is still checking for a `dev` task.
    launch_probes: HashSet<String>,
    /// Lets project sessions list and message their peers.
    peers: Option<crate::local_server::LocalServer>,
    /// What paired devices subscribed to and were last told.
    remote: remote_peer::RemoteState,
    /// Takes the zoom's pill away again, while it shows.
    zoom_pill: Option<zoom::ZoomPill>,
    /// Whether the composer's caption was last drawn too narrow for the
    /// mode switch's labels; it then shows their icons only.
    composer_narrow: std::rc::Rc<std::cell::Cell<bool>>,
    /// A session on another computer, shown in the main pane in place of
    /// the active one.
    remote_view: Option<Entity<crate::remote::client::view::RemoteSessionView>>,
    /// Wake-up calls sessions scheduled for themselves.
    wakeups: Entity<crate::wakeups::WakeupStore>,
    /// Failed deliveries, by wake-up call id.
    wakeup_retries: HashMap<String, crate::wakeups::Retry>,
    /// Agents that run on a schedule, each in a chat of its own.
    automations: Entity<crate::automations::AutomationStore>,
    /// Failed starts of due runs, by automation id.
    automation_retries: HashMap<String, crate::wakeups::Retry>,
    /// Home's brief and the user's to-do list.
    home: Entity<crate::home::HomeStore>,
    home_setup: home_setup::HomeSetup,
    /// Home's new to-do field, and the to-do being edited in place.
    home_todo_input: Option<Entity<InputState>>,
    home_todo_edit: Option<home_view::TodoEdit>,
    _home_todo_input_subscription: Option<Subscription>,
    /// Moves Home's now line every minute.
    _home_clock: Option<Task<()>>,
    /// Home's spinner, in its buttons.
    home_spinner: Entity<design::SpinnerView>,
    /// Requests waiting for the user's answer in a card, by request id.
    pending_asks: HashMap<String, ask_user::Pending>,
    /// The placeholder last given to the composer.
    composer_placeholder: String,
    /// The send button's ring while the agent works, a view of its own.
    busy_ring: Entity<crate::send_button::BusyRing>,
    /// The session whose conversation was shown last.
    shown_session: Option<EntityId>,
    /// Runs while a second Esc stops the turn; see [`Self::escape_pressed`].
    stop_armed: Option<Task<()>>,
    /// Alive while the question before quitting shows.
    quit_question: std::rc::Weak<()>,
    /// "Sleep / shut down when agents are done", while armed.
    power: Option<power::PowerArm>,
    _subscriptions: Vec<Subscription>,
}

#[cfg(test)]
thread_local! {
    static OFFLINE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// While it lives, workspaces made on this thread leave the machine alone:
/// no gateway, provider checks (CLIs, keychain, GitHub) or price download.
/// For tests that run with the default ones.
#[cfg(test)]
pub(crate) struct OfflineWorkspaces(bool);

#[cfg(test)]
impl OfflineWorkspaces {
    pub fn new() -> Self {
        Self(OFFLINE.replace(true))
    }
}

#[cfg(test)]
impl Drop for OfflineWorkspaces {
    fn drop(&mut self) {
        OFFLINE.set(self.0);
    }
}

/// Whether workspaces made now stay offline (see [`OfflineWorkspaces`]).
fn offline() -> bool {
    #[cfg(test)]
    return OFFLINE.get();
    #[cfg(not(test))]
    false
}

impl Workspace {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let hub = cx.new(|cx| {
            #[cfg(test)]
            if offline() {
                return ProviderHub::empty(cx);
            }
            ProviderHub::new(cx)
        });
        let mcp = cx.new(McpHub::new);
        let wakeup_store = cx.new(crate::wakeups::WakeupStore::new);
        let automation_store = cx.new(crate::automations::AutomationStore::new);
        let home_store = cx.new(crate::home::HomeStore::new);
        let composer = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 12)
                .placeholder(COMPOSER_PLACEHOLDER)
                .submit_on_enter(true)
        });
        let mut subs = Self::watch(
            &hub,
            &mcp,
            &composer,
            &wakeup_store,
            &automation_store,
            window,
            cx,
        );
        Self::start_background_work(cx);

        let initialization::Restored {
            settings,
            projects,
            records,
            tickets,
            workflow_error,
            skipped_tickets,
        } = initialization::restore();
        let sessions_new = crate::perf::span("sessions_new");
        let sessions: Vec<Entity<Session>> = records
            .into_iter()
            .map(|r| cx.new(|cx| Session::new(r, cx)))
            .collect();
        let drafts = drafts::restore(&sessions, cx);
        drop(sessions_new);
        crate::perf::mark("sessions_new");
        for s in &sessions {
            subs.extend(Self::watch_session(s, window, cx));
        }
        let active = settings
            .ui
            .active_session
            .as_ref()
            .and_then(|id| sessions.iter().find(|s| s.read(cx).id() == id))
            .or(sessions.first())
            // A board or All Boards in view leaves no conversation in view.
            .filter(|_| settings.ui.active_board.is_none() && !settings.ui.all_boards.open)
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

        Self::resume_boards(window, cx);

        Self::startup_notices(
            &hub,
            &mcp,
            &wakeup_store,
            &automation_store,
            skipped_tickets,
            window,
            cx,
        );

        let peers = Self::start_peers(cx);
        let remote_changes = Self::start_remote(cx);
        if let Some(peers) = &peers {
            Self::serve_browser_connections(peers, cx);
        }

        let board_orders = Self::board_orders(&projects, &tickets, window, cx);
        let project_icons = Self::project_icons(&projects);
        let sidebar_search =
            cx.new(|cx| InputState::new(window, cx).placeholder("Search all projects"));
        subs.push(
            cx.subscribe(&sidebar_search, |_, _, event: &InputEvent, cx| {
                if let InputEvent::Change = event {
                    cx.notify();
                }
            }),
        );
        let header = Self::new_header(cx);
        #[cfg(test)]
        header.meter().update(cx, |meter, _| meter.keep_still());
        subs.push(cx.observe_window_activation(window, |this, window, cx| {
            let active = window.is_window_active();
            this.header
                .meter()
                .update(cx, |meter, cx| meter.set_active(active, cx));
        }));
        subs.push(remote_changes);
        let mut this = Self {
            window_handle: window.window_handle(),
            hub,
            mcp,
            mcp_revision: 0,
            usage_panels: HashMap::new(),
            context_panel: None,
            header,
            review_peek: None,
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
            sidebar_below_pick: None,
            sidebar_search,
            panel_drag: None,
            sidebar_reveal: if settings.ui.sidebar_collapsed {
                0.
            } else {
                1.
            },
            sidebar_slot: 0.,
            sidebar_closing_from: None,
            canvas_closing_from: None,
            canvas: canvas_panel::CanvasViews::new(cx.focus_handle()),
            revision: 0,
            delete_reasons_revision: None,
            active,
            chat_search: None,
            quick_ticket: None,
            side_chats: Default::default(),
            palette: None,
            project_icons,
            renaming_project: None,
            settings,
            composer,
            composer_attachments: Vec::new(),
            composer_owner: None,
            drafts,
            drafts_save: None,
            completion_ix: 0,
            completion_dismissed: false,
            completion_scroll: ScrollHandle::new(),
            mention: None,
            mention_dismissed: None,
            file_hits: None,
            _file_search: None,
            todos_expanded: HashSet::new(),
            subagent_tick: None,
            subagent_peek: None,
            launches: HashMap::new(),
            launch_probes: HashSet::new(),
            peers,
            remote: Default::default(),
            zoom_pill: None,
            composer_narrow: Default::default(),
            remote_view: None,
            wakeups: wakeup_store,
            wakeup_retries: HashMap::new(),
            automations: automation_store,
            automation_retries: HashMap::new(),
            home: home_store,
            home_setup: home_setup::HomeSetup::default(),
            home_todo_input: None,
            home_todo_edit: None,
            _home_todo_input_subscription: None,
            _home_clock: None,
            home_spinner: cx.new(|_| design::SpinnerView::new(None)),
            pending_asks: HashMap::new(),
            composer_placeholder: COMPOSER_PLACEHOLDER.into(),
            busy_ring: cx.new(|_| crate::send_button::BusyRing),
            shown_session: None,
            stop_armed: None,
            quit_question: Default::default(),
            power: None,
            _subscriptions: subs,
        };
        let graph = crate::graph::hub(cx);
        this._subscriptions
            .push(cx.observe(&graph, |this, _, cx| this.microsoft_365_changed(cx)));
        crate::perf::mark("workspace_new");
        this
    }

    /// What the workspace follows in the hubs it shows and in itself.
    fn watch(
        hub: &Entity<ProviderHub>,
        mcp: &Entity<McpHub>,
        composer: &Entity<TextareaState>,
        wakeup_store: &Entity<crate::wakeups::WakeupStore>,
        automation_store: &Entity<crate::automations::AutomationStore>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<Subscription> {
        let browser_hub = crate::canvas::browser::hub::hub(cx);
        let skill_hub = crate::skills::hub(cx);
        let remote_computers = crate::remote::client::computers(cx);
        let file_indexes = crate::file_index::hub(cx);
        let mut subs = vec![
            cx.observe(&remote_computers, |this, computers, cx| {
                // A forgotten computer's session leaves the main pane.
                if let Some((host, _)) = this.remote_shown(cx)
                    && computers.read(cx).computer(&host).is_none()
                {
                    this.remote_view = None;
                }
                cx.notify();
            }),
            cx.observe(mcp, |this, _, cx| {
                this.refresh_project_mcp(cx);
                cx.notify();
            }),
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
                // While GPUI's display still exists: the readers use it.
                crate::crash::record_lost_display(gpui_web::stop_reading_display());
                crate::crash::mark_quitting();
                crate::run_marker::clear_running();
                this.save_drafts(cx);
                // Harnesses end by themselves at end of input; killed
                // outright, one can lose a sign-in it was refreshing.
                for session in &this.sessions {
                    session.update(cx, |s, _| s.end_for_quit());
                }
                store::flush_session_saves();
                crate::skills::hub(cx)
                    .read(cx)
                    .sync_on_quit(std::time::Duration::from_secs(10));
                // Pages save their cookies as they close.
                crate::canvas::browser::hub::hub(cx)
                    .update(cx, |hub, _| hub.shutdown(std::time::Duration::from_secs(3)));
                // Those ended earlier and still ending too.
                agent_core::process_tree::end_all(agent_core::process_tree::QUIT_GRACE);
                async {}
            }),
            cx.subscribe_in(&browser_hub, window, |this, _, event, window, cx| {
                this.browser_hub_event(event, window, cx)
            }),
            cx.observe_in(hub, window, |this, _, window, cx| {
                this.fill_missing_model(cx);
                this.revalidate_efforts(cx);
                this.send_dev_prompt(window, cx);
                cx.notify();
            }),
            cx.subscribe(hub, |this, _, event: &HubEvent, cx| match event {
                HubEvent::Disconnected(id) => this.provider_disconnected(id, cx),
                HubEvent::SignedIn(id) => this.provider_signed_in(id, cx),
            }),
            cx.subscribe_in(
                composer,
                window,
                |this, _, event: &InputEvent, window, cx| match event {
                    InputEvent::PressEnter {
                        shift: false,
                        secondary: true,
                        ..
                    } => this.send_now(window, cx),
                    InputEvent::PressEnter { shift: false, .. } => this.send(window, cx),
                    InputEvent::Change => this.composer_changed(window, cx),
                    _ => {}
                },
            ),
            // Back at the window, the conversation in view is seen.
            cx.observe_window_activation(window, |_, _, cx| cx.notify()),
            cx.observe(composer, |this, _, cx| {
                this.follow_mention(cx);
                this.follow_message_box(cx);
            }),
            cx.observe(&file_indexes, |this, _, cx| {
                if this.mention.is_some() {
                    this.find_mentioned(cx);
                }
            }),
        ];

        let agent_hub = crate::agents::hub(cx);
        subs.push(cx.subscribe(
            &agent_hub,
            |this, _, event: &crate::agents::AgentsChanged, cx| this.sync_agents(&event.ids, cx),
        ));
        subs.push(cx.observe(&agent_hub, |_, _, cx| cx.notify()));
        let computer_use = crate::computer_use::hub(cx);
        subs.push(cx.observe(&computer_use, |_, _, cx| cx.notify()));
        subs.push(cx.subscribe(
            &computer_use,
            |this, _, event: &crate::computer_use::ComputerUseEvent, cx| {
                this.computer_use_event(event, cx)
            },
        ));
        subs.push(Self::start_wakeups(wakeup_store, window, cx));
        subs.push(cx.observe(automation_store, |_, _, cx| cx.notify()));
        // Whatever the workspace notifies for may change the board's cards
        // and the deletion checks.
        subs.push(cx.observe_self(|this, cx| {
            crate::perf::count(crate::perf::Counter::WorkspaceNotify);
            this.revision += 1;
            this.update_app_badge(cx);
            this.follow_message_box(cx);
        }));
        subs.push(
            cx.observe_global::<crate::notifications::NotificationPrefs>(|this, cx| {
                this.update_app_badge(cx)
            }),
        );
        subs.push(cx.observe_global::<design::Zoom>(|this, cx| this.remeasure(cx)));
        subs
    }

    /// What runs in the background from the start.
    fn start_background_work(cx: &mut Context<Self>) {
        Self::start_usage_checks(cx);
        if !offline() {
            Self::start_price_loading(cx);
        }
        Self::start_issue_sync(cx);
        Self::start_git_status(cx);
        // Worktrees whose deletion an earlier run didn't finish.
        let trash = crate::kanban::trash::dir();
        cx.background_executor()
            .spawn(async move { crate::kanban::trash::empty(&trash) })
            .detach();
    }

    /// Once the workspace exists: prepares the tickets left pending and
    /// carries on the boards left on autopilot.
    fn resume_boards(window: &mut Window, cx: &mut Context<Self>) {
        cx.spawn_in(window, async move |this, cx| {
            this.update_in(cx, |this, window, cx| {
                this.prepare_pending_tickets(window, cx);
                this.backfill_archive(cx);
                // Boards left on autopilot carry on with their queues.
                let projects: Vec<String> = this
                    .projects
                    .iter()
                    .filter(|p| p.autopilot)
                    .map(|p| p.id.clone())
                    .collect();
                // No turn ended since they last ran: count the idle agents'
                // steps as done, as turning autopilot on does.
                for project in projects {
                    this.note_idle_turns(&project, cx);
                    this.schedule_autopilot(&project, window, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// Says at startup which files couldn't be read and whether the last
    /// run ended unexpectedly.
    fn startup_notices(
        hub: &Entity<ProviderHub>,
        mcp: &Entity<McpHub>,
        wakeup_store: &Entity<crate::wakeups::WakeupStore>,
        automation_store: &Entity<crate::automations::AutomationStore>,
        skipped_tickets: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Files that couldn't be read are kept as they are, not saved over.
        let mut unreadable: Vec<String> = [
            hub.read(cx).config_error(),
            mcp.read(cx).load_error(),
            wakeup_store.read(cx).load_error(),
            automation_store.read(cx).load_error(),
        ]
        .into_iter()
        .flatten()
        .map(str::to_string)
        .chain(store::load_errors())
        .collect();
        if skipped_tickets > 0 {
            unreadable.push(format!(
                "Couldn't read {skipped_tickets} ticket file(s); they are left out of the \
                 board. See the log."
            ));
        }
        for message in unreadable {
            Self::notify_later(message, window, cx);
        }

        let crashed = crate::crash::take_pending();
        let unclean = crate::run_marker::take_unclean();
        let message = if crashed {
            Some(format!(
                "Girard closed unexpectedly last time. Details: {}",
                crate::crash::log_path().display()
            ))
        } else if unclean {
            Some(format!(
                "Girard closed unexpectedly last time with no error recorded, so it was likely \
                 killed by the system (for using too much memory, say) or by another process. \
                 Logs: {}",
                store::data_dir().join("logs").display()
            ))
        } else {
            None
        };
        if let Some(message) = message {
            Self::notify_later(message, window, cx);
        }
    }

    /// Shows `message` once the window can: the workspace is built before
    /// the window's Root exists.
    fn notify_later(message: String, window: &mut Window, cx: &mut Context<Self>) {
        cx.defer_in(window, move |_, window, cx| {
            window.push_notification(message, cx)
        });
    }

    /// Each project's saved order of its board, fitted to its tickets.
    fn board_orders(
        projects: &[ProjectRecord],
        tickets: &[crate::kanban::Ticket],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> HashMap<String, crate::kanban::order::BoardOrder> {
        projects
            .iter()
            .map(|project| {
                let mut order =
                    crate::kanban::order::BoardOrder::load(&project.id).unwrap_or_else(|error| {
                        let message = format!("Cannot load board order: {error:#}");
                        Self::notify_later(message, window, cx);
                        Default::default()
                    });
                order.reconcile(&project.id, tickets);
                (project.id.clone(), order)
            })
            .collect()
    }

    /// The projects' own icons, from their folders.
    fn project_icons(projects: &[ProjectRecord]) -> HashMap<String, PathBuf> {
        projects
            .iter()
            .filter_map(|project| {
                match crate::agents::icons::read_folder_icon(&store::project_dir(&project.id)) {
                    (Some(icon), _) => Some((project.id.clone(), icon)),
                    (None, Some(error)) => {
                        tracing::warn!("Icon of project {}: {error}", project.name);
                        None
                    }
                    (None, None) => None,
                }
            })
            .collect()
    }

    /// The main pane's header, with the agents its resource meter counts.
    fn new_header(cx: &mut Context<Self>) -> main_header::MainHeader {
        let workspace = cx.weak_entity();
        let agents = workspace.clone();
        main_header::MainHeader::new(
            Rc::new(move |cx| {
                agents
                    .read_with(cx, |w, cx| w.resource_agents(cx))
                    .unwrap_or_default()
            }),
            workspace,
            cx,
        )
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
        // Restored sessions start from their current status, so opening Girard
        // doesn't notify about them.
        let mut last_status = session.read(cx).status();
        let mut push = Self::remote_push_watch(session, cx);
        // Every session watched gets the permission rules saved for it.
        let watched = session.clone();
        cx.defer_in(window, move |this, _, cx| {
            this.push_saved_allowed(&watched, cx)
        });
        [
            cx.observe_in(session, window, move |this, session, window, cx| {
                // Before the summary check: review findings don't change it.
                this.remote_push(&mut push, &session, window, cx);
                // Streaming, the turn clock and transcript scrolling notify the
                // session many times a second; only redraw for what's shown here.
                // Status is part of the summary, so status alerts still fire.
                let summary = session.read(cx).summary();
                if this.session_summaries.get(&session.entity_id()) == Some(&summary) {
                    return;
                }
                let queued = summary.queue.clone();
                let before = this.session_summaries.insert(session.entity_id(), summary);
                if before
                    .as_ref()
                    .map_or(!queued.is_empty(), |b| b.queue != queued)
                {
                    this.drafts_changed(cx);
                }
                this.show_first_todos(before.as_ref(), &session, cx);
                this.sync_ticket_effort(&session, cx);
                let status = session.read(cx).status();
                let previous = std::mem::replace(&mut last_status, status);
                if let Some(alert) = crate::notifications::alert(previous, status) {
                    this.notify_status(alert, &session, window, cx);
                    if alert == crate::notifications::Alert::Finished {
                        this.turn_finished_unseen(&session, window, cx);
                    }
                }
                if status == Status::Working {
                    session.update(cx, |s, cx| s.set_unseen(false, cx));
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
                            .ticket_of_session(s.id())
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
                        let id = session.read(cx).id().to_string();
                        this.end_computer_use(&id, crate::computer_use::EndReason::TurnEnded, cx);
                        if session.read(cx).record.review_of().is_some() {
                            this.review_turn_finished(session, window, cx);
                        }
                        this.ticket_turn_finished(session, window, cx);
                        // The skills chat may have finished a rebase: sync again.
                        if session.read(cx).record.is_skills_sync() {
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
                            if let Err(err) = store::save_command_cache(&this.settings.commands) {
                                tracing::warn!("{err:#}");
                            }
                        }
                        cx.notify();
                    }
                    SessionEvent::McpDecision {
                        request_id,
                        allow,
                        values,
                    } => this.mcp_decided(request_id, *allow, values.clone(), cx),
                    SessionEvent::ComputerAccessDecision { request_id, allow } => {
                        this.computer_decided(request_id, *allow, cx)
                    }
                    SessionEvent::McpSignIn { server } => this.notice_sign_in(session, server, cx),
                    SessionEvent::ProviderSignIn { provider } => {
                        this.provider_sign_in(session, provider, cx)
                    }
                    SessionEvent::TrustMcpServer { server } => {
                        this.trust_mcp_server(server, window, cx)
                    }
                    SessionEvent::AllowAlways { key, project } => {
                        this.save_allowed(session, key, *project, window, cx)
                    }
                    SessionEvent::ReviewDecided { item, send } => {
                        this.review_decided(session, *item, *send, window, cx)
                    }
                    SessionEvent::OpenReview => this.open_review(session, window, cx),
                    // A republished page reloads; only the first publish of an
                    // artifact brings it to the front.
                    SessionEvent::ArtifactPublished { url, first } => {
                        this.show_artifact(session, url, !*first, *first, cx)
                    }
                    SessionEvent::OpenArtifact { url } => {
                        this.show_artifact(session, url, false, true, cx)
                    }
                    // The Kanban flow hands a reviewer's findings to its
                    // ticket as a checklist instead.
                    SessionEvent::FindingsReported => {
                        if session.read(cx).record.review_of().is_none() {
                            this.show_findings(session, None, cx)
                        }
                    }
                    SessionEvent::OpenSubagent { launch_id } => {
                        this.show_subagent(session, launch_id.clone(), cx)
                    }
                    SessionEvent::OpenFindings { item } => {
                        this.show_findings(session, Some(*item), cx)
                    }
                    SessionEvent::PushNotification { message } => {
                        this.push_notification(session, message, window, cx)
                    }
                    SessionEvent::UsageChanged => this.session_usage_changed(session, cx),
                    SessionEvent::SpeedSamples(samples) => this.record_speed(samples.clone(), cx),
                    SessionEvent::WorktreeSetup(action) => {
                        this.setup_action(session, *action, window, cx)
                    }
                    SessionEvent::ContainerReady => match this.spawn_context(session, cx) {
                        Ok(ctx) => session.update(cx, |s, cx| s.continue_after_container(&ctx, cx)),
                        Err(err) => window.push_notification(err, cx),
                    },
                    SessionEvent::SendQueued => match this.spawn_context(session, cx) {
                        Ok(ctx) => session.update(cx, |s, cx| s.send_queued(&ctx, cx)),
                        Err(err) => window.push_notification(err, cx),
                    },
                    SessionEvent::OpenChange { path } => this.open_change(path.clone(), window, cx),
                    SessionEvent::OpenFile { path, line } => {
                        this.open_file_at(path, *line, window, cx)
                    }
                    SessionEvent::AttachFile { path } => {
                        this.attach_to_message(path.clone(), window, cx)
                    }
                    SessionEvent::SendReply { text } => this.send_reply(session, text, window, cx),
                    SessionEvent::RefusalEnded { focus } => {
                        if focus.is_focused(window) {
                            this.focus_composer(window, cx)
                        }
                    }
                    SessionEvent::RetryTurn => this.retry_turn(session, window, cx),
                    SessionEvent::ImplementPlan { item } => match this.spawn_context(session, cx) {
                        Ok(ctx) => session.update(cx, |s, cx| s.implement_plan(*item, &ctx, cx)),
                        Err(err) => window.push_notification(err, cx),
                    },
                },
            ),
        ]
    }

    /// Restarts running sessions (after their turn, if busy) when the global
    /// MCP servers change. Sessions without a process pick the change up on
    /// start.
    fn refresh_project_mcp(&mut self, cx: &mut Context<Self>) {
        let revision = self.mcp.read(cx).revision();
        if revision == self.mcp_revision {
            return;
        }
        self.mcp_revision = revision;
        for session in &self.sessions {
            if session.read(cx).has_process() {
                session.update(cx, |s, cx| s.configuration_changed(cx));
            }
        }
    }

    /// Puts how many sessions need you on the app's icon, or nothing while
    /// the setting is off.
    fn update_app_badge(&self, cx: &mut Context<Self>) {
        if !crate::app_badge::SUPPORTED {
            return;
        }
        let count = match crate::notifications::preference(cx).badge {
            true => self.needs_you_count(cx),
            false => 0,
        };
        crate::app_badge::set(count, cx);
    }

    /// How many sessions wait for you or failed, a ticket and its code review
    /// once. It goes by the sessions themselves, not by what the sidebar
    /// lists, and runs whenever the workspace notifies: one pass over them,
    /// looking tickets up only for reviews that need you.
    fn needs_you_count(&self, cx: &App) -> usize {
        let needs_you = |session: &Session| {
            matches!(
                session.status(),
                crate::session::Status::NeedsInput | crate::session::Status::Error
            )
        };
        self.sessions
            .iter()
            .map(|session| session.read(cx))
            .filter(|session| needs_you(session))
            .filter(|session| {
                // Counted with its ticket when that needs you too.
                !self
                    .review_ticket(&session.record)
                    .and_then(|ticket| self.session_by_id(&ticket.session_id, cx))
                    .is_some_and(|ticket| needs_you(ticket.read(cx)))
            })
            .count()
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
        if !crate::notifications::preference(cx).wants(alert) {
            return;
        }
        if self.being_watched(session, window) {
            return;
        }
        let s = session.read(cx);
        if s.read_only() {
            return;
        }
        let items = s.record.items.peek();
        let (title, body) =
            crate::notifications::message(alert, &s.record.title, &*items, s.error());
        crate::notifications::show(s.id(), title, body, cx);
    }

    /// The desktop notification an agent asked for, unless notifications are
    /// off or the session is in view in the focused window.
    fn push_notification(
        &self,
        session: &Entity<Session>,
        message: &str,
        window: &Window,
        cx: &App,
    ) {
        if !crate::notifications::preference(cx).enabled {
            return;
        }
        if self.being_watched(session, window) {
            return;
        }
        let s = session.read(cx);
        if s.read_only() {
            return;
        }
        crate::notifications::show(s.id(), s.record.title.clone(), message.to_string(), cx);
    }

    /// Whether the user sees `session`'s conversation: it is in view and the
    /// window has focus.
    fn being_watched(&self, session: &Entity<Session>, window: &Window) -> bool {
        self.active.as_ref() == Some(session)
            && self.settings.ui.active_board.is_none()
            && self.remote_view.is_none()
            && window.is_window_active()
    }

    /// Opens the conversation a clicked desktop notification is about.
    pub fn open_notified(&mut self, session_id: &str, window: &mut Window, cx: &mut Context<Self>) {
        // Wayland may only mark the window as wanting attention.
        window.activate_window();
        // An open dialog stays: closing it could lose what was typed there.
        if let Some(session) = self.session_by_id(session_id, cx) {
            self.activate(session, window, cx);
        }
    }

    pub fn toggle_sidebar(&mut self, cx: &mut Context<Self>) {
        self.settings.ui.sidebar_collapsed = !self.settings.ui.sidebar_collapsed;
        self.save_settings();
        cx.notify();
    }

    /// Saves the preferences and where the window was left, each on its
    /// own: an unreadable `settings.json`, never saved over, doesn't keep
    /// the window's state from being saved.
    fn save_settings(&self) {
        if let Err(err) = store::save_settings(&self.settings) {
            tracing::warn!("{err:#}");
        }
        if let Err(err) = store::save_ui_state(&self.settings.ui) {
            tracing::warn!("{err:#}");
        }
    }

    /// Dev-only: with `GIRARD_DEV_UPSTREAM` set, auto-sends `GIRARD_DEV_PROMPT`
    /// to the active session once, for scripted UI checks.
    fn send_dev_prompt(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if std::env::var_os("GIRARD_DEV_UPSTREAM").is_none()
            || self.hub.read(cx).connected_count() == 0
        {
            return;
        }
        let Some(prompt) = std::env::var("GIRARD_DEV_PROMPT")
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
        self.open_settings_dialog(window, cx);
    }

    /// Opens Settings on the Marketplace's skills, for a skill update's
    /// notification.
    pub fn open_marketplace_skills(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        window.activate_window();
        let view = self.open_settings_dialog(window, cx);
        view.update(cx, |view, cx| view.open_marketplace_skills(window, cx));
    }

    fn open_settings_dialog(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<SettingsDialog> {
        let workspace = cx.entity().downgrade();
        let view = cx.new(|cx| {
            SettingsDialog::new(self.hub.clone(), self.mcp.clone(), window, cx)
                .with_workspace(workspace)
        });
        let shown = view.clone();
        window.open_movable_dialog(cx, "Settings", move |dialog, _, _| {
            dialog
                .w(crate::design::layout_px(crate::settings_dialog::WIDTH))
                .fit_child(shown.clone())
        });
        view
    }
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::perf::count(crate::perf::Counter::WorkspaceRender);
        static FIRST_RENDER: std::sync::Once = std::sync::Once::new();
        FIRST_RENDER.call_once(|| crate::perf::mark("first_render"));
        self.follow_shown_session(cx);
        self.see_active(window, cx);
        self.sync_composer_draft(window, cx);
        self.sync_composer_placeholder(window, cx);
        self.drop_abandoned_panel_drag(cx);
        self.drop_abandoned_side_chat_drag(cx);
        // Only what the workspace notifies for changes these; redraws for
        // streaming and spinners reuse them.
        if self.delete_reasons_revision != Some(self.revision) {
            self.refresh_ticket_delete_reasons(cx);
            self.delete_reasons_revision = Some(self.revision);
        }
        let sidebar_width = self.slot_sidebar();
        let theme = cx.theme().clone();
        // The background leaves holes where web pages show through from
        // under the window.
        // A click or key anywhere in the window ends computer use first.
        let root = crate::computer_use::indicator::guard(
            div()
                .size_full()
                .relative()
                .text_color(theme.foreground)
                .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                    if this.jump_key(event, window, cx) {
                        cx.stop_propagation();
                    }
                }))
                .child(gpui_web::HoleBackground::new(theme.background)),
        );
        // A chat on a local model waits for Ollama: look for it until it runs.
        let wants_ollama = self.active.as_ref().is_some_and(|s| {
            s.read(cx).record.setup.provider == providers::OLLAMA_ID
                && !self.hub.read(cx).provider_connected(providers::OLLAMA_ID)
        });
        self.hub
            .update(cx, |hub, cx| hub.want_ollama(wants_ollama, cx));
        let banner = self.banner(cx).map(|(text, danger, section)| {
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
                        .on_click(cx.listener(move |this, _, window, cx| {
                            if let Some(section) = section {
                                crate::settings_dialog::nav::open_at(section, cx);
                            }
                            this.open_settings(window, cx)
                        })),
                )
        });
        root.child(
            v_flex().size_full().children(banner).child(
                h_flex()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .on_drag_move(cx.listener(
                        |this, event: &DragMoveEvent<sidebar::SidebarResize>, window, cx| {
                            let pointer = event.event.position.x - event.bounds.left();
                            let y = event.event.position.y - event.bounds.top();
                            this.resize_sidebar(
                                design::units(pointer),
                                design::units(y),
                                window,
                                cx,
                            )
                        },
                    ))
                    .on_drop(cx.listener(|this, _: &sidebar::SidebarResize, _, cx| {
                        this.finish_sidebar_drag(cx)
                    }))
                    .on_drag_move(cx.listener(
                        |this, event: &DragMoveEvent<canvas_panel::CanvasResize>, window, cx| {
                            let width = event.bounds.right() - event.event.position.x;
                            let row = event.bounds.size.width;
                            let y = event.event.position.y - event.bounds.top();
                            this.resize_canvas(
                                design::units(width),
                                design::units(row),
                                design::units(y),
                                window,
                                cx,
                            )
                        },
                    ))
                    .on_drop(cx.listener(|this, _: &canvas_panel::CanvasResize, _, cx| {
                        this.finish_canvas_drag(cx)
                    }))
                    .child(
                        self.sidebar.clone().cached(
                            StyleRefinement::default()
                                .w(px(sidebar_width))
                                .h_full()
                                .flex_shrink_0(),
                        ),
                    )
                    .child(self.render_main_with_side_chat(window, cx))
                    .children(self.render_canvas(window, cx))
                    .child(self.sidebar_resize_handle(cx))
                    .children(self.panel_drag.as_ref().map(|drag| drag.overlay(cx)))
                    .children(self.zoom_pill(cx)),
            ),
        )
    }
}

impl Workspace {
    /// Forgets an edge drag that ended without landing on the row, undoing
    /// the hold at the minimum width if it would have collapsed the panel.
    fn drop_abandoned_panel_drag(&mut self, cx: &App) {
        if cx.has_active_drag() {
            return;
        }
        if let Some(drag) = self.panel_drag.take()
            && drag.pending
        {
            match drag.edge {
                resize_band::DraggedEdge::Sidebar => {
                    self.settings.ui.sidebar_width = drag.width_before;
                }
                resize_band::DraggedEdge::Canvas => {
                    self.settings.ui.canvas_width = drag.width_before;
                }
            }
        }
    }

    /// The open session with id `id`.
    pub(crate) fn session_by_id(&self, id: &str, cx: &App) -> Option<Entity<Session>> {
        self.sessions
            .iter()
            .find(|s| s.read(cx).id() == id)
            .cloned()
    }

    /// What keeps the active session from running, if anything; and whether
    /// it's an error rather than setup to do.
    /// What the band above the workspace says: the text, whether it is an
    /// error, and the settings section its button opens.
    fn banner(&self, cx: &App) -> Option<(String, bool, Option<crate::settings_dialog::Section>)> {
        let hub = self.hub.read(cx);
        // A chat on a local model whose Ollama is missing or stopped.
        if let Some(session) = &self.active
            && session.read(cx).record.setup.provider == providers::OLLAMA_ID
            && let crate::provider_hub::ProviderStatus::Unavailable(unavailable) =
                hub.status(providers::OLLAMA_ID)
        {
            let what = match unavailable.status {
                providers::ollama::OllamaStatus::NotRunning { installed: false } => {
                    "Ollama isn't installed, so this chat's local model can't run.".to_string()
                }
                providers::ollama::OllamaStatus::NotRunning { installed: true } => {
                    "Ollama isn't running, so this chat can't start. Start Ollama and send again."
                        .to_string()
                }
                _ => unavailable.message,
            };
            return Some((what, true, Some(crate::settings_dialog::Section::Providers)));
        }
        if let Some(err) = hub.gateway_error() {
            return Some((
                format!("The local model gateway failed to start: {err}"),
                true,
                None,
            ));
        }
        if hub.checking() && hub.connected_count() == 0 {
            return None;
        }
        if hub.connected_count() == 0 {
            return Some((
                "Connect a provider (Claude, ChatGPT, GitHub Copilot, Ollama or an OpenAI-compatible endpoint) to start.".into(),
                false,
                None,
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
                None,
            ));
        }
        None
    }
}

mod analytics_dialog;
mod analytics_speed;
pub(crate) mod analytics_tab;
mod archiving;
mod attachments;
mod automations;
mod canvas_panel;
mod chat_search;
mod checkout_menu;
pub(crate) mod disk_tab;
pub(crate) use chat_search::register_find_actions;
mod command_palette;
mod composer;
mod drafts;
mod flags;
#[cfg(all(test, target_os = "linux"))]
mod harness_live;
mod home_setup;
mod home_view;
mod launch_dev;
#[cfg(all(test, target_os = "linux"))]
mod local_models_ui_tests;
pub(crate) mod main_header;
#[cfg(all(test, target_os = "linux"))]
mod main_header_tests;
mod main_view;
use main_view::MainPane;
#[cfg(all(test, target_os = "linux"))]
mod perf_bench;
mod power;
mod processes;
mod project_settings;
mod projects;
pub(crate) mod resize_band;
mod selection;
mod sidebar;
#[cfg(test)]
mod sidebar_ui_tests;
mod skills_sync;
mod subagent_chips;
#[cfg(test)]
pub(crate) mod test_support;
#[cfg(all(test, target_os = "linux"))]
mod ui_tests;

mod initialization;
mod issue_sync;

mod usage;

mod completion;

mod pickers;

#[cfg(test)]
mod allowed_rules_tests;
mod ask_user;
#[cfg(test)]
mod computer_use_tests;
mod keys;
mod mentions;
mod peer_browser;
mod peer_computer;
mod peer_graph;
mod peer_mcp;
mod peer_tickets;
mod peers;
mod provider_sign_in;
#[cfg(test)]
mod qol_tests;
mod quick_ticket;
mod quit;
mod recovery;
mod remote_actions;
mod remote_board;
mod remote_changes;
#[cfg(test)]
mod remote_client_tests;
mod remote_files;
mod remote_peer;
mod remote_projects;
mod remote_push;
#[cfg(test)]
mod remote_tests;
#[cfg(all(test, target_os = "linux"))]
mod responsive_tests;
mod side_chat_chip;
mod side_chat_sheet;
pub(crate) mod side_chats;
mod unseen;
mod wakeups;
mod zoom;

#[cfg(test)]
mod path_tests {
    use std::path::Path;

    #[test]
    fn home_is_abbreviated_to_a_tilde() {
        let home = Some(Path::new("/home/me"));
        let sep = std::path::MAIN_SEPARATOR;
        assert_eq!(super::abbreviate_home(Path::new("/home/me"), home), "~");
        assert_eq!(
            super::abbreviate_home(Path::new("/home/me/code/girard"), home),
            format!("~{sep}code/girard")
        );
        assert_eq!(
            super::abbreviate_home(Path::new("/home/meg"), home),
            "/home/meg"
        );
        assert_eq!(super::abbreviate_home(Path::new("/srv/x"), None), "/srv/x");
    }

    #[test]
    fn displays_paths_in_the_home_folder_with_a_tilde() {
        let sep = std::path::MAIN_SEPARATOR;
        let inside = dirs::home_dir().unwrap().join(".local/bin/claude");
        assert_eq!(
            super::display_path(&inside),
            format!("~{sep}.local/bin/claude")
        );
        assert_eq!(
            super::display_path(Path::new("/usr/bin/codex")),
            "/usr/bin/codex"
        );
    }
}
