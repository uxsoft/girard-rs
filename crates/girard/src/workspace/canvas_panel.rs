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
    office_viewer::OfficeViewer,
    terminal::view::{TerminalEvent, TerminalView},
};
use crate::kanban::Ticket;
use crate::session::SessionSummary;
use crate::store::SessionRecord;

mod render;
mod tabs;
mod views;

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
    pub(super) office_viewers: HashMap<String, Entity<OfficeViewer>>,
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
    pub(super) subagent_panels:
        HashMap<String, Entity<crate::canvas::subagents_panel::SubagentsPanel>>,
    /// What Inspect (a subagent's launch id) or All in canvas (`None`)
    /// asked the Subagents tab to show for each session, by session id,
    /// until the tab has shown it.
    pub(super) subagent_selection: HashMap<String, Option<String>>,
    /// Browser tabs drawn so far.
    pub(super) browsers: HashMap<String, TabView<BrowserView>>,
    /// Pages opened for browser tabs not drawn yet: their scope and page.
    pub(super) browser_targets: HashMap<String, (String, Entity<gpui_web::WebView>)>,
    /// By session, the blank page opened for a `browser_open` that then
    /// couldn't reach the browser: the next one uses it.
    pub(super) spare_pages: HashMap<String, WeakEntity<gpui_web::WebView>>,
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
            office_viewers: HashMap::new(),
            file_editors: HashMap::new(),
            file_events: HashMap::new(),
            diff_viewers: HashMap::new(),
            file_explorers: HashMap::new(),
            terminals: HashMap::new(),
            processes: HashMap::new(),
            findings_panels: HashMap::new(),
            findings_items: HashMap::new(),
            subagent_panels: HashMap::new(),
            subagent_selection: HashMap::new(),
            browsers: HashMap::new(),
            browser_targets: HashMap::new(),
            spare_pages: HashMap::new(),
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
        self.office_viewers.retain(|id, _| open(id));
        self.file_editors.retain(|id, _| open(id));
        self.file_events.retain(|id, _| open(id));
        self.diff_viewers.retain(|id, _| open(id));
        self.file_explorers.retain(|id, _| open(id));
        self.terminals.retain(|id, _| open(id));
        self.processes.retain(|id, _| open(id));
        self.findings_panels.retain(|id, _| open(id));
        self.subagent_panels.retain(|id, _| open(id));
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

/// The narrowest and widest the canvas gets in a row `row` px wide beside a
/// `sidebar` px sidebar. They keep to [`max_canvas_width`] and the canvas's
/// own minimum, except in a row too narrow for both that minimum and the
/// main pane's: there the canvas and the main pane share what's left, so
/// neither runs off the window.
fn canvas_limits(row: f32, sidebar: f32) -> (f32, f32) {
    let left = (row - sidebar).max(0.);
    let min = design::CANVAS_MIN_WIDTH.min(left / 2.);
    (min, max_canvas_width(row, sidebar).min(left - min).max(min))
}

/// The canvas's width for a saved `width` in a row `row` px wide beside a
/// `sidebar` px sidebar: `width` within [`canvas_limits`].
fn fitted_canvas_width(width: f32, row: f32, sidebar: f32) -> f32 {
    let (min, max) = canvas_limits(row, sidebar);
    width.clamp(min, max)
}

/// Where a canvas drag to `width` px from the window's right edge lands in
/// a row `row` px wide beside a `sidebar` px sidebar: within the same
/// [`canvas_limits`] the canvas is drawn at.
fn canvas_landing(width: f32, row: f32, sidebar: f32) -> resize_band::Landing {
    let (min, max) = canvas_limits(row, sidebar);
    resize_band::Landing::of(width, (design::CANVAS_MIN_WIDTH / 2.).min(min), min, max)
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

    /// What the sidebar takes in the row now, which holds while it slides.
    fn canvas_sidebar(&self) -> f32 {
        self.sidebar_slot.max(design::SIDEBAR_RAIL)
    }

    /// The saved width, narrowed when the window can't spare it.
    fn canvas_width(&self, window: &Window) -> f32 {
        self.fit_canvas_width(
            self.settings
                .ui
                .canvas_width
                .unwrap_or(design::CANVAS_WIDTH),
            window,
        )
    }

    /// `width`, narrowed to what the window can spare the canvas now.
    pub(super) fn fit_canvas_width(&self, width: f32, window: &Window) -> f32 {
        let row = design::units(window.viewport_size().width);
        fitted_canvas_width(width, row, self.canvas_sidebar())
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
        let landing = canvas_landing(width, row, self.canvas_sidebar());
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
        let (row, sidebar) = (2000., 280.);
        assert_eq!(canvas_landing(100., row, sidebar).width(), None);
        assert_eq!(
            canvas_landing(200., row, sidebar).width(),
            Some(design::CANVAS_MIN_WIDTH)
        );
        assert_eq!(canvas_landing(500., row, sidebar).width(), Some(500.));
        assert_eq!(
            canvas_landing(5000., row, sidebar).width(),
            Some(max_canvas_width(row, sidebar))
        );
    }

    #[::core::prelude::v1::test]
    fn a_drag_in_a_narrow_window_lands_where_the_canvas_is_drawn() {
        // A row too narrow for both minimums: dragging wide lands on the
        // shared width the canvas is drawn at, not on a minimum that would
        // push the main pane off the window.
        for (row, sidebar) in [(760., 296.), (600., 296.)] {
            let drawn = fitted_canvas_width(5000., row, sidebar);
            for width in [drawn, 400., 5000.] {
                let landed = canvas_landing(width, row, sidebar).width().unwrap();
                assert_eq!(landed, fitted_canvas_width(landed, row, sidebar));
                assert!(sidebar + landed * 2. <= row, "{row} {width} {landed}");
            }
            assert_eq!(canvas_landing(5000., row, sidebar).width(), Some(drawn));
        }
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

    #[::core::prelude::v1::test]
    fn a_narrow_window_shares_the_row_rather_than_overflowing() {
        // Room for everything: the saved width, within the limits.
        assert_eq!(fitted_canvas_width(480., 2000., 280.), 480.);
        assert_eq!(
            fitted_canvas_width(100., 2000., 280.),
            design::CANVAS_MIN_WIDTH
        );
        assert_eq!(
            fitted_canvas_width(5000., 2000., 280.),
            2000. - 280. - design::MAIN_MIN_WIDTH
        );
        // Room for the canvas's minimum, not the main pane's: the minimum.
        assert_eq!(
            fitted_canvas_width(480., 1000., 296.),
            design::CANVAS_MIN_WIDTH
        );
        // Too little for the canvas's minimum beside the main pane: they
        // share it, and the row never overflows.
        for (row, sidebar) in [(760., 296.), (506., 296.), (300., 296.)] {
            let canvas = fitted_canvas_width(480., row, sidebar);
            assert_eq!(canvas, (row - sidebar) / 2.);
            assert!(sidebar + canvas * 2. <= row);
        }
    }
}
