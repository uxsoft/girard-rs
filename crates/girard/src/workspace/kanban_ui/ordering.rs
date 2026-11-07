use super::*;

impl Workspace {
    pub(super) fn drop_ticket(
        &mut self,
        drag: &DragTicket,
        destination: Stage,
        before: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(ticket) = self
            .workflow
            .tickets
            .iter()
            .find(|ticket| ticket.id == drag.card.id)
            .cloned()
        else {
            return;
        };
        if self.reorder_block_reason(&ticket).is_some()
            || ticket.project_id != drag.project
            || ticket.stage != drag.card.stage
        {
            return;
        }
        if ticket.stage == destination {
            self.save_board_order(
                &ticket.project_id,
                Some((&ticket.id, destination, before.as_deref())),
                window,
                cx,
            );
            return;
        }
        if !ticket.stage.can_move_to(destination) {
            return;
        }
        self.workflow.pending_board_moves.insert(
            ticket.id.clone(),
            PendingBoardMove {
                destination,
                before,
            },
        );
        self.workflow.background_tickets.insert(ticket.id.clone());
        self.transition_ticket(&ticket.id, destination, window, cx);
        if !self.workflow.ticket_operations.contains(&ticket.id) {
            self.finish_board_move(&ticket.id, window, cx);
            if self
                .workflow
                .tickets
                .iter()
                .any(|t| t.id == ticket.id && t.stage == ticket.stage)
            {
                self.workflow.background_tickets.remove(&ticket.id);
            }
        }
    }

    /// Why `ticket` can't change its place on the board now: the card is
    /// neither dragged nor moved from its menu.
    pub(in crate::workspace) fn reorder_block_reason(
        &self,
        ticket: &Ticket,
    ) -> Option<&'static str> {
        Some(if self.workflow.workflow_error.is_some() {
            "Repair the workflow metadata before moving tickets"
        } else if ticket.remote {
            REMOTE_TICKET
        } else if ticket.deletion_pending || self.deletion_running(&ticket.project_id) {
            "Finish ticket deletion before moving tickets"
        } else if self.workflow.ticket_operations.contains(&ticket.id) {
            "Wait for the ticket operation to finish"
        } else if self.setup_running(&ticket.id) {
            "Wait for the worktree setup to finish"
        } else {
            return None;
        })
    }

    /// Moves `id` to the top or bottom of its column, from the card's menu.
    pub(super) fn move_ticket_to_edge(
        &mut self,
        id: &str,
        top: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(ticket) = self.workflow.tickets.iter().find(|t| t.id == id).cloned() else {
            return;
        };
        if self.reorder_block_reason(&ticket).is_some() {
            return;
        }
        let before = top
            .then(|| {
                // The column as the board shows it, not a stale saved one.
                let mut order = self
                    .workflow
                    .board_orders
                    .get(&ticket.project_id)
                    .cloned()
                    .unwrap_or_default();
                order.reconcile(&ticket.project_id, &self.workflow.tickets);
                order.column(ticket.stage).first().cloned()
            })
            .flatten();
        self.save_board_order(
            &ticket.project_id,
            Some((&ticket.id, ticket.stage, before.as_deref())),
            window,
            cx,
        );
    }

    pub(in crate::workspace) fn save_board_order(
        &mut self,
        project: &str,
        placement: Option<(&str, Stage, Option<&str>)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Err(error) = self.store_board_order(project, placement, cx) {
            window.push_notification(format!("Cannot save board order: {error:#}"), cx);
        }
    }

    /// [`Self::save_board_order`] without a window, returning the save error.
    pub(in crate::workspace) fn store_board_order(
        &mut self,
        project: &str,
        placement: Option<(&str, Stage, Option<&str>)>,
        cx: &mut Context<Self>,
    ) -> anyhow::Result<()> {
        let previous = self
            .workflow
            .board_orders
            .get(project)
            .cloned()
            .unwrap_or_default();
        let mut order = previous.clone();
        order.reconcile(project, &self.workflow.tickets);
        if let Some((id, stage, before)) = placement {
            order.place(id, stage, before);
        }
        if order == previous {
            return Ok(());
        }
        let result = order.save(project);
        match &result {
            Ok(()) => {
                self.workflow.board_orders.insert(project.to_owned(), order);
            }
            Err(_) => {
                // Reconcile successful workflow changes, but do not claim a failed
                // manual reorder was saved. Ticket metadata always owns its stage.
                let mut fallback = previous;
                fallback.reconcile(project, &self.workflow.tickets);
                self.workflow
                    .board_orders
                    .insert(project.to_owned(), fallback);
            }
        }
        cx.notify();
        result
    }

    pub(in crate::workspace) fn finish_board_move(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let pending = self.workflow.pending_board_moves.remove(id);
        let Some(ticket) = self.workflow.tickets.iter().find(|t| t.id == id).cloned() else {
            return;
        };
        let placement = pending
            .as_ref()
            .filter(|p| p.destination == ticket.stage)
            .map(|p| (id, ticket.stage, p.before.as_deref()));
        self.save_board_order(&ticket.project_id, placement, window, cx);
    }

    pub(in crate::workspace) fn activate_workflow_session(
        &mut self,
        session: Entity<Session>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let background = self.workflow.tickets.iter().any(|ticket| {
            ticket.session_id == session.read(cx).id()
                && self.workflow.background_tickets.contains(&ticket.id)
        });
        if !background {
            self.activate(session, window, cx);
        }
    }
}
