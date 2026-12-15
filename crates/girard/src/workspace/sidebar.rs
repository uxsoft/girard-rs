use super::flags;
use crate::design::px;

mod remote_tree;
use super::*;
use gpui_kit::component::button::Button;

/// What the sidebar shows for an automation.
#[derive(Clone)]
struct AutomationRow {
    id: String,
    project_id: Option<String>,
    session: Option<Entity<Session>>,
    name: String,
    active: bool,
    status: Status,
    /// When it runs next; `None` while paused.
    next_run: Option<chrono::DateTime<chrono::Utc>>,
    last_run: Option<chrono::DateTime<chrono::Utc>>,
    /// Whether it is switched on, as opposed to just having no next run.
    enabled: bool,
    flagged: bool,
    /// Its last run finished unseen.
    unseen: bool,
}

impl AutomationRow {
    fn tooltip(&self) -> String {
        match self.next_run {
            Some(at) => format!(
                "{} · Next run {}",
                self.name,
                crate::wakeups::format_local(at)
            ),
            None => format!("{} · Paused", self.name),
        }
    }
}

/// The automations the panel lists, each group in its own order.
#[derive(Default)]
struct AutomationGroups {
    needs_you: Vec<AutomationRow>,
    running: Vec<AutomationRow>,
    scheduled: Vec<AutomationRow>,
    paused: Vec<AutomationRow>,
}

impl AutomationGroups {
    /// Every row, in the order the panel lists them.
    fn into_rows(self) -> impl Iterator<Item = AutomationRow> {
        self.needs_you
            .into_iter()
            .chain(self.running)
            .chain(self.scheduled)
            .chain(self.paused)
    }
}

/// A project's sessions as its panel lists them; those of a group by most
/// recently updated. Idle Done tickets aren't listed at all.
#[derive(Default)]
struct ProjectGroups {
    orchestrator: Option<Entity<Session>>,
    needs_you: Vec<ProjectRow>,
    working: Vec<ProjectRow>,
    /// Idle ones whose last turn finished unseen.
    finished: Vec<ProjectRow>,
    idle: Vec<ProjectRow>,
}

/// How much further in a code review's row starts than its ticket's.
const NESTED_INDENT: f32 = 12.;

/// How wide a row's project name may grow where its age goes, so the
/// session's own title keeps the room.
const TAG_MAX_WIDTH: f32 = 88.;

/// The side of a project row's fold button.
const TREE_FOLD: f32 = 20.;

/// The space before and after a project row's fold button.
const TREE_GAP: f32 = 4.;

/// How much further an unfolded project's rows start than its own, so their
/// icons line up with its picture.
const TREE_INDENT: f32 = TREE_FOLD + 2. * TREE_GAP - 8.;

/// A session the panel lists, with the code review of its ticket nested
/// under it.
#[derive(Clone, Debug, PartialEq)]
struct ProjectRow<S = Entity<Session>> {
    session: S,
    reviewer: Option<S>,
}

/// A row as the panel draws it: `nested` under the row above when it is
/// that ticket's code review.
#[derive(Clone, Debug, PartialEq)]
struct ListedRow<S = Entity<Session>> {
    session: S,
    nested: bool,
}

impl<S: Clone> ProjectRow<S> {
    fn plain(session: S) -> Self {
        Self {
            session,
            reviewer: None,
        }
    }

    /// Its session, then its code review nested under it.
    fn listed(&self) -> impl Iterator<Item = ListedRow<S>> + '_ {
        let session = ListedRow {
            session: self.session.clone(),
            nested: false,
        };
        let reviewer = self.reviewer.iter().map(|r| ListedRow {
            session: r.clone(),
            nested: true,
        });
        std::iter::once(session).chain(reviewer)
    }

    /// What a search lists of it: a hit brings its code review along,
    /// nested; a review that matches alone is listed on its own.
    fn search(&self, hit: impl Fn(&S) -> bool) -> Vec<ListedRow<S>> {
        if hit(&self.session) {
            return self.listed().collect();
        }
        self.reviewer
            .iter()
            .filter(|r| hit(r))
            .map(|r| ListedRow {
                session: r.clone(),
                nested: false,
            })
            .collect()
    }
}

/// Every row of `rows`, in order, code reviews under their tickets.
fn listed<S: Clone>(rows: &[ProjectRow<S>]) -> impl Iterator<Item = ListedRow<S>> + '_ {
    rows.iter().flat_map(ProjectRow::listed)
}

/// Where the tree draws a session's row: in the Needs you list on top, or
/// below it, under a project, among the automations or in a search. What
/// waits for you is drawn in both while its project is unfolded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum RowPlace {
    Top,
    Below,
}

/// A row of the Needs you list at the top of the tree.
enum Waiting {
    /// A session of the project, by id, with its code review nested.
    Project(String, ProjectRow),
    Automation(AutomationRow),
    SkillsSync(Entity<Session>),
}

/// What the tree lists without a search, gathered once for a draw.
struct Tree {
    /// Every project's id, by name, with its sessions grouped.
    projects: Vec<(String, ProjectGroups)>,
    automations: AutomationGroups,
    skills_sync: Option<Entity<Session>>,
}

impl Tree {
    /// What waits for you across every project and automation, newest
    /// first, as the top of the tree lists it.
    fn needs_you(&self, cx: &App) -> Vec<Waiting> {
        let mut rows: Vec<(Option<chrono::DateTime<chrono::Utc>>, Waiting)> = Vec::new();
        for (project, groups) in &self.projects {
            let orchestrator = groups
                .orchestrator
                .clone()
                .filter(|o| listed_on_top(o, cx))
                .map(ProjectRow::plain);
            for row in orchestrator
                .into_iter()
                .chain(groups.needs_you.iter().cloned())
            {
                let at = row.session.read(cx).record.updated_at;
                rows.push((Some(at), Waiting::Project(project.clone(), row)));
            }
        }
        for row in &self.automations.needs_you {
            let at = row.session.as_ref().map(|s| s.read(cx).record.updated_at);
            rows.push((at.or(row.last_run), Waiting::Automation(row.clone())));
        }
        if let Some(session) = self
            .skills_sync
            .clone()
            .filter(|s| urgency(s.read(cx).status()) == 2)
        {
            let at = session.read(cx).record.updated_at;
            rows.push((Some(at), Waiting::SkillsSync(session)));
        }
        rows.sort_by_key(|(at, _)| std::cmp::Reverse(*at));
        rows.into_iter().map(|(_, row)| row).collect()
    }
}

/// The rows an unfolded project lists under its own: all of its sessions,
/// what waits for you included, though the top of the tree lists that too.
fn tree_rows(groups: &ProjectGroups) -> Vec<ListedRow> {
    let orchestrator = groups.orchestrator.clone().map(|session| ListedRow {
        session,
        nested: false,
    });
    orchestrator
        .into_iter()
        .chain(listed(&groups.needs_you))
        .chain(listed(&groups.working))
        .chain(listed(&groups.finished))
        .chain(listed(&groups.idle))
        .collect()
}

/// What a project's sessions add up to, a ticket and its code review once by
/// the more urgent of the two; its automations are listed apart, so they
/// count apart.
fn sessions_summary(groups: &ProjectGroups, cx: &App) -> Summary {
    let status = |row: &ProjectRow| {
        let reviewer = row.reviewer.as_ref().map(|r| r.read(cx).status());
        row_status(row.session.read(cx).status(), reviewer)
    };
    let orchestrator = groups
        .orchestrator
        .iter()
        .filter(|o| finished_unseen(o.read(cx)))
        .count();
    let summary = summarize(
        groups
            .orchestrator
            .iter()
            .map(|o| o.read(cx).status())
            .chain(
                groups
                    .needs_you
                    .iter()
                    .chain(&groups.working)
                    .chain(&groups.idle)
                    .map(status),
            ),
    );
    Summary {
        finished: groups.finished.len() + orchestrator,
        ..summary
    }
}

/// Whether `session`'s row says it finished out of view.
pub(super) fn finished_unseen(session: &Session) -> bool {
    session.record.unseen
        && session.status() == Status::Idle
        && session.record.ticket != Some(crate::session::TicketPhase::Done)
}

/// The groups of a project's sessions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Group {
    NeedsYou,
    Working,
    Finished,
    Idle,
    Done,
}

/// How much a status asks of you.
/// Whether a project's orchestrator goes in the Needs you list: it waits
/// for you, or it is using your computer.
fn listed_on_top(session: &Entity<Session>, cx: &App) -> bool {
    let s = session.read(cx);
    urgency(s.status()) == 2 || crate::computer_use::indicator::is_using(s.id(), cx)
}

fn urgency(status: Status) -> u8 {
    match status {
        Status::NeedsInput | Status::Error => 2,
        Status::Working => 1,
        Status::Idle => 0,
    }
}

/// The more urgent of a session's own and its code review's status, which
/// its row shows and the rail counts.
fn row_status(own: Status, reviewer: Option<Status>) -> Status {
    reviewer
        .filter(|r| urgency(*r) > urgency(own))
        .unwrap_or(own)
}

/// Where a session goes, by the more urgent of its own and its code
/// review's status; a Done ticket is only left out while both are idle.
fn group_of(own: Status, reviewer: Option<Status>, done: bool, unseen: bool) -> Group {
    match row_status(own, reviewer) {
        Status::NeedsInput | Status::Error => Group::NeedsYou,
        Status::Working => Group::Working,
        Status::Idle if done => Group::Done,
        Status::Idle if unseen => Group::Finished,
        Status::Idle => Group::Idle,
    }
}

/// What a rail tile says about the sessions behind it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Summary {
    /// The most urgent status.
    pub(super) status: Status,
    /// How many wait for you.
    pub(super) waiting: usize,
    pub(super) working: usize,
    pub(super) failed: usize,
    /// How many finished out of view.
    pub(super) finished: usize,
}

impl Summary {
    /// `name`, with what its sessions are up to.
    fn tooltip(&self, name: &str) -> String {
        let parts: Vec<String> = [
            (self.waiting, "Review"),
            (self.working, "working"),
            (self.failed, "failed"),
            (self.finished, "finished"),
        ]
        .into_iter()
        .filter(|(count, _)| *count > 0)
        .map(|(count, what)| format!("{count} {what}"))
        .collect();
        match parts.is_empty() {
            true => name.to_string(),
            false => format!("{name}: {}", parts.join(", ")),
        }
    }
}

/// The payload a sidebar edge drag carries; the handle itself is the
/// affordance, so it draws nothing.
#[derive(Clone)]
pub(super) struct SidebarResize;

impl Render for SidebarResize {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        Empty
    }
}

/// The sidebar as a view of its own, so the workspace can reuse its last
/// drawing: it redraws when the workspace notifies (which session summaries
/// gate) and while it shows a working session's spinner, every
/// [`design::SPINNER_STEP`].
pub(super) struct SidebarView {
    workspace: WeakEntity<Workspace>,
    /// Turns the spinners while any shows.
    ticker: design::SpinTicker,
    _observe: Subscription,
}

impl SidebarView {
    pub(super) fn new(workspace: &Entity<Workspace>, cx: &mut Context<Self>) -> Self {
        Self {
            workspace: workspace.downgrade(),
            ticker: design::SpinTicker::default(),
            _observe: cx.observe(workspace, |_, _, cx| cx.notify()),
        }
    }
}

impl Render for SidebarView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::perf::count(crate::perf::Counter::SidebarRender);
        let _span = crate::perf::span("render_sidebar");
        let Some(workspace) = self.workspace.upgrade() else {
            return Empty.into_any_element();
        };
        let (sidebar, spinning) = workspace.update(cx, |this, cx| {
            this.sidebar_spinning = false;
            let sidebar = this.render_sidebar(window, cx);
            (sidebar, this.sidebar_spinning)
        });
        self.ticker.spin(spinning, cx);
        sidebar
    }
}

/// Which of a fold's hidden rows to draw at its progress `t`: none folded,
/// all unfolded, and while it moves only the first [`Unfolding::ROWS`], as
/// each frame builds them again; the rest show once it settles.
struct Unfolding {
    t: f32,
    drawn: usize,
}

impl Unfolding {
    /// More rows than the panel shows below a fold.
    const ROWS: usize = 12;

    fn new(t: f32) -> Self {
        Self { t, drawn: 0 }
    }

    /// Whether to draw the next hidden row.
    fn draws(&mut self) -> bool {
        if self.t >= 1. {
            return true;
        }
        self.drawn += 1;
        self.t > 0. && self.drawn <= Self::ROWS
    }
}

/// Where a sidebar drag to `pointer` px lands.
fn sidebar_landing(pointer: f32) -> resize_band::Landing {
    resize_band::Landing::of(
        pointer,
        (design::SIDEBAR_RAIL + design::SIDEBAR_MIN_WIDTH) / 2.,
        design::SIDEBAR_MIN_WIDTH,
        design::SIDEBAR_MAX_WIDTH,
    )
}

/// A status slot's mark, which differs in shape as well as color: an accent
/// spinner while working, an accent ring while waiting for you, a danger dot
/// on error, and nothing when idle.
pub(super) fn status_mark(status: Status, cx: &App) -> AnyElement {
    let brand = design::brand(cx);
    let dot = div().size(px(7.)).rounded_full();
    match status {
        Status::Working => design::stepped_spinner(brand.accent).into_any_element(),
        Status::NeedsInput => design::waiting_ring(cx).into_any_element(),
        Status::Error => dot.bg(cx.theme().danger).into_any_element(),
        Status::Idle => dot.into_any_element(),
    }
}

/// The badge that takes a row's age slot while a session waits for you.
pub(super) fn review_badge(label: String, cx: &App) -> Div {
    let brand = design::brand(cx);
    div()
        .px_1p5()
        .rounded(px(4.))
        .bg(brand.accent_soft)
        .text_color(brand.accent_text)
        .text_xs()
        .font_semibold()
        .child(label)
}

/// What `statuses` add up to.
fn summarize(statuses: impl IntoIterator<Item = Status>) -> Summary {
    let statuses: Vec<Status> = statuses.into_iter().collect();
    let count = |status| statuses.iter().filter(|s| **s == status).count();
    Summary {
        status: [Status::NeedsInput, Status::Error, Status::Working]
            .into_iter()
            .find(|s| statuses.contains(s))
            .unwrap_or(Status::Idle),
        waiting: count(Status::NeedsInput),
        working: count(Status::Working),
        failed: count(Status::Error),
        finished: 0,
    }
}

/// A full-width button in the panel's empty states, its icon and label at the
/// start.
fn panel_action(id: &'static str, label: &'static str, icon: impl Into<Icon>) -> Button {
    crate::design::button(id)
        .secondary()
        .small()
        .w_full()
        .justify_start()
        .accessibility_label(label)
        .child(
            h_flex()
                .w_full()
                .gap_2()
                .child(icon.into().size(px(design::ROW_ICON)))
                .child(label),
        )
}

/// A project's initial, for where it has no icon.
fn project_initial(name: &str) -> String {
    name.chars()
        .find(|c| c.is_alphanumeric())
        .map(|c| c.to_uppercase().collect())
        .unwrap_or_else(|| "·".into())
}

/// Where `query`, which is lower case, first occurs in `title`, ignoring case.
fn title_match(title: &str, query: &str) -> Option<std::ops::Range<usize>> {
    if query.is_empty() {
        return None;
    }
    title.char_indices().find_map(|(start, _)| {
        let mut wanted = query.chars();
        let mut end = start;
        for c in title[start..].chars() {
            for lower in c.to_lowercase() {
                if wanted.next() != Some(lower) {
                    return None;
                }
            }
            end += c.len_utf8();
            if wanted.as_str().is_empty() {
                return Some(start..end);
            }
        }
        None
    })
}

/// A project's small picture for the rows that name it: its icon, or its
/// initial.
pub(super) fn project_picture(
    icon: Option<PathBuf>,
    name: &str,
    size: f32,
    radius: Pixels,
    cx: &App,
) -> AnyElement {
    let theme = cx.theme();
    match icon {
        Some(icon) => img(icon)
            .size(px(size))
            .flex_shrink_0()
            .rounded(radius)
            .into_any_element(),
        None => div()
            .size(px(size))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .rounded(radius)
            .border_1()
            .border_color(theme.border)
            .text_size(px(size * 0.6))
            .font_semibold()
            .text_color(theme.muted_foreground)
            .child(project_initial(name))
            .into_any_element(),
    }
}

/// How many open menus are redrawing themselves, so a test can see that closing
/// one stops it.
#[cfg(test)]
pub(super) mod rail_menu_tickers {
    use std::cell::Cell;

    thread_local! {
        static RUNNING: Cell<isize> = const { Cell::new(0) };
    }

    pub(super) fn started() {
        RUNNING.set(RUNNING.get() + 1);
    }

    pub(super) fn stopped() {
        RUNNING.set(RUNNING.get() - 1);
    }

    pub(in crate::workspace) fn running() -> isize {
        RUNNING.get()
    }
}

/// How wide a collapsed tile's menu is.
const RAIL_MENU_WIDTH: f32 = 288.;

/// What a row of a collapsed tile's menu says about itself.
#[derive(Clone, Copy, PartialEq, Eq)]
enum RowMark {
    None,
    /// It's on screen.
    Current,
    /// It's what its project reopens.
    Last,
}

/// A collapsed tile: a button, so it opens a menu and tests can find it.
fn rail_menu_button(
    id: SharedString,
    name: String,
    tooltip: String,
    active: bool,
    theme: &Theme,
) -> Button {
    crate::design::button(id)
        .w(px(design::CONTROL + 4.))
        .h(px(design::CONTROL + 4.))
        .p_0()
        .ghost()
        .accessibility_label(name)
        .tooltip(tooltip)
        .when(active, |b| b.bg(theme.sidebar_accent))
}

/// A collapsed tile's menu before its rows: as wide as drawn, scrolling past
/// most of the window's height, and redrawing while it's open so its spinners
/// turn and its marks keep up with their sessions.
fn rail_menu(menu: PopupMenu, window: &Window, cx: &mut Context<PopupMenu>) -> PopupMenu {
    cx.spawn(async move |menu, cx| {
        #[cfg(test)]
        rail_menu_tickers::started();
        loop {
            cx.background_executor().timer(design::SPINNER_STEP).await;
            if menu.update(cx, |_, cx| cx.notify()).is_err() {
                break;
            }
        }
        #[cfg(test)]
        rail_menu_tickers::stopped();
    })
    .detach();
    menu.min_w(px(RAIL_MENU_WIDTH))
        .max_w(px(RAIL_MENU_WIDTH))
        .max_h(window.viewport_size().height * 0.8)
        .scrollable(true)
}

/// A row of a collapsed tile's menu: `icon`, `title`, then `trailing`, on the
/// selection fill while marked.
fn menu_row(
    icon: AnyElement,
    title: String,
    flag: Option<AnyElement>,
    trailing: Vec<AnyElement>,
    mark: RowMark,
    cx: &App,
) -> Div {
    let theme = cx.theme();
    // From no width of its own: the menu item's wrapper would otherwise grow
    // to the whole title, past the menu's edge, rather than cut it short.
    h_flex()
        .w_0()
        .flex_1()
        .min_w_0()
        .gap_2()
        .items_center()
        .text_sm()
        .when(mark != RowMark::None, |d| {
            d.mx(px(-6.))
                .px(px(6.))
                .h(px(design::COMPACT_CONTROL))
                .rounded(theme.radius)
                .bg(theme.sidebar_accent)
                .font_medium()
        })
        .child(
            div()
                .w(px(design::ROW_ICON))
                .flex_shrink_0()
                .flex()
                .justify_center()
                .child(icon),
        )
        .child(div().flex_1().min_w_0().truncate().child(title))
        .children(flag)
        .child(
            h_flex()
                .flex_shrink_0()
                .gap_1p5()
                .items_center()
                .text_xs()
                .font_normal()
                .text_color(theme.muted_foreground)
                .when(mark == RowMark::Last, |d| d.child("Last view"))
                .when(mark != RowMark::Last, |d| d.children(trailing)),
        )
}

/// A session's row in a collapsed tile's menu, its status kept live while the
/// menu stays open. `title` stands in for the session's own; a `nested` row is
/// a code review, indented under its ticket's.
fn session_menu_row(
    session: Entity<Session>,
    title: Option<&'static str>,
    badge: bool,
    flagged: bool,
    mark: RowMark,
    nested: bool,
    workspace: WeakEntity<Workspace>,
) -> PopupMenuItem {
    let opened = session.clone();
    PopupMenuItem::element(move |_, cx| {
        let s = session.read(cx);
        let status = s.status();
        let icon = if status != Status::Idle {
            status_mark(status, cx)
        } else if finished_unseen(s) {
            unseen::finished_mark(cx).into_any_element()
        } else if nested {
            Icon::new(Lucide::CornerDownRight)
                .size(px(design::ROW_ICON))
                .text_color(cx.theme().muted_foreground)
                .into_any_element()
        } else if s.record.project_orchestrator {
            Icon::new(Lucide::House)
                .size(px(design::ROW_ICON))
                .into_any_element()
        } else if s.record.skills_sync {
            Icon::new(Lucide::GitBranch)
                .size(px(design::ROW_ICON))
                .into_any_element()
        } else {
            let agent = s.record.setup.agent.as_deref().and_then(|id| {
                let hub = crate::agents::try_hub(cx)?;
                Some(hub.read(cx).get(id)?.icon.clone())
            });
            match agent {
                Some(icon) => {
                    crate::agent_picker::agent_icon(icon, px(design::ROW_ICON)).into_any_element()
                }
                None => harness_icon(s.record.setup.harness)
                    .size(px(design::ROW_ICON))
                    .into_any_element(),
            }
        };
        let trailing = if badge && status == Status::NeedsInput {
            review_badge("Review".into(), cx).into_any_element()
        } else {
            crate::text::ago(s.record.updated_at).into_any_element()
        };
        let flag = flagged.then(|| flags::flag_mark(format!("menu-flag-{}", s.id()), cx));
        let id = SharedString::from(format!("rail-menu-session-{}", s.id()));
        let row = menu_row(
            icon,
            title.map_or_else(|| s.record.title.clone(), str::to_string),
            flag,
            vec![trailing],
            mark,
            cx,
        );
        // A marked row already pads its fill.
        match (nested, mark) {
            (false, _) => row,
            (true, RowMark::None) => row.pl(px(NESTED_INDENT)),
            (true, _) => row.pl(px(6. + NESTED_INDENT)),
        }
        .id(id)
        .test_support()
    })
    .on_click(move |_, window, cx| {
        workspace
            .update(cx, |w, cx| w.activate(opened.clone(), window, cx))
            .ok();
    })
}

/// An automation's row in a collapsed tile's menu; `tag` is the picture and
/// name of the project it names.
fn automation_menu_row(
    row: AutomationRow,
    tag: Option<(Option<PathBuf>, String)>,
    workspace: WeakEntity<Workspace>,
) -> PopupMenuItem {
    const TAG: f32 = 14.;
    let AutomationRow {
        id,
        session,
        name,
        status,
        next_run,
        last_run,
        active,
        unseen,
        ..
    } = row;
    let row_id = SharedString::from(format!("rail-menu-automation-{id}"));
    let opened = session.clone();
    PopupMenuItem::element(move |_, cx| {
        let status = session
            .as_ref()
            .map_or(status, |session| session.read(cx).status());
        let icon = match status {
            Status::Idle if unseen => unseen::finished_mark(cx).into_any_element(),
            Status::Idle => Icon::new(Lucide::CalendarClock)
                .size(px(design::ROW_ICON))
                .into_any_element(),
            status => status_mark(status, cx),
        };
        let when = match status {
            Status::NeedsInput => review_badge("Review".into(), cx).into_any_element(),
            Status::Idle => next_run
                .map_or_else(|| "Paused".to_string(), crate::text::until)
                .into_any_element(),
            _ => last_run
                .map(crate::text::ago)
                .unwrap_or_default()
                .into_any_element(),
        };
        let picture = tag
            .clone()
            .map(|(icon, name)| project_picture(icon, &name, TAG, px(4.), cx));
        let mut trailing = vec![when];
        trailing.extend(picture);
        menu_row(
            icon,
            name.clone(),
            None,
            trailing,
            if active {
                RowMark::Current
            } else {
                RowMark::None
            },
            cx,
        )
        .id(row_id.clone())
        .test_support()
    })
    .disabled(opened.is_none())
    .on_click(move |_, window, cx| {
        if let Some(session) = &opened {
            workspace
                .update(cx, |w, cx| w.activate(session.clone(), window, cx))
                .ok();
        }
    })
}

/// The name a collapsed tile's menu starts with.
fn menu_heading(name: String) -> PopupMenuItem {
    PopupMenuItem::element(move |_, _| div().font_semibold().child(name.clone())).disabled(true)
}

/// A group's heading in a collapsed tile's menu.
fn menu_group(label: &'static str, count: usize, hot: bool) -> PopupMenuItem {
    PopupMenuItem::element(move |_, cx| group_label(label, count, hot, cx).mt_0().px_0())
        .disabled(true)
}

/// A group's heading in the panel, with how many it holds: an accent badge
/// for what needs you, muted otherwise.
fn group_label(label: impl Into<SharedString>, count: usize, hot: bool, cx: &App) -> Div {
    let theme = cx.theme();
    let label = label.into();
    h_flex()
        .h(px(design::COMPACT_CONTROL))
        .flex_shrink_0()
        .mt_1()
        .px_2()
        .gap_1p5()
        .items_center()
        .text_xs()
        .font_medium()
        .text_color(theme.muted_foreground)
        .map(|d| match hot {
            true => d
                .child(
                    div()
                        .text_color(theme.foreground)
                        .font_semibold()
                        .child(label),
                )
                .child(review_badge(count.to_string(), cx)),
            false => d.child(label).child(count.to_string()),
        })
}

impl Workspace {
    /// What the sessions of a project add up to: its rows as the panel
    /// lists them, a ticket and its code review counting once by the more
    /// urgent of the two, and its automations.
    pub(super) fn project_summary(&self, project_id: &str, cx: &App) -> Summary {
        let rows = self.project_rows(project_id, cx);
        let automations: Vec<_> = self
            .sessions
            .iter()
            .map(|s| s.read(cx))
            .filter(|s| {
                s.record.project_id.as_deref() == Some(project_id)
                    && s.record.automation_id.is_some()
            })
            .collect();
        let finished = rows
            .iter()
            .map(|row| row.session.read(cx))
            .chain(automations.iter().copied())
            .filter(|s| finished_unseen(s))
            .count();
        let summary = summarize(
            rows.iter()
                .map(|row| {
                    let reviewer = row.reviewer.as_ref().map(|r| r.read(cx).status());
                    row_status(row.session.read(cx).status(), reviewer)
                })
                .chain(automations.iter().map(|s| s.status())),
        );
        Summary {
            finished,
            ..summary
        }
    }

    /// What every automation and the skills sync chat add up to.
    pub(super) fn automations_summary(&self, cx: &App) -> Summary {
        let runs: Vec<_> = self
            .sessions
            .iter()
            .map(|s| s.read(cx))
            .filter(|s| s.record.automation_id.is_some() || s.record.skills_sync)
            .collect();
        Summary {
            finished: runs.iter().filter(|s| finished_unseen(s)).count(),
            ..summarize(runs.iter().map(|s| s.status()))
        }
    }

    /// The project of what is open: the board shown, or the open session's.
    pub(super) fn open_project(&self, cx: &App) -> Option<String> {
        self.settings.active_board.clone().or_else(|| {
            let record = &self.active.as_ref()?.read(cx).record;
            record.project_id.clone()
        })
    }

    /// Whether what is open is an automation or the skills sync chat.
    pub(super) fn automation_open(&self, cx: &App) -> bool {
        self.settings.active_board.is_none()
            && self.active.as_ref().is_some_and(|session| {
                let record = &session.read(cx).record;
                record.automation_id.is_some() || record.skills_sync
            })
    }

    /// Whether the tree lists `project_id`'s sessions.
    fn project_unfolded(&self, project_id: &str) -> bool {
        self.settings
            .sidebar_unfolded
            .iter()
            .any(|id| id == project_id)
    }

    /// Has the tree list `project_id`'s sessions; the caller saves.
    pub(super) fn unfold_project(&mut self, project_id: &str) {
        if !self.project_unfolded(project_id) {
            self.settings.sidebar_unfolded.push(project_id.to_string());
        }
    }

    /// Folds `project_id` away in the tree, or unfolds it, without opening
    /// anything.
    fn toggle_project_fold(&mut self, project_id: &str, cx: &mut Context<Self>) {
        if self.project_unfolded(project_id) {
            self.settings.sidebar_unfolded.retain(|id| id != project_id);
        } else {
            self.unfold_project(project_id);
        }
        self.save_settings();
        cx.notify();
    }

    /// What the search field asks for, lower case; empty without a search.
    pub(super) fn sidebar_query(&self, cx: &App) -> String {
        self.sidebar_search.read(cx).value().trim().to_lowercase()
    }

    /// Ends the search, back to the composer.
    fn clear_sidebar_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.end_sidebar_search(window, cx);
        self.composer.update(cx, |c, cx| c.focus(window, cx));
        cx.notify();
    }

    /// Empties the search field, so the tree shows again.
    pub(super) fn end_sidebar_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.sidebar_search.read(cx).value().is_empty() {
            self.sidebar_search
                .update(cx, |input, cx| input.set_value("", window, cx));
        }
    }

    /// `title`, with what the search found in it marked.
    fn titled(&self, title: String, theme: &Theme, cx: &App) -> AnyElement {
        match title_match(&title, &self.sidebar_query(cx)) {
            Some(found) => StyledText::new(title)
                .with_highlights(vec![(
                    found,
                    HighlightStyle {
                        font_weight: Some(FontWeight::SEMIBOLD),
                        background_color: Some(theme.sidebar_accent),
                        ..Default::default()
                    },
                )])
                .into_any_element(),
            None => title.into_any_element(),
        }
    }

    /// The projects, by name.
    pub(in crate::workspace) fn sorted_projects(&self) -> Vec<&ProjectRecord> {
        let mut projects: Vec<&ProjectRecord> = self.projects.iter().collect();
        projects.sort_by_cached_key(|p| p.name.to_lowercase());
        projects
    }

    /// What a search finds in each project that has a hit, by project name.
    fn sidebar_search_results(&self, query: &str, cx: &App) -> Vec<(String, Vec<ListedRow>)> {
        self.sorted_projects()
            .into_iter()
            .filter_map(|project| {
                let groups = self.project_groups(&project.id, cx);
                let hit =
                    |s: &Entity<Session>| title_match(&s.read(cx).record.title, query).is_some();
                let found: Vec<_> = groups
                    .orchestrator
                    .map(ProjectRow::plain)
                    .into_iter()
                    .chain(groups.needs_you)
                    .chain(groups.working)
                    .chain(groups.finished)
                    .chain(groups.idle)
                    .flat_map(|row| row.search(hit))
                    .collect();
                (!found.is_empty()).then(|| (project.name.clone(), found))
            })
            .collect()
    }

    /// The skills sync chat, while a search doesn't leave it out.
    fn listed_skills_sync(&self, cx: &App) -> Option<Entity<Session>> {
        let query = self.sidebar_query(cx);
        self.skills_sync_session(cx)
            .filter(|_| query.is_empty() || title_match("Skills sync", &query).is_some())
    }

    /// What the tree lists without a search, gathered once for a draw.
    fn tree(&self, cx: &App) -> Tree {
        Tree {
            projects: self
                .sorted_projects()
                .into_iter()
                .map(|p| (p.id.clone(), self.project_groups(&p.id, cx)))
                .collect(),
            automations: self.automation_groups(None, cx),
            skills_sync: self.skills_sync_session(cx),
        }
    }

    /// Goes to `project_id` as the palette does: what it last showed, or its
    /// board, unfolded in the tree.
    pub(super) fn go_to_project(
        &mut self,
        project_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let last = self
            .settings
            .project_last_session
            .get(project_id)
            .and_then(|session| self.session_by_id(session, cx));
        self.unfold_project(project_id);
        match last {
            Some(session) => self.activate(session, window, cx),
            None => self.open_board(project_id, cx),
        }
    }

    /// Lists every automation in the tree, opening a collapsed sidebar and
    /// ending a search to show them; Automations has no screen of its own, so
    /// the main pane stays.
    pub(super) fn show_automations(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.end_sidebar_search(window, cx);
        self.settings.automations_unfolded = true;
        self.settings.sidebar_collapsed = false;
        self.save_settings();
        cx.notify();
    }

    /// Unfolds the project of `session`, which opens, in the tree, and has
    /// the project and the palette remember it. An automation shows in its fold, folded or
    /// not.
    pub(super) fn follow_session_into_tree(&mut self, session: &Entity<Session>, cx: &App) {
        let record = &session.read(cx).record;
        if record.automation_id.is_some() || record.skills_sync {
            return;
        }
        let Some(project) = record.project_id.clone() else {
            return;
        };
        // A code review goes with its ticket, so the ticket is what the
        // project reopens.
        if record.review_of.is_none() {
            self.settings
                .project_last_session
                .insert(project.clone(), record.id.clone());
        }
        self.unfold_project(&project);
        // The palette offers the projects you were last in first.
        self.remember_target(crate::palette::Target::Project(project));
    }

    /// The chat to open once automation `id`'s is deleted: the next one the
    /// sidebar lists, else the one before it.
    pub(super) fn automation_after(&self, id: &str, cx: &App) -> Option<Entity<Session>> {
        let rows: Vec<AutomationRow> = self.automation_groups(None, cx).into_rows().collect();
        let at = rows.iter().position(|row| row.id == id);
        let (after, before) = match at {
            Some(ix) => (&rows[ix + 1..], &rows[..ix]),
            None => (&rows[..], &rows[..0]),
        };
        after
            .iter()
            .chain(before.iter().rev())
            .find_map(|row| row.session.clone())
    }

    /// Opens something in place of the session just deleted, without taking
    /// a project's memory anywhere you didn't go: its `project` reopens what
    /// it last showed; failing that, the project last in view.
    pub(super) fn open_after_deleting(
        &mut self,
        project: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(project) = project.filter(|p| self.project(p).is_some()) {
            self.go_to_project(&project, window, cx);
            return;
        }
        let project = self
            .projects
            .iter()
            .min_by_key(|p| {
                let key = crate::palette::Target::Project(p.id.clone()).key();
                let recent = self.settings.recent_targets.iter().position(|k| *k == key);
                (recent.unwrap_or(usize::MAX), p.name.to_lowercase())
            })
            .map(|p| p.id.clone());
        if let Some(project) = project {
            self.go_to_project(&project, window, cx);
        }
    }

    /// The width the sidebar takes in the row. It goes to its width at once
    /// as the sidebar expands, and to the rail once a collapse has slid
    /// away, so the main pane lays out once per slide rather than each frame.
    pub(super) fn slot_sidebar(&mut self) -> f32 {
        self.sidebar_slot = if !self.settings.sidebar_collapsed {
            self.sidebar_closing_from = None;
            self.sidebar_width()
        } else if self.sidebar_reveal > 0. {
            self.sidebar_closing_from.unwrap_or(self.sidebar_width())
        } else {
            self.sidebar_closing_from = None;
            design::SIDEBAR_RAIL
        };
        self.sidebar_slot
    }

    /// Where the sidebar ends, mid-slide included: the tree's edge as it
    /// slides over the rail.
    fn sidebar_edge(&self) -> f32 {
        (self.tree_width() * self.sidebar_reveal).max(design::SIDEBAR_RAIL)
    }

    /// The tree's width, which holds while it slides.
    fn tree_width(&self) -> f32 {
        self.sidebar_closing_from.unwrap_or(self.sidebar_width())
    }

    pub(super) fn sidebar_width(&self) -> f32 {
        self.settings
            .sidebar_width
            .unwrap_or(design::SIDEBAR_WIDTH)
            .clamp(design::SIDEBAR_MIN_WIDTH, design::SIDEBAR_MAX_WIDTH)
    }

    /// Follows an edge drag to `pointer` px from the sidebar's left edge, `y`
    /// px down the row. Past the snap point the sidebar holds its minimum
    /// width until the drag ends; a sidebar already on the rail just stays
    /// there.
    pub(super) fn resize_sidebar(
        &mut self,
        pointer: f32,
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
            .map_or(self.settings.sidebar_width, |drag| drag.width_before);
        let landing = sidebar_landing(pointer);
        let on_rail = self.settings.sidebar_collapsed;
        match landing.width() {
            Some(width) => {
                self.settings.sidebar_collapsed = false;
                self.settings.sidebar_width = Some(width);
            }
            None if on_rail => {}
            None => self.settings.sidebar_width = Some(design::SIDEBAR_MIN_WIDTH),
        }
        let pending = landing.width().is_none() && !on_rail;
        self.panel_drag = Some(resize_band::PanelDrag {
            edge: resize_band::DraggedEdge::Sidebar,
            size: pointer.max(design::SIDEBAR_RAIL),
            y,
            readout: (landing.width().is_some() || pending)
                .then(|| landing.readout("Release to collapse")),
            pending,
            width_before,
        });
        cx.notify();
    }

    /// Ends a sidebar edge drag, collapsing to the rail if it was let go past
    /// the snap point, and saves the outcome.
    pub(super) fn finish_sidebar_drag(&mut self, cx: &mut Context<Self>) {
        if let Some(drag) = self.panel_drag.take()
            && drag.pending
        {
            self.sidebar_closing_from = Some(self.sidebar_width());
            self.settings.sidebar_collapsed = true;
            self.settings.sidebar_width = drag.width_before;
        }
        self.save_settings();
        cx.notify();
    }

    /// Whether letting go of a sidebar edge drag now collapses the sidebar.
    fn sidebar_collapse_pending(&self) -> bool {
        self.panel_drag
            .as_ref()
            .is_some_and(|drag| drag.pending && drag.edge == resize_band::DraggedEdge::Sidebar)
    }

    fn reset_sidebar_width(&mut self, cx: &mut Context<Self>) {
        self.settings.sidebar_width = None;
        self.save_settings();
        cx.notify();
    }

    /// The draggable trailing edge, rail included; a double-click restores
    /// the default width. It sits over the main pane as well, so the workspace
    /// draws it after that.
    pub(super) fn sidebar_resize_handle(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let workspace = cx.entity().downgrade();
        let collapsed = self.settings.sidebar_collapsed;
        // It rides the edge as the sidebar slides.
        let width = self.sidebar_edge();
        resize_band::resize_band(
            "sidebar-resize",
            px(width - 1.),
            SidebarResize,
            if collapsed {
                "Drag to open\nClick the toggle to expand"
            } else {
                "Drag to resize\nDouble-click to reset"
            },
            self.sidebar_collapse_pending(),
            move |cx| {
                workspace
                    .update(cx, |this, cx| this.reset_sidebar_width(cx))
                    .ok();
            },
        )
    }

    fn automation_rows(&self, cx: &App) -> Vec<AutomationRow> {
        let mut rows: Vec<AutomationRow> = self
            .automations
            .read(cx)
            .all()
            .iter()
            .map(|a| {
                let session = self.session_by_id(&a.session_id, cx);
                AutomationRow {
                    id: a.id.clone(),
                    project_id: a.project_id.clone(),
                    name: a.name.clone(),
                    active: session
                        .as_ref()
                        .is_some_and(|s| self.active.as_ref() == Some(s)),
                    status: session
                        .as_ref()
                        .map(|s| s.read(cx).status())
                        .unwrap_or(Status::Idle),
                    next_run: a.next_run_at.filter(|_| a.enabled),
                    last_run: a.last_run_at,
                    enabled: a.enabled,
                    flagged: session
                        .as_ref()
                        .is_some_and(|s| self.session_flagged(s.read(cx))),
                    unseen: session
                        .as_ref()
                        .is_some_and(|s| finished_unseen(s.read(cx))),
                    session,
                }
            })
            .collect();
        rows.sort_by_cached_key(|r| r.name.to_lowercase());
        rows
    }

    /// The automations of `project`, or all of them, grouped as the panel
    /// lists them: what's scheduled soonest first, the rest by name.
    fn automation_groups(&self, project: Option<&str>, cx: &App) -> AutomationGroups {
        let mut groups = AutomationGroups::default();
        let query = match project {
            Some(_) => String::new(),
            None => self.sidebar_query(cx),
        };
        for row in self.automation_rows(cx) {
            if project.is_some() && row.project_id.as_deref() != project {
                continue;
            }
            if !query.is_empty() && title_match(&row.name, &query).is_none() {
                continue;
            }
            match (row.status, row.next_run) {
                (Status::NeedsInput | Status::Error, _) => groups.needs_you.push(row),
                (Status::Working, _) => groups.running.push(row),
                (Status::Idle, Some(_)) => groups.scheduled.push(row),
                (Status::Idle, None) => groups.paused.push(row),
            }
        }
        groups.scheduled.sort_by_key(|row| row.next_run);
        groups
    }

    fn sidebar_toggle(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let collapsed = self.settings.sidebar_collapsed;
        crate::design::compact_button("sidebar-toggle")
            .icon(if collapsed {
                IconName::PanelLeftOpen
            } else {
                IconName::PanelLeftClose
            })
            .small()
            .ghost()
            .accessibility_label(if collapsed {
                "Expand sidebar"
            } else {
                "Collapse sidebar"
            })
            .tooltip_with_action(
                if collapsed {
                    "Expand sidebar"
                } else {
                    "Collapse sidebar"
                },
                &crate::ToggleSidebar,
                None,
            )
            .on_click(cx.listener(|this, _, _, cx| this.toggle_sidebar(cx)))
    }

    /// A project's rows, newest first: its sessions but automations, each
    /// ticket's with its code review nested, and a review whose ticket's
    /// session isn't listed on its own. One pass over the sessions and the
    /// project's tickets.
    fn project_rows(&self, project_id: &str, cx: &App) -> Vec<ProjectRow> {
        let mut sessions = Vec::new();
        let mut reviewers = Vec::new();
        for session in &self.sessions {
            let r = &session.read(cx).record;
            if r.project_id.as_deref() != Some(project_id) || r.automation_id.is_some() {
                continue;
            }
            match r.review_of {
                Some(_) => reviewers.push(session.clone()),
                None => sessions.push(session.clone()),
            }
        }
        let mut nested: HashMap<EntityId, Entity<Session>> = HashMap::new();
        let mut rows = Vec::new();
        if !reviewers.is_empty() {
            // Each review's ticket session, by the reviewer's id.
            let ticket_of: HashMap<&str, &str> = self
                .workflow
                .tickets
                .iter()
                .filter(|t| t.project_id == project_id)
                .filter_map(|t| {
                    Some((
                        t.review.as_ref()?.session_id.as_str(),
                        t.session_id.as_str(),
                    ))
                })
                .collect();
            let listed: HashMap<&str, EntityId> = sessions
                .iter()
                .map(|s| (s.read(cx).id(), s.entity_id()))
                .collect();
            for reviewer in reviewers {
                let ticket = ticket_of
                    .get(reviewer.read(cx).id())
                    .and_then(|id| listed.get(id))
                    .copied();
                match ticket {
                    Some(t) if !nested.contains_key(&t) => {
                        nested.insert(t, reviewer);
                    }
                    _ => rows.push(ProjectRow::plain(reviewer)),
                }
            }
        }
        rows.extend(sessions.into_iter().map(|session| ProjectRow {
            reviewer: nested.remove(&session.entity_id()),
            session,
        }));
        rows.sort_by_key(|row| std::cmp::Reverse(row.session.read(cx).record.updated_at));
        rows
    }

    /// A project's sessions, grouped as its panel lists them. Idle Done
    /// tickets are left out, so the list doesn't grow with history; the
    /// board and the palette still open them.
    fn project_groups(&self, project_id: &str, cx: &App) -> ProjectGroups {
        let mut groups = ProjectGroups::default();
        for row in self.project_rows(project_id, cx) {
            let s = row.session.read(cx);
            if s.record.project_orchestrator && groups.orchestrator.is_none() {
                groups.orchestrator = Some(row.session);
                continue;
            }
            // A Done ticket is only left out while nothing's happening in it,
            // so the list and the rail's badges tell the same story. A review
            // listed on its own goes with its ticket; one whose ticket is gone
            // stays listed, so it can still be deleted.
            let done = match s.record.review_of {
                Some(_) => self
                    .review_ticket(&s.record)
                    .is_some_and(|t| t.stage == crate::kanban::Stage::Done),
                None => s.record.ticket == Some(crate::session::TicketPhase::Done),
            };
            let reviewer = row.reviewer.as_ref().map(|r| r.read(cx).status());
            // A session using the computer stays in sight, on top.
            if crate::computer_use::indicator::is_using(s.id(), cx) {
                groups.needs_you.push(row);
                continue;
            }
            match group_of(s.status(), reviewer, done, s.record.unseen) {
                Group::NeedsYou => groups.needs_you.push(row),
                Group::Working => groups.working.push(row),
                Group::Finished => groups.finished.push(row),
                Group::Idle => groups.idle.push(row),
                Group::Done => {}
            }
        }
        groups
    }

    /// Every row of a session the tree draws, top to bottom, with where it
    /// is: what waits for you is drawn on top and again under its unfolded
    /// project. Keyboard navigation steps through these rows.
    pub(super) fn sidebar_rows(&self, cx: &App) -> Vec<(Entity<Session>, RowPlace)> {
        let below = |session| (session, RowPlace::Below);
        let query = self.sidebar_query(cx);
        if !query.is_empty() {
            let mut rows: Vec<_> = self
                .sidebar_search_results(&query, cx)
                .into_iter()
                .flat_map(|(_, rows)| rows)
                .map(|row| below(row.session))
                .collect();
            rows.extend(
                self.automation_groups(None, cx)
                    .into_rows()
                    .filter_map(|row| row.session)
                    .map(below),
            );
            rows.extend(self.listed_skills_sync(cx).map(below));
            return rows;
        }
        let tree = self.tree(cx);
        let mut rows = Vec::new();
        let mut skills_sync_waits = false;
        for row in tree.needs_you(cx) {
            let top = |session| (session, RowPlace::Top);
            match row {
                Waiting::Project(_, row) => rows.extend(row.listed().map(|row| top(row.session))),
                Waiting::Automation(row) => rows.extend(row.session.map(top)),
                Waiting::SkillsSync(session) => {
                    skills_sync_waits = true;
                    rows.push(top(session));
                }
            }
        }
        for (project, groups) in &tree.projects {
            if self.project_unfolded(project) {
                rows.extend(tree_rows(groups).into_iter().map(|row| below(row.session)));
            }
        }
        let unfolded = self.settings.automations_unfolded;
        let Tree {
            automations,
            skills_sync,
            ..
        } = tree;
        rows.extend(
            automations
                .running
                .into_iter()
                .chain(automations.scheduled)
                .chain(automations.paused)
                .filter(|row| unfolded || row.active || row.unseen)
                .filter_map(|row| row.session)
                .map(below),
        );
        if !skills_sync_waits {
            rows.extend(
                skills_sync
                    .filter(|s| unfolded || self.active.as_ref() == Some(s))
                    .map(below),
            );
        }
        rows
    }

    /// Every session the tree lists, top to bottom, once each, where it's
    /// drawn first.
    pub(super) fn sidebar_sessions(&self, cx: &App) -> Vec<Entity<Session>> {
        let mut seen = HashSet::new();
        self.sidebar_rows(cx)
            .into_iter()
            .map(|(session, _)| session)
            .filter(|s| seen.insert(s.entity_id()))
            .collect()
    }

    /// Where `session` was last chosen in the tree: on top unless its row
    /// below was.
    fn picked_place(&self, session: &Entity<Session>) -> RowPlace {
        match self.sidebar_below_pick.as_ref() == Some(session) {
            true => RowPlace::Below,
            false => RowPlace::Top,
        }
    }

    /// Opens `session` from its row at `place` in the tree.
    fn activate_row(
        &mut self,
        session: Entity<Session>,
        place: RowPlace,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.activate(session.clone(), window, cx);
        self.sidebar_below_pick = (place == RowPlace::Below).then_some(session);
    }

    /// What waits for you, as the top of the sidebar lists it.
    pub(super) fn needing_you(&self, cx: &App) -> Vec<Entity<Session>> {
        self.tree(cx)
            .needs_you(cx)
            .into_iter()
            .filter_map(|row| match row {
                Waiting::Project(_, row) => Some(row.session),
                Waiting::Automation(row) => row.session,
                Waiting::SkillsSync(session) => Some(session),
            })
            .collect()
    }

    /// Moves `delta` rows down the sidebar (up when negative), from the row
    /// the open session was chosen at, wrapping around; without a session in
    /// view, starts at the top or bottom.
    pub(crate) fn step_session(
        &mut self,
        delta: isize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let rows = self.sidebar_rows(cx);
        if rows.is_empty() {
            return;
        }
        let len = rows.len() as isize;
        let current = self
            .active
            .as_ref()
            .filter(|_| self.settings.active_board.is_none())
            .and_then(|active| {
                let place = self.picked_place(active);
                rows.iter()
                    .position(|(s, p)| s == active && *p == place)
                    .or_else(|| rows.iter().position(|(s, _)| s == active))
            });
        let ix = match current {
            Some(ix) => (ix as isize + delta).rem_euclid(len),
            None if delta < 0 => len - 1,
            None => 0,
        };
        let (session, place) = rows[ix as usize].clone();
        self.activate_row(session, place, window, cx);
    }

    /// Opens the session of the `ix`th row of the sidebar, counting from 0.
    pub(crate) fn open_nth_session(
        &mut self,
        ix: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some((session, place)) = self.sidebar_rows(cx).get(ix).cloned() {
            self.activate_row(session, place, window, cx);
        }
    }

    /// The rail, and over it the tree unless collapsed.
    pub(super) fn render_sidebar(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme().clone();
        let open = !self.settings.sidebar_collapsed;
        let policy = if self.panel_drag.is_some() {
            crate::motion::snap()
        } else {
            crate::motion::normal(cx)
        };
        let t = crate::motion::progress("sidebar-open", open, policy, window, cx);
        // The workspace lays out the row and the edge from this; it drew
        // first, so it draws once more after each change.
        if t != self.sidebar_reveal {
            self.sidebar_reveal = t;
            window.request_animation_frame();
        }
        // The tree slides in over the rail at its own width, so it never
        // rewraps, and stays until the slide is over.
        let width = self.tree_width();
        let tree = (open || t > 0.).then(|| {
            div()
                .absolute()
                .top_0()
                .bottom_0()
                .left(px(-width * (1. - t)))
                .w(px(width))
                .bg(theme.sidebar)
                .child(self.render_tree(&theme, window, cx))
        });
        let rail = (!open || t < 1.).then(|| self.render_rail(&theme, cx));
        // Only the rail and the tree are filled: where the tree has slid
        // away, the main pane's surface shows until the row catches up.
        div()
            .relative()
            .size_full()
            .overflow_hidden()
            .text_color(theme.sidebar_foreground)
            .children(rail)
            .children(tree)
            .into_any_element()
    }

    /// What adding a project offers, on the rail and in the palette's words.
    fn add_project_menu(
        &self,
        cx: &mut Context<Self>,
    ) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static {
        let this = cx.entity().downgrade();
        move |menu, _, _| {
            let (folder, clone, idea) = (this.clone(), this.clone(), this.clone());
            menu.item(
                PopupMenuItem::new("Open Folder…")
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
            .item(
                PopupMenuItem::new("New Project…")
                    .icon(Lucide::Lightbulb)
                    .on_click(move |_, window, cx| {
                        idea.update(cx, |this, cx| this.open_new_project_dialog(window, cx))
                            .ok();
                    }),
            )
        }
    }

    /// The collapsed sidebar: Search, then every project and Automations as
    /// tiles that open their menus, names in tooltips, and the appearance and
    /// Settings buttons.
    fn render_rail(&mut self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let brand = design::brand(cx);
        // A corner badge for a tile's status: a filled dot while working, a
        // ring while waiting for you, a danger dot on error.
        let badge = |status: Status| {
            let dot = div()
                .absolute()
                .top(px(3.))
                .right(px(3.))
                .size(px(7.))
                .rounded_full();
            match status {
                Status::Working => Some(dot.bg(brand.accent)),
                Status::NeedsInput => {
                    Some(dot.border_1().border_color(brand.accent).bg(theme.sidebar))
                }
                Status::Error => Some(dot.bg(theme.danger)),
                Status::Idle => None,
            }
        };
        let finished = |summary: &Summary| {
            (summary.finished > 0).then(|| {
                div()
                    .absolute()
                    .top(px(3.))
                    .right(px(3.))
                    .size(px(7.))
                    .rounded_full()
                    .bg(theme.success)
            })
        };
        let divider = || {
            div()
                .w(px(design::CONTROL - 8.))
                .h(px(1.))
                .my_1()
                .flex_shrink_0()
                .bg(theme.sidebar_border)
        };
        let automation_open = self.automation_open(cx);
        let open_project = self.open_project(cx).filter(|_| !automation_open);
        let mut list = v_flex().items_center().gap_1().py_2().child(
            div()
                .id("rail-search")
                .size(px(design::CONTROL + 4.))
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .rounded(theme.radius)
                .cursor_pointer()
                .hover(|d| d.bg(theme.sidebar_accent.opacity(0.5)))
                .tooltip(|window, cx| {
                    gpui_kit::component::tooltip::Tooltip::new("Search").build(window, cx)
                })
                .child(
                    Icon::new(Lucide::Search)
                        .size(px(18.))
                        .text_color(theme.muted_foreground),
                )
                .on_click(cx.listener(|this, _, window, cx| {
                    this.toggle_sidebar(cx);
                    this.sidebar_search
                        .update(cx, |input, cx| input.focus(window, cx));
                })),
        );
        let home_open = self.home_shown();
        list =
            list.child(
                div()
                    .id("rail-home")
                    .size(px(design::CONTROL + 4.))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(theme.radius)
                    .cursor_pointer()
                    .when(home_open, |d| d.bg(theme.sidebar_accent))
                    .when(!home_open, |d| {
                        d.hover(|d| d.bg(theme.sidebar_accent.opacity(0.5)))
                    })
                    .tooltip(|window, cx| {
                        gpui_kit::component::tooltip::Tooltip::new("Home")
                            .action(&crate::OpenHome, None)
                            .build(window, cx)
                    })
                    .child(Icon::new(Lucide::LayoutDashboard).size(px(18.)).text_color(
                        if home_open {
                            design::brand(cx).accent_text
                        } else {
                            theme.muted_foreground
                        },
                    ))
                    .on_click(cx.listener(|this, _, _, cx| this.open_home(cx))),
            );
        let boards_open = self.all_boards_shown();
        list = list.child(
            div()
                .id("rail-all-boards")
                .size(px(design::CONTROL + 4.))
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .rounded(theme.radius)
                .cursor_pointer()
                .when(boards_open, |d| d.bg(theme.sidebar_accent))
                .when(!boards_open, |d| {
                    d.hover(|d| d.bg(theme.sidebar_accent.opacity(0.5)))
                })
                .tooltip(|window, cx| {
                    gpui_kit::component::tooltip::Tooltip::new("All Boards")
                        .action(&crate::OpenAllBoards, None)
                        .build(window, cx)
                })
                .child(
                    Icon::new(Lucide::Kanban)
                        .size(px(18.))
                        .text_color(if boards_open {
                            design::brand(cx).accent_text
                        } else {
                            theme.muted_foreground
                        }),
                )
                .on_click(cx.listener(|this, _, _, cx| this.open_all_boards(cx))),
        );
        list = list.child(divider());
        for project in &self.sorted_projects() {
            let id = project.id.clone();
            let summary = self.project_summary(&id, cx);
            let picture = project_picture(
                self.project_icon(&id),
                &project.name,
                design::CONTROL - 8.,
                theme.radius,
                cx,
            );
            let tile_id = SharedString::from(format!("rail-project-{id}"));
            let tooltip = summary.tooltip(&project.name);
            let active = open_project.as_deref() == Some(id.as_str());
            list = list.child(
                div()
                    .id(SharedString::from(format!("rail-tile-{id}")))
                    .child(
                        rail_menu_button(tile_id, project.name.clone(), tooltip, active, theme)
                            .child(
                                div()
                                    .relative()
                                    .size_full()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(picture)
                                    .children(badge(summary.status).or_else(|| finished(&summary))),
                            )
                            .dropdown_menu_with_anchor(
                                Anchor::LeftCenter,
                                self.project_views_menu(id.clone(), cx),
                            ),
                    )
                    .context_menu(self.project_menu(project, cx)),
            );
        }
        list = list
            .child(
                crate::design::button("add-project")
                    .icon(IconName::Plus)
                    .w(px(design::CONTROL + 4.))
                    .h(px(design::CONTROL + 4.))
                    .p_0()
                    .ghost()
                    .tooltip("Add project")
                    .dropdown_menu(self.add_project_menu(cx)),
            )
            .child(divider());
        let automations = self.automations_summary(cx);
        list = list.child(
            rail_menu_button(
                "rail-automations".into(),
                "Automations".into(),
                automations.tooltip("Automations"),
                automation_open,
                theme,
            )
            .child(
                div()
                    .relative()
                    .size_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        Icon::new(Lucide::CalendarClock)
                            .size(px(18.))
                            .text_color(theme.muted_foreground),
                    )
                    .children(badge(automations.status).or_else(|| finished(&automations))),
            )
            .dropdown_menu_with_anchor(Anchor::LeftCenter, self.automations_menu(cx)),
        );
        list = list.child(self.render_remote_tile(&badge, theme, cx));

        v_flex()
            .w(px(design::SIDEBAR_RAIL))
            .h_full()
            .bg(theme.sidebar)
            .flex_shrink_0()
            .items_center()
            .child(
                design::header_bar(cx)
                    .w_full()
                    .justify_center()
                    .child(self.sidebar_toggle(cx)),
            )
            .child(
                div()
                    .id("session-rail")
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .overflow_y_scrollbar()
                    .child(list),
            )
            .child(
                v_flex()
                    .w_full()
                    .items_center()
                    .gap_0p5()
                    .py_2()
                    .border_t_1()
                    .border_color(theme.sidebar_border)
                    .child(self.appearance_button(theme))
                    .child(self.settings_button(cx)),
            )
            .into_any_element()
    }

    /// The expanded sidebar: what waits for you across projects, then every
    /// project's tree and the automations.
    fn render_tree(
        &mut self,
        theme: &Theme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let query = self.sidebar_query(cx);
        let list = if query.is_empty() {
            self.render_tree_list(theme, window, cx)
        } else {
            self.render_search_results(&query, theme, cx)
        };
        v_flex()
            .size_full()
            .when(
                self.sidebar_collapse_pending() || self.sidebar_closing_from.is_some(),
                |d| d.opacity(resize_band::PENDING_OPACITY),
            )
            .child(
                design::header_bar(cx)
                    .pl_3()
                    .pr_2()
                    .gap_2()
                    .child(app_logo(px(design::HEADER_LOGO)))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_semibold()
                            .child("Girard"),
                    )
                    .child(self.sidebar_toggle(cx)),
            )
            .child(self.render_search_field(&query, theme, cx))
            .child(
                div()
                    .id("session-list")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scrollbar()
                    .child(list),
            )
            .children(self.render_active_usage(theme, cx))
            .child(self.render_sidebar_footer(theme, cx))
            .into_any_element()
    }

    /// The search field, which covers every project.
    fn render_search_field(&self, query: &str, theme: &Theme, cx: &mut Context<Self>) -> Div {
        v_flex()
            .flex_shrink_0()
            .px_2()
            .pt_2()
            .capture_action(cx.listener(|this, _: &Escape, window, cx| {
                this.clear_sidebar_search(window, cx);
                cx.stop_propagation();
            }))
            .child(
                h_flex()
                    .h(px(design::CONTROL))
                    .px_1()
                    .gap_1()
                    .rounded(theme.radius)
                    .bg(theme.muted)
                    .child(
                        div().flex_1().min_w_0().child(
                            Input::new(&self.sidebar_search)
                                .small()
                                .appearance(false)
                                .prefix(
                                    Icon::new(Lucide::Search)
                                        .xsmall()
                                        .text_color(theme.muted_foreground),
                                ),
                        ),
                    )
                    .when(!query.is_empty(), |d| {
                        d.child(
                            crate::design::compact_button("sidebar-search-clear")
                                .icon(Lucide::X)
                                .xsmall()
                                .ghost()
                                .tooltip("Clear search")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.clear_sidebar_search(window, cx)
                                })),
                        )
                    }),
            )
    }

    /// What a search finds, by project, then among the automations.
    fn render_search_results(&mut self, query: &str, theme: &Theme, cx: &mut Context<Self>) -> Div {
        let hint = |text: String| {
            div()
                .px_2()
                .py_1()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(text)
        };
        let results = self.sidebar_search_results(query, cx);
        let automations: Vec<AutomationRow> =
            self.automation_groups(None, cx).into_rows().collect();
        let skills_sync = self.listed_skills_sync(cx);
        let mut list = v_flex().gap_0p5().p_2();
        if results.is_empty() && automations.is_empty() && skills_sync.is_none() {
            return list.child(hint("No matches".into()));
        }
        let mut count = 0;
        for (found_in, rows) in &results {
            count += rows.len();
            list = list.child(group_label(found_in.clone(), rows.len(), false, cx));
            for row in rows {
                list = list.child(self.render_listed_row(
                    row,
                    RowPlace::Below,
                    false,
                    true,
                    None,
                    theme,
                    cx,
                ));
            }
        }
        let background = usize::from(skills_sync.is_some());
        if automations.len() + background > 0 {
            count += automations.len() + background;
            list = list.child(group_label(
                "Automations",
                automations.len() + background,
                false,
                cx,
            ));
            for row in automations {
                self.sidebar_spinning |= row.status == Status::Working;
                list = list.child(self.render_automation_row(row, true, theme, cx));
            }
            if let Some(session) = skills_sync {
                self.sidebar_spinning |= session.read(cx).status() == Status::Working;
                list = list.child(self.render_skills_sync_row(session, theme, cx));
            }
        }
        list.child(hint(format!(
            "{}. Esc clears.",
            crate::text::count(count, "session", "sessions")
        )))
    }

    /// The tree: what waits for you, newest first and named by project, then
    /// every project, unfolded ones with their sessions, then the automations.
    fn render_tree_list(
        &mut self,
        theme: &Theme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let rule = || {
            div()
                .h(px(1.))
                .flex_shrink_0()
                .my_1p5()
                .mx(px(-8.))
                .bg(theme.sidebar_border)
        };
        let mut list = v_flex()
            .gap_0p5()
            .p_2()
            .child(self.render_home_row(theme, cx))
            .child(self.render_all_boards_row(theme, cx))
            .child(rule());
        let tree = self.tree(cx);
        let waiting = tree.needs_you(cx);
        // What the top lists of the projects' sessions, which their unfolded
        // projects list again.
        let mut on_top = HashSet::new();
        if !waiting.is_empty() {
            list = list.child(group_label("Needs you", waiting.len(), true, cx).mt_0());
            for row in waiting {
                match row {
                    Waiting::Project(project, row) => {
                        let tag = self
                            .project(&project)
                            .map(|p| SharedString::from(p.name.clone()));
                        let twice = self.project_unfolded(&project);
                        for listed in row.listed() {
                            on_top.insert(listed.session.entity_id());
                            let tag = tag.clone().filter(|_| !listed.nested);
                            list = list.child(self.render_listed_row(
                                &listed,
                                RowPlace::Top,
                                twice,
                                false,
                                tag,
                                theme,
                                cx,
                            ));
                        }
                    }
                    Waiting::Automation(row) => {
                        list = list.child(self.render_automation_row(row, true, theme, cx));
                    }
                    Waiting::SkillsSync(session) => {
                        list = list.child(self.render_skills_sync_row(session, theme, cx));
                    }
                }
            }
            list = list.child(rule());
        }
        list = list.child(
            h_flex()
                .h(px(design::COMPACT_CONTROL))
                .flex_shrink_0()
                .pl_2()
                .justify_between()
                .items_center()
                .text_xs()
                .font_medium()
                .text_color(theme.muted_foreground)
                .child("Projects")
                .child(
                    crate::design::compact_button("tree-add-project")
                        .icon(IconName::Plus)
                        .xsmall()
                        .ghost()
                        .tooltip("Add project")
                        .dropdown_menu(self.add_project_menu(cx)),
                ),
        );
        if self.projects.is_empty() {
            list = list.child(self.render_first_run(theme, cx));
        }
        let Tree {
            projects,
            automations,
            skills_sync,
        } = tree;
        for (project, groups) in &projects {
            list = list.child(self.render_project_row(project, groups, theme, window, cx));
            let t = crate::motion::progress(
                SharedString::from(format!("project-unfold-{project}")),
                self.project_unfolded(project),
                crate::motion::normal(cx),
                window,
                cx,
            );
            if t > 0. {
                let rows = self.render_project_rows(groups, &on_top, theme, cx);
                list = list.child(crate::motion::unfold(
                    SharedString::from(format!("project-rows-{project}")),
                    t,
                    rows.into_any_element(),
                ));
            }
        }
        list.child(rule())
            .child(self.render_remote_fold(theme, window, cx))
            .child(rule())
            .child(self.render_automations_fold(automations, skills_sync, theme, window, cx))
    }

    /// A project's row in the tree, which opens its board and unfolds it; its
    /// chevron only folds. It says what its sessions (`groups`) are up to, and
    /// offers the project's actions on hover.
    fn render_project_row(
        &mut self,
        id: &str,
        groups: &ProjectGroups,
        theme: &Theme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let summary = sessions_summary(groups, cx);
        self.sidebar_spinning |= summary.working > 0;
        let Some(project) = self.project(id) else {
            return Empty.into_any_element();
        };
        let id = id.to_string();
        let selected = self.settings.active_board.as_deref() == Some(id.as_str());
        let open = self.project_unfolded(&id);
        let renaming = self
            .renaming_project
            .as_ref()
            .filter(|(renamed, _, _)| *renamed == id)
            .map(|(_, name, _)| name.clone());
        let group = SharedString::from(format!("project-{id}"));
        let chevron = crate::motion::chevron(
            SharedString::from(format!("project-chevron-{id}")),
            open,
            window,
            cx,
        );
        let fold = {
            let id = id.clone();
            crate::design::compact_button(SharedString::from(format!("project-fold-{id}")))
                .child(chevron.size(px(12.)).text_color(theme.muted_foreground))
                .xsmall()
                .ghost()
                .w(px(TREE_FOLD))
                .h(px(TREE_FOLD))
                .min_w(px(TREE_FOLD))
                .p_0()
                .accessibility_label(format!(
                    "{} {}",
                    if open { "Fold" } else { "Unfold" },
                    project.name
                ))
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.toggle_project_fold(&id, cx);
                }))
        };
        let waiting = summary.waiting + summary.failed;
        let brand = design::brand(cx);
        let status = h_flex()
            .gap_1p5()
            .items_center()
            .group_hover(group.clone(), |d| d.invisible())
            .when(summary.working > 0, |d| {
                d.child(design::stepped_spinner(brand.accent).size(px(12.)))
            })
            // Unfolded, what finished or waits for you is listed below.
            .when(summary.finished > 0 && !open, |d| {
                d.child(
                    h_flex()
                        .gap_0p5()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(unseen::finished_mark(cx).size(px(12.)))
                        .child(summary.finished.to_string()),
                )
            })
            .when(waiting > 0 && !open, |d| {
                d.child(review_badge(waiting.to_string(), cx))
            });
        // Its menu opens from the button without the row opening the board.
        let actions = div()
            .absolute()
            .right_0()
            .invisible()
            .group_hover(group.clone(), |d| d.visible())
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                crate::design::compact_button(SharedString::from(format!("project-actions-{id}")))
                    .icon(IconName::Ellipsis)
                    .xsmall()
                    .ghost()
                    .tooltip("Project actions")
                    .dropdown_menu(self.project_menu(project, cx)),
            );
        let name = match renaming {
            // Clicks in the field place the caret, not open the board.
            Some(name) => div()
                .flex_1()
                .min_w_0()
                .h(px(design::COMPACT_CONTROL))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(name),
            None => div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_sm()
                .font_semibold()
                .child(project.name.clone()),
        };
        let row = h_flex()
            .id(group.clone())
            .group(group)
            .h(px(design::CONTROL))
            .flex_shrink_0()
            .w_full()
            .gap(px(TREE_GAP))
            .pl(px(TREE_GAP))
            .pr_1()
            .rounded(theme.radius)
            .cursor_pointer()
            .when(selected, |d| {
                d.bg(theme.sidebar_accent)
                    .text_color(theme.sidebar_accent_foreground)
            })
            .when(!selected, |d| {
                d.hover(|d| d.bg(theme.sidebar_accent.opacity(0.5)))
            })
            .child(fold)
            .child(project_picture(
                self.project_icon(&id),
                &project.name,
                design::ROW_ICON,
                px(4.),
                cx,
            ))
            .child(name)
            .child(
                div()
                    .relative()
                    .flex()
                    .items_center()
                    .justify_end()
                    .min_w(px(design::COMPACT_CONTROL))
                    .flex_shrink_0()
                    .child(status)
                    .child(actions),
            )
            .on_click(cx.listener({
                let id = id.clone();
                move |this, _, _, cx| this.open_board(&id, cx)
            }))
            .test_support();
        div()
            .id(SharedString::from(format!("project-row-{id}")))
            .child(row)
            .context_menu(self.project_menu(project, cx))
            .into_any_element()
    }

    /// What an unfolded project lists under its row: its Orchestrator, what
    /// waits for you (at the top of the tree as well), then what's working or
    /// idle. `on_top` holds the sessions the top lists.
    fn render_project_rows(
        &mut self,
        groups: &ProjectGroups,
        on_top: &HashSet<EntityId>,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> Div {
        let rows = tree_rows(groups);
        let mut list = v_flex().relative().gap_0p5().pl(px(TREE_INDENT)).child(
            div()
                .absolute()
                .top_0()
                .bottom_0()
                .left(px(TREE_GAP + TREE_FOLD / 2.))
                .w(px(1.))
                .bg(theme.sidebar_border),
        );
        if rows.is_empty() {
            list = list.child(
                div()
                    .px_2()
                    .py_1()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child("No sessions"),
            );
        }
        let finished: Vec<_> = groups.finished.iter().map(|r| r.session.clone()).collect();
        let idle = groups.idle.first().map(|row| row.session.clone());
        for row in &rows {
            if finished.first() == Some(&row.session) {
                list = list.child(self.finished_label(finished.clone(), cx));
            } else if !finished.is_empty() && idle.as_ref() == Some(&row.session) {
                list = list.child(group_label("Idle", groups.idle.len(), false, cx));
            }
            let twice = on_top.contains(&row.session.entity_id());
            list = list.child(self.render_listed_row(
                row,
                RowPlace::Below,
                twice,
                true,
                None,
                theme,
                cx,
            ));
        }
        list
    }

    /// The heading of what finished unseen in a project.
    fn finished_label(&self, sessions: Vec<Entity<Session>>, cx: &mut Context<Self>) -> Div {
        let id = sessions.first().map_or(0, |s| s.entity_id().as_u64());
        group_label("Finished", sessions.len(), false, cx)
            .pr_0()
            .child(div().flex_1())
            .child(
                crate::design::compact_button(("mark-seen", id))
                    .label("Mark as seen")
                    .ghost()
                    .text_color(cx.theme().muted_foreground)
                    .on_click(cx.listener(move |this, _, _, cx| this.mark_seen(&sessions, cx))),
            )
    }

    /// Every automation that isn't waiting for you, and the skills sync chat,
    /// folded away at the foot of the tree. Folded, it still shows the one
    /// that's open.
    fn render_automations_fold(
        &mut self,
        groups: AutomationGroups,
        skills_sync: Option<Entity<Session>>,
        theme: &Theme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let open = self.settings.automations_unfolded;
        let none = groups.needs_you.is_empty();
        let skills_sync = skills_sync.filter(|s| urgency(s.read(cx).status()) < 2);
        let rows: Vec<AutomationRow> = groups
            .running
            .into_iter()
            .chain(groups.scheduled)
            .chain(groups.paused)
            .collect();
        let count = rows.len() + usize::from(skills_sync.is_some());
        let toggle = self
            .fold_row(
                "tree-automations".into(),
                "Automations",
                open,
                div().text_xs().child(count.to_string()).into_any_element(),
                window,
                cx,
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.settings.automations_unfolded = !this.settings.automations_unfolded;
                this.save_settings();
                cx.notify();
            }));
        let mut fold = v_flex().gap_0p5().child(
            h_flex()
                .gap_1()
                .items_center()
                .child(div().flex_1().min_w_0().child(toggle))
                .child(
                    crate::design::compact_button("tree-add-automation")
                        .icon(IconName::Plus)
                        .xsmall()
                        .ghost()
                        .tooltip("New automation")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.open_automation_dialog(None, window, cx)
                        })),
                ),
        );
        let t = crate::motion::progress(
            "automations-unfold",
            open,
            crate::motion::normal(cx),
            window,
            cx,
        );
        if count == 0 && none && t > 0. {
            let empty = v_flex()
                .gap_1()
                .pl(px(TREE_INDENT))
                .child(
                    div()
                        .px_2()
                        .py_1()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child("Schedule an agent to run on its own"),
                )
                .child(
                    panel_action("automations-empty-add", "New automation", IconName::Plus)
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.open_automation_dialog(None, window, cx)
                        })),
                );
            return fold.child(crate::motion::unfold(
                "automations-empty",
                t,
                empty.into_any_element(),
            ));
        }
        let mut unfolding = Unfolding::new(t);
        for row in rows
            .into_iter()
            .filter(|row| row.active || row.unseen || unfolding.draws())
        {
            self.sidebar_spinning |= row.status == Status::Working;
            let folds = !row.active && !row.unseen;
            let id = SharedString::from(format!("automation-unfold-{}", row.id));
            let row = div()
                .pl(px(TREE_INDENT))
                .child(self.render_automation_row(row, true, theme, cx))
                .into_any_element();
            fold = fold.child(if folds {
                crate::motion::unfold(id, t, row)
            } else {
                row
            });
        }
        if let Some(session) = skills_sync {
            let active = self.active.as_ref() == Some(&session);
            if active || unfolding.draws() {
                self.sidebar_spinning |= session.read(cx).status() == Status::Working;
                let row = div()
                    .pl(px(TREE_INDENT))
                    .child(self.render_skills_sync_row(session, theme, cx))
                    .into_any_element();
                fold = fold.child(if active {
                    row
                } else {
                    crate::motion::unfold("skills-sync-unfold", t, row)
                });
            }
        }
        fold
    }

    /// What the tree shows before there's any project: the ways to add one.
    fn render_first_run(&self, theme: &Theme, cx: &mut Context<Self>) -> Div {
        v_flex()
            .gap_1()
            .p_2()
            .child(
                div()
                    .px_2()
                    .py_1()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child("No projects yet"),
            )
            .child(
                panel_action("first-open-folder", "Open Folder…", IconName::FolderOpen).on_click(
                    cx.listener(|this, _, window, cx| this.new_project_from_folder(window, cx)),
                ),
            )
            .child(
                panel_action("first-clone", "Clone from GitHub…", IconName::Github).on_click(
                    cx.listener(|this, _, window, cx| this.open_clone_dialog(window, cx)),
                ),
            )
            .child(
                panel_action("first-new-project", "New Project…", Lucide::Lightbulb).on_click(
                    cx.listener(|this, _, window, cx| this.open_new_project_dialog(window, cx)),
                ),
            )
    }

    /// A collapsed project tile's menu: everything its panel would list, for
    /// going straight to one of them. Built each time the menu opens.
    fn project_views_menu(
        &self,
        project_id: String,
        cx: &mut Context<Self>,
    ) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static {
        let this = cx.entity().downgrade();
        move |menu, window, cx| {
            let Some(workspace) = this.upgrade() else {
                return menu;
            };
            let w = workspace.read(cx);
            let Some(name) = w.project(&project_id).map(|p| p.name.clone()) else {
                return menu;
            };
            let groups = w.project_groups(&project_id, cx);
            let automations: Vec<AutomationRow> = w
                .automation_groups(Some(&project_id), cx)
                .into_rows()
                .collect();
            let on_board = w.settings.active_board.as_deref() == Some(project_id.as_str());
            let in_view = w.open_project(cx).as_deref() == Some(project_id.as_str());
            let last = w.settings.project_last_session.get(&project_id).cloned();
            let active = w.active.clone().filter(|_| !on_board);
            // What the menu marks: what's on screen, or what the project
            // showed last while it's another project's turn.
            let mark = |session: &Entity<Session>, cx: &App| {
                if active.as_ref() == Some(session) {
                    RowMark::Current
                } else if !in_view && last.as_deref() == Some(session.read(cx).id()) {
                    RowMark::Last
                } else {
                    RowMark::None
                }
            };
            let rows = |w: &Workspace, rows: &[ProjectRow], badge: bool, cx: &App| {
                listed(rows)
                    .map(|row| {
                        session_menu_row(
                            row.session.clone(),
                            row.nested.then_some("Code review"),
                            badge,
                            w.session_flagged(row.session.read(cx)),
                            mark(&row.session, cx),
                            row.nested,
                            this.clone(),
                        )
                    })
                    .collect::<Vec<_>>()
            };
            let board = {
                let (this, id) = (this.clone(), project_id.clone());
                PopupMenuItem::element(move |_, cx| {
                    let mark = if on_board {
                        RowMark::Current
                    } else {
                        RowMark::None
                    };
                    menu_row(
                        Icon::new(Lucide::Columns3)
                            .size(px(design::ROW_ICON))
                            .into_any_element(),
                        "Kanban".to_string(),
                        None,
                        Vec::new(),
                        mark,
                        cx,
                    )
                    .id("rail-menu-kanban")
                    .test_support()
                })
                .on_click(move |_, _, cx| {
                    this.update(cx, |w, cx| w.open_board(&id, cx)).ok();
                })
            };
            let top = groups
                .orchestrator
                .as_ref()
                .map(|o| rows(w, &[ProjectRow::plain(o.clone())], true, cx))
                .unwrap_or_default();
            // A section counts tickets, their code reviews with them.
            let sections = [
                (
                    "Needs you",
                    true,
                    groups.needs_you.len(),
                    rows(w, &groups.needs_you, false, cx),
                ),
                (
                    "Working",
                    false,
                    groups.working.len(),
                    rows(w, &groups.working, true, cx),
                ),
                (
                    "Finished",
                    false,
                    groups.finished.len(),
                    rows(w, &groups.finished, true, cx),
                ),
                (
                    "Idle",
                    false,
                    groups.idle.len(),
                    rows(w, &groups.idle, true, cx),
                ),
            ];
            let review = automations
                .iter()
                .filter(|row| row.status == Status::NeedsInput)
                .count();
            let automation_count = automations.len();
            let mut menu = rail_menu(menu, window, cx)
                .item(menu_heading(name))
                .item(board);
            for row in top {
                menu = menu.item(row);
            }
            for (label, hot, count, rows) in sections {
                if rows.is_empty() {
                    continue;
                }
                menu = menu.item(menu_group(label, count, hot));
                for row in rows {
                    menu = menu.item(row);
                }
            }
            if automation_count > 0 {
                menu = menu.separator();
            }
            if automation_count > 0 {
                let label = match review {
                    0 => format!("Automations ({automation_count})"),
                    n => format!("Automations ({n} Review)"),
                };
                let this = this.clone();
                let id = project_id.clone();
                menu = menu.submenu(label, window, cx, move |menu, _, cx| {
                    let Some(workspace) = this.upgrade() else {
                        return menu;
                    };
                    let groups = workspace.read(cx).automation_groups(Some(&id), cx);
                    let menu = menu.min_w(px(RAIL_MENU_WIDTH)).max_w(px(RAIL_MENU_WIDTH));
                    groups.into_rows().fold(menu, |menu, row| {
                        menu.item(automation_menu_row(row, None, this.clone()))
                    })
                });
            }
            menu
        }
    }

    /// The collapsed Automations tile's menu: every automation by what it's up
    /// to, and the skills sync chat. Built each time the menu opens.
    fn automations_menu(
        &self,
        cx: &mut Context<Self>,
    ) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static {
        let this = cx.entity().downgrade();
        move |menu, window, cx| {
            let Some(workspace) = this.upgrade() else {
                return menu;
            };
            let w = workspace.read(cx);
            let groups = w.automation_groups(None, cx);
            let skills_sync = w.skills_sync_session(cx);
            let tag = |row: &AutomationRow| {
                row.project_id
                    .as_deref()
                    .and_then(|id| w.project(id))
                    .map(|p| (w.project_icon(&p.id), p.name.clone()))
            };
            let section = |rows: Vec<AutomationRow>| {
                rows.into_iter()
                    .map(|row| {
                        let tag = tag(&row);
                        automation_menu_row(row, tag, this.clone())
                    })
                    .collect::<Vec<_>>()
            };
            let sections = [
                ("Needs you", true, section(groups.needs_you)),
                ("Running", false, section(groups.running)),
                ("Scheduled", false, section(groups.scheduled)),
                ("Paused", false, section(groups.paused)),
            ];
            let background = skills_sync.map(|session| {
                let flagged = w.session_flagged(session.read(cx));
                session_menu_row(
                    session,
                    Some("Skills sync"),
                    true,
                    flagged,
                    RowMark::None,
                    false,
                    this.clone(),
                )
            });
            let empty = sections.iter().all(|(_, _, rows)| rows.is_empty()) && background.is_none();
            let mut menu = rail_menu(menu, window, cx).item(menu_heading("Automations".into()));
            if empty {
                menu = menu.item(
                    PopupMenuItem::element(|_, cx| {
                        div()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child("Schedule an agent to run on its own")
                    })
                    .disabled(true),
                );
            }
            for (label, hot, rows) in sections {
                if rows.is_empty() {
                    continue;
                }
                menu = menu.item(menu_group(label, rows.len(), hot));
                for row in rows {
                    menu = menu.item(row);
                }
            }
            if let Some(row) = background {
                menu = menu.item(menu_group("Background", 1, false)).item(row);
            }
            menu
        }
    }

    /// The actions offered for a project, both in its `⋯` menu and on right-click.
    pub(super) fn project_menu(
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
                    .icon(Icon::new(Lucide::Columns3))
                    .on_click(action(|this, id, _window, cx| this.open_board(&id, cx))),
            )
            .item(PopupMenuItem::new("Rename").on_click(action(Workspace::rename_project)))
            .item(
                PopupMenuItem::new("Project settings…")
                    .icon(IconName::Settings)
                    .on_click(action(Workspace::open_project_settings)),
            )
            .item(
                PopupMenuItem::new("Analytics…")
                    .icon(Icon::new(Lucide::ChartColumn))
                    .on_click(action(Workspace::open_project_analytics)),
            )
            .item(
                PopupMenuItem::new(crate::launch::REVEAL_LABEL)
                    .icon(IconName::FolderOpen)
                    .on_click(move |_, _, _| {
                        crate::launch::reveal(&path);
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

    /// An automation's row: its mark while it runs or waits for you, and when
    /// it runs next, which give way to Run now and settings on hover. `tagged`
    /// names its project, for the list that mixes them.
    fn render_automation_row(
        &self,
        row: AutomationRow,
        tagged: bool,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let tooltip = row.tooltip();
        let AutomationRow {
            id,
            project_id,
            session,
            name,
            active,
            status,
            next_run,
            last_run,
            enabled,
            flagged,
            unseen,
        } = row;
        let settings_id = id.clone();
        let run_id = id.clone();
        let menu = self.automation_menu(&id, session.as_ref(), enabled, cx);
        let flag = flagged.then(|| flags::flag_mark(format!("flag-automation-{id}"), cx));
        const TAG: f32 = 14.;
        let tag = project_id
            .as_deref()
            .filter(|_| tagged)
            .and_then(|id| self.project(id))
            .map(|project| {
                project_picture(
                    self.project_icon(&project.id),
                    &project.name,
                    TAG,
                    px(4.),
                    cx,
                )
            });
        let group = SharedString::from(format!("automation-{id}"));
        h_flex()
            .id(group.clone())
            .group(group.clone())
            .h(px(design::CONTROL))
            .tooltip(move |window, cx| {
                gpui_kit::component::tooltip::Tooltip::new(tooltip.clone()).build(window, cx)
            })
            .gap_2()
            .pl_2()
            .pr_1()
            .flex_shrink_0()
            .rounded(theme.radius)
            .cursor_pointer()
            .when(active, |d| d.bg(theme.sidebar_accent))
            .when(!active, |d| {
                d.hover(|d| d.bg(theme.sidebar_accent.opacity(0.5)))
            })
            .child(
                div()
                    .w(px(design::ROW_ICON))
                    .flex_shrink_0()
                    .flex()
                    .justify_center()
                    .child(match status {
                        Status::Idle if unseen => unseen::finished_mark(cx).into_any_element(),
                        Status::Idle => Icon::new(Lucide::CalendarClock)
                            .size(px(design::ROW_ICON))
                            .text_color(theme.muted_foreground)
                            .into_any_element(),
                        status => status_mark(status, cx),
                    }),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_sm()
                    .truncate()
                    .child(self.titled(name, theme, cx)),
            )
            .children(flag)
            // Toggle visibility, not display, as a session row does.
            .child(
                div()
                    .relative()
                    .flex()
                    .items_center()
                    .justify_end()
                    .min_w(px(2. * design::COMPACT_CONTROL))
                    .flex_shrink_0()
                    .child(
                        h_flex()
                            .gap_1p5()
                            .pr_1()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .group_hover(group.clone(), |d| d.invisible())
                            .map(|d| match status {
                                Status::NeedsInput => d.child(review_badge("Review".into(), cx)),
                                Status::Idle => d.child(match next_run {
                                    Some(at) => crate::text::until(at),
                                    None => "Paused".into(),
                                }),
                                _ => d.children(last_run.map(crate::text::ago)),
                            })
                            .children(tag),
                    )
                    .child(
                        h_flex()
                            .absolute()
                            .right_0()
                            .invisible()
                            .group_hover(group, |d| d.visible())
                            .child(
                                crate::design::compact_button(SharedString::from(format!(
                                    "automation-run-{id}"
                                )))
                                .icon(Lucide::Play)
                                .xsmall()
                                .ghost()
                                .tooltip("Run now")
                                .on_click(cx.listener(
                                    move |this, _, window, cx| {
                                        cx.stop_propagation();
                                        this.run_automation_now(&run_id, window, cx);
                                    },
                                )),
                            )
                            .child(
                                crate::design::compact_button(SharedString::from(format!(
                                    "automation-settings-{id}"
                                )))
                                .icon(IconName::Settings)
                                .xsmall()
                                .ghost()
                                .tooltip("Automation settings")
                                .on_click(cx.listener(
                                    move |this, _, window, cx| {
                                        cx.stop_propagation();
                                        this.open_automation_dialog(
                                            Some(settings_id.clone()),
                                            window,
                                            cx,
                                        );
                                    },
                                )),
                            ),
                    ),
            )
            .on_click(cx.listener(move |this, _, window, cx| {
                if let Some(session) = &session {
                    this.activate(session.clone(), window, cx);
                }
            }))
            .context_menu(menu)
            .into_any_element()
    }

    /// The Skills sync chat's row, under Automations.
    fn render_skills_sync_row(
        &self,
        session: Entity<Session>,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let active = self.active.as_ref() == Some(&session);
        let status = session.read(cx).status();
        let flagged = self.session_flagged(session.read(cx));
        let flag = flagged.then(|| flags::flag_mark("flag-skills-sync".to_string(), cx));
        let menu = {
            let flag = self.session_flag_toggle(&session, cx);
            let this = cx.entity().downgrade();
            let session = session.clone();
            move |menu: PopupMenu, _: &mut Window, cx: &mut Context<PopupMenu>| {
                let (this, session) = (this.clone(), session.clone());
                menu.item(flags::flag_menu_item(flag.0, flag.1.clone()))
                    .separator()
                    .item(
                        crate::design::danger_menu_item("Delete chat", false, None, cx).on_click(
                            move |_, window, cx| {
                                this.update(cx, |this, cx| {
                                    this.delete_session(session.clone(), window, cx)
                                })
                                .ok();
                            },
                        ),
                    )
            }
        };
        h_flex()
            .id("skills-sync")
            .h(px(design::CONTROL))
            .tooltip(|window, cx| {
                gpui_kit::component::tooltip::Tooltip::new(
                    "Resolves conflicts syncing the global skills",
                )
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
            .child(
                div()
                    .w(px(design::ROW_ICON))
                    .flex_shrink_0()
                    .flex()
                    .justify_center()
                    .child(match status {
                        Status::Idle => Icon::new(Lucide::GitBranch)
                            .size(px(design::ROW_ICON))
                            .text_color(theme.muted_foreground)
                            .into_any_element(),
                        status => status_mark(status, cx),
                    }),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_sm()
                    .truncate()
                    .child(self.titled("Skills sync".into(), theme, cx)),
            )
            .children(flag)
            .child(
                h_flex()
                    .min_w(px(44.))
                    .flex_shrink_0()
                    .justify_end()
                    .when(status == Status::NeedsInput, |d| {
                        d.child(review_badge("Review".into(), cx))
                    }),
            )
            .on_click(
                cx.listener(move |this, _, window, cx| this.activate(session.clone(), window, cx)),
            )
            .context_menu(menu)
            .into_any_element()
    }

    /// A row that folds a group of the panel away, with `trailing` where a
    /// session row has its age.
    fn fold_row(
        &self,
        id: String,
        label: &'static str,
        open: bool,
        trailing: AnyElement,
        window: &mut Window,
        cx: &mut App,
    ) -> Button {
        let chevron =
            crate::motion::chevron(SharedString::from(format!("{id}-fold")), open, window, cx);
        crate::design::button(SharedString::from(id))
            .ghost()
            .small()
            .w_full()
            .justify_start()
            .accessibility_label(format!("{} {label}", if open { "Hide" } else { "Show" }))
            .child(
                h_flex()
                    .w_full()
                    .gap_2()
                    .text_color(cx.theme().muted_foreground)
                    .child(chevron.size(px(design::ROW_ICON)))
                    .child(div().flex_1().min_w_0().truncate().child(label))
                    .child(trailing),
            )
    }

    /// A session's row at `place` in the tree, keeping the spinner turning
    /// while it works. `twice` says the tree draws it at the other place as
    /// well. `badge` says it waits for you with a Review badge in place of its
    /// age, for a row outside the group that says so already. A nested row is
    /// a code review, indented under its ticket's. A `tag` names its project
    /// in place of its age, for the list that mixes them.
    #[allow(clippy::too_many_arguments)]
    fn render_listed_row(
        &mut self,
        row: &ListedRow,
        place: RowPlace,
        twice: bool,
        badge: bool,
        tag: Option<SharedString>,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let ListedRow { session, nested } = row;
        let nested = *nested;
        let s = session.read(cx);
        self.sidebar_spinning |= s.status() == Status::Working;
        // Of two copies, only the one it was opened from is filled.
        let active = self.active.as_ref() == Some(session)
            && (!twice || self.picked_place(session) == place);
        let delete_reason = self
            .workflow
            .ticket_delete_reasons
            .get(s.id())
            .copied()
            .unwrap_or_else(|| {
                (!s.deletion_idle()).then_some(
                    "Stop the agent and resolve pending input or queued messages before deleting",
                )
            });
        let status = s.status();
        // The accent means "live": a spinner while working, a ring when the
        // session waits for you. Idle sessions show who is behind them.
        let indicator = (status != Status::Idle)
            .then(|| status_mark(status, cx))
            .or_else(|| finished_unseen(s).then(|| unseen::finished_mark(cx).into_any_element()));
        let needs_input = badge && status == Status::NeedsInput;
        let id = s.id().to_string();
        let prefix = match place {
            RowPlace::Top => "top-",
            RowPlace::Below => "",
        };
        let wakeups = self.wakeup_indicator(&id, cx);
        let computer_use = crate::computer_use::indicator::sidebar_mark(&id, cx);
        let menu = self.session_menu(session, delete_reason, cx);
        let s = session.read(cx);
        let flag = self
            .session_flagged(s)
            .then(|| flags::flag_mark(format!("flag-{prefix}{id}"), cx));
        let title = if nested {
            "Code review".to_string()
        } else {
            s.record.title.clone()
        };
        // A code review goes with its ticket, and the Orchestrator is reset
        // rather than deleted.
        let deletable = !self.session_is_orchestrator(s) && self.review_ticket(&s.record).is_none();
        // A search lists Done tickets among the rest, so it says which they are.
        let age = if s.record.ticket == Some(crate::session::TicketPhase::Done)
            && !self.sidebar_query(cx).is_empty()
        {
            "Done".to_string()
        } else {
            crate::text::ago(s.record.updated_at)
        };
        // The two copies of a row go by ids and hover groups of their own.
        let key = format!("{prefix}{}", session.entity_id().as_u64());
        // The session's agent preset, shown in place of the harness logo.
        let agent = s.record.setup.agent.as_deref().and_then(|id| {
            let hub = crate::agents::try_hub(cx)?;
            let agent = hub.read(cx).get(id)?;
            Some((
                SharedString::from(format!("Agent: {}", agent.name())),
                agent.icon.clone(),
            ))
        });
        let group = SharedString::from(format!("session-{key}"));
        h_flex()
            .id(group.clone())
            .group(group.clone())
            .h(px(design::CONTROL))
            .flex_shrink_0()
            .w_full()
            .gap_2()
            .pl(px(if nested { 8. + NESTED_INDENT } else { 8. }))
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
            .child(if let Some(indicator) = indicator {
                div()
                    .w(px(design::ROW_ICON))
                    .flex_shrink_0()
                    .flex()
                    .justify_center()
                    .child(indicator)
                    .into_any_element()
            } else if nested {
                Icon::new(Lucide::CornerDownRight)
                    .size(px(design::ROW_ICON))
                    .flex_shrink_0()
                    .text_color(theme.muted_foreground)
                    .into_any_element()
            } else if s.record.project_orchestrator {
                Icon::new(Lucide::House)
                    .size(px(design::ROW_ICON))
                    .flex_shrink_0()
                    .into_any_element()
            } else if let Some((name, icon)) = agent {
                div()
                    .id(SharedString::from(format!("session-agent-{key}")))
                    .flex_shrink_0()
                    .child(crate::agent_picker::agent_icon(icon, px(design::ROW_ICON)))
                    .tooltip(move |window, cx| {
                        gpui_kit::component::tooltip::Tooltip::new(name.clone()).build(window, cx)
                    })
                    .into_any_element()
            } else {
                harness_icon(s.record.setup.harness)
                    .size(px(design::ROW_ICON))
                    .flex_shrink_0()
                    .into_any_element()
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_sm()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .overflow_hidden()
                    .child(self.titled(title.to_string(), theme, cx)),
            )
            .children(flag)
            .children(computer_use)
            .children(wakeups)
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
                            .when(deletable, |d| {
                                d.group_hover(group.clone(), |d| d.invisible())
                            })
                            .map(|d| {
                                if needs_input {
                                    d.child(review_badge("Review".into(), cx))
                                } else {
                                    d.text_xs()
                                        .text_color(theme.muted_foreground)
                                        .max_w(px(TAG_MAX_WIDTH))
                                        .truncate()
                                        .child(tag.unwrap_or_else(|| age.into()))
                                }
                            }),
                    )
                    .when(deletable, |d| {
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
                                        if s.record.ticket.is_some() {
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
                move |this, _, window, cx| this.activate_row(session.clone(), place, window, cx)
            }))
            .context_menu(menu)
            .into_any_element()
    }

    /// A project session's context menu: Flag or Unflag, then a ticket's
    /// worktree (copy its branch or path, open it in an editor), then Delete for
    /// all but the Orchestrator, disabled for `delete_reason`, and Reset for
    /// the Orchestrator, disabled while the project merges. A code review,
    /// which goes with its ticket, leads to the ticket in place of Delete.
    fn session_menu(
        &self,
        session: &Entity<Session>,
        delete_reason: Option<&'static str>,
        cx: &mut Context<Self>,
    ) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static {
        let (flagged, toggle) = self.session_flag_toggle(session, cx);
        let s = session.read(cx);
        let orchestrator = self.session_is_orchestrator(s);
        let delete = (!orchestrator).then_some(if s.record.ticket.is_some() {
            "Delete"
        } else {
            "Delete session…"
        });
        let merging = orchestrator
            && s.record
                .project_id
                .as_deref()
                .is_some_and(|p| self.other_merge_running(p, None));
        let review = self.review_ticket(&s.record).map(|ticket| {
            let open = self.ticket_session(ticket, cx).is_some();
            (ticket.id.clone(), open, s.record.project_id.clone())
        });
        let checkout = self.session_checkout(s);
        let this = cx.entity().downgrade();
        let session = session.clone();
        move |menu, _, cx| {
            let menu = menu
                .item(flags::flag_menu_item(flagged, toggle.clone()))
                .separator();
            let menu = match &checkout {
                Some(checkout) => checkout.add_to(menu),
                None => menu,
            };
            if let Some((ticket, open, project)) = &review {
                let (this, ticket) = (this.clone(), ticket.clone());
                let board = this.clone();
                let menu = menu.item(
                    PopupMenuItem::new("Open ticket conversation")
                        .icon(Icon::new(Lucide::MessageSquare))
                        .disabled(!open)
                        .on_click(move |_, window, cx| {
                            this.update(cx, |this, cx| this.open_ticket(&ticket, window, cx))
                                .ok();
                        }),
                );
                let Some(project) = project.clone() else {
                    return menu;
                };
                return menu.item(
                    PopupMenuItem::new("Show on Kanban")
                        .icon(Icon::new(Lucide::Columns3))
                        .on_click(move |_, _, cx| {
                            board
                                .update(cx, |this, cx| this.open_board(&project, cx))
                                .ok();
                        }),
                );
            }
            let (this, session) = (this.clone(), session.clone());
            let Some(label) = delete else {
                return menu.item(
                    PopupMenuItem::new("Reset Orchestrator…")
                        .icon(IconName::RefreshCw)
                        .disabled(merging)
                        .on_click(move |_, window, cx| {
                            this.update(cx, |this, cx| {
                                this.reset_orchestrator(session.clone(), window, cx)
                            })
                            .ok();
                        }),
                );
            };
            menu.item(
                crate::design::danger_menu_item(
                    label,
                    delete_reason.is_some(),
                    delete_reason.map(SharedString::from),
                    cx,
                )
                .on_click(move |_, window, cx| {
                    this.update(cx, |this, cx| {
                        this.delete_session(session.clone(), window, cx)
                    })
                    .ok();
                }),
            )
        }
    }

    /// An automation's context menu: Run now, Pause or Resume, Flag or Unflag
    /// while it has a session, then its settings.
    fn automation_menu(
        &self,
        id: &str,
        session: Option<&Entity<Session>>,
        enabled: bool,
        cx: &mut Context<Self>,
    ) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static {
        let flag = session.map(|session| self.session_flag_toggle(session, cx));
        let this = cx.entity().downgrade();
        let id = id.to_string();
        move |menu, _, _| {
            let action = |f: fn(&mut Workspace, &str, &mut Window, &mut Context<Workspace>)| {
                let (this, id) = (this.clone(), id.clone());
                move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
                    this.update(cx, |this, cx| f(this, &id, window, cx)).ok();
                }
            };
            let menu = menu
                .item(
                    PopupMenuItem::new("Run now")
                        .icon(Icon::new(Lucide::Play))
                        .on_click(action(Workspace::run_automation_now)),
                )
                .item(if enabled {
                    PopupMenuItem::new("Pause")
                        .icon(Icon::new(Lucide::Pause))
                        .on_click(action(|this, id, window, cx| {
                            this.set_automation_enabled(id, false, window, cx)
                        }))
                } else {
                    PopupMenuItem::new("Resume")
                        .icon(Icon::new(Lucide::Play))
                        .on_click(action(|this, id, window, cx| {
                            this.set_automation_enabled(id, true, window, cx)
                        }))
                });
            let menu = match &flag {
                Some((flagged, toggle)) => {
                    menu.item(flags::flag_menu_item(*flagged, toggle.clone()))
                }
                None => menu,
            };
            menu.separator().item(
                PopupMenuItem::new("Automation settings…")
                    .icon(IconName::Settings)
                    .on_click(action(|this, id, window, cx| {
                        this.open_automation_dialog(Some(id.to_string()), window, cx)
                    })),
            )
        }
    }
}

#[cfg(test)]
impl Workspace {
    /// What `project_id`'s row in the tree says about its sessions.
    pub(super) fn tree_row_summary(&self, project_id: &str, cx: &App) -> Summary {
        sessions_summary(&self.project_groups(project_id, cx), cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn a_moving_fold_draws_only_its_first_rows() {
        let drawn = |t: f32| {
            let mut unfolding = Unfolding::new(t);
            (0..100).filter(|_| unfolding.draws()).count()
        };
        assert_eq!(drawn(0.), 0, "folded");
        assert_eq!(drawn(0.5), Unfolding::ROWS, "moving");
        assert_eq!(drawn(1.), 100, "unfolded");
    }

    #[::core::prelude::v1::test]
    fn summary_puts_waiting_first_and_counts_it() {
        use Status::*;
        let summary = |statuses: &[Status]| {
            let s = summarize(statuses.iter().copied());
            (s.status, s.waiting)
        };
        assert_eq!(summary(&[]), (Idle, 0));
        assert_eq!(summary(&[Idle, Working]), (Working, 0));
        assert_eq!(summary(&[Working, Error]), (Error, 0));
        assert_eq!(summary(&[NeedsInput, Error, NeedsInput]), (NeedsInput, 2));
    }

    #[::core::prelude::v1::test]
    fn a_search_finds_titles_ignoring_case() {
        assert_eq!(title_match("SQLite analytics", "sql"), Some(0..3));
        assert_eq!(title_match("My SQL notes", "sql"), Some(3..6));
        assert_eq!(title_match("Fix Čeština", "češ"), Some(4..9));
        assert_eq!(title_match("SQLite", "sqlite plus"), None);
        assert_eq!(title_match("SQLite", "postgres"), None);
        assert_eq!(title_match("SQLite", ""), None);
    }

    #[::core::prelude::v1::test]
    fn the_tooltip_says_what_a_project_is_up_to() {
        use Status::*;
        assert_eq!(summarize([Idle]).tooltip("infra"), "infra");
        assert_eq!(
            summarize([NeedsInput, Working, Idle]).tooltip("infra"),
            "infra: 1 Review, 1 working"
        );
        assert_eq!(
            summarize([Error, Error]).tooltip("infra"),
            "infra: 2 failed"
        );
    }

    #[::core::prelude::v1::test]
    fn dragged_width_clamps_and_snaps_to_the_rail() {
        assert_eq!(sidebar_landing(100.).width(), None);
        assert_eq!(
            sidebar_landing(170.).width(),
            Some(design::SIDEBAR_MIN_WIDTH)
        );
        assert_eq!(sidebar_landing(320.).width(), Some(320.));
        assert_eq!(
            sidebar_landing(900.).width(),
            Some(design::SIDEBAR_MAX_WIDTH)
        );
    }

    #[::core::prelude::v1::test]
    fn a_ticket_groups_by_the_more_urgent_of_it_and_its_review() {
        use Status::*;
        for (own, reviewer, done, group) in [
            (Idle, None, false, Group::Idle),
            (Idle, None, true, Group::Done),
            (Idle, Some(Working), false, Group::Working),
            (Idle, Some(Working), true, Group::Working),
            (Idle, Some(NeedsInput), false, Group::NeedsYou),
            (Idle, Some(Error), true, Group::NeedsYou),
            (Idle, Some(Idle), true, Group::Done),
            (NeedsInput, Some(Working), false, Group::NeedsYou),
            (Working, Some(Idle), false, Group::Working),
            (Error, Some(Working), false, Group::NeedsYou),
        ] {
            assert_eq!(
                group_of(own, reviewer, done, false),
                group,
                "{own:?} with a {reviewer:?} review, done {done}"
            );
        }
        assert_eq!(group_of(Idle, None, false, true), Group::Finished);
        assert_eq!(group_of(Idle, None, true, true), Group::Done);
        assert_eq!(group_of(Working, None, false, true), Group::Working);
    }

    fn row(session: &'static str, reviewer: Option<&'static str>) -> ProjectRow<&'static str> {
        ProjectRow { session, reviewer }
    }

    fn at(session: &'static str, nested: bool) -> ListedRow<&'static str> {
        ListedRow { session, nested }
    }

    #[::core::prelude::v1::test]
    fn a_review_is_listed_right_after_its_ticket() {
        let rows = [
            row("Fix login", Some("Review: Fix login")),
            row("Chat", None),
        ];
        assert_eq!(
            listed(&rows).collect::<Vec<_>>(),
            [
                at("Fix login", false),
                at("Review: Fix login", true),
                at("Chat", false),
            ]
        );
    }

    #[::core::prelude::v1::test]
    fn a_search_brings_a_tickets_review_along() {
        let ticket = row("Fix login", Some("Review: Fix login"));
        let hit = |query: &'static str| move |s: &&'static str| title_match(s, query).is_some();
        assert_eq!(
            ticket.search(hit("login")),
            [at("Fix login", false), at("Review: Fix login", true)]
        );
        // Found alone, the review is listed on its own.
        assert_eq!(
            ticket.search(hit("review:")),
            [at("Review: Fix login", false)]
        );
        assert!(ticket.search(hit("nothing")).is_empty());
        assert_eq!(row("Chat", None).search(hit("chat")), [at("Chat", false)]);
    }
}
