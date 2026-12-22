//! The canvas: a collapsible right-hand panel of tool tabs, kept per project.

use crate::design::px;
use gpui_kit::component::button::Button;

use std::path::Path;

use super::*;
use crate::canvas::{
    self, CanvasTab, CanvasTabs, CanvasTool, ClosedTab, ClosedTabs, Closing,
    browser::{
        Owner,
        hub::HubEvent,
        view::{BrowserView, BrowserViewEvent, Open},
    },
    diff_viewer::{DiffViewer, DiffViewerEvent},
    file_editor::{FileEditor, FileEditorEvent},
    file_explorer::{FileExplorer, FileExplorerEvent},
    findings_panel::{FindingsPanel, FindingsPanelEvent},
    markdown_viewer::MarkdownViewer,
    terminal::view::{TerminalEvent, TerminalView},
};
use crate::kanban::Ticket;
use crate::session::SessionSummary;
use crate::store::SessionRecord;

/// An open tab's view and its events: a terminal's shell, a browser
/// tab's page, a Files, Diff or Findings tab's view. Alive while the tab is
/// open in any scope.
pub(super) struct TabView<V> {
    pub(super) view: Entity<V>,
    _events: Subscription,
}

impl<V> TabView<V> {
    fn new(view: Entity<V>, events: Subscription) -> Self {
        Self {
            view,
            _events: events,
        }
    }
}

/// What the canvas keeps beside its saved tabs: the views of the tabs open
/// in any scope, by tab id, and the tab strip's state.
pub(super) struct CanvasViews {
    /// The canvas tab shown, and when it was switched to (`None` for the
    /// first one shown), for its fade.
    pub(super) tab_shown: Option<(String, Option<std::time::Instant>)>,
    /// Keeps the active canvas tab in sight.
    pub(super) tabs_scroll: ScrollHandle,
    /// Tabs closed lately, by canvas scope, for Reopen closed tab.
    pub(super) closed_tabs: HashMap<String, ClosedTabs>,
    /// The canvas tab the middle button went down on, closed if it comes up
    /// there too.
    pub(super) middle_press: Option<String>,
    /// Focus on what the canvas shows: where a click below the tab strip
    /// lands that nothing there takes, and what's left once the focused tab
    /// goes.
    pub(super) focus: FocusHandle,
    pub(super) markdown_viewers: HashMap<String, Entity<MarkdownViewer>>,
    pub(super) file_editors: HashMap<String, Entity<FileEditor>>,
    /// Close requests from Markdown and Editor tabs.
    pub(super) file_events: HashMap<String, Subscription>,
    pub(super) diff_viewers: HashMap<String, TabView<DiffViewer>>,
    pub(super) file_explorers: HashMap<String, TabView<FileExplorer>>,
    /// Dropping one ends its shell.
    pub(super) terminals: HashMap<String, TabView<TerminalView>>,
    pub(super) processes: HashMap<String, Entity<crate::canvas::processes::ProcessesView>>,
    pub(super) findings_panels: HashMap<String, TabView<FindingsPanel>>,
    /// The `ReportFindings` item Findings tabs show for each session, by
    /// session id, when the user picked one; else its latest.
    pub(super) findings_items: HashMap<String, usize>,
    /// Browser tabs drawn so far.
    pub(super) browsers: HashMap<String, TabView<BrowserView>>,
    /// Pages opened for browser tabs not drawn yet: their scope and page.
    pub(super) browser_targets: HashMap<String, (String, Entity<gpui_web::WebView>)>,
}

impl CanvasViews {
    pub(super) fn new(focus: FocusHandle) -> Self {
        Self {
            tab_shown: None,
            tabs_scroll: ScrollHandle::new(),
            closed_tabs: HashMap::new(),
            middle_press: None,
            focus,
            markdown_viewers: HashMap::new(),
            file_editors: HashMap::new(),
            file_events: HashMap::new(),
            diff_viewers: HashMap::new(),
            file_explorers: HashMap::new(),
            terminals: HashMap::new(),
            processes: HashMap::new(),
            findings_panels: HashMap::new(),
            findings_items: HashMap::new(),
            browsers: HashMap::new(),
            browser_targets: HashMap::new(),
        }
    }

    /// Drops the views of tabs `open` doesn't name, and returns the pages
    /// of the browser tabs among them, to close.
    fn retain_open(
        &mut self,
        open: impl Fn(&String) -> bool,
        cx: &App,
    ) -> Vec<Entity<gpui_web::WebView>> {
        self.markdown_viewers.retain(|id, _| open(id));
        self.file_editors.retain(|id, _| open(id));
        self.file_events.retain(|id, _| open(id));
        self.diff_viewers.retain(|id, _| open(id));
        self.file_explorers.retain(|id, _| open(id));
        self.terminals.retain(|id, _| open(id));
        self.processes.retain(|id, _| open(id));
        self.findings_panels.retain(|id, _| open(id));
        let mut closing = Vec::new();
        self.browsers.retain(|id, tab| {
            let keep = open(id);
            if !keep {
                closing.push(tab.view.read(cx).page().clone());
            }
            keep
        });
        self.browser_targets.retain(|id, (_, page)| {
            let keep = open(id);
            if !keep {
                closing.push(page.clone());
            }
            keep
        });
        closing
    }
}

/// The payload a canvas edge drag carries; the handle itself is the
/// affordance, so it draws nothing.
#[derive(Clone)]
pub(super) struct CanvasResize;

impl Render for CanvasResize {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        Empty
    }
}

/// The widest the canvas gets in a row `row` px wide beside a `sidebar` px
/// sidebar: all but [`design::MAIN_MIN_WIDTH`] of what's left, and never
/// below its own minimum.
fn max_canvas_width(row: f32, sidebar: f32) -> f32 {
    (row - sidebar - design::MAIN_MIN_WIDTH).max(design::CANVAS_MIN_WIDTH)
}

/// Where a canvas drag to `width` px from the window's right edge lands,
/// with at most `max` px to take.
fn canvas_landing(width: f32, max: f32) -> resize_band::Landing {
    resize_band::Landing::of(
        width,
        design::CANVAS_MIN_WIDTH / 2.,
        design::CANVAS_MIN_WIDTH,
        max,
    )
}

/// The button that shows the canvas from the main header, or hides it from
/// its own.
pub(super) fn canvas_toggle_button(open: bool) -> Button {
    let label = if open { "Hide canvas" } else { "Show canvas" };
    crate::design::compact_button("canvas-toggle")
        .icon(if open {
            IconName::PanelRightClose
        } else {
            IconName::PanelRightOpen
        })
        .small()
        .ghost()
        .accessibility_label(label)
        .tooltip_with_action(label, &crate::ToggleCanvas, None)
}

/// The widest the name ahead of the canvas's tabs gets.
const CANVAS_PLACE_WIDTH: f32 = 120.;

/// Whose canvas tabs a session's tools open in: its project's, else its own.
pub(super) fn session_canvas_scope(record: &SessionRecord) -> String {
    match &record.project_id {
        Some(project) => project.clone(),
        None => format!("session:{}", record.id),
    }
}

/// The canvas of views that belong to no project or chat: Home, All Boards
/// and sessions on other computers. It has only what needs neither.
pub(super) const SHARED_SCOPE: &str = "shared";

/// What a canvas belongs to, as the chip ahead of its tabs says it.
struct CanvasPlace {
    picture: AnyElement,
    name: SharedString,
    folder: Option<PathBuf>,
}

impl Workspace {
    /// Whose tabs the canvas shows: the visible board's or session's project,
    /// else the session itself, else [`SHARED_SCOPE`].
    pub(super) fn canvas_scope(&self, cx: &App) -> String {
        if let Some(id) = self.canvas_board() {
            return id.clone();
        }
        self.canvas_session()
            .map(|session| session_canvas_scope(&session.read(cx).record))
            .unwrap_or_else(|| SHARED_SCOPE.into())
    }

    /// The session on screen beside the canvas. The one open before stays
    /// active behind a session on another computer.
    fn canvas_session(&self) -> Option<&Entity<Session>> {
        let elsewhere = self.remote_view.is_some()
            || self.settings.home.open
            || self.settings.ui.all_boards.open
            || self.canvas_board().is_some();
        self.active.as_ref().filter(|_| !elsewhere)
    }

    /// Where a new terminal starts and what a new diff shows: the visible
    /// board's project, else the session's working directory (a ticket's
    /// worktree, the Orchestrator's checkout).
    pub(super) fn canvas_cwd(&self, cx: &App) -> Option<PathBuf> {
        if let Some(project) = self.canvas_board().and_then(|id| self.project(id)) {
            return Some(project.path.clone());
        }
        Some(self.canvas_session()?.read(cx).record.cwd.clone())
    }

    /// What the canvas of `scope` belongs to.
    fn canvas_place(&self, scope: &str, cx: &App) -> CanvasPlace {
        if let Some(project) = self.project(scope) {
            return CanvasPlace {
                picture: sidebar::project_picture(
                    self.project_icon(&project.id),
                    &project.name,
                    design::ROW_ICON,
                    px(3.),
                    cx,
                ),
                name: project.name.clone().into(),
                folder: Some(project.path.clone()),
            };
        }
        match self.canvas_session() {
            Some(session) if scope != SHARED_SCOPE => {
                let record = &session.read(cx).record;
                // An automation's own folder is named by its id.
                let (picture, name) = if record.automation_id().is_some() {
                    (Lucide::CalendarClock, record.title.clone())
                } else {
                    (Lucide::Folder, crate::store::folder_name(&record.cwd))
                };
                CanvasPlace {
                    picture: main_header::crumb_icon(picture),
                    name: name.into(),
                    folder: Some(record.cwd.clone()),
                }
            }
            _ => CanvasPlace {
                picture: main_header::crumb_icon(Lucide::Monitor),
                name: "This computer".into(),
                folder: dirs::home_dir(),
            },
        }
    }

    /// The chip ahead of the canvas's tabs, which opens the folder they
    /// belong to.
    fn canvas_place_chip(&self, scope: &str, cx: &App) -> Button {
        let CanvasPlace {
            picture,
            name,
            folder,
        } = self.canvas_place(scope, cx);
        let tooltip = match &folder {
            Some(folder) => format!("{name}\n{}\nClick to open the folder", folder.display()),
            None => name.to_string(),
        };
        let label = format!("Canvas of {name}");
        // The canvas's own name, so not muted as a way back is.
        let place = main_header::crumb_label(Some(picture), name, CANVAS_PLACE_WIDTH, cx)
            .text_color(cx.theme().secondary_foreground);
        main_header::crumb_button("canvas-place", place)
            .accessibility_label(label)
            .tooltip(tooltip)
            .when_some(folder, |chip, folder| {
                chip.on_click(move |_, _, _| crate::launch::open_url(&folder))
            })
    }

    /// The ticket whose worktree `tab` works in.
    pub(super) fn tab_ticket(&self, tab: &CanvasTab) -> Option<&Ticket> {
        let path = tab.path.as_ref()?;
        self.workflow.tickets.iter().find(|ticket| {
            !ticket.worktree.as_os_str().is_empty() && path.starts_with(&ticket.worktree)
        })
    }

    /// The widest the canvas gets in a row `row` px wide, beside the sidebar
    /// as it is.
    fn max_canvas_width(&self, row: f32) -> f32 {
        // What the sidebar takes in the row now, which holds while it slides.
        max_canvas_width(row, self.sidebar_slot.max(design::SIDEBAR_RAIL))
    }

    /// The saved width, narrowed when the window can't spare it.
    fn canvas_width(&self, window: &Window) -> f32 {
        let max = self.max_canvas_width(design::units(window.viewport_size().width));
        self.settings
            .ui
            .canvas_width
            .unwrap_or(design::CANVAS_WIDTH)
            .clamp(design::CANVAS_MIN_WIDTH, max)
    }

    pub fn toggle_canvas(&mut self, cx: &mut Context<Self>) {
        self.settings.ui.canvas_open = !self.settings.ui.canvas_open;
        self.save_settings();
        cx.notify();
    }

    /// Follows an edge drag to `width` px from the right edge of a row `row`
    /// px wide, `y` px down it. Past the hide point the canvas holds its
    /// minimum width until the drag ends.
    pub(super) fn resize_canvas(
        &mut self,
        width: f32,
        row: f32,
        y: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if cx.active_drag_cursor_style() != Some(CursorStyle::ResizeLeftRight) {
            cx.set_active_drag_cursor_style(CursorStyle::ResizeLeftRight, window);
        }
        let width_before = self
            .panel_drag
            .as_ref()
            .map_or(self.settings.ui.canvas_width, |drag| drag.width_before);
        let landing = canvas_landing(width, self.max_canvas_width(row));
        self.settings.ui.canvas_width = Some(landing.width().unwrap_or(design::CANVAS_MIN_WIDTH));
        self.panel_drag = Some(resize_band::PanelDrag {
            edge: resize_band::DraggedEdge::Canvas,
            size: width,
            y,
            readout: Some(landing.readout("Release to hide")),
            pending: landing.width().is_none(),
            width_before,
        });
        cx.notify();
    }

    /// Ends a canvas edge drag, hiding the canvas if it was let go past the
    /// hide point, and saves the outcome.
    pub(super) fn finish_canvas_drag(&mut self, cx: &mut Context<Self>) {
        if let Some(drag) = self.panel_drag.take()
            && drag.pending
        {
            self.canvas_closing_from = self.settings.ui.canvas_width;
            self.settings.ui.canvas_open = false;
            self.settings.ui.canvas_width = drag.width_before;
        }
        self.save_settings();
        cx.notify();
    }

    /// Whether letting go of a canvas edge drag now hides the canvas.
    fn canvas_hide_pending(&self) -> bool {
        self.panel_drag
            .as_ref()
            .is_some_and(|drag| drag.pending && drag.edge == resize_band::DraggedEdge::Canvas)
    }

    fn reset_canvas_width(&mut self, cx: &mut Context<Self>) {
        self.settings.ui.canvas_width = None;
        self.save_settings();
        cx.notify();
    }

    /// Changes the tabs of the current scope; empty scopes are forgotten.
    fn update_canvas_tabs(&mut self, cx: &mut Context<Self>, f: impl FnOnce(&mut CanvasTabs)) {
        let scope = self.canvas_scope(cx);
        self.update_canvas_tabs_in(&scope, cx, f);
    }

    /// Changes the tabs of `scope`; empty scopes are forgotten.
    fn update_canvas_tabs_in(
        &mut self,
        scope: &str,
        cx: &mut Context<Self>,
        f: impl FnOnce(&mut CanvasTabs),
    ) {
        let tabs = self
            .settings
            .ui
            .canvas_tabs
            .entry(scope.to_string())
            .or_default();
        f(tabs);
        if tabs.tabs.is_empty() {
            self.settings.ui.canvas_tabs.remove(scope);
        }
        self.drop_closed_viewers(cx);
        self.save_settings();
        cx.notify();
    }

    /// Opens a tab for `tool` in the current scope. A diff or file explorer
    /// shows [`Self::canvas_cwd`]; a terminal starts there and takes focus.
    pub(super) fn add_canvas_tab(
        &mut self,
        tool: CanvasTool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if matches!(tool, CanvasTool::Diff | CanvasTool::Files) {
            let cwd = self.canvas_cwd(cx);
            self.update_canvas_tabs(cx, |tabs| {
                match cwd {
                    Some(cwd) => tabs.add_at(tool, cwd),
                    None => tabs.add(tool),
                };
            });
            return;
        }
        if tool == CanvasTool::Browser {
            let scope = self.canvas_scope(cx);
            let mut id = None;
            self.update_canvas_tabs(cx, |tabs| {
                id = Some(tabs.add_browser("about:blank".into(), None, true))
            });
            if let Some(id) = id {
                let view = self.browser_view(&id, &scope, window, cx);
                view.update(cx, |view, cx| view.focus_url(window, cx));
            }
            return;
        }
        if matches!(tool, CanvasTool::Todos | CanvasTool::Processes) {
            // One task list and one process list per scope: the task list
            // follows the session on screen.
            self.update_canvas_tabs(cx, |tabs| {
                tabs.show(tool);
            });
            return;
        }
        if tool != CanvasTool::Terminal {
            self.update_canvas_tabs(cx, |tabs| {
                tabs.add(tool);
            });
            return;
        }
        let Some(cwd) = self.canvas_cwd(cx).or_else(dirs::home_dir) else {
            return;
        };
        // A session whose agent runs in a container gets its shell there.
        let owner = self
            .canvas_session()
            .filter(|session| self.session_container(session, cx).is_some())
            .map(|session| session.read(cx).record.id.clone());
        let mut id = None;
        self.update_canvas_tabs(cx, |tabs| {
            let tab = tabs.add_terminal(cwd.clone());
            if let Some(t) = tabs.tabs.iter_mut().find(|t| t.id == tab) {
                t.owner = owner;
            }
            id = Some(tab);
        });
        if let Some(id) = id {
            self.focus_terminal(&id, Some(&cwd), window, cx);
        }
    }

    /// Starts the shell of terminal tab `id` in `cwd`, unless it runs
    /// already, and gives it focus.
    fn focus_terminal(
        &mut self,
        id: &str,
        cwd: Option<&Path>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let view = self.terminal_view(id, cwd, cx);
        window.focus(&view.focus_handle(cx), cx);
    }

    /// Whether `tab` is a terminal of a session whose container is gone; a
    /// new shell for it would start on this computer instead.
    fn terminal_container_gone(&self, tab: &CanvasTab, cx: &App) -> bool {
        tab.tool == CanvasTool::Terminal
            && tab.owner.as_ref().is_some_and(|owner| {
                self.session_by_id(owner, cx)
                    .and_then(|session| self.session_container(&session, cx))
                    .is_none()
            })
    }

    /// Whether tab `id` holds unsaved edits.
    pub(super) fn canvas_tab_dirty(&self, id: &str, cx: &App) -> bool {
        self.canvas
            .file_editors
            .get(id)
            .is_some_and(|editor| editor.read(cx).is_dirty(cx))
            || self
                .canvas
                .markdown_viewers
                .get(id)
                .is_some_and(|viewer| viewer.read(cx).is_dirty(cx))
    }

    /// Closes the current tab, asking first when that stops a program, or
    /// hides the canvas when it has none.
    fn close_active_canvas_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // It still takes keys while it slides away.
        if !self.settings.ui.canvas_open {
            return;
        }
        let Some(id) = self
            .settings
            .ui
            .canvas_tabs
            .get(&self.canvas_scope(cx))
            .and_then(|tabs| Some(tabs.active_tab()?.id.clone()))
        else {
            self.toggle_canvas(cx);
            self.focus_main_pane(window, cx);
            return;
        };
        // Programs in a terminal have uses of their own for the key, so it
        // may well have been meant for them.
        let runs_program = self
            .canvas
            .terminals
            .get(&id)
            .is_some_and(|terminal| terminal.view.read(cx).runs_program());
        if !runs_program {
            self.request_close_canvas_tab(&id, window, cx);
            return;
        }
        let workspace = cx.entity().downgrade();
        crate::confirm::Confirm::new("Close the terminal and stop its program?", "Close")
            .cancel("Keep open")
            .open(window, cx, move |window, cx| {
                // Focus goes back to the terminal before its tab closes.
                window.close_dialog(cx);
                workspace
                    .update(cx, |this, cx| this.close_canvas_tab(&id, window, cx))
                    .ok();
                false
            });
    }

    /// Puts focus in the message box, or nowhere when the main pane shows
    /// something else: the canvas it was in is going.
    fn focus_main_pane(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let conversation = self.active.is_some()
            && self.remote_view.is_none()
            && self.settings.ui.active_board.is_none()
            && !self.settings.ui.all_boards.open
            && !self.settings.home.open;
        if conversation {
            self.focus_composer(window, cx);
        } else {
            window.blur(cx);
        }
    }

    /// Whether tab `id` is the one on screen.
    fn canvas_tab_on_screen(&self, id: &str) -> bool {
        self.canvas
            .tab_shown
            .as_ref()
            .is_some_and(|(shown, _)| shown == id)
    }

    /// Moves focus in the tab on screen, which is about to go, to the canvas,
    /// so it isn't lost with the tab. Focus elsewhere stays.
    fn keep_canvas_focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        if self.canvas.focus.contains_focused(window, cx) {
            window.focus(&self.canvas.focus, cx);
        }
    }

    /// Closes tab `id`, after asking about unsaved edits when it has some.
    fn request_close_canvas_tab(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(editor) = self.canvas.file_editors.get(id).cloned() {
            self.update_canvas_tabs(cx, |tabs| tabs.select(id));
            editor.update(cx, |editor, cx| editor.request_close(cx));
        } else if let Some(viewer) = self.canvas.markdown_viewers.get(id).cloned() {
            self.update_canvas_tabs(cx, |tabs| tabs.select(id));
            viewer.update(cx, |viewer, cx| viewer.request_close(cx));
        } else {
            self.close_canvas_tab(id, window, cx);
        }
    }

    /// Closes tab `id` when its view says it may close.
    fn watch_close_requests<V: EventEmitter<FileEditorEvent>>(
        &mut self,
        id: &str,
        view: &Entity<V>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let tab = id.to_string();
        let events = cx.subscribe_in(
            view,
            window,
            move |this, _, event: &FileEditorEvent, window, cx| {
                let FileEditorEvent::Close = event;
                this.close_canvas_tab(&tab, window, cx);
            },
        );
        self.canvas.file_events.insert(id.to_string(), events);
    }

    /// Closes tab `id` for the user, in whichever scope has it, and offers
    /// it for reopening.
    fn close_canvas_tab(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.canvas_tab_on_screen(id) {
            self.keep_canvas_focus(window, cx);
        }
        if let Some((scope, closed)) = self.remove_canvas_tab(id, cx) {
            self.remember_closed_tabs(&scope, [closed]);
        }
    }

    /// Removes tab `id`, whose shell or page ended by itself, from whichever
    /// scope has it. The user didn't close it, so it isn't offered for
    /// reopening.
    fn drop_canvas_tab(&mut self, id: &str, cx: &mut Context<Self>) {
        self.remove_canvas_tab(id, cx);
    }

    /// Removes tab `id` from whichever scope has it, shown or not.
    fn remove_canvas_tab(
        &mut self,
        id: &str,
        cx: &mut Context<Self>,
    ) -> Option<(String, ClosedTab)> {
        let scope = self
            .settings
            .ui
            .canvas_tabs
            .iter()
            .find(|(_, tabs)| tabs.tabs.iter().any(|tab| tab.id == id))
            .map(|(scope, _)| scope.clone())?;
        let mut closed = None;
        self.update_canvas_tabs_in(&scope, cx, |tabs| closed = tabs.close(id));
        Some((scope, closed?))
    }

    /// Offers tabs the user closed in `scope` for reopening, the last one
    /// first.
    fn remember_closed_tabs(&mut self, scope: &str, closed: impl IntoIterator<Item = ClosedTab>) {
        let remembered = self
            .canvas
            .closed_tabs
            .entry(scope.to_string())
            .or_default();
        for tab in closed {
            remembered.push(tab);
        }
    }

    /// Closes the tabs a bulk close asked on tab `anchor` takes, after asking
    /// once about those with unsaved edits.
    fn request_close_canvas_tabs(
        &mut self,
        anchor: &str,
        which: Closing,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let scope = self.canvas_scope(cx);
        let Some(tabs) = self.settings.ui.canvas_tabs.get(&scope) else {
            return;
        };
        let ids = tabs.closing(anchor, which);
        let unsaved: Vec<_> = tabs
            .tabs
            .iter()
            .filter(|tab| ids.contains(&tab.id) && self.canvas_tab_dirty(&tab.id, cx))
            .map(|tab| tab.label())
            .collect();
        if unsaved.is_empty() {
            self.close_canvas_tabs(&scope, &ids, anchor, window, cx);
            return;
        }
        let workspace = cx.entity().downgrade();
        let anchor = anchor.to_string();
        unsaved
            .into_iter()
            .fold(
                crate::confirm::Confirm::new("Discard unsaved changes?", "Discard")
                    .cancel("Keep editing"),
                |confirm, label| confirm.item(Lucide::FileText, label.to_string()),
            )
            .open(window, cx, move |window, cx| {
                // Focus goes back where it was before its tab closes.
                window.close_dialog(cx);
                workspace
                    .update(cx, |this, cx| {
                        this.close_canvas_tabs(&scope, &ids, &anchor, window, cx)
                    })
                    .ok();
                false
            });
    }

    /// Closes tabs `ids` of `scope` for the user, unsaved edits and all, and
    /// offers them for reopening; when the active one goes, `anchor` takes
    /// over.
    fn close_canvas_tabs(
        &mut self,
        scope: &str,
        ids: &[String],
        anchor: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if ids.iter().any(|id| self.canvas_tab_on_screen(id)) {
            self.keep_canvas_focus(window, cx);
        }
        let mut closed = Vec::new();
        self.update_canvas_tabs_in(scope, cx, |tabs| closed = tabs.close_tabs(ids, anchor));
        self.remember_closed_tabs(scope, closed);
    }

    /// Opens a copy of tab `id` beside it; a copied terminal takes focus. A
    /// terminal whose session's container is gone isn't copied.
    fn duplicate_canvas_tab(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let original = self
            .settings
            .ui
            .canvas_tabs
            .get(&self.canvas_scope(cx))
            .and_then(|tabs| tabs.tabs.iter().find(|tab| tab.id == id));
        if original.is_some_and(|tab| self.terminal_container_gone(tab, cx)) {
            window.push_notification(CONTAINER_GONE, cx);
            return;
        }
        let mut copy = None;
        self.update_canvas_tabs(cx, |tabs| {
            copy = tabs
                .duplicate(id)
                .and_then(|copy| tabs.tabs.iter().find(|tab| tab.id == copy).cloned());
        });
        if let Some(copy) = copy.filter(|copy| copy.tool == CanvasTool::Terminal) {
            self.focus_terminal(&copy.id, copy.path.as_deref(), window, cx);
        }
    }

    /// Whether the current scope has a closed tab to reopen.
    fn can_reopen_canvas_tab(&self, cx: &App) -> bool {
        self.canvas
            .closed_tabs
            .get(&self.canvas_scope(cx))
            .is_some_and(|closed| !closed.is_empty())
    }

    /// Reopens the tab the current scope closed last, where it stood (see
    /// [`CanvasTabs::restore`]). A terminal gets a new shell that takes
    /// focus, unless its session's container is gone.
    pub(super) fn reopen_canvas_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let scope = self.canvas_scope(cx);
        let Some(closed) = self
            .canvas
            .closed_tabs
            .get_mut(&scope)
            .and_then(ClosedTabs::pop)
        else {
            return;
        };
        if self.terminal_container_gone(&closed.tab, cx) {
            window.push_notification(CONTAINER_GONE, cx);
            return;
        }
        let (tool, cwd) = (closed.tab.tool, closed.tab.path.clone());
        let mut reopened = None;
        self.update_canvas_tabs_in(&scope, cx, |tabs| reopened = Some(tabs.restore(closed)));
        if tool == CanvasTool::Terminal
            && let Some(id) = reopened
        {
            self.focus_terminal(&id, cwd.as_deref(), window, cx);
        }
    }

    /// Reloads the page of browser tab `id`, drawn or not.
    fn reload_browser_tab(&self, id: &str, cx: &mut App) {
        if let Some(browser) = self.canvas.browsers.get(id) {
            browser.view.update(cx, |view, cx| view.reload(cx));
        } else if let Some((_, page)) = self.canvas.browser_targets.get(id) {
            page.read(cx).reload();
        }
    }

    /// The shell of terminal tab `id`, started in `cwd` (else the home
    /// folder) when it has none yet. It closes its tab when it exits.
    pub(super) fn terminal_view(
        &mut self,
        id: &str,
        cwd: Option<&Path>,
        cx: &mut Context<Self>,
    ) -> Entity<TerminalView> {
        self.terminal_view_with_env(id, cwd, Vec::new(), cx)
    }

    /// [`Self::terminal_view`], whose shell gets `env`.
    pub(super) fn terminal_view_with_env(
        &mut self,
        id: &str,
        cwd: Option<&Path>,
        env: Vec<(String, String)>,
        cx: &mut Context<Self>,
    ) -> Entity<TerminalView> {
        if let Some(terminal) = self.canvas.terminals.get(id) {
            return terminal.view.clone();
        }
        let cwd = cwd
            .map(Path::to_path_buf)
            .or_else(dirs::home_dir)
            .unwrap_or_else(|| PathBuf::from("/"));
        let owner = self
            .settings
            .ui
            .canvas_tabs
            .values()
            .flat_map(|tabs| &tabs.tabs)
            .find(|tab| tab.id == id)
            .and_then(|tab| tab.owner.clone());
        let container = owner
            .and_then(|owner| {
                self.sessions
                    .iter()
                    .find(|s| s.read(cx).record.id == owner)
                    .cloned()
            })
            .and_then(|session| self.session_container(&session, cx));
        let view = match container {
            Some(spec) => {
                let sandbox = spec.sandbox_name.clone();
                let prepare = crate::containers::sessions::prepare(spec, cx);
                cx.new(|cx| TerminalView::in_container(&cwd, &sandbox, env, prepare, cx))
            }
            None => cx.new(|cx| TerminalView::with_env(&cwd, env, cx)),
        };
        let tab = id.to_string();
        let events = cx.subscribe(
            &view,
            move |this, _, event: &TerminalEvent, cx| match event {
                TerminalEvent::TitleChanged => cx.notify(),
                TerminalEvent::Exited => this.drop_canvas_tab(&tab, cx),
            },
        );
        self.canvas
            .terminals
            .insert(id.to_string(), TabView::new(view.clone(), events));
        view
    }

    /// The container `session` runs in, when its agent has a sandbox.
    pub(super) fn session_container(
        &self,
        session: &Entity<Session>,
        cx: &App,
    ) -> Option<crate::containers::ContainerSpec> {
        let r = &session.read(cx).record;
        let agent = crate::agents::try_hub(cx)?
            .read(cx)
            .get(r.setup.agent.as_deref()?)?
            .clone();
        crate::agents::container_spec(
            &agent,
            &crate::sandboxes::current(cx),
            r.setup.harness,
            &r.id,
            &r.cwd,
        )?
        .ok()
    }

    /// The explorer of Files tab `id`, showing `dir`.
    /// The viewer of Diff tab `id`, which shows the checkout at `dir`.
    fn diff_viewer(
        &mut self,
        id: &str,
        dir: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<DiffViewer> {
        if let Some(tab) = self.canvas.diff_viewers.get(id) {
            return tab.view.clone();
        }
        let target = self.merge_target(&dir);
        let viewer = cx.new(|cx| DiffViewer::new(dir, target, cx));
        let events = cx.subscribe_in(
            &viewer,
            window,
            |this, _, event: &DiffViewerEvent, window, cx| match event {
                DiffViewerEvent::Open(path) => {
                    let path = path.clone();
                    this.update_canvas_tabs(cx, |tabs| {
                        tabs.open_file(canvas::tool_for_file(&path), path);
                    });
                }
                DiffViewerEvent::Attach(path) => this.attach_to_message(path.clone(), window, cx),
            },
        );
        self.canvas
            .diff_viewers
            .insert(id.to_string(), TabView::new(viewer.clone(), events));
        viewer
    }

    /// Attaches the file at `path` to the message being written.
    pub(super) fn attach_to_message(
        &mut self,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let composing = self
            .canvas_session()
            .is_some_and(|s| !s.read(cx).read_only());
        if composing {
            self.add_attachment_paths(vec![path], window, cx);
        } else {
            window.push_notification("Open a session to attach files", cx);
        }
    }

    fn file_explorer(
        &mut self,
        id: &str,
        dir: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<FileExplorer> {
        if let Some(tab) = self.canvas.file_explorers.get(id) {
            return tab.view.clone();
        }
        let view = cx.new(|cx| FileExplorer::new(dir, cx));
        let events = cx.subscribe_in(
            &view,
            window,
            |this, _, event: &FileExplorerEvent, window, cx| match event {
                FileExplorerEvent::Open(path) => {
                    let path = path.clone();
                    this.update_canvas_tabs(cx, |tabs| {
                        tabs.open_file(canvas::tool_for_file(&path), path);
                    });
                }
                FileExplorerEvent::Attach(path) => this.attach_to_message(path.clone(), window, cx),
                FileExplorerEvent::Renamed { from, to } => this.follow_rename(from, to, cx),
            },
        );
        self.canvas
            .file_explorers
            .insert(id.to_string(), TabView::new(view.clone(), events));
        view
    }

    /// The board on screen, if one is.
    fn canvas_board(&self) -> Option<&String> {
        self.settings
            .ui
            .active_board
            .as_ref()
            .filter(|id| self.project(id).is_some())
    }

    /// Points Markdown tabs showing `from`, or a file inside it, at its new
    /// path `to`.
    fn follow_rename(&mut self, from: &Path, to: &Path, cx: &mut Context<Self>) {
        let mut moved = Vec::new();
        for tab in self
            .settings
            .ui
            .canvas_tabs
            .values_mut()
            .flat_map(|tabs| tabs.tabs.iter_mut())
            .filter(|tab| matches!(tab.tool, CanvasTool::Markdown | CanvasTool::Editor))
        {
            let Some(rest) = tab.path.as_deref().and_then(|p| p.strip_prefix(from).ok()) else {
                continue;
            };
            tab.path = Some(if rest.as_os_str().is_empty() {
                to.to_path_buf()
            } else {
                to.join(rest)
            });
            moved.push(tab.id.clone());
        }
        if moved.is_empty() {
            return;
        }
        // Their viewers reload from the new path; unsaved edits stay with
        // an editor until it is closed.
        self.canvas
            .markdown_viewers
            .retain(|id, viewer| !moved.contains(id) || viewer.read(cx).is_dirty(cx));
        self.canvas
            .file_editors
            .retain(|id, editor| !moved.contains(id) || editor.read(cx).is_dirty(cx));
        self.save_settings();
        cx.notify();
    }

    /// The view of browser tab `id` in `scope`, opening its page when it
    /// has none yet.
    fn browser_view(
        &mut self,
        id: &str,
        scope: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<BrowserView> {
        if let Some(tab) = self.canvas.browsers.get(id) {
            return tab.view.clone();
        }
        let tab = self
            .settings
            .ui
            .canvas_tabs
            .get(scope)
            .and_then(|tabs| tabs.tabs.iter().find(|t| t.id == id))
            .cloned();
        let owner = tab.as_ref().and_then(|t| t.owner.clone());
        let owner_label = owner.as_ref().map(|owner| {
            self.session_by_id(owner, cx)
                .map(|s| SharedString::from(s.read(cx).record.title.clone()))
                .unwrap_or_else(|| "an agent".into())
        });
        let open = match self.canvas.browser_targets.remove(id) {
            Some((_, page)) => Open::Page(page),
            None => Open::Url(
                tab.and_then(|t| t.url)
                    .unwrap_or_else(|| "about:blank".into()),
            ),
        };
        let scope = scope.to_string();
        let view =
            cx.new(|cx| BrowserView::new(scope.clone(), owner, owner_label, open, window, cx));
        let tab_id = id.to_string();
        let events = cx.subscribe(&view, move |this, view, event: &BrowserViewEvent, cx| {
            let BrowserViewEvent::Changed = event;
            let url = view.read(cx).url().to_string();
            if let Some(tab) = this
                .settings
                .ui
                .canvas_tabs
                .get_mut(&scope)
                .and_then(|tabs| tabs.tabs.iter_mut().find(|t| t.id == tab_id))
                && !url.is_empty()
                && tab.url.as_deref() != Some(url.as_str())
            {
                tab.url = Some(url);
                this.save_settings();
            }
            cx.notify();
        });
        self.canvas
            .browsers
            .insert(id.to_string(), TabView::new(view.clone(), events));
        view
    }

    /// The tab showing `page`, drawn or not.
    fn tab_of_page(&self, page: EntityId, cx: &App) -> Option<String> {
        self.canvas
            .browsers
            .iter()
            .find(|(_, tab)| tab.view.read(cx).page().entity_id() == page)
            .map(|(id, _)| id.clone())
            .or_else(|| {
                self.canvas
                    .browser_targets
                    .iter()
                    .find(|(_, (_, p))| p.entity_id() == page)
                    .map(|(id, _)| id.clone())
            })
    }

    /// Adds a tab for a page that appeared without one, or closes the tab of
    /// a page that closed.
    pub(super) fn browser_hub_event(
        &mut self,
        event: &HubEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            HubEvent::Opened {
                scope,
                page,
                url,
                owner,
            } => {
                self.add_browser_tab(scope.clone(), page.clone(), url.clone(), owner.clone(), cx);
            }
            HubEvent::Closed { page } => {
                if let Some(id) = self.tab_of_page(*page, cx) {
                    self.drop_canvas_tab(&id, cx);
                }
            }
            HubEvent::Downloaded { name } => {
                window.push_notification(format!("Downloaded {name} to your Downloads folder"), cx);
            }
            HubEvent::AgentOpen(request) => {
                if let Some(request) = request.borrow_mut().take() {
                    self.agent_open_page(request, cx);
                }
            }
        }
    }

    /// Shows the open `page` in a new tab of `scope`, and the canvas when
    /// that scope is on screen.
    pub(super) fn add_browser_tab(
        &mut self,
        scope: String,
        page: Entity<gpui_web::WebView>,
        url: String,
        owner: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let id = self
            .settings
            .ui
            .canvas_tabs
            .entry(scope.clone())
            .or_default()
            .add_browser(url, owner, true);
        self.canvas
            .browser_targets
            .insert(id, (scope.clone(), page));
        if self.canvas_scope(cx) == scope {
            self.settings.ui.canvas_open = true;
        }
        self.save_settings();
        cx.notify();
    }

    /// Opens a page in `scope` for `owner` (an agent session, or the user).
    pub(super) fn open_page(
        &mut self,
        scope: &str,
        url: &str,
        owner: Owner,
        cx: &mut Context<Self>,
    ) -> Entity<gpui_web::WebView> {
        crate::canvas::browser::hub::hub(cx).update(cx, |hub, cx| hub.open(scope, url, owner, cx))
    }

    /// Forgets the canvas tabs of a removed project or session,
    /// and its browser with its profile.
    pub(super) fn forget_canvas_tabs(&mut self, scope: &str, cx: &mut App) {
        if self.settings.ui.canvas_tabs.remove(scope).is_some() {
            self.drop_closed_viewers(cx);
            self.save_settings();
        }
        self.canvas.closed_tabs.remove(scope);
        crate::canvas::browser::hub::hub(cx).update(cx, |hub, cx| hub.forget(scope, cx));
    }

    /// Shows `path` in a Markdown tab of `scope`, reusing one already showing
    /// it, and opens the canvas when that scope is on screen. Returns whether
    /// the file is now visible.
    pub(super) fn open_markdown(
        &mut self,
        scope: String,
        path: PathBuf,
        cx: &mut Context<Self>,
    ) -> bool {
        self.settings
            .ui
            .canvas_tabs
            .entry(scope.clone())
            .or_default()
            .open_file(canvas::tool_for_file(&path), path);
        let visible = self.show_in_scope(&scope, cx);
        self.save_settings();
        cx.notify();
        visible
    }

    /// Opens the canvas when it shows `scope`; whether it does.
    fn show_in_scope(&mut self, scope: &str, cx: &App) -> bool {
        let shown = self.canvas_scope(cx) == scope;
        if shown {
            self.settings.ui.canvas_open = true;
        }
        shown
    }

    /// Adds a To-dos tab to the session's scope, without switching to it,
    /// when its agent writes its first task list. `before` is the summary the
    /// workspace last saw; a session it sees for the first time (restored at
    /// start) never adds one, so a closed tab stays closed.
    pub(super) fn show_first_todos(
        &mut self,
        before: Option<&SessionSummary>,
        session: &Entity<Session>,
        cx: &App,
    ) {
        let Some(before) = before else { return };
        let Some(now) = self.session_summaries.get(&session.entity_id()) else {
            return;
        };
        if before.has_todos() || !now.has_todos() {
            return;
        }
        let scope = session_canvas_scope(&session.read(cx).record);
        if self
            .settings
            .ui
            .canvas_tabs
            .entry(scope)
            .or_default()
            .ensure(CanvasTool::Todos)
        {
            self.save_settings();
        }
    }

    /// Shows the claude.ai page an agent published (an `Artifact` call) in
    /// the session's canvas. A tab already showing that artifact is reused:
    /// `reload` fetches its new version, `focus` activates it. Otherwise a
    /// new tab opens and is activated.
    pub(super) fn show_artifact(
        &mut self,
        session: &Entity<Session>,
        url: &str,
        reload: bool,
        focus: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(id) = crate::chat::artifact::artifact_id(url) else {
            return;
        };
        let (scope, owner) = {
            let record = &session.read(cx).record;
            (session_canvas_scope(record), record.id.clone())
        };
        let existing = self.settings.ui.canvas_tabs.get(&scope).and_then(|tabs| {
            tabs.tabs
                .iter()
                .find(|t| {
                    t.tool == CanvasTool::Browser
                        && t.url
                            .as_deref()
                            .and_then(crate::chat::artifact::artifact_id)
                            == Some(id)
                })
                .map(|t| t.id.clone())
        });
        let Some(tab) = existing else {
            let page = self.open_page(&scope, url, Owner::Session(owner.clone()), cx);
            self.add_browser_tab(scope, page, url.to_string(), Some(owner), cx);
            return;
        };
        if reload {
            self.reload_browser_tab(&tab, cx);
        }
        if focus {
            if let Some(tabs) = self.settings.ui.canvas_tabs.get_mut(&scope) {
                tabs.select(&tab);
            }
            self.show_in_scope(&scope, cx);
            self.save_settings();
        }
        cx.notify();
    }

    /// The editor of Editor tab `id`, showing `path`, made on first use.
    fn file_editor(
        &mut self,
        id: &str,
        path: &Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<FileEditor> {
        if let Some(editor) = self.canvas.file_editors.get(id) {
            return editor.clone();
        }
        let editor = cx.new(|cx| FileEditor::new(path.to_path_buf(), window, cx));
        self.watch_close_requests(id, &editor, window, cx);
        self.canvas
            .file_editors
            .insert(id.to_string(), editor.clone());
        editor
    }

    /// Findings tab `id`'s panel, showing `session`'s findings.
    fn findings_panel(
        &mut self,
        id: &str,
        session: &Entity<Session>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let panel = match self.canvas.findings_panels.get(id) {
            Some(tab) => tab.view.clone(),
            None => {
                let panel = cx.new(|_| FindingsPanel::new());
                let events = cx.subscribe_in(
                    &panel,
                    window,
                    |this, _, event: &FindingsPanelEvent, window, cx| match event {
                        FindingsPanelEvent::Open { path, line } => {
                            this.open_file_at(path, *line, window, cx)
                        }
                    },
                );
                self.canvas
                    .findings_panels
                    .insert(id.to_string(), TabView::new(panel.clone(), events));
                panel
            }
        };
        let item = self
            .canvas
            .findings_items
            .get(session.read(cx).id())
            .copied();
        panel.update(cx, |panel, cx| panel.show(session, item, cx));
        panel.into_any_element()
    }

    /// Shows `session`'s code review findings in a Findings tab of its
    /// scope: those of item `item`, else its latest.
    pub(super) fn show_findings(
        &mut self,
        session: &Entity<Session>,
        item: Option<usize>,
        cx: &mut Context<Self>,
    ) {
        let (scope, id) = {
            let record = &session.read(cx).record;
            (session_canvas_scope(record), record.id.clone())
        };
        match item {
            Some(item) => self.canvas.findings_items.insert(id, item),
            None => self.canvas.findings_items.remove(&id),
        };
        let tabs = self
            .settings
            .ui
            .canvas_tabs
            .entry(scope.clone())
            .or_default();
        match tabs.tabs.iter().find(|t| t.tool == CanvasTool::Findings) {
            Some(tab) => {
                let tab = tab.id.clone();
                tabs.select(&tab);
            }
            None => {
                tabs.add(CanvasTool::Findings);
            }
        }
        self.show_in_scope(&scope, cx);
        self.save_settings();
        cx.notify();
    }

    /// Shows the changes of the file at `path` in the Diff tab, or the file
    /// when it has none.
    pub(super) fn open_change(
        &mut self,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(cwd) = self.canvas_cwd(cx) else {
            return;
        };
        let scope = self.canvas_scope(cx);
        let tabs = self.settings.ui.canvas_tabs.entry(scope).or_default();
        let here = |tab: &&canvas::CanvasTab| {
            tab.tool == CanvasTool::Diff && tab.path.as_ref().is_none_or(|path| *path == cwd)
        };
        let id = match tabs.tabs.iter().find(here) {
            Some(tab) => tab.id.clone(),
            None => tabs.add_at(CanvasTool::Diff, cwd.clone()),
        };
        tabs.select(&id);
        self.settings.ui.canvas_open = true;
        self.diff_viewer(&id, cwd, window, cx)
            .update(cx, |viewer, cx| viewer.reveal(path, cx));
        self.save_settings();
        cx.notify();
    }

    /// Opens a finding's file, relative to the open session's folder, in
    /// the canvas, at 1-based `line` when it opens in the editor.
    pub(super) fn open_file_at(
        &mut self,
        path: impl AsRef<std::path::Path>,
        line: Option<u32>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(cwd) = self.canvas_cwd(cx) else {
            return;
        };
        let scope = self.canvas_scope(cx);
        let path = cwd.join(path);
        let tool = canvas::tool_for_file(&path);
        let id = self
            .settings
            .ui
            .canvas_tabs
            .entry(scope)
            .or_default()
            .open_file(tool, path.clone());
        self.settings.ui.canvas_open = true;
        self.save_settings();
        if tool == CanvasTool::Editor
            && let Some(line) = line
        {
            let editor = self.file_editor(&id, &path, window, cx);
            editor.update(cx, |editor, cx| editor.go_to_line(line, window, cx));
        }
        cx.notify();
    }

    /// Drops the viewers and shells of tabs no longer open in any scope.
    fn drop_closed_viewers(&mut self, cx: &mut App) {
        let tabs = &self.settings.ui.canvas_tabs;
        let open = |id: &String| {
            tabs.values()
                .any(|t| t.tabs.iter().any(|tab| &tab.id == id))
        };
        // Closing a tab closes its page.
        let closing = self.canvas.retain_open(open, cx);
        if !closing.is_empty() {
            crate::canvas::browser::hub::hub(cx).update(cx, |hub, cx| {
                for page in &closing {
                    hub.close(page, cx);
                }
            });
        }
    }

    /// What the active tab shows. Tools are cached views: the workspace
    /// redraws far more often than they change.
    fn canvas_body(
        &mut self,
        tab: &CanvasTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        match (&tab.tool, &tab.path) {
            (CanvasTool::Markdown, Some(path)) => {
                let viewer = match self.canvas.markdown_viewers.get(&tab.id) {
                    Some(viewer) => viewer.clone(),
                    None => {
                        let viewer = cx.new(|cx| MarkdownViewer::new(path.clone(), cx));
                        self.watch_close_requests(&tab.id, &viewer, window, cx);
                        self.canvas
                            .markdown_viewers
                            .insert(tab.id.clone(), viewer.clone());
                        viewer
                    }
                };
                viewer.cached(tool_style()).into_any_element()
            }
            (CanvasTool::Editor, Some(path)) => self
                .file_editor(&tab.id, path, window, cx)
                .cached(tool_style())
                .into_any_element(),
            // Diff tabs saved before they had a checkout show the current one.
            (CanvasTool::Diff, path) => match path.clone().or_else(|| self.canvas_cwd(cx)) {
                Some(dir) => self
                    .diff_viewer(&tab.id, dir, window, cx)
                    .cached(tool_style())
                    .into_any_element(),
                None => canvas::placeholder(CanvasTool::Diff, cx),
            },
            (CanvasTool::Files, path) => match path.clone().or_else(|| self.canvas_cwd(cx)) {
                Some(dir) => self
                    .file_explorer(&tab.id, dir, window, cx)
                    .cached(tool_style())
                    .into_any_element(),
                None => canvas::placeholder(CanvasTool::Files, cx),
            },
            (CanvasTool::Todos, _) => match self.canvas_session() {
                Some(session) => {
                    let s = session.read(cx);
                    canvas::todo_panel::render(s.todos.as_deref(), s.is_busy(), &s.record.title, cx)
                }
                None => canvas::placeholder(CanvasTool::Todos, cx),
            },
            (CanvasTool::Findings, _) => match self.canvas_session().cloned() {
                Some(session) => self.findings_panel(&tab.id, &session, window, cx),
                None => canvas::placeholder(CanvasTool::Findings, cx),
            },
            (CanvasTool::Terminal, cwd) => self
                .terminal_view(&tab.id, cwd.as_deref(), cx)
                .cached(tool_style())
                .into_any_element(),
            (CanvasTool::Processes, _) => self
                .processes_view(&tab.id, &self.canvas_scope(cx), cx)
                .cached(tool_style())
                .into_any_element(),
            // Not cached: the page under the window follows the view's
            // bounds, which it reports as it paints.
            (CanvasTool::Browser, _) => self
                .browser_view(&tab.id, &self.canvas_scope(cx), window, cx)
                .into_any_element(),
            (tool, _) => canvas::placeholder(*tool, cx),
        }
    }

    /// The draggable leading edge; a double-click restores the default width.
    fn canvas_resize_handle(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let workspace = cx.entity().downgrade();
        resize_band::resize_band(
            "canvas-resize",
            px(0.),
            CanvasResize,
            "Drag to resize\nDouble-click to reset",
            self.canvas_hide_pending(),
            move |cx| {
                workspace
                    .update(cx, |this, cx| this.reset_canvas_width(cx))
                    .ok();
            },
        )
    }

    pub(super) fn canvas_toggle(&self, cx: &mut Context<Self>) -> impl IntoElement {
        canvas_toggle_button(self.settings.ui.canvas_open)
            .on_click(cx.listener(|this, _, _, cx| this.toggle_canvas(cx)))
    }

    fn add_tab_button(&self, scope: &str, cx: &mut Context<Self>) -> impl IntoElement {
        let workspace = cx.entity().downgrade();
        let tools = canvas_tools(scope);
        crate::design::compact_button("canvas-add-tab")
            .icon(Lucide::Plus)
            .small()
            .ghost()
            .accessibility_label("Add tab")
            .tooltip("Add tab")
            .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, cx| {
                fill_menu(menu, add_menu_rows(tools), |row| match row {
                    MenuRow::Add(tool) => {
                        let workspace = workspace.clone();
                        PopupMenuItem::new(tool.label()).icon(tool.icon()).on_click(
                            move |_, window, cx| {
                                workspace
                                    .update(cx, |this, cx| this.add_canvas_tab(tool, window, cx))
                                    .ok();
                            },
                        )
                    }
                    _ => reopen_item(&workspace, cx),
                })
            })
    }

    /// The menu a right-click on tab `id` opens, made from the tabs as they
    /// are when it opens.
    fn canvas_tab_menu(
        &self,
        id: &str,
        cx: &mut Context<Self>,
    ) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static {
        let workspace = cx.entity().downgrade();
        let id = id.to_string();
        move |menu, _, cx| {
            let Some(entity) = workspace.upgrade() else {
                return menu;
            };
            let this = entity.read(cx);
            let Some(tabs) = this.settings.ui.canvas_tabs.get(&this.canvas_scope(cx)) else {
                return menu;
            };
            let Some(ix) = tabs.tabs.iter().position(|tab| tab.id == id) else {
                return menu;
            };
            let tab = &tabs.tabs[ix];
            let action = |f: fn(&mut Workspace, &str, &mut Window, &mut Context<Workspace>)| {
                let (workspace, id) = (workspace.clone(), id.clone());
                // Once the menu has put focus back where it was, so a tab
                // that closes hands it on.
                move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
                    let (workspace, id) = (workspace.clone(), id.clone());
                    window.defer(cx, move |window, cx| {
                        workspace
                            .update(cx, |this, cx| f(this, &id, window, cx))
                            .ok();
                    });
                }
            };
            let copy = copy_text(tab);
            fill_menu(menu, tab_menu_rows(tab), |row| match row {
                MenuRow::Close => PopupMenuItem::new("Close")
                    .icon(Icon::new(Lucide::X))
                    .on_click(action(|this, id, window, cx| {
                        this.request_close_canvas_tab(id, window, cx)
                    })),
                MenuRow::CloseOthers => PopupMenuItem::new("Close others")
                    .disabled(tabs.tabs.len() < 2)
                    .on_click(action(|this, id, window, cx| {
                        this.request_close_canvas_tabs(id, Closing::Others, window, cx)
                    })),
                MenuRow::CloseRight => PopupMenuItem::new("Close tabs to the right")
                    .disabled(ix + 1 == tabs.tabs.len())
                    .on_click(action(|this, id, window, cx| {
                        this.request_close_canvas_tabs(id, Closing::Right, window, cx)
                    })),
                MenuRow::CloseAll => {
                    PopupMenuItem::new("Close all").on_click(action(|this, id, window, cx| {
                        this.request_close_canvas_tabs(id, Closing::All, window, cx)
                    }))
                }
                MenuRow::Duplicate => PopupMenuItem::new("Duplicate")
                    .icon(Icon::new(Lucide::CopyPlus))
                    .disabled(!tab.tool.duplicable())
                    .on_click(action(|this, id, window, cx| {
                        this.duplicate_canvas_tab(id, window, cx)
                    })),
                MenuRow::Reload => PopupMenuItem::new("Reload")
                    .icon(Icon::new(Lucide::RotateCw))
                    .on_click(action(|this, id, _, cx| this.reload_browser_tab(id, cx))),
                MenuRow::Copy => {
                    let (label, text) = copy.clone().unwrap_or_default();
                    PopupMenuItem::new(label)
                        .icon(Icon::new(Lucide::Copy))
                        .on_click(move |_, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(text.clone()))
                        })
                }
                _ => reopen_item(&workspace, cx),
            })
        }
    }

    /// A canvas tab's label: its icon and title, and marks for a ticket's
    /// worktree, a container and unsaved changes, with its path or page in
    /// the tooltip.
    fn canvas_tab_label(&self, tab: &CanvasTab, theme: &Theme, cx: &App) -> AnyElement {
        let id = &tab.id;
        let title = match tab.tool {
            CanvasTool::Terminal => Some(
                self.canvas
                    .terminals
                    .get(&tab.id)
                    .and_then(|t| t.view.read(cx).title().map(SharedString::from))
                    .unwrap_or_else(|| tab.tool.label().into()),
            ),
            CanvasTool::Browser => self
                .canvas
                .browsers
                .get(&tab.id)
                .and_then(|t| t.view.read(cx).title(cx).map(SharedString::from)),
            _ => None,
        };
        let dirty = self.canvas_tab_dirty(&tab.id, cx);
        let contained = tab.tool == CanvasTool::Terminal && tab.owner.is_some();
        let ticket = self.tab_ticket(tab).map(|ticket| ticket.title.clone());
        let label = h_flex()
            .gap_1p5()
            .child(tab.tool.icon().small())
            .child(
                div()
                    .max_w(px(160.))
                    .truncate()
                    .child(title.unwrap_or_else(|| tab.label())),
            )
            .when(ticket.is_some(), |label| {
                label.child(
                    div()
                        .id(SharedString::from(format!("canvas-tab-worktree-{id}")))
                        .text_color(theme.muted_foreground)
                        .child(Icon::new(Lucide::GitBranch).xsmall())
                        .test_support(),
                )
            })
            .when(contained, |label| {
                label.child(
                    div()
                        .id(SharedString::from(format!("canvas-tab-container-{id}")))
                        .text_color(theme.muted_foreground)
                        .child(Icon::new(Lucide::Container).xsmall())
                        .tooltip(|window, cx| {
                            gpui_kit::component::tooltip::Tooltip::new(
                                "Runs in the session's container",
                            )
                            .build(window, cx)
                        }),
                )
            })
            .when(dirty, |label| {
                label.child(
                    div()
                        .id(SharedString::from(format!("canvas-tab-unsaved-{id}")))
                        .size(px(6.))
                        .rounded_full()
                        .bg(theme.foreground)
                        .tooltip(|window, cx| {
                            gpui_kit::component::tooltip::Tooltip::new("Unsaved changes")
                                .build(window, cx)
                        }),
                )
            });
        let tip = tab
            .path
            .as_ref()
            .map(|path| path.to_string_lossy().into_owned())
            .or_else(|| tab.url.clone().filter(|url| url != "about:blank"))
            .map(|tip| match &ticket {
                Some(title) => format!("{tip}\nIn the worktree of “{title}”"),
                None => tip,
            });
        match tip {
            Some(path) => {
                let path = SharedString::from(path);
                label
                    .id(SharedString::from(format!("canvas-tab-label-{id}")))
                    .tooltip(move |window, cx| {
                        gpui_kit::component::tooltip::Tooltip::new(path.clone()).build(window, cx)
                    })
                    .into_any_element()
            }
            None => label.into_any_element(),
        }
    }

    /// A tab in the canvas's strip: a click shows it, a middle-click or its
    /// × closes it, and its menu has the rest.
    fn canvas_tab_chip(
        &self,
        tab: &CanvasTab,
        selected: bool,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let id = tab.id.clone();
        let label = self.canvas_tab_label(tab, theme, cx);
        let menu = self.canvas_tab_menu(&id, cx);
        let group = SharedString::from(format!("canvas-tab-{id}"));
        let close = Button::new(SharedString::from(format!("canvas-close-{id}")))
            .icon(Icon::new(Lucide::X).size(px(12.)))
            .xsmall()
            .ghost()
            .size(px(20.))
            .min_w(px(20.))
            .accessibility_label("Close tab")
            .map(|close| {
                if selected {
                    close.tooltip_with_action(
                        "Close tab",
                        &crate::CloseCanvasTab,
                        Some(canvas::CONTEXT),
                    )
                } else {
                    close.tooltip("Close tab")
                }
            })
            .on_click(cx.listener({
                let id = id.clone();
                move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.request_close_canvas_tab(&id, window, cx);
                }
            }));
        h_flex()
            .id(group.clone())
            .group(group.clone())
            .flex_shrink_0()
            .h(px(design::COMPACT_CONTROL))
            .pl_2()
            .pr_1()
            .gap_1()
            .rounded(theme.radius)
            .text_sm()
            .cursor_pointer()
            .map(|d| {
                if selected {
                    d.bg(theme.background).text_color(theme.foreground)
                } else {
                    d.text_color(theme.muted_foreground)
                        .hover(|d| d.bg(theme.sidebar_accent.opacity(0.5)))
                }
            })
            // A middle-click closes the tab: pressed and released on
            // it, not dragged in from elsewhere.
            .on_mouse_down(
                MouseButton::Middle,
                cx.listener({
                    let id = id.clone();
                    move |this, _, _, _| this.canvas.middle_press = Some(id.clone())
                }),
            )
            .on_mouse_up(
                MouseButton::Middle,
                cx.listener({
                    let id = id.clone();
                    move |this, _, window, cx| {
                        if this.canvas.middle_press.take() == Some(id.clone()) {
                            cx.stop_propagation();
                            this.request_close_canvas_tab(&id, window, cx);
                        }
                    }
                }),
            )
            .on_mouse_up_out(
                MouseButton::Middle,
                cx.listener({
                    let id = id.clone();
                    move |this, _, _, _| {
                        if this.canvas.middle_press.as_ref() == Some(&id) {
                            this.canvas.middle_press = None;
                        }
                    }
                }),
            )
            .on_click(cx.listener(move |this, _, window, cx| {
                if !this.canvas_tab_on_screen(&id) {
                    this.keep_canvas_focus(window, cx);
                }
                this.update_canvas_tabs(cx, |tabs| tabs.select(&id));
            }))
            .child(label)
            // Only the shown tab keeps its × in sight; the rest show
            // theirs on hover.
            .child(
                div()
                    .when(!selected, |d| {
                        d.opacity(0.).group_hover(group, |d| d.opacity(1.))
                    })
                    .child(close),
            )
            .context_menu(menu)
    }

    pub(super) fn render_canvas(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let policy = if self.panel_drag.is_some() {
            crate::motion::snap()
        } else {
            crate::motion::normal(cx)
        };
        let open = self.settings.ui.canvas_open;
        let t = crate::motion::progress("canvas-open", open, policy, window, cx);
        if open || t <= 0. {
            self.canvas_closing_from = None;
        }
        if !open && t <= 0. {
            return None;
        }
        let scope = self.canvas_scope(cx);
        let theme = cx.theme().clone();
        let tabs = self
            .settings
            .ui
            .canvas_tabs
            .get(&scope)
            .cloned()
            .unwrap_or_default();
        let active = tabs.active_tab().cloned();

        // The canvas's stretch of the header band: whose it is, pill tabs, the
        // add menu, and at the far end the button hiding the canvas.
        let mut strip = h_flex()
            .id("canvas-tabs")
            .flex_shrink(1.)
            .min_w_0()
            .gap_1()
            .overflow_x_scroll()
            .track_scroll(&self.canvas.tabs_scroll);
        // A tab just opened or switched to is in sight.
        if self.canvas.tab_shown.as_ref().map(|(id, _)| id) != active.as_ref().map(|tab| &tab.id)
            && let Some(ix) = tabs
                .tabs
                .iter()
                .position(|tab| Some(&tab.id) == active.as_ref().map(|a| &a.id))
        {
            self.canvas.tabs_scroll.scroll_to_item(ix);
        }
        for tab in &tabs.tabs {
            let selected = active.as_ref().is_some_and(|a| a.id == tab.id);
            strip = strip.child(self.canvas_tab_chip(tab, selected, &theme, cx));
        }
        let header = design::header_bar(cx)
            .px_2()
            .gap_1()
            .child(self.canvas_place_chip(&scope, cx))
            .child(main_header::tool_divider(cx))
            .child(strip)
            .child(self.add_tab_button(&scope, cx))
            .child(div().flex_1())
            .child(self.canvas_toggle(cx));

        // Switching tabs fades the new one in; tools are cached views, so
        // under a fading overlay rather than faded themselves. The first tab
        // shown is just there.
        let fade = active.as_ref().and_then(|tab| {
            if self.canvas.tab_shown.as_ref().map(|(id, _)| id) != Some(&tab.id) {
                let born = self
                    .canvas
                    .tab_shown
                    .is_some()
                    .then(|| crate::motion::now(cx));
                self.canvas.tab_shown = Some((tab.id.clone(), born));
            }
            let born = self.canvas.tab_shown.as_ref()?.1?;
            crate::motion::surface_fade(born, theme.background, window, cx)
        });
        let body = match active {
            Some(tab) => self.canvas_body(&tab, window, cx),
            None => v_flex()
                .flex_1()
                .items_center()
                .justify_center()
                .gap_3()
                .child(
                    div()
                        .text_sm()
                        .text_color(theme.muted_foreground)
                        .child("No tabs open"),
                )
                .child(h_flex().flex_wrap().justify_center().gap_2().children(
                    canvas_tools(&scope).iter().copied().map(|tool| {
                        crate::design::button(SharedString::from(format!(
                            "canvas-empty-{}",
                            tool.label()
                        )))
                        .icon(tool.icon())
                        .label(tool.label())
                        .small()
                        .secondary()
                        .on_click(cx.listener(
                            move |this, _, window, cx| this.add_canvas_tab(tool, window, cx),
                        ))
                    }),
                ))
                .into_any_element(),
        };

        // The canvas slides in and out at its own width, clipped, so its
        // tools don't rewrap on the way.
        let full = self
            .canvas_closing_from
            .unwrap_or_else(|| self.canvas_width(window));
        let canvas = v_flex()
            .relative()
            .w(px(full))
            .h_full()
            .flex_shrink_0()
            .when(
                self.canvas_hide_pending() || self.canvas_closing_from.is_some(),
                |d| d.opacity(resize_band::PENDING_OPACITY),
            )
            // No background: the window's (HoleBackground) shows here,
            // except where a page shows through.
            .child(header)
            // Focus stays out of the tab strip and the resize handle, so
            // clicking those keeps the cursor in the message box.
            .child(
                v_flex()
                    .key_context(canvas::CONTEXT)
                    .track_focus(&self.canvas.focus)
                    .on_action(cx.listener(|this, _: &crate::CloseCanvasTab, window, cx| {
                        this.close_active_canvas_tab(window, cx)
                    }))
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .child(body)
                    .children(fade),
            )
            .child(self.canvas_resize_handle(cx));
        if t >= 1. {
            return Some(canvas.into_any_element());
        }
        // It takes its width in the row at once as it shows, and keeps it
        // until it has slid away, so the main pane lays out once per slide.
        Some(
            div()
                .w(px(full))
                .h_full()
                .flex_shrink_0()
                .overflow_hidden()
                .child(canvas.left(px(full * (1. - t))))
                .into_any_element(),
        )
    }
}

/// What a terminal reopened or copied from a session whose container is gone
/// would be: a shell on this computer.
const CONTAINER_GONE: &str =
    "The terminal's session container is gone; open a new terminal instead";

/// The tools new tabs of `scope` may have: the shared canvas has no folder,
/// to-dos or processes of its own.
pub(super) fn canvas_tools(scope: &str) -> &'static [CanvasTool] {
    if scope == SHARED_SCOPE {
        &[CanvasTool::Browser, CanvasTool::Terminal]
    } else {
        &CanvasTool::ALL
    }
}

/// A row of the add menu or of a tab's menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum MenuRow {
    Add(CanvasTool),
    Close,
    CloseOthers,
    CloseRight,
    CloseAll,
    Duplicate,
    Reload,
    Copy,
    Reopen,
    Separator,
}

/// The add menu's rows for `tools`, in order.
pub(super) fn add_menu_rows(tools: &[CanvasTool]) -> Vec<MenuRow> {
    tools
        .iter()
        .copied()
        .map(MenuRow::Add)
        .chain([MenuRow::Separator, MenuRow::Reopen])
        .collect()
}

/// The rows of `tab`'s menu, in order: Reload only for a page, Copy only
/// when there is something to copy.
pub(super) fn tab_menu_rows(tab: &CanvasTab) -> Vec<MenuRow> {
    let mut rows = vec![
        MenuRow::Close,
        MenuRow::CloseOthers,
        MenuRow::CloseRight,
        MenuRow::CloseAll,
        MenuRow::Separator,
        MenuRow::Duplicate,
    ];
    if tab.tool == CanvasTool::Browser {
        rows.push(MenuRow::Reload);
    }
    if copy_text(tab).is_some() {
        rows.push(MenuRow::Copy);
    }
    rows.extend([MenuRow::Separator, MenuRow::Reopen]);
    rows
}

/// The label of `tab`'s Copy row and what it copies: a page's address, else
/// the tab's file or folder.
fn copy_text(tab: &CanvasTab) -> Option<(&'static str, String)> {
    match tab.tool {
        CanvasTool::Browser => tab
            .url
            .clone()
            .filter(|url| url != "about:blank")
            .map(|url| ("Copy URL", url)),
        _ => tab
            .path
            .as_ref()
            .map(|path| ("Copy path", path.to_string_lossy().into_owned())),
    }
}

/// Adds `rows` to `menu`, the item of each from `item`.
fn fill_menu(
    menu: PopupMenu,
    rows: Vec<MenuRow>,
    item: impl Fn(MenuRow) -> PopupMenuItem,
) -> PopupMenu {
    rows.into_iter().fold(menu, |menu, row| match row {
        MenuRow::Separator => menu.separator(),
        row => menu.item(item(row)),
    })
}

/// Reopen closed tab, offered by the add menu and a tab's menu; disabled
/// while the current scope has none.
fn reopen_item(workspace: &WeakEntity<Workspace>, cx: &App) -> PopupMenuItem {
    let can_reopen = workspace
        .upgrade()
        .is_some_and(|this| this.read(cx).can_reopen_canvas_tab(cx));
    let workspace = workspace.clone();
    PopupMenuItem::new("Reopen closed tab")
        .icon(Icon::new(Lucide::RotateCcw))
        .disabled(!can_reopen)
        .on_click(move |_, window, cx| {
            workspace
                .update(cx, |this, cx| this.reopen_canvas_tab(window, cx))
                .ok();
        })
}

/// The cache bounds of a canvas tool: the whole body.
fn tool_style() -> StyleRefinement {
    StyleRefinement::default().size_full()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn dragged_width_clamps_and_hides() {
        assert_eq!(canvas_landing(100., 1000.).width(), None);
        assert_eq!(
            canvas_landing(200., 1000.).width(),
            Some(design::CANVAS_MIN_WIDTH)
        );
        assert_eq!(canvas_landing(500., 1000.).width(), Some(500.));
        assert_eq!(canvas_landing(1200., 1000.).width(), Some(1000.));
    }

    #[::core::prelude::v1::test]
    fn canvas_leaves_the_main_pane_its_minimum() {
        // A wide window gives the canvas all but the sidebar and main minimum.
        assert_eq!(
            max_canvas_width(2000., 280.),
            2000. - 280. - design::MAIN_MIN_WIDTH
        );
        // A narrow one still lets it reach its own minimum.
        assert_eq!(max_canvas_width(800., 280.), design::CANVAS_MIN_WIDTH);
    }
}
