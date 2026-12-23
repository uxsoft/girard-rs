//! The command palette (Cmd/Ctrl+K): jumps to sessions, tickets and projects
//! and runs actions, found by a fuzzy search.

use crate::design::px;
use gpui_kit::component::IndexPath;
use gpui_kit::component::button::Button;
use gpui_kit::component::command::{Command, CommandGroup, CommandItem, CommandState};
use gpui_kit::component::input::Backspace;
use gpui_kit::component::kbd::Kbd;

use super::*;
use crate::canvas::CanvasTool;
use crate::file_index::{FileIndexes, Hits};
use crate::palette::{self, Entry, PaletteAction, Section, Target};
use crate::session::Status;
use crate::{
    CODE_REVIEW_KEY, FIND_KEY, FOCUS_COMPOSER_KEY, MOVE_TICKET_KEY, NEW_TICKET_KEY,
    OPEN_ALL_BOARDS_KEY, OPEN_HOME_KEY, OPEN_KANBAN_KEY, OPEN_SETTINGS_KEY, TOGGLE_CANVAS_KEY,
    TOGGLE_SIDEBAR_KEY,
};

/// Files listed at most, and typed characters from which they are listed
/// among everything else.
const FILES_SHOWN: usize = 50;
const FILES_FROM: usize = 2;

/// The folder whose files the palette finds.
struct Folder {
    dir: PathBuf,
    project: String,
    index: Entity<FileIndexes>,
}

/// The search field over the palette's entries, shown in a dialog.
pub(super) struct PaletteView {
    state: Entity<CommandState>,
    input: Entity<InputState>,
    /// The workspace's entries, then the files found.
    entries: Rc<Vec<Entry>>,
    /// How many of them are the workspace's.
    places: usize,
    recent: Vec<String>,
    sections: Rc<Vec<Section>>,
    folder: Option<Folder>,
    /// Files lead: the palette was opened to find one.
    files_first: bool,
    /// What the listed files were looked up for.
    found_for: String,
    /// The query changed: the first row takes the highlight.
    highlight_first: bool,
    /// The session in view (id, title), which "Ask about" asks about.
    about_session: Option<(String, String)>,
    /// How many "Ask" rows end the entries.
    asks: usize,
    _search: Option<Task<()>>,
    workspace: WeakEntity<Workspace>,
    _subscriptions: Vec<Subscription>,
    /// Keeps the listed rows' statuses live while the palette is open.
    _ticker: Task<()>,
}

impl PaletteView {
    fn new(
        entries: Vec<Entry>,
        recent: Vec<String>,
        folder: Option<Folder>,
        files_first: bool,
        workspace: WeakEntity<Workspace>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx));
        let mut subscriptions = vec![cx.subscribe(&input, |view, _, event: &InputEvent, cx| {
            if let InputEvent::Change = event {
                view.query_changed(cx);
            }
        })];
        if let Some(folder) = &folder {
            subscriptions.push(cx.observe(&folder.index, |view, _, cx| view.find_files(cx)));
        }
        let mut view = Self {
            state: cx.new(|cx| CommandState::new(window, cx)),
            input,
            places: entries.len(),
            entries: Rc::new(entries),
            recent,
            sections: Rc::default(),
            files_first: files_first && folder.is_some(),
            folder,
            found_for: String::new(),
            highlight_first: false,
            // Set by the opener; nothing is typed yet to ask with.
            about_session: None,
            asks: 0,
            _search: None,
            workspace,
            _subscriptions: subscriptions,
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
        };
        view.rank(cx);
        view.find_files(cx);
        view.set_files_first(view.files_first, window, cx);
        view
    }

    /// How many sessions wait for you behind the entry with `key`.
    #[cfg(test)]
    pub(super) fn waiting_for(&self, key: &str) -> Option<usize> {
        self.entries
            .iter()
            .find(|entry| entry.target.key() == key)
            .map(|entry| entry.waiting)
    }

    /// What's listed, under its headings.
    #[cfg(test)]
    pub(super) fn listed(&self) -> Vec<(String, Vec<String>)> {
        let title = |ix: &usize| self.entries[*ix].title.clone();
        self.sections
            .iter()
            .map(|s| (s.heading.clone(), s.entries.iter().map(title).collect()))
            .collect()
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

    fn query(&self, cx: &App) -> String {
        self.input.read(cx).value().trim().to_string()
    }

    fn query_changed(&mut self, cx: &mut Context<Self>) {
        self.rank(cx);
        self.find_files(cx);
        // The best match takes the highlight; with nothing listed yet, the
        // first to come does.
        self.highlight_first = true;
        cx.notify();
    }

    fn set_files_first(&mut self, on: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.files_first = on && self.folder.is_some();
        let placeholder = match self.files_first {
            true => "Find a file by its name or path…",
            false => "Switch project, search sessions and actions…",
        };
        self.input.update(cx, |input, cx| {
            input.set_placeholder(placeholder, window, cx);
        });
        self.query_changed(cx);
    }

    /// Whether files are listed for `query`.
    fn lists_files(&self, query: &str) -> bool {
        self.files_first || query.chars().count() >= FILES_FROM
    }

    /// Looks the query's files up in the background.
    fn find_files(&mut self, cx: &mut Context<Self>) {
        let query = self.query(cx);
        let Some(folder) = self.folder.as_ref().filter(|_| self.lists_files(&query)) else {
            self._search = None;
            self.show_files(String::new(), &Hits::default(), cx);
            return;
        };
        let Some(index) = folder.index.read(cx).get(&folder.dir) else {
            return;
        };
        let finding = {
            let query = query.clone();
            cx.background_spawn(async move { index.find(&query, FILES_SHOWN) })
        };
        self._search = Some(cx.spawn(async move |view, cx| {
            let hits = finding.await;
            view.update(cx, |view, cx| view.show_files(query, &hits, cx))
                .ok();
        }));
    }

    fn show_files(&mut self, query: String, hits: &Hits, cx: &mut Context<Self>) {
        self.found_for = query;
        let entries = Rc::make_mut(&mut self.entries);
        entries.truncate(self.places);
        self.asks = 0;
        let files = hits.changed.iter().chain(&hits.others);
        entries.extend(files.take(FILES_SHOWN).map(Entry::file));
        self.rank(cx);
        cx.notify();
    }

    /// Lists what matches the query.
    fn rank(&mut self, cx: &App) {
        let query = self.query(cx);
        let asks = self.set_asks(&query);
        let files = Section {
            heading: match &self.folder {
                Some(folder) => format!("Files in {}", folder.project),
                None => String::new(),
            },
            entries: (self.places..self.entries.len() - self.asks).collect(),
        };
        let files = Some(files).filter(|files| !files.entries.is_empty());
        let places = || palette::rank(&self.entries[..self.places], &query, &self.recent);
        let sections: Vec<Section> = match self.files_first {
            true if query.is_empty() => files.into_iter().collect(),
            true => files.into_iter().chain(places()).collect(),
            // Enter still goes to what the query names; asking leads only
            // when nothing else matches.
            false => {
                let places = places();
                match places.is_empty() {
                    true => asks.into_iter().chain(files).collect(),
                    false => places.into_iter().chain(asks).chain(files).collect(),
                }
            }
        };
        self.sections = Rc::new(sections);
    }

    /// Puts the "Ask" rows for `query` at the end of the entries: a chat
    /// with no project, and one about the session in view.
    fn set_asks(&mut self, query: &str) -> Option<Section> {
        let entries = Rc::make_mut(&mut self.entries);
        entries.truncate(entries.len() - self.asks);
        self.asks = 0;
        if query.is_empty() || self.files_first {
            return None;
        }
        let start = entries.len();
        entries.push(Entry::new(
            Target::Action(PaletteAction::AskChat {
                text: query.to_string(),
            }),
            format!("Ask: {query}"),
            "New chat · no project",
        ));
        if let Some((session_id, title)) = &self.about_session {
            entries.push(
                Entry::new(
                    Target::Action(PaletteAction::AskAboutSession {
                        session_id: session_id.clone(),
                        text: query.to_string(),
                    }),
                    format!("Ask about {title}: {query}"),
                    "Same as /btw",
                )
                .keys(&["alt-enter"]),
            );
        }
        self.asks = entries.len() - start;
        Some(Section {
            heading: "Chat".into(),
            entries: (start..entries.len()).collect(),
        })
    }

    /// ⌥↵ asks about the session in view, whatever row is highlighted.
    fn ask_about_session(&self, cx: &App) -> Option<Target> {
        let query = self.query(cx);
        let (session_id, _) = self.about_session.as_ref()?;
        (!query.is_empty()).then(|| {
            Target::Action(PaletteAction::AskAboutSession {
                session_id: session_id.clone(),
                text: query,
            })
        })
    }

    /// What the row at `ix` stands for. Files still listed for an earlier
    /// query give way to the best match for this one.
    fn target_at(&self, ix: IndexPath, cx: &App) -> Option<Target> {
        let entry = *self.sections.get(ix.section)?.entries.get(ix.row)?;
        let target = self.entries[entry].target.clone();
        let query = self.query(cx);
        if let (Target::File(_), Some(folder)) = (&target, &self.folder)
            && self.found_for != query
        {
            let index = folder.index.read(cx).get(&folder.dir)?;
            let best = index.find(&query, 1);
            return Some(Target::File(best.get(0)?.path.clone()));
        }
        Some(target)
    }

    /// Esc clears the query first, and only then leaves the palette.
    fn escape(&mut self, _: &Escape, window: &mut Window, cx: &mut Context<Self>) {
        if self.input.read(cx).value().is_empty() {
            return;
        }
        self.input
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.query_changed(cx);
        cx.stop_propagation();
    }

    /// Backspace in the empty field takes the "Files" chip away.
    fn backspace(&mut self, _: &Backspace, window: &mut Window, cx: &mut Context<Self>) {
        if self.files_first && self.input.read(cx).value().is_empty() {
            self.set_files_first(false, window, cx);
            cx.stop_propagation();
        }
    }

    fn search_field(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let chip = self.files_first.then(|| {
            h_flex()
                .h(px(22.))
                .pl_2()
                .pr_0p5()
                .gap_0p5()
                .rounded(px(6.))
                .bg(theme.muted)
                .text_xs()
                .font_medium()
                .child("Files")
                .child(
                    Button::new("palette-all")
                        .ghost()
                        .xsmall()
                        .icon(IconName::Close)
                        .tooltip("Search everything")
                        .on_click(cx.listener(|view, _, window, cx| {
                            view.set_files_first(false, window, cx);
                            view.input.update(cx, |input, cx| input.focus(window, cx));
                        })),
                )
        });
        div()
            .flex_none()
            .px_3()
            .border_b_1()
            .border_color(theme.border)
            .child(
                Input::new(&self.input)
                    .prefix(
                        h_flex()
                            .gap_2()
                            .child(Icon::new(IconName::Search).text_color(theme.muted_foreground))
                            .children(chip),
                    )
                    .appearance(false)
                    .p_0(),
            )
            .into_any_element()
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
        Target::File(_) => Icon::new(Lucide::File),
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
            PaletteAction::AddProjectFromFolder => Icon::new(IconName::FolderOpen),
            PaletteAction::CloneFromGitHub => Icon::new(IconName::Github),
            PaletteAction::NewProject => Icon::new(Lucide::FolderPlus),
            PaletteAction::PowerWhenDone(crate::power::PowerAction::Sleep) => {
                Icon::new(Lucide::Moon)
            }
            PaletteAction::PowerWhenDone(crate::power::PowerAction::ShutDown) => {
                Icon::new(Lucide::Power)
            }
            PaletteAction::CancelPowerWhenDone => Icon::new(Lucide::X),
            PaletteAction::NewChat
            | PaletteAction::AskChat { .. }
            | PaletteAction::OpenSideChat { .. } => Icon::new(Lucide::MessageSquare),
            PaletteAction::AskAboutSession { .. } => Icon::new(Lucide::MessagesSquare),
        },
    }
}

/// An entry's row: its picture, or what its session is up to, then title,
/// detail, how a project is doing and shortcut. What `query` matched of the
/// title is marked.
fn entry_row(entry: &Entry, query: &str, cx: &App) -> AnyElement {
    let muted = cx.theme().muted_foreground;
    let in_panel = matches!(
        entry.target,
        Target::Project(_) | Target::Home | Target::AllBoards | Target::Automations
    );
    let is_file = matches!(entry.target, Target::File(_));
    let mark = HighlightStyle {
        color: Some(design::brand(cx).accent_text),
        font_weight: Some(FontWeight::SEMIBOLD),
        ..Default::default()
    };
    let marks = palette::marks(query, &entry.title);
    let title = StyledText::new(entry.title.clone())
        .with_highlights(marks.into_iter().map(|range| (range, mark)));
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
                .when(is_file, |d| d.font_medium())
                .child(title),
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
        .children(entry.git.map(|git| completion::git_letter(git, cx.theme())))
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
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if std::mem::take(&mut self.highlight_first) {
            self.state.update(cx, |state, cx| {
                if state.matched_count() > 0 {
                    state.set_selected_index(Some(IndexPath::default()), window, cx);
                }
            });
        }
        let view = cx.entity().downgrade();
        let workspace = self.workspace.clone();
        // Weak: the state keeps it, and the view keeps the state.
        let field = view.clone();
        let query: SharedString = self.query(cx).into();
        let mut command = Command::new(&self.state)
            // The search field is this view's own, for its chip.
            .searchable(false)
            .filterable(false)
            .bordered(false)
            .max_h(px(420.))
            .header(move |_, _, cx| {
                let field = field.update(cx, |view, cx| view.search_field(cx));
                field.unwrap_or_else(|_| Empty.into_any_element())
            })
            .empty(|_, _, cx| {
                div()
                    .py_6()
                    .w_full()
                    .text_center()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child("No matches")
            })
            .on_confirm(move |ix, window, cx| {
                let target = view.read_with(cx, |view, cx| view.target_at(ix, cx));
                let Ok(Some(target)) = target else { return };
                window.close_dialog(cx);
                workspace
                    .update(cx, |w, cx| w.run_palette_target(target, window, cx))
                    .ok();
            });
        for section in self.sections.iter() {
            let items = section.entries.iter().map(|&ix| {
                let (entry, query) = (self.entries[ix].clone(), query.clone());
                CommandItem::new()
                    .label(entry.title.clone())
                    .child(move |_, cx| entry_row(&entry, &query, cx))
            });
            let group = CommandGroup::new().label(section.heading.clone());
            command = command.group(group.items(items));
        }
        let workspace = self.workspace.clone();
        div()
            .w_full()
            .capture_action(cx.listener(Self::escape))
            .capture_action(cx.listener(Self::backspace))
            .capture_key_down(cx.listener(move |view, event: &KeyDownEvent, window, cx| {
                let m = &event.keystroke.modifiers;
                if event.keystroke.key != "enter" || !m.alt || m.shift || m.platform || m.control {
                    return;
                }
                let Some(target) = view.ask_about_session(cx) else {
                    return;
                };
                cx.stop_propagation();
                window.close_dialog(cx);
                workspace
                    .update(cx, |w, cx| w.run_palette_target(target, window, cx))
                    .ok();
            }))
            .child(command)
    }
}

impl Workspace {
    /// Opens the command palette, or closes it while open. Does nothing over
    /// another dialog.
    pub(crate) fn toggle_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_palette(false, window, cx);
    }

    /// Opens the command palette to find a file, or turns an open one to
    /// files, or closes it while it finds them.
    pub(crate) fn quick_open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_palette(true, window, cx);
    }

    pub(super) fn open_palette(
        &mut self,
        files: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(open) = self.palette.as_ref().and_then(WeakEntity::upgrade) {
            let turns = files && {
                let open = open.read(cx);
                open.folder.is_some() && !open.files_first
            };
            match turns {
                true => open.update(cx, |view, cx| view.set_files_first(true, window, cx)),
                false => window.close_dialog(cx),
            }
            return;
        }
        if window.has_active_dialog(cx) {
            return;
        }
        let (entries, recent) = (
            self.palette_entries(cx),
            self.settings.ui.recent_targets.clone(),
        );
        let folder = self.canvas_cwd(cx).map(|dir| {
            let index = crate::file_index::hub(cx);
            let target = self.merge_target(&dir);
            index.update(cx, |index, cx| index.refresh(&dir, target, cx));
            let project = match self.palette_project(cx) {
                Some(project) => project.name.clone(),
                None => display_path(&dir),
            };
            Folder {
                dir,
                project,
                index,
            }
        });
        let about_session = match self.pane() {
            MainPane::Session(s) => {
                let r = &s.read(cx).record;
                Some((r.id.clone(), r.title.clone()))
            }
            _ => None,
        };
        let workspace = cx.entity().downgrade();
        let view = cx.new(|cx| {
            let mut view = PaletteView::new(entries, recent, folder, files, workspace, window, cx);
            view.about_session = about_session;
            view
        });
        // Only the dialog holds the view: it lives while the palette is open.
        self.palette = Some(view.downgrade());
        let input = view.read(cx).input.clone();
        window.open_dialog(cx, move |dialog, _, _| {
            dialog
                .w(crate::design::layout_px(600.))
                .margin_top(px(80.))
                .close_button(false)
                .p_1()
                .child(view.clone())
        });
        input.update(cx, |input, cx| input.focus(window, cx));
    }

    /// The project the palette's "New ticket" goes to: that of the board or
    /// conversation on screen.
    fn palette_project(&self, cx: &App) -> Option<&ProjectRecord> {
        let id = match &self.settings.ui.active_board {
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
        match self.workflow.ticket_of_session(session_id) {
            Some(ticket) => Target::Ticket(ticket.id.clone()),
            None => Target::Session(session_id.to_string()),
        }
    }

    pub(super) fn remember_target(&mut self, target: Target) {
        palette::remember(&mut self.settings.ui.recent_targets, target.key());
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
        let in_session = self.active.is_some() && self.settings.ui.active_board.is_none();

        let mut entries = Vec::new();
        if let Some((armed, counting)) = self.power_armed() {
            entries.push(Entry::new(
                Target::Action(PaletteAction::CancelPowerWhenDone),
                format!("Cancel {} when agents are done", armed.verb()),
                if counting { "Counting down" } else { "Armed" },
            ));
        }
        entries
            .push(action(PaletteAction::OpenSettings, "Open settings").keys(&[OPEN_SETTINGS_KEY]));
        if let Some(project) = &current {
            let entry = Entry::new(
                Target::Action(PaletteAction::NewTicket {
                    project: project.clone(),
                }),
                "New ticket",
                project_name(project),
            );
            entries.push(entry.keys(&[NEW_TICKET_KEY]));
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
        let tools = super::canvas_panel::canvas_tools(&self.canvas_scope(cx));
        for (tool, title) in [
            (CanvasTool::Terminal, "Open terminal"),
            (CanvasTool::Browser, "Open browser"),
            (CanvasTool::Files, "Open files"),
            (CanvasTool::Diff, "Open diff"),
            (CanvasTool::Processes, "Open processes"),
        ] {
            if tools.contains(&tool) {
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
        entries.push(action(PaletteAction::NewProject, "New project…"));
        entries.push(Entry::new(
            Target::Action(PaletteAction::NewChat),
            "New chat",
            "No project · no files",
        ));
        for chat in self.side_chat_entries(cx) {
            let minutes = chat.opened.elapsed().as_secs() / 60;
            let age = match minutes {
                0 => "just now".to_string(),
                m if m < 60 => format!("{m} min ago"),
                m => format!("{} h ago", m / 60),
            };
            let detail = match chat.about {
                Some(about) => format!("/btw · {about} · {age}"),
                None => format!("No project · {age}"),
            };
            entries.push(Entry::new(
                Target::Action(PaletteAction::OpenSideChat { id: chat.id }),
                chat.title,
                detail,
            ));
        }
        // Armed, it shows how to stop it among the first actions, which an
        // empty query lists only so many of.
        if crate::power::supported() && self.power_armed().is_none() {
            for armed in crate::power::PowerAction::ALL {
                entries.push(action(
                    PaletteAction::PowerWhenDone(armed),
                    &format!("{} when agents are done", armed.label()),
                ));
            }
        }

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
            let detail = if s.record.automation_id().is_some() {
                "Automation".to_string()
            } else if s.record.is_skills_sync() {
                "Skills sync".to_string()
            } else if s.record.is_orchestrator() {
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
                .ui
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
                .ticket(id)
                .map_or((Status::Idle, 0), |ticket| of_session(&ticket.session_id)),
            Target::Project(id) => of_summary(self.project_summary(id, cx)),
            Target::Automations => of_summary(self.automations_summary(cx)),
            Target::Home | Target::AllBoards | Target::Action(_) | Target::File(_) => {
                (Status::Idle, 0)
            }
        }
    }

    /// Goes to or runs `target`, chosen in the palette.
    pub(super) fn run_palette_target(
        &mut self,
        target: Target,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Target::File(path) = &target {
            self.open_file_at(path, None, window, cx);
            return;
        }
        // Side chats are forgotten at quit: none goes in the saved recents.
        let ephemeral = matches!(
            &target,
            Target::Action(
                PaletteAction::NewChat
                    | PaletteAction::AskChat { .. }
                    | PaletteAction::AskAboutSession { .. }
                    | PaletteAction::OpenSideChat { .. }
            )
        );
        if !ephemeral {
            self.remember_target(target.clone());
            self.save_settings();
        }
        match target {
            Target::File(_) => {}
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
                        self.open_quick_ticket(project, window, cx);
                    }
                }
                PaletteAction::NewAutomation => self.open_automation_dialog(None, window, cx),
                PaletteAction::RunAutomation { id } => self.run_automation_now(&id, window, cx),
                PaletteAction::OpenCanvasTool(tool) => {
                    if !self.settings.ui.canvas_open {
                        self.settings.ui.canvas_open = true;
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
                PaletteAction::NewProject => self.open_new_project_dialog(window, cx),
                PaletteAction::PowerWhenDone(armed) => self.arm_power(armed, window, cx),
                PaletteAction::CancelPowerWhenDone => self.disarm_power(true, window, cx),
                PaletteAction::NewChat => self.open_side_chat(None, String::new(), window, cx),
                PaletteAction::AskChat { text } => self.open_side_chat(None, text, window, cx),
                PaletteAction::AskAboutSession { session_id, text } => {
                    let session = self.session_by_id(&session_id, cx);
                    if session.is_some() {
                        self.open_side_chat(session, text, window, cx);
                    }
                }
                PaletteAction::OpenSideChat { id } => self.show_side_chat(id, window, cx),
            },
        }
    }
}
