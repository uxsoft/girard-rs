//! Copies each ticket session's token use onto its ticket, which keeps it
//! after the sessions are deleted, and onto a finished ticket's summary.
use super::*;
use crate::token_usage::{self, TicketSessionUsage, UsageInput, UsageRole, UsageTotal};

/// Puts `usage` of session `session_id` (reviewing `review_of`, if a
/// reviewer) on its ticket. Returns the ticket's index when that changed it.
pub(in crate::workspace) fn apply_usage(
    tickets: &mut [Ticket],
    session_id: &str,
    review_of: Option<&str>,
    usage: &UsageTotal,
) -> Option<usize> {
    let (ix, role) = tickets.iter().enumerate().find_map(|(ix, t)| {
        if t.session_id == session_id {
            Some((ix, UsageRole::Implementation))
        } else if review_of == Some(t.id.as_str())
            || t.review
                .as_ref()
                .is_some_and(|r| r.session_id == session_id)
        {
            Some((ix, UsageRole::Review))
        } else {
            None
        }
    })?;
    let entry = TicketSessionUsage {
        role,
        usage: usage.clone(),
    };
    let ticket = &mut tickets[ix];
    if ticket.usage.get(session_id) == Some(&entry) {
        return None;
    }
    ticket.usage.insert(session_id.to_string(), entry);
    Some(ix)
}

/// Copies the usage saved with `records` onto their tickets at startup,
/// before finished tickets' sessions are dropped, and saves those tickets.
pub(in crate::workspace) fn carry_usage(tickets: &mut [Ticket], records: &[SessionRecord]) {
    let mut changed = std::collections::BTreeSet::new();
    for record in records {
        if let Some(usage) = &record.usage {
            changed.extend(apply_usage(
                tickets,
                &record.id,
                record.review_of.as_deref(),
                usage,
            ));
        }
    }
    for ix in changed {
        if let Err(e) = tickets[ix].save() {
            tracing::warn!("Cannot save ticket token use: {e:#}");
        }
    }
}

impl Workspace {
    /// Puts `session`'s latest token total on its ticket.
    pub(in crate::workspace) fn session_usage_changed(
        &mut self,
        session: &Entity<Session>,
        cx: &mut Context<Self>,
    ) {
        let record = &session.read(cx).record;
        let Some(usage) = record.usage.clone() else {
            return;
        };
        let (id, review_of) = (record.id.clone(), record.review_of.clone());
        self.store_ticket_usage(&id, review_of.as_deref(), &usage, cx);
    }

    pub(in crate::workspace) fn store_ticket_usage(
        &mut self,
        session_id: &str,
        review_of: Option<&str>,
        usage: &UsageTotal,
        cx: &mut Context<Self>,
    ) {
        if let Some(ix) = apply_usage(&mut self.workflow.tickets, session_id, review_of, usage) {
            let ticket = &self.workflow.tickets[ix];
            if let Err(e) = ticket.save() {
                tracing::warn!("Cannot save ticket token use: {e:#}");
            }
            // A finished ticket's summary and archive entry show its final
            // count.
            if ticket.stage == Stage::Done {
                let id = ticket.id.clone();
                if let Some(session) = self.ticket_session(ticket, cx) {
                    let usage = ticket.usage.clone();
                    session.update(cx, |s, cx| s.update_ticket_summary(&usage, cx));
                }
                self.archive_done_ticket(&id, cx);
            }
            cx.notify();
        }
    }

    /// Counts a ticket session's token use one last time before it is
    /// deleted, so a turn that just ended isn't lost.
    pub(in crate::workspace) fn final_ticket_usage(
        &mut self,
        session_id: &str,
        cx: &mut Context<Self>,
    ) {
        let Some(counting) = self.final_usage(session_id, cx) else {
            return;
        };
        let Some(review_of) = self
            .session_by_id(session_id, cx)
            .map(|s| s.read(cx).record.review_of.clone())
        else {
            return;
        };
        let session_id = session_id.to_string();
        cx.spawn(async move |this, cx| {
            let usage = counting.await;
            this.update(cx, |this, cx| {
                this.store_ticket_usage(&session_id, review_of.as_deref(), &usage, cx)
            })
            .ok();
        })
        .detach();
    }

    /// Counts session `session_id`'s token use one last time, keeping the
    /// count it has when a recount wouldn't replace it; `None` for a session
    /// that is gone or never started.
    pub(in crate::workspace) fn final_usage(
        &self,
        session_id: &str,
        cx: &App,
    ) -> Option<Task<UsageTotal>> {
        let session = self.session_by_id(session_id, cx)?;
        let record = &session.read(cx).record;
        if !record.started() {
            return None;
        }
        let input = UsageInput::of(record);
        let previous = record.usage.clone();
        Some(cx.background_spawn(async move {
            let usage = token_usage::tally(&input);
            if usage.replaces(previous.as_ref()) {
                usage
            } else {
                previous.unwrap_or(usage)
            }
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{AgentSetup, ProjectRecord};

    fn usage(turns: u32) -> UsageTotal {
        UsageTotal {
            turns,
            ..Default::default()
        }
    }

    #[::core::prelude::v1::test]
    fn sessions_land_on_their_ticket_under_their_role() {
        let project = ProjectRecord::new("P".into(), "/tmp/p".into());
        let mut ticket = Ticket::new(&project, "T".into(), "".into(), AgentSetup::default());
        ticket.review = Some(kanban::Review::running("reviewer".into()));
        let other = Ticket::new(&project, "U".into(), "".into(), AgentSetup::default());
        let mut tickets = vec![other, ticket];
        let main = tickets[1].session_id.clone();

        assert_eq!(apply_usage(&mut tickets, &main, None, &usage(2)), Some(1));
        assert_eq!(apply_usage(&mut tickets, &main, None, &usage(2)), None);
        assert_eq!(
            apply_usage(&mut tickets, "reviewer", None, &usage(1)),
            Some(1)
        );
        // An earlier reviewer, already replaced, still counts by its link.
        let id = tickets[1].id.clone();
        assert_eq!(
            apply_usage(&mut tickets, "old-reviewer", Some(&id), &usage(3)),
            Some(1)
        );
        assert_eq!(apply_usage(&mut tickets, "unknown", None, &usage(1)), None);
        let t = &tickets[1];
        assert_eq!(t.usage.len(), 3);
        assert_eq!(t.usage[&main].role, UsageRole::Implementation);
        assert_eq!(t.usage["reviewer"].role, UsageRole::Review);
        assert_eq!(t.usage["old-reviewer"].usage.turns, 3);
        assert!(tickets[0].usage.is_empty());

        // The ticket file keeps them.
        let json = serde_json::to_value(t).unwrap();
        let loaded: Ticket = serde_json::from_value(json).unwrap();
        assert_eq!(loaded.usage, t.usage);
        let mut old = serde_json::to_value(&tickets[0]).unwrap();
        assert!(old.get("usage").is_none());
        old.as_object_mut().unwrap().remove("usage");
        assert!(
            serde_json::from_value::<Ticket>(old)
                .unwrap()
                .usage
                .is_empty()
        );
    }
}
