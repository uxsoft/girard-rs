//! The command palette (Cmd/Ctrl+K): jumps to sessions, tickets and projects
//! and runs actions, found by a fuzzy search.

use gpui_kit::component::command::{Command, CommandGroup, CommandItem, CommandState};
use gpui_kit::component::kbd::Kbd;

use super::*;
use crate::canvas::CanvasTool;
use crate::palette::{self, Entry, PaletteAction, Section, Target};
use crate::session::Status;
use crate::{
    CODE_REVIEW_KEY, FIND_KEY, FOCUS_COMPOSER_KEY, MOVE_TICKET_KEY, NEW_TICKET_KEY,
    OPEN_ALL_BOARDS_KEY, OPEN_HOME_KEY, OPEN_KANBAN_KEY, OPEN_SETTINGS_KEY, TOGGLE_CANVAS_KEY,
    TOGGLE_SIDEBAR_KEY,
};

/// The search field over the palette's entries, shown in a dialog.
pub(super) struct PaletteView {
    state: Entity<CommandState>,
    entries: Rc<Vec<Entry>>,
    recent: Vec<String>,
    sections: Rc<Vec<Section>>,
    workspace: WeakEntity<Workspace>,
    /// Keeps the listed rows' statuses live while the palette is open.
    _ticker: Task<()>,
}

impl PaletteView {
    fn new(
        entries: Vec<Entry>,
        recent: Vec<String>,
        workspace: WeakEntity<Workspace>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let sections = palette::rank(&entries, "", &recent);
        Self {
            state: cx.new(|cx| CommandState::new(window, cx)),
            entries: Rc::new(entries),
            recent,
            sections: Rc::new(sections),
            workspace,
            _ticker: cx.spawn(async move |view, cx| {
                loop {
                    cx.background_executor().timer(design::SPINNER_STEP).await;
                    if view
                        .update(cx, |view, cx| view.refresh_statuses(cx))
                        .is_err()
                    {
                        break;
                    }
                }
            }),
        }
    }

    /// How many sessions wait for you behind the entry with `key`.
    #[cfg(test)]
    pub(super) fn waiting_for(&self, key: &str) -> Option<usize> {
        self.entries
            .iter()
            .find(|entry| entry.target.key() == key)
            .map(|entry| entry.waiting)
    }

    /// Brings the listed rows up to date with their sessions, and redraws while
    /// that changed something or a spinner has to turn.
    fn refresh_statuses(&mut self, cx: &mut Context<Self>) {
        let Some(workspace) = self.workspace.upgrade() else {
            return;
        };
        let listed: Vec<usize> = self
            .sections
            .iter()
            .flat_map(|section| section.entries.iter().copied())
            .collect();
        let mut changed = false;
        let mut spinning = false;
        for ix in listed {
            let status = workspace
                .read(cx)
                .palette_status(&self.entries[ix].target, cx);
            spinning |= status.0 == Status::Working;
            if (self.entries[ix].status, self.entries[ix].waiting) != status {
                let entry = &mut Rc::make_mut(&mut self.entries)[ix];
                (entry.status, entry.waiting) = status;
                changed = true;
            }
        }
        if changed || spinning {
            cx.notify();
        }
    }

    fn set_query(&mut self, query: &str, cx: &mut Context<Self>) {
        self.sections = Rc::new(palette::rank(&self.entries, query, &self.recent));
        cx.notify();
    }
}

fn target_icon(target: &Target) -> Icon {
    match target {
        Target::Session(_) => Icon::new(Lucide::CircleDot),
        Target::Ticket(_) => Icon::new(Lucide::ListTodo),
        Target::Project(_) => Icon::new(Lucide::Folder),
        Target::Automations => Icon::new(Lucide::CalendarClock),
        Target::Home => Icon::new(Lucide::LayoutDashboard),
        Target::AllBoards => Icon::new(Lucide::Kanban),
        Target::Action(action) => match action {
            PaletteAction::OpenSettings => Icon::new(IconName::Settings),
            PaletteAction::NewTicket { .. } => Icon::new(Lucide::Plus),
            PaletteAction::NewAutomation => Icon::new(Lucide::CalendarClock),
            PaletteAction::RunAutomation { .. } => Icon::new(Lucide::Play),
            PaletteAction::OpenCanvasTool(tool) => tool.icon(),
            PaletteAction::OpenKanban => Icon::new(Lucide::Columns3),
            PaletteAction::MoveTicketToNextStage => Icon::new(Lucide::ArrowRight),
            PaletteAction::ToggleCodeReview => Icon::new(Lucide::ListChecks),
            PaletteAction::ToggleSidebar => Icon::new(IconName::PanelLeftOpen),
            PaletteAction::ToggleCanvas => Icon::new(IconName::PanelRightOpen),
            PaletteAction::FindInConversation => Icon::new(Lucide::Search),
            PaletteAction::FocusComposer => Icon::new(Lucide::Pencil),
            PaletteAction::AddProjectFromFolder => Icon::new(Lucide::FolderPlus),
            PaletteAction::CloneFromGitHub => Icon::new(IconName::Github),
            PaletteAction::NewProjectFromIdea => Icon::new(Lucide::Lightbulb),
        },
    }
}

/// An entry's row: its picture, or what its session is up to, then title,
/// detail, how a project is doing and shortcut.
fn entry_row(entry: &Entry, cx: &App) -> AnyElement {
    let muted = cx.theme().muted_foreground;
    let in_panel = matches!(
        entry.target,
        Target::Project(_) | Target::Home | Target::AllBoards | Target::Automations
    );
    let leading = match &entry.target {
        Target::Project(_) => sidebar::project_picture(
            entry.icon.clone(),
            &entry.title,
            design::ROW_ICON,
            px(4.),
            cx,
        ),
        _ if entry.status != Status::Idle && !in_panel => div()
            .w(px(design::ROW_ICON))
            .flex_shrink_0()
            .flex()
            .justify_center()
            .child(sidebar::status_mark(entry.status, cx))
            .into_any_element(),
        target => target_icon(target)
            .size_4()
            .text_color(muted)
            .into_any_element(),
    };
    let doing = in_panel.then(|| {
        h_flex()
            .flex_shrink_0()
            .gap_1p5()
            .items_center()
            .when(entry.status != Status::Idle, |d| {
                d.child(sidebar::status_mark(entry.status, cx))
            })
            .when(entry.waiting > 0, |d| {
                d.child(sidebar::review_badge(
                    format!("{} Review", entry.waiting),
                    cx,
                ))
            })
            .when(entry.current, |d| {
                d.child(div().text_xs().text_color(muted).child("Current"))
            })
    });
    h_flex()
        .flex_1()
        .min_w_0()
        .gap_2()
        .items_center()
        .child(leading)
        .child(
            div()
                .flex_shrink(1.)
                .min_w_0()
                .truncate()
                .child(entry.title.clone()),
        )
        .when(!entry.detail.is_empty(), |row| {
            row.child(
                div()
                    .flex_shrink(1.)
                    .min_w_0()
                    .truncate()
                    .text_xs()
                    .text_color(muted)
                    .child(entry.detail.clone()),
            )
        })
        .child(div().flex_1())
        .children(doing)
        .children(
            entry
                .keys
                .first()
                .and_then(|key| crate::keystroke(key, cx.platform_info().os).ok())
                .map(|stroke| Kbd::new(stroke).outline()),
        )
        .into_any_element()
}

impl Render for PaletteView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let view = cx.entity().downgrade();
        let (entries, sections, workspace) = (
            self.entries.clone(),
            self.sections.clone(),
            self.workspace.clone(),
        );
        let mut command = Command::new(&self.state)
            .filterable(false)
            .bordered(false)
            .max_h(px(420.))
            .placeholder("Switch project, search sessions and actions…")
            .empty(|_, _, cx| {
                div()
                    .py_6()
                    .w_full()
                    .text_center()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child("No matches")
            })
            .on_query(move |query, _, cx| {
                view.update(cx, |view, cx| view.set_query(query, cx)).ok();
            })
            .on_confirm(move |ix, window, cx| {
                let Some(target) = sections
                    .get(ix.section)
                    .and_then(|s| s.entries.get(ix.row))
                    .map(|&entry| entries[entry].target.clone())
                else {
                    return;
                };
                window.close_dialog(cx);
                workspace
                    .update(cx, |w, cx| w.run_palette_target(target, window, cx))
                    .ok();
            });
        for section in self.sections.iter() {
            let items = section.entries.iter().map(|&ix| {
                let entry = self.entries[ix].clone();
                CommandItem::new()
                    .label(entry.title.clone())
                    .child(move |_, cx| entry_row(&entry, cx))
            });
            command = command.group(CommandGroup::new().label(section.heading).items(items));
        }
        div().w_full().child(command)
    }
}

impl Workspace {
    /// Opens the command palette, or closes it while open. Does nothing over
    /// another dialog.
    pub(crate) fn toggle_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.palette.as_ref().is_some_and(|p| p.upgrade().is_some()) {
            window.close_dialog(cx);
            return;
        }
        if window.has_active_dialog(cx) {
            return;
        }
        let (entries, recent) = (
            self.palette_entries(cx),
            self.settings.recent_targets.clone(),
        );
        let workspace = cx.entity().downgrade();
        let view = cx.new(|cx| PaletteView::new(entries, recent, workspace, window, cx));
        // Only the dialog holds the view: it lives while the palette is open.
        self.palette = Some(view.downgrade());
        let state = view.read(cx).state.clone();
        window.open_dialog(cx, move |dialog, _, _| {
            dialog
                .w(crate::design::layout_px(600.))
                .margin_top(px(80.))
                .close_button(false)
                .p_1()
                .child(view.clone())
        });
        state.update(cx, |state, cx| state.focus(window, cx));
    }

    /// The project the palette's "New ticket" goes to: that of the board or
    /// conversation on screen.
    fn palette_project(&self, cx: &App) -> Option<&ProjectRecord> {
        let id = match &self.settings.active_board {
            Some(board) => Some(board.clone()),
            None => self
                .active
                .as_ref()
                .and_then(|s| s.read(cx).record.project_id.clone()),
        }?;
        self.project(&id)
    }

    /// The target `session_id` stands for: its ticket, if it has one.
    pub(super) fn session_target(&self, session_id: &str) -> Target {
        match self
            .workflow
            .tickets
            .iter()
            .find(|t| t.session_id == session_id)
        {
            Some(ticket) => Target::Ticket(ticket.id.clone()),
            None => Target::Session(session_id.to_string()),
        }
    }

    pub(super) fn remember_target(&mut self, target: Target) {
        palette::remember(&mut self.settings.recent_targets, target.key());
    }

    pub(super) fn palette_entries(&self, cx: &App) -> Vec<Entry> {
        let action = |action: PaletteAction, title: &str| {
            Entry::new(Target::Action(action), title, String::new())
        };
        let project_name = |id: &str| self.project(id).map(|p| p.name.clone()).unwrap_or_default();
        let mut projects: Vec<&ProjectRecord> = self.projects.iter().collect();
        projects.sort_by_cached_key(|p| p.name.to_lowercase());
        let open = self.open_project(cx);
        let automation_open = self.automation_open(cx);
        let current = self.palette_project(cx).map(|p| p.id.clone());
        let in_session = self.active.is_some() && self.settings.active_board.is_none();

        let mut entries =
            vec![action(PaletteAction::OpenSettings, "Open settings").keys(&[OPEN_SETTINGS_KEY])];
        if let Some(project) = &current {
            let entry = Entry::new(
                Target::Action(PaletteAction::NewTicket {
                    project: project.clone(),
                }),
                "New ticket",
                project_name(project),
            );
            entries.push(if self.settings.active_board.is_some() {
                entry.keys(&[NEW_TICKET_KEY])
            } else {
                entry
            });
        }
        for project in projects.iter().filter(|p| Some(&p.id) != current.as_ref()) {
            entries.push(action(
                PaletteAction::NewTicket {
                    project: project.id.clone(),
                },
                &format!("New ticket in {}", project.name),
            ));
        }
        entries.push(action(PaletteAction::NewAutomation, "New automation"));
        let mut automations: Vec<_> = self.automations.read(cx).all().to_vec();
        automations.sort_by_cached_key(|a| a.name.to_lowercase());
        for automation in &automations {
            entries.push(Entry::new(
                Target::Action(PaletteAction::RunAutomation {
                    id: automation.id.clone(),
                }),
                format!("Run {} now", automation.name),
                "Automation",
            ));
        }
        let scoped = self.canvas_scope(cx).is_some();
        for (tool, title) in [
            (CanvasTool::Terminal, "Open terminal"),
            (CanvasTool::Browser, "Open browser"),
            (CanvasTool::Files, "Open files"),
            (CanvasTool::Diff, "Open diff"),
            (CanvasTool::Processes, "Open processes"),
        ] {
            // A terminal opens in the home folder outside any scope.
            if scoped || tool == CanvasTool::Terminal {
                entries.push(action(PaletteAction::OpenCanvasTool(tool), title));
            }
        }
        if in_session && current.is_some() {
            entries.push(action(PaletteAction::OpenKanban, "Open Kanban").keys(&[OPEN_KANBAN_KEY]));
        }
        // Only a move that can run now: the strip says why one can't.
        if let Some((_, next, None)) = self.active_ticket_move(cx) {
            entries.push(
                action(
                    PaletteAction::MoveTicketToNextStage,
                    &format!("Move ticket to {}", next.label()),
                )
                .keys(&[MOVE_TICKET_KEY]),
            );
        }
        if let Some(side) = self.other_side(cx) {
            entries.push(
                action(PaletteAction::ToggleCodeReview, side.action()).keys(&[CODE_REVIEW_KEY]),
            );
        }
        entries.push(
            action(
                PaletteAction::ToggleSidebar,
                "Collapse or expand the sidebar",
            )
            .keys(&[TOGGLE_SIDEBAR_KEY]),
        );
        entries.push(
            action(PaletteAction::ToggleCanvas, "Show or hide the canvas")
                .keys(&[TOGGLE_CANVAS_KEY]),
        );
        if in_session {
            entries.push(
                action(PaletteAction::FindInConversation, "Search the conversation")
                    .keys(&[FIND_KEY]),
            );
            entries.push(
                action(PaletteAction::FocusComposer, "Focus the message box")
                    .keys(&[FOCUS_COMPOSER_KEY]),
            );
        }
        entries.push(action(
            PaletteAction::AddProjectFromFolder,
            "Add project from folder…",
        ));
        entries.push(action(PaletteAction::CloneFromGitHub, "Clone from GitHub…"));
        entries.push(action(PaletteAction::NewProjectFromIdea, "New project…"));

        // Sessions of tickets are listed as their ticket.
        let ticket_sessions: HashSet<&str> = self
            .workflow
            .tickets
            .iter()
            .map(|t| t.session_id.as_str())
            .collect();
        for session in &self.sessions {
            let s = session.read(cx);
            if ticket_sessions.contains(s.id()) {
                continue;
            }
            let project = s.record.project_id.as_deref().map(project_name);
            let detail = if s.record.automation_id.is_some() {
                "Automation".to_string()
            } else if s.record.skills_sync {
                "Skills sync".to_string()
            } else if s.record.project_orchestrator {
                match &project {
                    Some(name) => format!("Orchestrator · {name}"),
                    None => "Orchestrator".to_string(),
                }
            } else {
                project.unwrap_or_default()
            };
            let status = s.status();
            entries.push(
                Entry::new(
                    Target::Session(s.id().to_string()),
                    s.record.title.clone(),
                    detail,
                )
                .status(status, 0),
            );
        }
        for ticket in self.workflow.tickets.iter().filter(|t| !t.deletion_pending) {
            let mut detail = format!(
                "{} · {}",
                project_name(&ticket.project_id),
                ticket.stage.label()
            );
            if ticket.remote {
                detail.push_str(" · remote");
            }
            let status = self
                .session_by_id(&ticket.session_id, cx)
                .map_or(Status::Idle, |s| s.read(cx).status());
            entries.push(
                Entry::new(
                    Target::Ticket(ticket.id.clone()),
                    ticket.title.clone(),
                    detail,
                )
                .status(status, 0),
            );
        }

        // Where switching goes first: the projects last in view, so the one
        // before this is a keystroke away; what's shown already comes last.
        let recency = |key: &str| {
            self.settings
                .recent_targets
                .iter()
                .position(|k| k == key)
                .unwrap_or(usize::MAX)
        };
        projects.sort_by_key(|p| recency(&Target::Project(p.id.clone()).key()));
        let mut places: Vec<Entry> = projects
            .into_iter()
            .map(|project| {
                let summary = self.project_summary(&project.id, cx);
                let mut entry = Entry::new(
                    Target::Project(project.id.clone()),
                    project.name.clone(),
                    display_path(&project.path),
                )
                .status(summary.status, summary.waiting);
                entry.icon = self.project_icon(&project.id);
                entry.current = !automation_open && open.as_deref() == Some(project.id.as_str());
                entry
            })
            .collect();
        let summary = self.automations_summary(cx);
        let mut automations = Entry::new(Target::Automations, "Automations", "All projects")
            .status(summary.status, summary.waiting);
        automations.current = automation_open;
        places.push(automations);
        let mut home = Entry::new(Target::Home, "Home", "Calendar, what needs you, to-do")
            .keys(&[OPEN_HOME_KEY]);
        home.current = self.home_shown();
        places.push(home);
        let mut all_boards = Entry::new(Target::AllBoards, "All Boards", "Every project's Kanban")
            .keys(&[OPEN_ALL_BOARDS_KEY]);
        all_boards.current = self.all_boards_shown();
        places.push(all_boards);
        places.sort_by_key(|entry| entry.current);
        entries.extend(places);
        entries
    }

    /// What's behind `target` is up to, and how many of its sessions wait for
    /// you where it stands for several.
    fn palette_status(&self, target: &Target, cx: &App) -> (Status, usize) {
        let of_session = |id: &str| {
            let status = self
                .session_by_id(id, cx)
                .map_or(Status::Idle, |s| s.read(cx).status());
            (status, 0)
        };
        let of_summary = |summary: sidebar::Summary| (summary.status, summary.waiting);
        match target {
            Target::Session(id) => of_session(id),
            Target::Ticket(id) => self
                .workflow
                .tickets
                .iter()
                .find(|ticket| ticket.id == *id)
                .map_or((Status::Idle, 0), |ticket| of_session(&ticket.session_id)),
            Target::Project(id) => of_summary(self.project_summary(id, cx)),
            Target::Automations => of_summary(self.automations_summary(cx)),
            Target::Home | Target::AllBoards | Target::Action(_) => (Status::Idle, 0),
        }
    }

    /// Goes to or runs `target`, chosen in the palette.
    pub(super) fn run_palette_target(
        &mut self,
        target: Target,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.remember_target(target.clone());
        self.save_settings();
        match target {
            Target::Session(id) => {
                if let Some(session) = self.session_by_id(&id, cx) {
                    self.activate(session, window, cx);
                }
            }
            Target::Ticket(id) => self.open_ticket(&id, window, cx),
            Target::Project(id) => self.go_to_project(&id, window, cx),
            Target::Automations => self.show_automations(window, cx),
            Target::Home => self.open_home(cx),
            Target::AllBoards => self.open_all_boards(cx),
            Target::Action(action) => match action {
                PaletteAction::OpenSettings => self.open_settings(window, cx),
                PaletteAction::NewTicket { project } => {
                    if self.project(&project).is_some() {
                        self.edit_ticket(&project, None, window, cx);
                    }
                }
                PaletteAction::NewAutomation => self.open_automation_dialog(None, window, cx),
                PaletteAction::RunAutomation { id } => self.run_automation_now(&id, window, cx),
                PaletteAction::OpenCanvasTool(tool) => {
                    if !self.settings.canvas_open {
                        self.settings.canvas_open = true;
                        self.save_settings();
                    }
                    self.add_canvas_tab(tool, window, cx);
                    cx.notify();
                }
                PaletteAction::OpenKanban => self.open_active_kanban(window, cx),
                PaletteAction::MoveTicketToNextStage => {
                    self.move_active_ticket_to_next_stage(window, cx)
                }
                PaletteAction::ToggleCodeReview => self.toggle_code_review(window, cx),
                PaletteAction::ToggleSidebar => self.toggle_sidebar(cx),
                PaletteAction::ToggleCanvas => self.toggle_canvas(cx),
                PaletteAction::FindInConversation => self.open_chat_search(window, cx),
                PaletteAction::FocusComposer => self.focus_composer(window, cx),
                PaletteAction::AddProjectFromFolder => self.new_project_from_folder(window, cx),
                PaletteAction::CloneFromGitHub => self.open_clone_dialog(window, cx),
                PaletteAction::NewProjectFromIdea => self.open_new_project_dialog(window, cx),
            },
        }
    }
}
