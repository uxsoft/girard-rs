//! The canvas's Processes tool: what the project's tickets and sessions
//! have running, grouped by ticket and session, with orphans flagged and
//! buttons to end a process, a group or every orphan. Reloaded while shown.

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
                d.children(group.rows.iter().map(|row| self.row(row, now, &theme, cx)))
            })
            .into_any_element()
    }

    fn row(&self, row: &Row, now: u64, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let info = &row.info;
        let target = Target::from(info);
        let command = if info.command.is_empty() {
            info.name.clone()
        } else {
            crate::text::one_line(&info.command, MAX_COMMAND)
        };
        let uptime =
            crate::text::format_elapsed(Duration::from_secs(now.saturating_sub(info.started)));
        let detail = format!("{} · {} · {}", info.pid, memory(info.memory), uptime);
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
        h_flex()
            .gap_2()
            .items_start()
            .pl(px(8. + 14. * row.depth as f32))
            .pr_1()
            .py_0p5()
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(
                        h_flex()
                            .gap_1p5()
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_sm()
                                    .font_medium()
                                    .child(info.name.clone()),
                            )
                            .when(row.agent, |d| {
                                d.child(badge("Agent", theme.muted_foreground))
                            })
                            .when(row.orphan, |d| d.child(badge("Orphan", theme.warning))),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_xs()
                            .font_family(theme.mono_font_family.clone())
                            .text_color(theme.muted_foreground)
                            .child(command),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(match &row.place {
                                Some(place) => format!("{detail} · {place}"),
                                None => detail,
                            }),
                    ),
            )
            .child(kill)
            .into_any_element()
    }
}

/// How a process is named in a confirmation.
fn label(row: &Row) -> String {
    format!("{} ({})", row.info.name, row.info.pid)
}

/// `12 MB`, `1.4 GB`.
fn memory(bytes: u64) -> String {
    const MB: f64 = 1024. * 1024.;
    let mb = bytes as f64 / MB;
    if mb >= 1024. {
        format!("{:.1} GB", mb / 1024.)
    } else {
        format!("{mb:.0} MB")
    }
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
