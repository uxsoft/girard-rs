//! What a ticket's conversation adds to its toolbar: where the ticket is in
//! its workflow, and its next move, so it moves on without going to the board.
use super::*;
use crate::workspace::main_header::{Room, tool};

/// The step the toolbar marks current: none before work starts, and past the
/// last once the ticket is done.
fn strip_step(ticket: &Ticket) -> Option<usize> {
    match ticket.stage {
        stage if stage.is_unstarted() => None,
        Stage::Done => Some(board::AUTOPILOT_STEPS.len()),
        _ => Some(autopilot::step(ticket)),
    }
}

/// What the skip button to `stage` says; its tooltip is the board's.
fn skip_label(stage: Stage) -> String {
    match stage {
        Stage::Planning => "Start planning".into(),
        stage => format!("Skip to {}", stage.label()),
    }
}

impl Workspace {
    /// A ticket conversation's activity badge, after its title, and what its
    /// toolbar ends with: the steps, taking the room that's left, `usage` and
    /// its moves. A ticket run elsewhere has only the usage. Both come from
    /// one lookup of the ticket's sessions and of what blocks it.
    pub(in crate::workspace) fn render_ticket_header(
        &self,
        ticket: &Ticket,
        usage: Option<AnyElement>,
        room: Room,
        cx: &mut Context<Self>,
    ) -> (AnyElement, Option<AnyElement>) {
        let session = self.ticket_session(ticket, cx);
        let reviewer = self.reviewer_session(ticket, cx);
        let merge_busy = self.project_merge_busy(&ticket.project_id, Some(&ticket.id), cx);
        let deleting = self.deletion_running(&ticket.project_id);
        let session = session.as_ref().map(|s| s.read(cx));
        let activity = self.ticket_activity(
            ticket,
            session,
            reviewer.as_ref().map(|s| s.read(cx)),
            matches!(
                ticket.stage,
                Stage::InProgress | Stage::CodeReview | Stage::Merge
            ) && merge_busy,
            deleting,
        );
        let badge = activity.render(&ticket.id, cx);
        if ticket.remote {
            return (badge, usage);
        }
        // The same check the move makes, so a button is enabled only when
        // its move goes ahead.
        let blocked = |stage| {
            let reason = self.move_block_reason(ticket, stage, session, merge_busy, deleting, cx);
            (stage, reason)
        };
        let next = ticket.stage.next().map(blocked);
        let skip = ticket.stage.skip().map(blocked);
        // A ready plan is the step that waits for the user's approval, but
        // its move is still the one to make.
        let is_ready = activity.activity == TicketActivity::Ready;
        let shown = match activity.activity {
            TicketActivity::Ready if ticket.stage == Stage::Planning => TicketActivity::Waiting,
            activity => activity,
        };
        let steps = board::Steps {
            step: strip_step(ticket),
            findings: self.sent_findings(ticket, cx),
            activity: shown,
        };
        let steps = if room.labels() {
            steps.line(cx).into_any_element()
        } else {
            board::current_step("ticket-step", steps, room, None, cx).into_any_element()
        };
        // What it waits for takes the usage's room, if the Context button can
        // say it instead, which a read-only session doesn't have.
        let crowded = matches!(shown, TicketActivity::Waiting | TicketActivity::Error)
            && session.is_some_and(|s| !s.read_only());
        let usage = usage.filter(|_| !crowded);
        let mut row = h_flex()
            .id("ticket-strip")
            .flex_1()
            .min_w_0()
            .gap_1()
            .child(h_flex().min_w_0().overflow_hidden().child(steps))
            // Only what the steps leave: its tooltip has it in full.
            .child(h_flex().flex_1().min_w_0().justify_end().children(usage));
        if let Some((stage, reason)) = skip {
            let id = ticket.id.clone();
            row = row.child(
                tool(
                    "ticket-strip-skip",
                    Lucide::ChevronsRight,
                    skip_label(stage),
                    room == Room::Wide,
                )
                .disabled(reason.is_some())
                .tooltip(reason.unwrap_or_else(|| board::move_tooltip(ticket.stage, stage).into()))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.move_ticket_from_conversation(&id, stage, window, cx)
                })),
            );
        }
        if let Some((stage, reason)) = next {
            let id = ticket.id.clone();
            let action = CardAction::Move(stage);
            let button = design::compact_button("ticket-strip-next")
                .flex_shrink_0()
                .px_2()
                .label(action.step_label())
                .accessibility_label(action.label());
            let button = match reason {
                Some(reason) => button.secondary().disabled(true).tooltip(reason),
                None => if is_ready {
                    button.primary()
                } else {
                    button.secondary()
                }
                .tooltip_with_action(
                    board::move_tooltip(ticket.stage, stage),
                    &crate::MoveTicketToNextStage,
                    None,
                ),
            };
            row = row.child(button.on_click(cx.listener(move |this, _, window, cx| {
                this.move_ticket_from_conversation(&id, stage, window, cx)
            })));
        }
        (badge, Some(row.test_support().into_any_element()))
    }

    /// Moves ticket `id` to `stage` from its conversation, which stays in
    /// front. A move that didn't run leaves the ticket as it was, including
    /// work the board started for it in the background.
    pub(in crate::workspace) fn move_ticket_from_conversation(
        &mut self,
        id: &str,
        stage: Stage,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let state = |w: &Self| {
            (
                w.workflow
                    .tickets
                    .iter()
                    .find(|t| t.id == id)
                    .map(|t| t.stage),
                w.workflow.ticket_operations.contains(id),
            )
        };
        let before = state(self);
        self.transition_ticket(id, stage, window, cx);
        // It moved, or started the operation that moves it.
        let (stage_now, operating) = state(self);
        if stage_now != before.0 || (operating && !before.1) {
            self.workflow.background_tickets.remove(id);
        }
    }

    /// The ticket of the conversation on screen, when it runs here and has a
    /// next stage, that stage, and why it can't move there now.
    pub(in crate::workspace) fn active_ticket_move(
        &self,
        cx: &App,
    ) -> Option<(String, Stage, Option<String>)> {
        if self.settings.active_board.is_some() {
            return None;
        }
        let session = self.active.as_ref()?.read(cx);
        let ticket = self
            .workflow
            .tickets
            .iter()
            .find(|t| t.session_id == session.id() && !t.remote)?;
        let next = ticket.stage.next()?;
        let blocked = self.ticket_move_block(ticket, next, cx);
        Some((ticket.id.clone(), next, blocked))
    }

    /// Moves the ticket of the conversation on screen to its next stage; a
    /// move that can't run says why.
    pub(crate) fn move_active_ticket_to_next_stage(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if window.has_active_dialog(cx) {
            return;
        }
        // A blocked move still runs, to say why.
        if let Some((id, stage, _)) = self.active_ticket_move(cx) {
            self.move_ticket_from_conversation(&id, stage, window, cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn the_strip_marks_no_step_before_work_and_every_step_once_done() {
        let project = ProjectRecord::new("Girard".into(), "/tmp".into());
        let mut ticket = Ticket::new(&project, "T".into(), "P".into(), AgentSetup::default());
        for (stage, step) in [
            (Stage::Backlog, None),
            (Stage::Todo, None),
            (Stage::Planning, Some(0)),
            (Stage::InProgress, Some(1)),
            (Stage::CodeReview, Some(2)),
            (Stage::Merge, Some(4)),
            (Stage::Done, Some(6)),
        ] {
            ticket.stage = stage;
            assert_eq!(strip_step(&ticket), step, "{stage:?}");
        }
    }
}
