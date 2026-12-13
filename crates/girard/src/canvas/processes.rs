//! The canvas's Processes tool: what the project's tickets and sessions
//! have running, grouped by ticket and session, with orphans flagged and
//! buttons to end a process, a group or every orphan. Reloaded while shown.

use crate::design::px;
use std::collections::HashSet;
use std::rc::Rc;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use gpui_kit::assets::IconName as Lucide;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Sizable as _, StyledExt as _, Theme,
    button::ButtonVariants as _, h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::confirm::Confirm;
use crate::processes::{self, Group, GroupKey, ProcessContext, Row, Scanner, Target};

/// How often a shown list is reloaded.
const POLL: Duration = Duration::from_secs(2);
/// How recently the list must have been drawn to count as shown.
const SHOWN: Duration = Duration::from_secs(3);
/// The most of a command line a row shows.
const MAX_COMMAND: usize = 160;
/// How far each level of the tree is indented.
const INDENT: f32 = 18.;
/// The room left of the top processes' tiles.
const GUTTER: f32 = 4.;
/// The square a row's chevron or dot sits in.
const LEAD: f32 = 20.;
/// From a row's top to the middle of its name line, where its elbow ends.
const ELBOW_Y: f32 = 16.;
/// From a row's top to just below its chevron, where its children's line
/// starts.
const STUB_TOP: f32 = 26.;

/// The scope's tickets and sessions, read when the list reloads; `None`
/// once the scope is gone.
pub type ContextSource = Rc<dyn Fn(&App) -> Option<ProcessContext>>;

pub struct ProcessesView {
    context: ContextSource,
    scanner: Arc<Mutex<Scanner>>,
    /// The last load, `None` until the first one finishes.
    groups: Option<Vec<Group>>,
    /// Whether a session of the scope runs in a sandbox, whose processes
    /// aren't listed.
    sandboxed: bool,
    collapsed: HashSet<GroupKey>,
    /// Processes whose descendants are hidden.
    folded: HashSet<Target>,
    /// The group a link asked for, highlighted and scrolled to.
    focus: Option<GroupKey>,
    /// Scrolls to `focus` on the next draw.
    reveal: bool,
    scroll: ScrollHandle,
    /// When the list was last drawn; polling pauses while it isn't.
    drawn: Option<Instant>,
    _poll: Task<()>,
    _refresh: Option<Task<()>>,
}

impl ProcessesView {
    pub fn new(context: ContextSource, cx: &mut Context<Self>) -> Self {
        let poll = cx.spawn(async move |this, cx| {
            let mut first = true;
            loop {
                let Ok(shown) = this.read_with(cx, |this, _| {
                    this.drawn.is_some_and(|at| at.elapsed() < SHOWN)
                }) else {
                    break;
                };
                if first || shown {
                    let Ok(load) = this.update(cx, |this, cx| this.load(cx)) else {
                        break;
                    };
                    load.await;
                    first = false;
                }
                cx.background_executor().timer(POLL).await;
            }
        });
        Self {
            context,
            scanner: Arc::default(),
            groups: None,
            sandboxed: false,
            collapsed: HashSet::new(),
            folded: HashSet::new(),
            focus: None,
            reveal: false,
            scroll: ScrollHandle::new(),
            drawn: None,
            _poll: poll,
            _refresh: None,
        }
    }

    /// The groups shown, once loaded.
    #[cfg(test)]
    pub fn groups(&self) -> Option<&[Group]> {
        self.groups.as_deref()
    }

    /// The group a link asked for.
    #[cfg(test)]
    pub fn focused(&self) -> Option<&GroupKey> {
        self.focus.as_ref()
    }

    /// Whether `pid`'s descendants are hidden.
    #[cfg(test)]
    pub fn is_folded(&self, pid: u32) -> bool {
        self.folded.iter().any(|t| t.pid == pid)
    }

    /// Opens, highlights and scrolls to `key`'s group. Called from inside
    /// the workspace, so it leaves reloading to the poll.
    pub fn focus(&mut self, key: GroupKey, cx: &mut Context<Self>) {
        self.collapsed.remove(&key);
        self.focus = Some(key);
        self.reveal = true;
        cx.notify();
    }

    /// Scans the processes and groups them by the scope's current tickets
    /// and sessions.
    fn load(&mut self, cx: &mut Context<Self>) -> Task<()> {
        let Some(context) = (self.context)(cx) else {
            return Task::ready(());
        };
        let scanner = self.scanner.clone();
        cx.spawn(async move |this, cx| {
            let sandboxed = context.sandboxed();
            let groups = cx
                .background_executor()
                .spawn(async move {
                    let found = scanner
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .scan();
                    processes::group(found, &context.resolved())
                })
                .await;
            this.update(cx, |this, cx| {
                this.groups = Some(groups);
                this.sandboxed = sandboxed;
                cx.notify();
            })
            .ok();
        })
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        self._refresh = Some(self.load(cx));
    }

    /// Ends `targets` with everything they started, then reloads.
    fn kill(&mut self, targets: Vec<Target>, cx: &mut Context<Self>) {
        if targets.is_empty() {
            return;
        }
        self._refresh = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .spawn(async move { processes::kill(&targets) })
                .await;
            if let Ok(load) = this.update(cx, |this, cx| this.load(cx)) {
                load.await;
            }
        }));
    }

    /// Asks, then ends `targets`: what a group's Kill all or Kill orphans
    /// ends.
    fn confirm_kill(
        &self,
        title: String,
        targets: Vec<Target>,
        names: Vec<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let this = cx.entity().downgrade();
        let mut confirm = Confirm::new(title, "Kill");
        const LISTED: usize = 8;
        for name in names.iter().take(LISTED) {
            confirm = confirm.item(Lucide::Cpu, name.clone());
        }
        if names.len() > LISTED {
            confirm = confirm.item(
                Lucide::Ellipsis,
                crate::text::count(names.len() - LISTED, "more process", "more processes"),
            );
        }
        confirm.open(window, cx, move |_, cx| {
            this.update(cx, |this, cx| this.kill(targets.clone(), cx))
                .ok();
            true
        });
    }

    fn orphans(&self) -> Vec<&Row> {
        self.groups
            .iter()
            .flatten()
            .flat_map(|g| &g.rows)
            .filter(|r| r.orphan)
            .collect()
    }

    fn toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let total: usize = self.groups.iter().flatten().map(|g| g.rows.len()).sum();
        let orphans = self.orphans();
        let summary = self.groups.as_ref().map(|_| {
            h_flex()
                .gap_1p5()
                .text_xs()
                .child(
                    div()
                        .text_color(theme.muted_foreground)
                        .child(crate::text::count(total, "process", "processes")),
                )
                .when(!orphans.is_empty(), |d| {
                    d.child(div().text_color(theme.warning).child(crate::text::count(
                        orphans.len(),
                        "orphan",
                        "orphans",
                    )))
                })
        });
        let kill_orphans = (!orphans.is_empty()).then(|| {
            let targets: Vec<Target> = orphans.iter().map(|r| Target::from(&r.info)).collect();
            let names: Vec<String> = orphans.iter().map(|r| label(r)).collect();
            crate::design::button("processes-kill-orphans")
                .label("Kill orphans")
                .xsmall()
                .ghost()
                .on_click(cx.listener(move |this, _, window, cx| {
                    let title = format!(
                        "Kill {}?",
                        crate::text::count(targets.len(), "orphaned process", "orphaned processes")
                    );
                    this.confirm_kill(title, targets.clone(), names.clone(), window, cx);
                }))
        });
        h_flex()
            .flex_shrink_0()
            .gap_2()
            .pl_4()
            .pr_2()
            .py_1()
            .border_b_1()
            .border_color(theme.border)
            .child(div().flex_1().min_w_0().children(summary))
            .children(kill_orphans)
            .child(
                crate::design::button("processes-refresh")
                    .icon(Lucide::RefreshCw)
                    .xsmall()
                    .ghost()
                    .accessibility_label("Refresh")
                    .tooltip("Refresh")
                    .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
            )
    }

    fn group(&self, group: &Group, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let slug = group.key.slug();
        let collapsed = self.collapsed.contains(&group.key);
        let focused = self.focus.as_ref() == Some(&group.key);
        let key = group.key.clone();
        let killable = group.killable();
        let names: Vec<String> = group.rows.iter().filter(|r| !r.agent).map(label).collect();
        let title = group.title.clone();
        let header = h_flex()
            .id(SharedString::from(format!("processes-group-{slug}")))
            .gap_1p5()
            .pl_2()
            .pr_2()
            .py_1()
            .rounded_md()
            .cursor_pointer()
            .hover(|s| s.bg(theme.muted))
            .on_click(cx.listener(move |this, _, _, cx| {
                if !this.collapsed.remove(&key) {
                    this.collapsed.insert(key.clone());
                }
                cx.notify();
            }))
            .child(
                Icon::new(if collapsed {
                    Lucide::ChevronRight
                } else {
                    Lucide::ChevronDown
                })
                .xsmall()
                .text_color(theme.muted_foreground),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_sm()
                    .font_semibold()
                    .child(group.title.clone()),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(group.rows.len().to_string()),
            )
            .when(!killable.is_empty(), |d| {
                d.child(
                    crate::design::button(SharedString::from(format!(
                        "processes-kill-group-{slug}"
                    )))
                    .label("Kill all")
                    .xsmall()
                    .ghost()
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        let what = crate::text::count(killable.len(), "process", "processes");
                        this.confirm_kill(
                            format!("Kill {what} of “{title}”?"),
                            killable.clone(),
                            names.clone(),
                            window,
                            cx,
                        );
                    })),
                )
            });
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        v_flex()
            .id(SharedString::from(format!("processes-section-{slug}")))
            .gap_0p5()
            .p_1()
            .rounded_lg()
            .when(focused, |d| d.bg(theme.accent.opacity(0.5)))
            .child(header)
            .when(!collapsed, |d| {
                let rows = shown(&group.rows, &self.folded);
                d.child(
                    v_flex().children(rows.iter().enumerate().map(|(ix, shown)| {
                        let apart = ix > 0 && shown.row.depth == 0;
                        self.row(shown, apart, now, &theme, cx)
                    })),
                )
            })
            .into_any_element()
    }

    /// A process's tile with the tree lines beside it; `apart` spaces a
    /// top process from the tree above.
    fn row(
        &self,
        shown: &Shown,
        apart: bool,
        now: u64,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let row = shown.row;
        let info = &row.info;
        let target = Target::from(info);
        let depth = row.depth;
        let command = if info.command.is_empty() {
            info.name.clone()
        } else {
            crate::text::one_line(&info.command, MAX_COMMAND)
        };
        let uptime =
            crate::text::format_elapsed(Duration::from_secs(now.saturating_sub(info.started)));
        let stats = format!("{} · {}", crate::text::human_bytes(info.memory), uptime);
        let muted = theme.muted_foreground;
        let rail = muted.opacity(0.5);
        let badge = |text: &'static str, color: Hsla| {
            div()
                .flex_shrink_0()
                .px_1()
                .rounded_sm()
                .text_xs()
                .text_color(color)
                .border_1()
                .border_color(color.opacity(0.5))
                .child(text)
        };
        let lead = if shown.kids || shown.hidden > 0 {
            let folded = self.folded.contains(&target);
            crate::design::compact_button(SharedString::from(format!(
                "processes-fold-{}",
                info.pid
            )))
            .icon(if folded {
                Lucide::ChevronRight
            } else {
                Lucide::ChevronDown
            })
            .ghost()
            .h(px(LEAD))
            .w(px(LEAD))
            .min_w(px(LEAD))
            .accessibility_label(if folded { "Unfold" } else { "Fold" })
            .tooltip(if folded {
                "Show what it started"
            } else {
                "Hide what it started"
            })
            .on_click(cx.listener(move |this, _, _, cx| {
                if !this.folded.remove(&target) {
                    this.folded.insert(target);
                }
                cx.notify();
            }))
            .into_any_element()
        } else {
            div()
                .flex_shrink_0()
                .size(px(LEAD))
                .flex()
                .items_center()
                .justify_center()
                .child(div().size(px(5.)).rounded_full().bg(if row.orphan {
                    theme.warning
                } else {
                    rail
                }))
                .into_any_element()
        };
        let kill = crate::design::compact_button(SharedString::from(format!(
            "processes-kill-{}",
            info.pid
        )))
        .icon(Lucide::X)
        .ghost()
        .accessibility_label("Kill")
        .disabled(row.agent)
        .when(row.agent, |b| b.tooltip("Stop the session instead"))
        .when(!row.agent, |b| {
            b.tooltip("Kill it and what it started")
                .on_click(cx.listener(move |this, _, _, cx| this.kill(vec![target], cx)))
        });
        let tile = h_flex()
            .id(SharedString::from(format!("processes-row-{}", info.pid)))
            .items_start()
            .gap_1p5()
            .ml(px(GUTTER + INDENT * depth as f32))
            .px_1()
            .pt(px(ELBOW_Y - 1. - LEAD / 2.))
            .pb(px(6.))
            .rounded_md()
            .hover(|s| s.bg(theme.muted))
            .child(lead)
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap(px(1.))
                    .child(
                        h_flex()
                            .h(px(LEAD))
                            .gap_1p5()
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_sm()
                                    .font_medium()
                                    .child(info.name.clone()),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .text_xs()
                                    .font_family(theme.mono_font_family.clone())
                                    .text_color(muted)
                                    .child(info.pid.to_string()),
                            )
                            .when(row.agent, |d| d.child(badge("Agent", muted)))
                            .when(row.orphan, |d| d.child(badge("Orphan", theme.warning)))
                            .when(shown.hidden > 0, |d| {
                                d.child(
                                    div()
                                        .flex_shrink_0()
                                        .px_1p5()
                                        .rounded_full()
                                        .border_1()
                                        .border_color(theme.border)
                                        .bg(theme.muted)
                                        .text_xs()
                                        .text_color(muted)
                                        .child(format!("+{}", shown.hidden)),
                                )
                            })
                            .child(div().flex_1())
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .text_xs()
                                    .text_color(muted)
                                    .child(stats),
                            ),
                    )
                    .child(
                        h_flex()
                            .gap_2()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_xs()
                                    .font_family(theme.mono_font_family.clone())
                                    .text_color(muted)
                                    .child(command),
                            )
                            // "." (the root itself) would read as a stray dot.
                            .when_some(row.place.clone().filter(|p| p != "."), |d, place| {
                                d.child(
                                    div()
                                        .max_w(relative(0.4))
                                        .truncate()
                                        .text_xs()
                                        .text_color(muted)
                                        .child(place),
                                )
                            }),
                    ),
            )
            .child(kill);
        // The lines go over the tile, so its hover doesn't hide the elbow's
        // end.
        let x = |column: usize| px(GUTTER + INDENT * column as f32 + 4. + LEAD / 2.);
        let line = |column: usize| div().absolute().left(x(column)).w(px(1.)).bg(rail);
        let mut lines: Vec<Div> = shown
            .through
            .iter()
            .map(|&column| line(column).top_0().bottom_0())
            .collect();
        if depth > 0 {
            let reach = px(INDENT - 6.);
            if shown.last {
                lines.push(
                    div()
                        .absolute()
                        .left(x(depth - 1))
                        .top_0()
                        .w(reach)
                        .h(px(ELBOW_Y + 1.))
                        .border_l_1()
                        .border_b_1()
                        .border_color(rail)
                        .rounded_bl(px(6.)),
                );
            } else {
                lines.push(line(depth - 1).top_0().bottom_0());
                lines.push(
                    div()
                        .absolute()
                        .left(x(depth - 1) + px(1.))
                        .top(px(ELBOW_Y))
                        .w(reach - px(1.))
                        .h(px(1.))
                        .bg(rail),
                );
            }
        }
        if shown.kids {
            lines.push(line(depth).top(px(STUB_TOP)).bottom_0());
        }
        div()
            .relative()
            .py(px(1.))
            .when(apart, |d| d.mt(px(6.)))
            .child(tile)
            .children(lines)
            .into_any_element()
    }
}

/// A row as drawn: the tree lines beside it and what folding hides.
#[derive(Debug)]
struct Shown<'a> {
    row: &'a Row,
    /// Columns of ancestors whose children go on below it.
    through: Vec<usize>,
    /// It has no later sibling, so its elbow ends at it.
    last: bool,
    /// Its children are drawn below it.
    kids: bool,
    /// How many of its descendants folding hides.
    hidden: usize,
}

/// `rows` (parents before their children) without what `folded` processes
/// started, each with the tree lines it needs.
fn shown<'a>(rows: &'a [Row], folded: &HashSet<Target>) -> Vec<Shown<'a>> {
    let mut shown: Vec<Shown> = Vec::new();
    // The depth of the folded process whose descendants are being skipped.
    let mut skipping = None;
    for row in rows {
        if skipping.is_some_and(|depth| row.depth > depth) {
            if let Some(fold) = shown.last_mut() {
                fold.hidden += 1;
            }
            continue;
        }
        skipping = folded
            .contains(&Target::from(&row.info))
            .then_some(row.depth);
        shown.push(Shown {
            row,
            through: Vec::new(),
            last: true,
            kids: false,
            hidden: 0,
        });
    }
    let depths: Vec<usize> = shown.iter().map(|s| s.row.depth).collect();
    // Whether a row after `ix` sits at `level` before the tree climbs above it.
    let later_at = |ix: usize, level: usize| {
        depths[ix + 1..]
            .iter()
            .find(|&&depth| depth <= level)
            .is_some_and(|&depth| depth == level)
    };
    for (ix, s) in shown.iter_mut().enumerate() {
        let depth = depths[ix];
        s.last = !later_at(ix, depth);
        s.through = (0..depth.saturating_sub(1))
            .filter(|&column| later_at(ix, column + 1))
            .collect();
        s.kids = depths.get(ix + 1).is_some_and(|&next| next > depth);
    }
    shown
}

/// How a process is named in a confirmation.
fn label(row: &Row) -> String {
    format!("{} ({})", row.info.name, row.info.pid)
}

impl Render for ProcessesView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::perf::count(crate::perf::Counter::CanvasRender);
        self.drawn = Some(Instant::now());
        let theme = cx.theme().clone();
        let note = |text: &str| {
            div()
                .px_2()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(text.to_string())
        };
        let body = match &self.groups {
            None => div().flex_1().into_any_element(),
            Some(groups) if groups.is_empty() => v_flex()
                .flex_1()
                .items_center()
                .justify_center()
                .gap_2()
                .p_4()
                .child(
                    Icon::new(Lucide::Activity)
                        .size(px(32.))
                        .text_color(theme.muted_foreground),
                )
                .child(div().font_semibold().child("No processes running"))
                .child(
                    div()
                        .text_xs()
                        .text_center()
                        .text_color(theme.muted_foreground)
                        .child(
                            "What agents, terminals and worktree scripts start here shows up here.",
                        ),
                )
                .when(self.sandboxed, |d| d.child(note(SANDBOX_NOTE)))
                .into_any_element(),
            Some(groups) => {
                let groups = groups.clone();
                if self.reveal
                    && let Some(ix) = self
                        .focus
                        .as_ref()
                        .and_then(|key| groups.iter().position(|g| &g.key == key))
                {
                    self.reveal = false;
                    self.scroll.scroll_to_item(ix);
                    window.refresh();
                }
                v_flex()
                    .id("processes")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .gap_1()
                    .px_2()
                    .py_2()
                    .children(groups.iter().map(|g| self.group(g, cx)))
                    .when(self.sandboxed, |d| d.child(note(SANDBOX_NOTE)))
                    .into_any_element()
            }
        };
        v_flex()
            .size_full()
            .flex_1()
            .min_h_0()
            .child(self.toolbar(cx))
            .child(body)
    }
}

const SANDBOX_NOTE: &str =
    "Commands of sessions in a sandbox run in their container and aren't listed here.";

#[cfg(test)]
mod tests {
    use super::*;
    use crate::processes::ProcessInfo;

    fn row(pid: u32, depth: usize) -> Row {
        Row {
            info: ProcessInfo {
                pid,
                parent: None,
                name: format!("p{pid}"),
                command: String::new(),
                cwd: None,
                exe: None,
                started: 0,
                memory: 0,
                cpu: 0.,
                session: None,
                ticket: None,
                girard_child: true,
            },
            depth,
            orphan: false,
            agent: false,
            place: None,
        }
    }

    /// Each shown row as (pid, through, last, kids, hidden).
    fn lines(rows: &[Row], folded: &[u32]) -> Vec<(u32, Vec<usize>, bool, bool, usize)> {
        let folded: HashSet<Target> = rows
            .iter()
            .filter(|r| folded.contains(&r.info.pid))
            .map(|r| Target::from(&r.info))
            .collect();
        shown(rows, &folded)
            .into_iter()
            .map(|s| (s.row.info.pid, s.through, s.last, s.kids, s.hidden))
            .collect()
    }

    /// 1 ─ 2, 3 ─ 4; then 5.
    fn tree() -> Vec<Row> {
        vec![row(1, 0), row(2, 1), row(3, 1), row(4, 2), row(5, 0)]
    }

    #[::core::prelude::v1::test]
    fn lines_follow_the_tree() {
        assert_eq!(
            lines(&tree(), &[]),
            vec![
                (1, vec![], false, true, 0),
                (2, vec![], false, false, 0),
                (3, vec![], true, true, 0),
                (4, vec![], true, false, 0),
                (5, vec![], true, false, 0),
            ]
        );
    }

    #[::core::prelude::v1::test]
    fn an_ancestors_line_passes_beside_deeper_rows() {
        let rows = [row(1, 0), row(2, 1), row(3, 2), row(4, 1)];
        assert_eq!(
            lines(&rows, &[]),
            vec![
                (1, vec![], true, true, 0),
                (2, vec![], false, true, 0),
                (3, vec![0], true, false, 0),
                (4, vec![], true, false, 0),
            ]
        );
    }

    #[::core::prelude::v1::test]
    fn folding_hides_descendants() {
        assert_eq!(
            lines(&tree(), &[3]),
            vec![
                (1, vec![], false, true, 0),
                (2, vec![], false, false, 0),
                (3, vec![], true, false, 1),
                (5, vec![], true, false, 0),
            ]
        );
        assert_eq!(
            lines(&tree(), &[1]),
            vec![(1, vec![], false, false, 3), (5, vec![], true, false, 0)]
        );
    }
}
