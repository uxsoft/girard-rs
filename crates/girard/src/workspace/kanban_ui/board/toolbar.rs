//! The board's toolbar: repository settings, mode, autopilot and sync.

use super::*;

impl Board {
    /// The merge target button and its popover: the remote, the branch
    /// tickets merge into and whether through pull requests, each saved as
    /// it's picked.
    pub(super) fn render_settings(&mut self, labels: bool, cx: &mut Context<Self>) -> Popover {
        use crate::workspace::project_settings::{
            RepositoryRows, load_repository_branches, repository_rows,
        };
        let model = &self.model;
        let rows = RepositoryRows {
            workspace: self.workspace.clone(),
            project: model.project.clone(),
            remote: model.remote.clone(),
            target: model.target_branch.clone(),
            pull_requests: model.pull_requests,
            branch: model.branch.clone(),
            local: model.local,
            blocked: model.settings_blocked.clone(),
            branches: None,
        };
        let branches = self.remote_branches.clone();
        let (path, board) = (model.path.clone(), cx.weak_entity());
        let (workspace, project) = (self.workspace.clone(), model.project.clone());
        Popover::new("board-settings")
            .anchor(Anchor::TopLeft)
            .w(crate::design::layout_px(320.))
            .on_open_change({
                let branches = branches.clone();
                move |open, _, cx| {
                    if *open {
                        load_repository_branches(path.clone(), branches.clone(), board.clone(), cx);
                        workspace
                            .update(cx, |w, cx| w.refresh_repository(&project, cx))
                            .ok();
                    }
                }
            })
            .trigger(
                tool(
                    "board-settings",
                    Lucide::GitBranch,
                    short_branch(&model.branch),
                    labels,
                )
                .accessibility_label(format!(
                    "Repository settings, merge target {}",
                    model.branch
                ))
                .tooltip(format!(
                    "Repository settings · merges into {}",
                    model.branch
                )),
            )
            .content(move |_, _, cx| {
                let branches = branches.borrow().clone();
                repository_rows(
                    RepositoryRows {
                        branches,
                        ..rows.clone()
                    },
                    cx,
                )
            })
    }

    /// Manual or Autopilot: who moves the board's tickets on. Icons without
    /// `labels`, in a narrow pane.
    pub(super) fn render_mode(&self, labels: bool, cx: &mut Context<Self>) -> Div {
        let on = self.model.autopilot.is_some();
        let segment = |autopilot: bool, cx: &mut Context<Self>| {
            let (workspace, project) = (self.workspace.clone(), self.model.project.clone());
            design::segment(
                if autopilot {
                    "board-mode-autopilot"
                } else {
                    "board-mode-manual"
                },
                on == autopilot,
                cx,
            )
            .tooltip(if autopilot {
                "Autopilot: works through To Do one ticket at a time"
            } else {
                "Manual: you move tickets between columns"
            })
            .on_click(move |_, window, cx| {
                workspace
                    .update(cx, |w, cx| w.set_autopilot(&project, autopilot, window, cx))
                    .ok();
            })
        };
        let brand = design::brand(cx);
        let named =
            |button: gpui_kit::component::button::Button, icon: Lucide, name: &'static str| {
                if labels {
                    button.label(name)
                } else {
                    button
                        .child(Icon::new(icon).size(px(14.)))
                        .accessibility_label(name)
                }
            };
        let manual = named(segment(false, cx), Lucide::Hand, "Manual");
        let autopilot = segment(true, cx).when(on, |b| {
            b.text_color(brand.accent_text).when(labels, |b| {
                b.child(div().size(px(7.)).rounded_full().bg(brand.accent))
            })
        });
        let autopilot = named(autopilot, Lucide::Bot, "Autopilot");
        design::segmented(cx).child(manual).child(autopilot)
    }

    /// What the board can do, then what autopilot is doing.
    pub(super) fn render_toolbar(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let room = self.header.room(cx);
        let autopilot = self.model.autopilot.clone();
        // The ticket autopilot works on takes the labels' place.
        let labels = match &autopilot {
            Some(strip) if strip.ticket.is_some() => room >= Room::Wide,
            _ => room.labels(),
        };
        let working = matches!(&autopilot, Some(strip) if strip.ticket.is_some());
        let board = cx.weak_entity();
        let row = toolbar(cx)
            .relative()
            .child(
                canvas(
                    move |bounds, _, cx| {
                        if let Some(board) = board.upgrade() {
                            Self::fit_filter(&board, bounds.size.width, working, cx);
                        }
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full(),
            )
            .child(self.render_mode(room > Room::Narrow, cx))
            .child(tool_divider(cx))
            .child(self.render_settings(labels, cx))
            .child({
                let (workspace, project) = (self.workspace.clone(), self.model.project.clone());
                tool(
                    "board-worktree-setup",
                    Lucide::Wrench,
                    "Worktree setup",
                    labels,
                )
                .tooltip("Worktree setup")
                .on_click(move |_, window, cx| {
                    workspace
                        .update(cx, |w, cx| w.open_worktree_setup(&project, window, cx))
                        .ok();
                })
            })
            .child(self.render_sync(labels, cx))
            .child({
                let path = self.model.path.clone();
                tool("board-folder", IconName::FolderOpen, "Folder", labels)
                    .accessibility_label("Open folder")
                    .tooltip("Open folder")
                    .on_click(move |_, _, _| crate::launch::open_url(&path))
            })
            .child(tool_divider(cx))
            .child(self.render_filter(window, cx))
            .child(toolbar_gap());
        match autopilot {
            Some(strip) => row.children(self.render_autopilot(&strip, room, cx)),
            None => row,
        }
    }

    /// The toolbar's end while autopilot is on: the ticket it works on, the
    /// step it is at, with every step and the queue on hover, and the way to
    /// its conversation.
    pub(super) fn render_autopilot(
        &self,
        strip: &AutopilotStrip,
        room: Room,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let theme = cx.theme();
        let brand = design::brand(cx);
        let tile = design::icon_tile(Lucide::Bot, &brand).rounded(theme.radius);
        let roomy = room > Room::Narrow;
        let mut row = Vec::new();
        if roomy {
            row.push(tile.into_any_element());
        }
        let Some(ticket) = &strip.ticket else {
            row.push(
                toolbar_note("Waiting for tickets: move them from Backlog to To Do", cx)
                    .into_any_element(),
            );
            return row;
        };
        if roomy {
            row.push(
                div()
                    .min_w_0()
                    .max_w(px(280.))
                    .px_1()
                    .truncate()
                    .text_sm()
                    .font_medium()
                    .child(ticket.title.clone())
                    .into_any_element(),
            );
        }
        row.push(
            current_step(
                "autopilot-step",
                Steps {
                    step: Some(ticket.step),
                    findings: ticket.findings,
                    activity: ticket.activity,
                },
                room,
                Some(format!("{} queued in To Do", strip.queued).into()),
                cx,
            )
            .into_any_element(),
        );
        // Waiting for an answer, or stuck on an error: both need you.
        let waiting = matches!(
            ticket.activity,
            TicketActivity::Waiting | TicketActivity::Error
        );
        let (workspace, id) = (self.workspace.clone(), ticket.id.clone());
        let button = design::compact_button("autopilot-open")
            .flex_shrink_0()
            .accessibility_label("Open conversation")
            .map(|button| {
                if roomy {
                    button.px_2().label("Open conversation")
                } else {
                    button
                        .small()
                        .icon(Lucide::MessageSquare)
                        .tooltip("Open conversation")
                }
            })
            .on_click(move |_, window, cx| {
                workspace
                    .update(cx, |w, cx| w.open_ticket(&id, window, cx))
                    .ok();
            });
        row.push(if waiting {
            button.primary().into_any_element()
        } else {
            button.secondary().into_any_element()
        });
        row
    }

    /// The sync button, whose cloud tells the GitHub issue sync's state, and
    /// its popover to turn the sync on or off.
    pub(super) fn render_sync(&mut self, labels: bool, cx: &mut Context<Self>) -> Popover {
        let sync = self.model.sync.clone();
        let (icon, color, label) = sync_mark(&sync, cx.theme());
        let workspace = self.workspace.clone();
        let project = self.model.project.clone();
        Popover::new("board-sync")
            .anchor(Anchor::TopLeft)
            .w(crate::design::layout_px(320.))
            .trigger(
                tool(
                    "board-sync",
                    Icon::new(icon).text_color(color),
                    label,
                    labels,
                )
                .accessibility_label(sync.status.clone())
                .tooltip(sync.status.clone()),
            )
            .content(move |_, _, cx| {
                crate::workspace::project_settings::sync_rows(
                    workspace.clone(),
                    project.clone(),
                    sync.clone(),
                    cx,
                )
            })
    }
}

/// Where a ticket is among [`AUTOPILOT_STEPS`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::workspace::kanban_ui) struct Steps {
    /// The current one: none before work starts, past the last once done.
    pub step: Option<usize>,
    /// How many findings went to the agent, once known.
    pub findings: Option<usize>,
    pub activity: TicketActivity,
}

impl Steps {
    pub(super) fn label(&self, ix: usize) -> SharedString {
        match (ix, self.findings) {
            (3, Some(1)) => "Fix 1 finding".into(),
            (3, Some(n)) if n > 0 => format!("Fix {n} findings").into(),
            _ => AUTOPILOT_STEPS[ix].into(),
        }
    }

    /// Step `ix` as a chip: checked once done, tinted with what the ticket
    /// is doing while it's current, else muted.
    pub(super) fn chip(&self, ix: usize, suffixed: bool, cx: &App) -> Div {
        let theme = cx.theme();
        let brand = design::brand(cx);
        let label = self.label(ix);
        let chip = h_flex()
            .h(px(24.))
            .px_2()
            .gap_1()
            .rounded(theme.radius)
            .text_xs()
            .font_medium();
        if self.step.is_some_and(|step| ix < step) {
            chip.text_color(theme.foreground)
                .child(Icon::new(Lucide::Check).xsmall().text_color(theme.success))
                .child(label)
        } else if self.step == Some(ix) {
            let dot = div().size(px(7.)).flex_shrink_0().rounded_full();
            let (mark, suffix) = match self.activity {
                TicketActivity::Waiting => (
                    design::waiting_ring(cx).into_any_element(),
                    " · waiting for you",
                ),
                TicketActivity::Error => (dot.bg(theme.danger).into_any_element(), " · needs you"),
                _ => (Icon::new(Lucide::Loader).xsmall().into_any_element(), ""),
            };
            chip.bg(brand.accent_soft)
                .text_color(brand.accent_text)
                .font_semibold()
                .min_w_0()
                .child(mark)
                .child(div().min_w_0().truncate().child(if suffixed {
                    format!("{label}{suffix}").into()
                } else {
                    label
                }))
        } else {
            chip.text_color(theme.muted_foreground).child(label)
        }
    }

    /// All of them, joined by short lines.
    pub fn line(&self, cx: &App) -> Div {
        let theme = cx.theme();
        let mut steps = h_flex().flex_shrink_0();
        for ix in 0..AUTOPILOT_STEPS.len() {
            if ix > 0 {
                steps = steps.child(div().w(px(18.)).h(px(1.)).bg(
                    if self.step.is_some_and(|step| ix <= step) {
                        theme.muted_foreground.opacity(0.5)
                    } else {
                        theme.border
                    },
                ));
            }
            steps = steps.child(self.chip(ix, true, cx));
        }
        steps
    }
}

/// Only the step `steps` is at, with all of them on hover, then `note`. What
/// the ticket waits for goes with them where tools are icons. Before
/// work starts that's the first step, and once it's done the last.
pub(in crate::workspace::kanban_ui) fn current_step(
    id: &'static str,
    steps: Steps,
    room: Room,
    note: Option<SharedString>,
    cx: &App,
) -> Stateful<Div> {
    let shown = steps.step.unwrap_or(0).min(AUTOPILOT_STEPS.len() - 1);
    div()
        .id(id)
        .flex_shrink_0()
        .child(steps.chip(shown, room.labels(), cx))
        .tooltip(move |window, cx| {
            let note = note.clone();
            gpui_kit::component::tooltip::Tooltip::element(move |_, cx| {
                v_flex()
                    .gap_1()
                    .child(steps.line(cx))
                    .children(note.clone().map(|note| {
                        div()
                            .px_2()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child(note)
                    }))
            })
            .build(window, cx)
        })
}

/// `branch` for the toolbar, whose other tools need room too; its tooltip has
/// all of it.
pub(super) fn short_branch(branch: &str) -> String {
    const MOST: usize = 28;
    if branch.chars().count() <= MOST {
        return branch.into();
    }
    let start: String = branch.chars().take(MOST - 1).collect();
    format!("{start}…")
}

/// The issue sync's cloud and its color: checked when synced, alert when the
/// last sync failed, turning arrows while one runs, struck through when off;
/// and the word for it.
pub(super) fn sync_mark(sync: &SyncPresentation, theme: &Theme) -> (Lucide, Hsla, &'static str) {
    if !sync.on {
        (Lucide::CloudOff, theme.muted_foreground, "Sync off")
    } else if sync.running {
        (Lucide::CloudSync, theme.muted_foreground, "Syncing")
    } else if sync.failed {
        (Lucide::CloudAlert, theme.danger, "Sync failed")
    } else {
        (Lucide::CloudCheck, theme.success, "Synced")
    }
}
