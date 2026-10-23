//! The command palette (Cmd/Ctrl+K): jumps to sessions, tickets and projects
//! and runs actions, found by a fuzzy search.

use gpui_kit::component::command::{Command, CommandGroup, CommandItem, CommandState};
use gpui_kit::component::kbd::Kbd;

use super::*;
use crate::canvas::CanvasTool;
use crate::palette::{self, Entry, PaletteAction, Section, Target};
use crate::{
    FIND_KEY, FOCUS_COMPOSER_KEY, NEW_TICKET_KEY, OPEN_KANBAN_KEY, OPEN_SETTINGS_KEY,
    TOGGLE_CANVAS_KEY, TOGGLE_SIDEBAR_KEY,
};

/// The search field over the palette's entries, shown in a dialog.
pub(super) struct PaletteView {
    state: Entity<CommandState>,
    entries: Rc<Vec<Entry>>,
    recent: Vec<String>,
    sections: Rc<Vec<Section>>,
    workspace: WeakEntity<Workspace>,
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
        Target::Action(action) => match action {
            PaletteAction::OpenSettings => Icon::new(IconName::Settings),
            PaletteAction::NewTicket { .. } => Icon::new(Lucide::Plus),
            PaletteAction::NewAssistant => Icon::new(Lucide::Bot),
            PaletteAction::NewAutomation => Icon::new(Lucide::CalendarClock),
            PaletteAction::RunAutomation { .. } => Icon::new(Lucide::Play),
            PaletteAction::OpenCanvasTool(tool) => tool.icon(),
            PaletteAction::OpenKanban => Icon::new(Lucide::Columns3),
            PaletteAction::ToggleSidebar => Icon::new(IconName::PanelLeftOpen),
            PaletteAction::ToggleCanvas => Icon::new(IconName::PanelRightOpen),
            PaletteAction::FindInConversation => Icon::new(Lucide::Search),
            PaletteAction::FocusComposer => Icon::new(Lucide::Pencil),
            PaletteAction::AddProjectFromFolder => Icon::new(Lucide::FolderPlus),
            PaletteAction::CloneFromGitHub => Icon::new(IconName::Github),
        },
    }
}

/// An entry's row: icon, title, detail and shortcut.
fn entry_row(entry: &Entry, cx: &App) -> AnyElement {
    let muted = cx.theme().muted_foreground;
    h_flex()
        .flex_1()
        .min_w_0()
        .gap_2()
        .items_center()
        .child(target_icon(&entry.target).size_4().text_color(muted))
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
        .children(
            entry
                .keys
                .first()
                .and_then(|key| Keystroke::parse(key).ok())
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
            .placeholder("Search sessions, tickets, projects and actions…")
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

    fn palette_entries(&self, cx: &App) -> Vec<Entry> {
        let action = |action: PaletteAction, title: &str| {
            Entry::new(Target::Action(action), title, String::new())
        };
        let project_name = |id: &str| self.project(id).map(|p| p.name.clone()).unwrap_or_default();
        let mut projects: Vec<&ProjectRecord> = self.projects.iter().collect();
        projects.sort_by_cached_key(|p| p.name.to_lowercase());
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
        entries.push(action(PaletteAction::NewAssistant, "New assistant"));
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
        ] {
            // A terminal opens in the home folder outside any scope.
            if scoped || tool == CanvasTool::Terminal {
                entries.push(action(PaletteAction::OpenCanvasTool(tool), title));
            }
        }
        if in_session && current.is_some() {
            entries.push(action(PaletteAction::OpenKanban, "Open Kanban").keys(&[OPEN_KANBAN_KEY]));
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
            let detail = if s.record.assistant_id.is_some() {
                "Assistant".to_string()
            } else if s.record.automation_id.is_some() {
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
            entries.push(Entry::new(
                Target::Session(s.id().to_string()),
                self.session_title(s, cx),
                detail,
            ));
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
            entries.push(Entry::new(
                Target::Ticket(ticket.id.clone()),
                ticket.title.clone(),
                detail,
            ));
        }
        for project in projects {
            entries.push(Entry::new(
                Target::Project(project.id.clone()),
                project.name.clone(),
                display_path(&project.path),
            ));
        }
        entries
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
            Target::Project(id) => self.open_board(&id, cx),
            Target::Action(action) => match action {
                PaletteAction::OpenSettings => self.open_settings(window, cx),
                PaletteAction::NewTicket { project } => {
                    if self.project(&project).is_some() {
                        self.edit_ticket(&project, None, window, cx);
                    }
                }
                PaletteAction::NewAssistant => self.open_assistant_picker(window, cx),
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
                PaletteAction::ToggleSidebar => self.toggle_sidebar(cx),
                PaletteAction::ToggleCanvas => self.toggle_canvas(cx),
                PaletteAction::FindInConversation => self.open_chat_search(window, cx),
                PaletteAction::FocusComposer => self.focus_composer(window, cx),
                PaletteAction::AddProjectFromFolder => self.new_project_from_folder(window, cx),
                PaletteAction::CloneFromGitHub => self.open_clone_dialog(window, cx),
            },
        }
    }
}
