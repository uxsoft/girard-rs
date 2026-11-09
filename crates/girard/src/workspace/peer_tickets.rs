//! Answers the Kanban ticket tools: agents see every ticket of their
//! project, add tickets to the Backlog and edit them until they start.
//! Moving tickets through the board is left to the user.

use serde_json::{Value, json};

use super::*;
use crate::{
    kanban::{Stage, Ticket},
    local_server::ToolCall,
};

impl Workspace {
    pub(super) fn ticket_call(
        &mut self,
        project_id: &str,
        call: ToolCall,
        cx: &mut Context<Self>,
    ) -> Result<Value, String> {
        match call {
            ToolCall::ListTickets { stages } => Ok(self.list_tickets(project_id, &stages)),
            ToolCall::CreateTicket { title, description } => {
                self.check_ticket_writes(project_id)?;
                let project = self
                    .project(project_id)
                    .ok_or("Your project is no longer open in Girard.")?;
                let ticket = Ticket::new(project, title, description, self.new_ticket_defaults(cx));
                ticket
                    .save()
                    .map_err(|error| format!("Could not save ticket: {error:#}"))?;
                let entry = ticket_entry(&ticket, true);
                self.workflow.tickets.push(ticket);
                if let Err(error) = self.store_board_order(project_id, None, cx) {
                    tracing::warn!("saving board order after an agent added a ticket: {error:#}");
                }
                self.request_issue_sync(project_id, cx);
                cx.notify();
                Ok(entry)
            }
            ToolCall::EditTicket {
                id,
                title,
                description,
            } => {
                self.check_ticket_writes(project_id)?;
                let mut ticket = self
                    .workflow
                    .tickets
                    .iter()
                    .find(|t| t.id == id && t.project_id == project_id && !t.deletion_pending)
                    .cloned()
                    .ok_or("No such ticket in this project.")?;
                let busy = self.workflow.ticket_operations.contains(&ticket.id);
                if let Some(refusal) = edit_refusal(&ticket, busy) {
                    return Err(refusal);
                }
                if let Some(title) = title {
                    ticket.title = title;
                }
                if let Some(description) = description {
                    ticket.prompt = description;
                }
                ticket
                    .save()
                    .map_err(|error| format!("Could not save ticket: {error:#}"))?;
                let entry = ticket_entry(&ticket, true);
                if let Some(t) = self.workflow.tickets.iter_mut().find(|t| t.id == id) {
                    *t = ticket;
                }
                self.request_issue_sync(project_id, cx);
                cx.notify();
                Ok(entry)
            }
            ToolCall::List
            | ToolCall::Send { .. }
            | ToolCall::OpenMarkdown { .. }
            | ToolCall::ListSkills
            | ToolCall::SaveSkill { .. }
            | ToolCall::ScheduleWakeup { .. }
            | ToolCall::ListWakeups
            | ToolCall::CancelWakeup { .. }
            | ToolCall::WebSearch { .. }
            | ToolCall::AskUser { .. }
            | ToolCall::Mcp(_) => Err("Not a ticket tool.".into()),
        }
    }

    /// The project's tickets in `stages` (all when empty), in board order.
    fn list_tickets(&self, project_id: &str, stages: &[Stage]) -> Value {
        let mut order = self
            .workflow
            .board_orders
            .get(project_id)
            .cloned()
            .unwrap_or_default();
        order.reconcile(project_id, &self.workflow.tickets);
        let entries = Stage::ALL
            .into_iter()
            .filter(|stage| stages.is_empty() || stages.contains(stage))
            .flat_map(|stage| order.column(stage).to_vec())
            .filter_map(|id| {
                let ticket = self
                    .workflow
                    .tickets
                    .iter()
                    .find(|t| t.id == id && !t.deletion_pending)?;
                let busy = self.workflow.ticket_operations.contains(&ticket.id);
                Some(ticket_entry(ticket, edit_refusal(ticket, busy).is_none()))
            })
            .collect();
        Value::Array(entries)
    }

    /// Refuses ticket changes while the board cannot take them.
    fn check_ticket_writes(&self, project_id: &str) -> Result<(), String> {
        if let Some(error) = &self.workflow.workflow_error {
            return Err(format!("The Kanban board is unavailable: {error}"));
        }
        if self.deletion_running(project_id) {
            return Err("A ticket is being deleted in this project; try again shortly.".into());
        }
        Ok(())
    }
}

/// What the ticket tools show of `ticket`.
fn ticket_entry(ticket: &Ticket, editable: bool) -> Value {
    let mut entry = json!({
        "id": ticket.id,
        "title": ticket.title,
        "stage": ticket.stage.id(),
        "editable": editable,
    });
    if let Some(link) = &ticket.issue {
        entry["issue"] = link.number.into();
    }
    if ticket.remote {
        entry["description"] = crate::text::excerpt(&ticket.prompt, 1000).into();
        entry["started_elsewhere"] = true.into();
    } else if ticket.stage.is_unstarted() {
        entry["description"] = ticket.prompt.clone().into();
    } else {
        entry["description"] = crate::text::excerpt(&ticket.prompt, 1000).into();
        entry["session_id"] = ticket.session_id.clone().into();
        entry["branch"] = ticket.branch.clone().into();
    }
    entry
}

/// Why an agent may not edit `ticket`; `busy` when a ticket operation runs.
fn edit_refusal(ticket: &Ticket, busy: bool) -> Option<String> {
    if ticket.remote {
        return Some(format!(
            "Ticket \"{}\" was started on another computer and can't be changed here.",
            ticket.title
        ));
    }
    if !ticket.stage.is_unstarted() {
        return Some(format!(
            "Ticket \"{}\" is {}; agents can only edit Backlog and To Do tickets. Moving tickets \
through the board is up to the user.",
            ticket.title,
            ticket.stage.label()
        ));
    }
    busy.then(|| format!("Ticket \"{}\" is busy; try again shortly.", ticket.title))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{AgentSetup, ProjectRecord};

    fn ticket(stage: Stage, prompt: &str) -> Ticket {
        let project = ProjectRecord::new("P".into(), "/tmp/p".into());
        let mut t = Ticket::new(&project, "T".into(), prompt.into(), AgentSetup::default());
        t.stage = stage;
        t
    }

    #[::core::prelude::v1::test]
    fn entries_show_full_to_do_descriptions_and_later_sessions() {
        let long = "x".repeat(1500);
        let todo = ticket_entry(&ticket(Stage::Todo, &long), true);
        assert_eq!(todo["stage"], "todo");
        assert_eq!(todo["editable"], true);
        assert_eq!(todo["description"].as_str().unwrap().len(), 1500);
        assert!(todo.get("session_id").is_none());

        let started = ticket(Stage::InProgress, &long);
        let entry = ticket_entry(&started, false);
        assert_eq!(entry["stage"], "in_progress");
        assert_eq!(entry["description"].as_str().unwrap().chars().count(), 1001);
        assert_eq!(entry["session_id"], started.session_id.as_str());
        assert_eq!(entry["branch"], started.branch.as_str());
        assert!(entry.get("issue").is_none());

        let mut elsewhere = ticket(Stage::Planning, "");
        elsewhere.remote = true;
        elsewhere.issue = Some(crate::kanban::IssueLink {
            number: 12,
            url: String::new(),
            title: "T".into(),
            body: String::new(),
            stage: Stage::Planning,
            closed: false,
        });
        let entry = ticket_entry(&elsewhere, false);
        assert_eq!(entry["issue"], 12);
        assert_eq!(entry["started_elsewhere"], true);
        assert!(entry.get("session_id").is_none());
        assert!(
            edit_refusal(&elsewhere, false)
                .unwrap()
                .contains("another computer")
        );
    }

    #[::core::prelude::v1::test]
    fn only_idle_to_do_tickets_are_editable() {
        assert_eq!(edit_refusal(&ticket(Stage::Todo, ""), false), None);
        assert!(
            edit_refusal(&ticket(Stage::Todo, ""), true)
                .unwrap()
                .contains("busy")
        );
        for stage in [
            Stage::Planning,
            Stage::InProgress,
            Stage::Merge,
            Stage::Done,
        ] {
            let refusal = edit_refusal(&ticket(stage, ""), false).unwrap();
            assert!(
                refusal.contains(stage.label()) && refusal.contains("only edit Backlog and To Do")
            );
        }
    }
}
