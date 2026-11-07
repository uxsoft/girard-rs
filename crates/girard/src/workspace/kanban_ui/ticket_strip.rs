//! The strip under a ticket conversation's header: where the ticket is in its
//! workflow, and its next move, so it moves on without going to the board.
use super::*;

/// Where the strip can take a ticket at `stage`: its next stage, and the
/// stage it may skip to, as the card's menu offers them.
fn strip_moves(stage: Stage) -> (Option<Stage>, Option<Stage>) {
    let skip = match stage {
        Stage::InProgress => Some(Stage::Merge),
        Stage::Backlog => Some(Stage::Planning),
        _ => None,
    };
    (stage.next(), skip)
}

/// The step the strip marks current: none before work starts, and past the
/// last once the ticket is done.
fn strip_step(ticket: &Ticket) -> Option<usize> {
    match ticket.stage {
        stage if stage.is_unstarted() => None,
        Stage::Done => Some(board::AUTOPILOT_STEPS.len()),
        _ => Some(autopilot::step(ticket)),
    }
}

/// What the skip button says, and what its tooltip explains.
fn skip_text(stage: Stage) -> (&'static str, &'static str) {
    match stage {
        Stage::Planning => ("Start planning", "Start planning without queueing"),
        _ => ("Skip to Merging", "Skip code review and merge"),
    }
}

impl Workspace {
    pub(in crate::workspace) fn render_ticket_strip(
        &self,
        ticket: &Ticket,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let ready = self.ticket_activity_of(ticket, cx).activity;
        let activity = match ready {
            // A ready plan waits for the user's approval.
            TicketActivity::Ready if ticket.stage == Stage::Planning => TicketActivity::Waiting,
            activity => activity,
        };
        let ready = ready == TicketActivity::Ready;
        let session = self.ticket_session(ticket, cx);
        let merge_busy = self.project_merge_busy(&ticket.project_id, Some(&ticket.id), cx);
        let deleting = self.deletion_running(&ticket.project_id);
        // The same check the move makes, so a button is enabled only when
        // its move goes ahead.
        let blocked = |stage| {
            let session = session.as_ref().map(|s| s.read(cx));
            (
                stage,
                self.move_block_reason(ticket, stage, session, merge_busy, deleting, cx),
            )
        };
        let (next, skip) = strip_moves(ticket.stage);
        let (next, skip) = (next.map(blocked), skip.map(blocked));
        let steps = board::ticket_steps(
            strip_step(ticket),
            self.sent_findings(ticket, cx),
            activity,
            cx,
        );
        let theme = cx.theme();
        let mut row = h_flex()
            .id("ticket-strip")
            .h(design::layout_px(36.))
            .flex_shrink_0()
            .gap_2()
            .pl_4()
            .pr_3()
            .bg(theme.background)
            .border_b_1()
            .border_color(theme.border)
            .child(div().flex_1().min_w_0().overflow_hidden().child(steps));
        if let Some((stage, reason)) = skip {
            let (label, tooltip) = skip_text(stage);
            let id = ticket.id.clone();
            row = row.child(
                design::compact_button("ticket-strip-skip")
                    .ghost()
                    .flex_shrink_0()
                    .label(label)
                    .disabled(reason.is_some())
                    .tooltip(reason.unwrap_or_else(|| tooltip.into()))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.move_ticket_from_conversation(&id, stage, window, cx)
                    })),
            );
        }
        if let Some((stage, reason)) = next {
            let id = ticket.id.clone();
            let button = design::compact_button("ticket-strip-next")
                .flex_shrink_0()
                .label(format!("{} →", stage.label()))
                .accessibility_label(format!("Move to {}", stage.label()));
            let button = match reason {
                Some(reason) => button.secondary().disabled(true).tooltip(reason),
                None => if ready {
                    button.primary()
                } else {
                    button.secondary()
                }
                .tooltip_with_action(
                    "Move ticket to the next stage",
                    &crate::MoveTicketToNextStage,
                    None,
                ),
            };
            row = row.child(button.on_click(cx.listener(move |this, _, window, cx| {
                this.move_ticket_from_conversation(&id, stage, window, cx)
            })));
        }
        row.test_support().into_any_element()
    }

    /// Moves ticket `id` to `stage` from its conversation, which stays in
    /// front.
    pub(in crate::workspace) fn move_ticket_from_conversation(
        &mut self,
        id: &str,
        stage: Stage,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.workflow.background_tickets.remove(id);
        self.transition_ticket(id, stage, window, cx);
    }

    /// The ticket of the conversation on screen, when it runs here and has a
    /// next stage, and that stage.
    pub(in crate::workspace) fn active_ticket_move(&self, cx: &App) -> Option<(String, Stage)> {
        if self.settings.active_board.is_some() {
            return None;
        }
        let session = self.active.as_ref()?.read(cx);
        let ticket = self
            .workflow
            .tickets
            .iter()
            .find(|t| t.session_id == session.id() && !t.remote)?;
        Some((ticket.id.clone(), ticket.stage.next()?))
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
        if let Some((id, stage)) = self.active_ticket_move(cx) {
            self.move_ticket_from_conversation(&id, stage, window, cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn the_strip_offers_the_next_stage_and_the_cards_skips() {
        use Stage::*;
        assert_eq!(strip_moves(Backlog), (Some(Todo), Some(Planning)));
        assert_eq!(strip_moves(Todo), (Some(Planning), None));
        assert_eq!(strip_moves(Planning), (Some(InProgress), None));
        assert_eq!(strip_moves(InProgress), (Some(CodeReview), Some(Merge)));
        assert_eq!(strip_moves(CodeReview), (Some(Merge), None));
        assert_eq!(strip_moves(Merge), (None, None));
        assert_eq!(strip_moves(Done), (None, None));
    }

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
