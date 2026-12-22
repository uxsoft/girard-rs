//! Settings › Disk usage: what each project keeps on disk, and one-button
//! cleanups for what nothing needs any more: finished tickets, orphaned
//! worktrees and agent logs, and old chats.

use crate::design::px;
use std::collections::{HashMap, HashSet};

use gpui_kit::assets::IconName as Lucide;
use gpui_kit::component::Selectable as _;
use gpui_kit::component::menu::PopupMenuItem;
use gpui_kit::component::tooltip::Tooltip;

use super::analytics_dialog::{caption, muted};
use super::*;
use crate::disk_usage::{
    self, Category, ChatDisk, DiskInput, DiskReport, ProjectDisk, ProjectReport, SessionDisk,
    TicketDisk,
};
use crate::kanban::Stage;
use crate::text::human_bytes;

/// The last measurement, so reopening Settings shows it at once.
#[derive(Clone)]
struct LastReport(DiskReport);
impl Global for LastReport {}

/// The ages the old-chats cleanup offers, in days.
const CHAT_AGES: [u32; 3] = [7, 30, 90];

/// One kind of cleanup.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Cleanup {
    DoneTickets,
    OrphanWorktrees,
    OrphanLogs,
    OldChats,
}

/// A cleanup over some projects: what it removes and the space it frees.
struct Plan {
    cleanup: Cleanup,
    count: usize,
    bytes: u64,
    /// The projects it touches, with their counts, for the line under it.
    projects: Vec<(String, usize)>,
}

pub(crate) struct DiskTab {
    workspace: WeakEntity<Workspace>,
    report: Option<DiskReport>,
    measuring: Option<Task<()>>,
    /// The cleanup running, so its button waits.
    cleaning: bool,
    chat_days: u32,
}

impl DiskTab {
    pub(crate) fn new(workspace: &Entity<Workspace>, cx: &mut Context<Self>) -> Self {
        let report = cx.try_global::<LastReport>().map(|r| r.0.clone());
        let mut tab = Self {
            workspace: workspace.downgrade(),
            report,
            measuring: None,
            cleaning: false,
            chat_days: 30,
        };
        if tab.report.is_none() {
            tab.measure(cx);
        }
        tab
    }

    /// The section's status line: "14.8 GB · measured 2 minutes ago".
    pub(crate) fn status(&self) -> Option<String> {
        if self.measuring.is_some() {
            return Some("Measuring…".into());
        }
        let r = self.report.as_ref()?;
        let ago = chrono::Utc::now() - r.measured_at;
        let when = match ago.num_minutes() {
            m if m < 1 => "measured just now".to_string(),
            1 => "measured a minute ago".to_string(),
            m if m < 60 => format!("measured {m} minutes ago"),
            _ => format!(
                "measured {}",
                r.measured_at
                    .with_timezone(&chrono::Local)
                    .format("%b %-d, %H:%M")
            ),
        };
        Some(format!("{} · {when}", human_bytes(r.total())))
    }

    #[cfg(test)]
    pub(crate) fn report(&self) -> Option<&DiskReport> {
        self.report.as_ref()
    }

    fn measure(&mut self, cx: &mut Context<Self>) {
        let Some(input) = self.workspace.upgrade().map(|w| w.read(cx).disk_input(cx)) else {
            return;
        };
        self.measuring = Some(cx.spawn(async move |this, cx| {
            let report = cx
                .background_executor()
                .spawn(async move { disk_usage::measure(&input) })
                .await;
            this.update(cx, |this, cx| {
                cx.set_global(LastReport(report.clone()));
                this.report = Some(report);
                this.measuring = None;
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    /// The old chats in `project`, or every project's.
    fn old_chats<'a>(&self, project: &'a ProjectReport) -> impl Iterator<Item = &'a ChatDisk> {
        let cutoff = chrono::Utc::now() - chrono::Duration::days(self.chat_days as i64);
        project.chats.iter().filter(move |c| c.updated_at < cutoff)
    }

    /// What `cleanup` would remove from `projects`.
    fn plan(&self, cleanup: Cleanup, projects: &[&ProjectReport]) -> Plan {
        let mut plan = Plan {
            cleanup,
            count: 0,
            bytes: 0,
            projects: Vec::new(),
        };
        for p in projects {
            let (count, bytes): (usize, u64) = match cleanup {
                Cleanup::DoneTickets => (
                    p.done_tickets.len(),
                    p.done_tickets.iter().map(|t| t.1).sum(),
                ),
                Cleanup::OrphanWorktrees => (
                    p.orphan_worktrees.len(),
                    p.orphan_worktrees.iter().map(|t| t.1).sum(),
                ),
                Cleanup::OrphanLogs => {
                    (p.orphan_logs.len(), p.orphan_logs.iter().map(|t| t.1).sum())
                }
                Cleanup::OldChats => {
                    let chats: Vec<_> = self.old_chats(p).collect();
                    (chats.len(), chats.iter().map(|c| c.size).sum())
                }
            };
            if count > 0 {
                plan.count += count;
                plan.bytes += bytes;
                plan.projects.push((p.name.clone(), count));
            }
        }
        plan
    }

    /// The suggested cleanups over `projects`, biggest first.
    fn plans(&self, projects: &[&ProjectReport]) -> Vec<Plan> {
        let mut plans: Vec<Plan> = [
            Cleanup::OrphanWorktrees,
            Cleanup::DoneTickets,
            Cleanup::OrphanLogs,
            Cleanup::OldChats,
        ]
        .into_iter()
        .map(|c| self.plan(c, projects))
        // Old chats stay listed so their age can be picked.
        .filter(|p| p.count > 0 || p.cleanup == Cleanup::OldChats)
        .collect();
        plans.sort_by_key(|p| std::cmp::Reverse(p.bytes));
        plans
    }

    fn title(&self, plan: &Plan) -> String {
        let n = plan.count;
        match plan.cleanup {
            Cleanup::DoneTickets => crate::text::count(n, "Done ticket", "Done tickets"),
            Cleanup::OrphanWorktrees => {
                crate::text::count(n, "orphaned worktree", "orphaned worktrees")
            }
            Cleanup::OrphanLogs => crate::text::count(n, "orphaned CLI log", "orphaned CLI logs"),
            Cleanup::OldChats => crate::text::count(n, "chat", "chats"),
        }
    }

    fn verb(cleanup: Cleanup) -> &'static str {
        match cleanup {
            Cleanup::DoneTickets | Cleanup::OldChats => "Delete",
            Cleanup::OrphanWorktrees | Cleanup::OrphanLogs => "Remove",
        }
    }

    /// Asks before running `cleanup` over `projects` (ids; `None` for what
    /// removed projects left).
    fn confirm(
        &mut self,
        cleanup: Cleanup,
        scope: Option<Option<String>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(report) = self.report.clone() else {
            return;
        };
        let projects: Vec<&ProjectReport> = report
            .projects
            .iter()
            .filter(|p| scope.as_ref().is_none_or(|s| &p.id == s))
            .collect();
        let plan = self.plan(cleanup, &projects);
        if plan.count == 0 {
            return;
        }
        let what = self.title(&plan);
        let mut confirm = crate::confirm::Confirm::new(
            format!("{} {what}?", Self::verb(cleanup)),
            Self::verb(cleanup),
        );
        confirm = match cleanup {
            Cleanup::DoneTickets => confirm
                .item(
                    Lucide::MessageSquare,
                    "Their sessions, chat history and agent CLI logs",
                )
                .item(Lucide::ChartColumn, "Their usage stays in Analytics"),
            Cleanup::OrphanWorktrees => confirm.item(
                Lucide::FolderGit2,
                "Worktree folders no ticket uses, with any uncommitted files in them",
            ),
            Cleanup::OrphanLogs => confirm.item(
                Lucide::FileText,
                "Agent CLI logs of tickets that no longer exist",
            ),
            Cleanup::OldChats => confirm
                .item(
                    Lucide::MessageSquare,
                    format!(
                        "Chats and automation runs last active more than {} days ago, with \
                         their CLI logs",
                        self.chat_days
                    ),
                )
                .item(Lucide::ChartColumn, "Their usage stays in Analytics"),
        };
        for (name, count) in &plan.projects {
            confirm = confirm.item(Lucide::Folder, format!("{name}: {count}"));
        }
        // What to remove, fixed now, so a later measurement doesn't change it.
        let targets: Vec<String> = projects
            .iter()
            .flat_map(|p| -> Vec<String> {
                match cleanup {
                    Cleanup::DoneTickets => p.done_tickets.iter().map(|t| t.0.clone()).collect(),
                    Cleanup::OldChats => self.old_chats(p).map(|c| c.id.clone()).collect(),
                    _ => Vec::new(),
                }
            })
            .collect();
        let paths: Vec<std::path::PathBuf> = projects
            .iter()
            .flat_map(|p| match cleanup {
                Cleanup::OrphanWorktrees => {
                    p.orphan_worktrees.iter().map(|t| t.0.clone()).collect()
                }
                Cleanup::OrphanLogs => p.orphan_logs.iter().map(|t| t.0.clone()).collect(),
                _ => Vec::new(),
            })
            .collect();
        let this = cx.entity().downgrade();
        confirm.irreversible().open(window, cx, move |window, cx| {
            let (targets, paths) = (targets.clone(), paths.clone());
            this.update(cx, |this, cx| this.run(cleanup, targets, paths, window, cx))
                .ok();
            true
        });
    }

    fn run(
        &mut self,
        cleanup: Cleanup,
        targets: Vec<String>,
        paths: Vec<std::path::PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(workspace) = self.workspace.upgrade() else {
            return;
        };
        match cleanup {
            Cleanup::DoneTickets => {
                workspace.update(cx, |w, cx| w.delete_tickets_now(&targets, window, cx));
                self.measure_soon(cx);
            }
            Cleanup::OldChats => {
                workspace.update(cx, |w, cx| w.delete_chats_now(&targets, window, cx));
                self.measure(cx);
            }
            Cleanup::OrphanWorktrees | Cleanup::OrphanLogs => {
                let input = workspace.read(cx).disk_input(cx);
                if input.board_unreadable {
                    window.push_notification(
                        "The board didn't load, so orphaned files can't be told apart. Fix it first.",
                        cx,
                    );
                    return;
                }
                self.cleaning = true;
                cx.notify();
                let task = cx.background_spawn(async move {
                    // Only what is still orphaned now goes.
                    let fresh = disk_usage::measure(&input);
                    let orphaned: HashSet<&std::path::PathBuf> = fresh
                        .projects
                        .iter()
                        .flat_map(|p| match cleanup {
                            Cleanup::OrphanWorktrees => &p.orphan_worktrees,
                            _ => &p.orphan_logs,
                        })
                        .map(|(path, _)| path)
                        .collect();
                    let paths: Vec<std::path::PathBuf> =
                        paths.into_iter().filter(|p| orphaned.contains(p)).collect();
                    if cleanup == Cleanup::OrphanLogs {
                        let result = disk_usage::remove_orphan_logs(&paths, &input.harness_dirs);
                        return result.map(|_| ()).err();
                    }
                    let live: HashSet<String> =
                        input.tickets.iter().map(|t| t.id.clone()).collect();
                    let repos: HashMap<String, std::path::PathBuf> = input
                        .projects
                        .iter()
                        .map(|p| (p.id.clone(), p.repo.clone()))
                        .collect();
                    disk_usage::remove_orphan_worktrees(&input.data_dir, &paths, &live, &repos).1
                });
                cx.spawn_in(window, async move |this, cx| {
                    let error = task.await;
                    this.update_in(cx, |this, window, cx| {
                        this.cleaning = false;
                        if let Some(error) = error {
                            window
                                .push_notification(format!("Cleanup didn't finish: {error:#}"), cx);
                        }
                        this.measure(cx);
                    })
                    .ok();
                })
                .detach();
            }
        }
    }

    /// Measures again once ticket deletions, which run in the background,
    /// have had time to finish.
    fn measure_soon(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_secs(2))
                .await;
            this.update(cx, |this, cx| this.measure(cx)).ok();
        })
        .detach();
    }

    fn suggestions(
        &self,
        report: &DiskReport,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let projects: Vec<&ProjectReport> = report.projects.iter().collect();
        let plans = self.plans(&projects);
        let reclaim: u64 = plans.iter().map(|p| p.bytes).sum();
        let mut card = v_flex()
            .gap_1p5()
            .p_3()
            .rounded(theme.radius_lg)
            .bg(design::brand(cx).accent_soft)
            .child(
                h_flex()
                    .justify_between()
                    .child(div().text_sm().font_semibold().child("Suggested cleanups"))
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(format!("{} to reclaim", human_bytes(reclaim))),
                    ),
            );
        for plan in plans {
            let detail = plan
                .projects
                .iter()
                .map(|(name, n)| {
                    if plan.projects.len() == 1 {
                        name.clone()
                    } else {
                        format!("{name} {n}")
                    }
                })
                .collect::<Vec<_>>()
                .join(", ");
            let what: AnyElement = if plan.cleanup == Cleanup::OldChats {
                let mut ages = h_flex().gap_0p5();
                for days in CHAT_AGES {
                    ages = ages.child(
                        crate::design::compact_button(SharedString::from(format!(
                            "disk-chat-age-{days}"
                        )))
                        .label(format!("{days}d"))
                        .xsmall()
                        .ghost()
                        .selected(self.chat_days == days)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.chat_days = days;
                            cx.notify();
                        })),
                    );
                }
                h_flex()
                    .gap_2()
                    .child(format!("Delete {} older than", self.title(&plan)))
                    .child(ages)
                    .into_any_element()
            } else {
                h_flex()
                    .gap_1()
                    .min_w_0()
                    .child(format!(
                        "{} {}",
                        Self::verb(plan.cleanup),
                        self.title(&plan)
                    ))
                    .when(!detail.is_empty(), |d| {
                        d.child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(format!("· {detail}")),
                        )
                    })
                    .into_any_element()
            };
            let cleanup = plan.cleanup;
            card = card.child(
                h_flex()
                    .gap_3()
                    .px_2p5()
                    .py_1()
                    .rounded(theme.radius)
                    .bg(theme.background)
                    .text_sm()
                    .child(div().flex_1().min_w_0().child(what))
                    .child(
                        div()
                            .w(px(64.))
                            .text_right()
                            .text_color(theme.muted_foreground)
                            .child(human_bytes(plan.bytes)),
                    )
                    .child(
                        crate::design::compact_button(SharedString::from(format!(
                            "disk-cleanup-{cleanup:?}"
                        )))
                        .label(Self::verb(cleanup))
                        .xsmall()
                        .secondary()
                        .disabled(plan.count == 0 || self.cleaning || self.measuring.is_some())
                        .on_click(cx.listener(
                            move |this, _, window, cx| this.confirm(cleanup, None, window, cx),
                        )),
                    ),
            );
        }
        card.into_any_element()
    }

    fn project_rows(
        &self,
        report: &DiskReport,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let max = report
            .projects
            .iter()
            .map(|p| p.total())
            .max()
            .unwrap_or(0)
            .max(1);
        let mut list = v_flex().gap_2();
        for (ix, p) in report.projects.iter().enumerate() {
            let mut bar = h_flex()
                .flex_1()
                .min_w(px(40.))
                .h(px(8.))
                .rounded(px(4.))
                .overflow_hidden()
                .bg(theme.muted);
            for (cix, category) in Category::ALL.into_iter().enumerate() {
                let bytes = p.size(category);
                if bytes > 0 {
                    bar = bar.child(
                        div()
                            .h_full()
                            .w(relative(bytes as f32 / max as f32))
                            .bg(category_color(cix, cx)),
                    );
                }
            }
            let tooltip = Category::ALL
                .into_iter()
                .filter(|c| p.size(*c) > 0)
                .map(|c| format!("{}: {}", c.label(), human_bytes(p.size(c))))
                .collect::<Vec<_>>()
                .join("\n");
            let menu = {
                let this = cx.entity().downgrade();
                let id = p.id.clone();
                let actions: Vec<(Cleanup, String)> = [
                    Cleanup::DoneTickets,
                    Cleanup::OrphanWorktrees,
                    Cleanup::OrphanLogs,
                    Cleanup::OldChats,
                ]
                .into_iter()
                .filter_map(|c| {
                    let plan = self.plan(c, &[p]);
                    (plan.count > 0).then(|| {
                        let label = format!(
                            "{} {} · {}",
                            Self::verb(c),
                            self.title(&plan),
                            human_bytes(plan.bytes)
                        );
                        (c, label)
                    })
                })
                .collect();
                let disabled = actions.is_empty() || self.cleaning;
                crate::design::compact_button(SharedString::from(format!("disk-project-menu-{ix}")))
                    .icon(IconName::Ellipsis)
                    .xsmall()
                    .ghost()
                    .disabled(disabled)
                    .tooltip("Clean up")
                    .dropdown_menu(move |mut menu, _, _| {
                        for (cleanup, label) in &actions {
                            let (this, id, cleanup) = (this.clone(), id.clone(), *cleanup);
                            menu = menu.item(PopupMenuItem::new(label.clone()).on_click(
                                move |_, window, cx| {
                                    this.update(cx, |this, cx| {
                                        this.confirm(cleanup, Some(id.clone()), window, cx)
                                    })
                                    .ok();
                                },
                            ));
                        }
                        menu
                    })
            };
            list = list.child(
                h_flex()
                    .id(SharedString::from(format!("disk-project-{ix}")))
                    .gap_3()
                    .text_sm()
                    .child(
                        div()
                            .w(px(120.))
                            .flex_shrink_0()
                            .truncate()
                            .child(p.name.clone()),
                    )
                    .child(bar)
                    .child(
                        div()
                            .w(px(64.))
                            .flex_shrink_0()
                            .text_right()
                            .child(human_bytes(p.total())),
                    )
                    .child(menu)
                    .tooltip(move |window, cx| Tooltip::new(tooltip.clone()).build(window, cx)),
            );
        }
        list.into_any_element()
    }
}

fn category_color(ix: usize, cx: &App) -> Hsla {
    // "Other" in gray: it is mostly what projects share.
    if ix == Category::ALL.len() - 1 {
        cx.theme().muted_foreground
    } else {
        design::category_color(ix, cx)
    }
}

impl Render for DiskTab {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let measuring = self.measuring.is_some();
        let header = h_flex().gap_2().justify_end().child(
            crate::design::compact_button("disk-measure")
                .icon(IconName::RefreshCw)
                .label(if measuring {
                    "Measuring…"
                } else {
                    "Measure again"
                })
                .xsmall()
                .secondary()
                .disabled(measuring || self.cleaning)
                .on_click(cx.listener(|this, _, _, cx| this.measure(cx))),
        );
        let Some(report) = self.report.clone() else {
            return v_flex()
                .gap_4()
                .child(header)
                .child(muted("Measuring…", &theme))
                .into_any_element();
        };
        let total = report.total().max(1);
        let mut bar = h_flex()
            .h(px(16.))
            .w_full()
            .rounded(px(6.))
            .overflow_hidden()
            .bg(theme.muted);
        let mut legend = h_flex().flex_wrap().gap_x_4().gap_y_1();
        for (ix, category) in Category::ALL.into_iter().enumerate() {
            let bytes = report.size(category);
            if bytes == 0 {
                continue;
            }
            let color = category_color(ix, cx);
            bar = bar.child(
                div()
                    .h_full()
                    .w(relative(bytes as f32 / total as f32))
                    .bg(color),
            );
            legend = legend.child(
                h_flex()
                    .gap_1p5()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(crate::design::dot(8.).bg(color))
                    .child(format!("{} {}", category.label(), human_bytes(bytes))),
            );
        }
        v_flex()
            .gap_4()
            .child(header)
            .child(v_flex().gap_2().child(bar).child(legend))
            .child(self.suggestions(&report, &theme, cx))
            .child(
                v_flex()
                    .gap_2()
                    .child(div().text_sm().font_semibold().child("By project"))
                    .child(self.project_rows(&report, &theme, cx)),
            )
            .child(caption(
                "Counts ~/.girard and the agent CLIs' own logs. Agents in containers keep \
                 their logs in the container's volume, which isn't counted.",
                &theme,
            ))
            .into_any_element()
    }
}

impl Workspace {
    /// What the disk measurement reads.
    pub(crate) fn disk_input(&self, cx: &App) -> DiskInput {
        let automations: HashMap<String, Option<String>> = self
            .automations
            .read(cx)
            .all()
            .iter()
            .map(|a| (a.id.clone(), a.project_id.clone()))
            .collect();
        let tickets: Vec<TicketDisk> = self
            .workflow
            .tickets
            .iter()
            .filter(|t| !t.remote)
            .map(|t| TicketDisk {
                id: t.id.clone(),
                project_id: t.project_id.clone(),
                worktree: t.worktree.clone(),
                done: t.stage == Stage::Done && self.ticket_delete_reason(t, cx).is_none(),
            })
            .collect();
        let sessions = self
            .sessions
            .iter()
            .map(|s| {
                let session = s.read(cx);
                let r = &session.record;
                let ticket = self.workflow.tickets.iter().find(|t| {
                    t.session_id == r.id
                        || t.review.as_ref().is_some_and(|v| v.session_id == r.id)
                        || r.review_of.as_deref() == Some(t.id.as_str())
                });
                let project_id = match (&r.automation_id, ticket) {
                    (_, Some(t)) => Some(t.project_id.clone()),
                    (Some(a), None) => automations.get(a).cloned().flatten(),
                    (None, None) => r.project_id.clone(),
                };
                SessionDisk {
                    id: r.id.clone(),
                    project_id,
                    ticket_id: ticket.map(|t| t.id.clone()),
                    conversations: r.all_conversations(),
                    chat: self.old_chat_candidate(s, cx),
                    updated_at: r.updated_at,
                }
            })
            .collect();
        DiskInput {
            data_dir: store::data_dir(),
            projects: self
                .projects
                .iter()
                .map(|p| ProjectDisk {
                    id: p.id.clone(),
                    name: p.name.clone(),
                    repo: p.path.clone(),
                })
                .collect(),
            tickets,
            sessions,
            harness_dirs: agent_core::HarnessKind::ALL
                .into_iter()
                .filter_map(|k| Some((k, k.spec().config_dir()?)))
                .collect(),
            board_unreadable: self.workflow.workflow_error.is_some(),
        }
    }

    /// Whether the old-chats cleanup may delete `session`: a chat or an
    /// automation's runs, not the Orchestrator, a reviewer or a ticket's,
    /// not flagged and not busy.
    fn old_chat_candidate(&self, session: &Entity<Session>, cx: &App) -> bool {
        let s = session.read(cx);
        let r = &s.record;
        r.review_of.is_none()
            && !r.skills_sync
            && !r.flagged
            && !self.session_is_orchestrator(s)
            && s.deletion_idle()
            && !self.workflow.tickets.iter().any(|t| {
                t.session_id == r.id || t.review.as_ref().is_some_and(|v| v.session_id == r.id)
            })
    }

    /// Deletes chats `ids`, each archived first, without asking again.
    pub(crate) fn delete_chats_now(
        &mut self,
        ids: &[String],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let sessions: Vec<Entity<Session>> = self
            .sessions
            .iter()
            .filter(|s| ids.iter().any(|id| id == s.read(cx).id()))
            .filter(|s| self.old_chat_candidate(s, cx))
            .cloned()
            .collect();
        for session in sessions {
            self.delete_unlinked_session_now(session, window, cx);
        }
    }
}
