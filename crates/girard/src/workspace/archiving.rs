//! Puts finished tickets and deleted chats into the usage archive, so the
//! analytics keep them after their files are gone.

use super::*;
use crate::archive::{self, ArchiveEntry};
use crate::kanban::{Stage, Ticket};

impl Workspace {
    /// `project_id`'s name, or a placeholder for a session outside projects.
    pub(super) fn archive_project_name(&self, project_id: Option<&str>) -> String {
        project_id
            .and_then(|id| self.project(id))
            .map_or_else(|| "No project".to_string(), |p| p.name.clone())
    }

    /// `ticket` as the archive keeps it, with its own and its reviewer's
    /// turns.
    pub(super) fn ticket_archive_entry(&self, ticket: &Ticket, cx: &App) -> ArchiveEntry {
        let sessions: Vec<Entity<Session>> = [
            self.ticket_session(ticket, cx),
            self.reviewer_session(ticket, cx),
        ]
        .into_iter()
        .flatten()
        .collect();
        let records: Vec<&store::SessionRecord> =
            sessions.iter().map(|s| &s.read(cx).record).collect();
        ArchiveEntry::ticket(
            ticket,
            &self.archive_project_name(Some(&ticket.project_id)),
            &records,
        )
    }

    /// A chat or automation run as the archive keeps it.
    pub(super) fn session_archive_entry(
        &self,
        session: &Entity<Session>,
        cx: &App,
    ) -> ArchiveEntry {
        let record = &session.read(cx).record;
        ArchiveEntry::session(
            record,
            &self.archive_project_name(record.project_id.as_deref()),
        )
    }

    /// Saves `entries` on a background thread; a failure is only logged,
    /// as the ticket or chat it describes is still here.
    pub(super) fn archive_in_background(&self, entries: Vec<ArchiveEntry>, cx: &mut Context<Self>) {
        if entries.is_empty() {
            return;
        }
        cx.background_spawn(async move {
            if let Err(e) = archive::upsert(&entries) {
                tracing::warn!("Cannot save to the usage archive: {e:#}");
            }
        })
        .detach();
    }

    /// What the archive keeps of `project_id` when it is removed: its
    /// tickets, and the chats and automation runs that aren't a ticket's.
    pub(super) fn project_archive_entries(&self, project_id: &str, cx: &App) -> Vec<ArchiveEntry> {
        let tickets: Vec<&Ticket> = self
            .workflow
            .tickets
            .iter()
            .filter(|t| t.project_id == project_id && !t.remote)
            .collect();
        let automations: std::collections::HashSet<String> = self
            .project_automations(project_id, cx)
            .into_iter()
            .collect();
        let ticket_session = |id: &str| {
            tickets.iter().any(|t| {
                t.session_id == id || t.review.as_ref().is_some_and(|r| r.session_id == id)
            })
        };
        let sessions = self.sessions.iter().filter(|s| {
            let r = &s.read(cx).record;
            let ours = match r.automation_id() {
                Some(a) => automations.contains(a),
                None => r.project_id.as_deref() == Some(project_id),
            };
            ours && r.review_of().is_none() && !ticket_session(&r.id) && r.started()
        });
        tickets
            .iter()
            .map(|t| self.ticket_archive_entry(t, cx))
            .chain(sessions.map(|s| self.session_archive_entry(s, cx)))
            .collect()
    }

    /// Archives `ticket_id` once it is Done, and again when its final count
    /// arrives.
    pub(super) fn archive_done_ticket(&self, ticket_id: &str, cx: &mut Context<Self>) {
        let Some(ticket) = self
            .workflow
            .tickets
            .iter()
            .find(|t| t.id == ticket_id && t.stage == Stage::Done && !t.remote)
        else {
            return;
        };
        let entry = self.ticket_archive_entry(ticket, cx);
        self.archive_in_background(vec![entry], cx);
    }

    /// Archives the Done tickets the archive doesn't have yet, such as
    /// those finished before it existed.
    pub(super) fn backfill_archive(&self, cx: &mut Context<Self>) {
        let entries: Vec<ArchiveEntry> = self
            .workflow
            .tickets
            .iter()
            .filter(|t| t.stage == Stage::Done && !t.remote)
            .map(|t| self.ticket_archive_entry(t, cx))
            .collect();
        if entries.is_empty() {
            return;
        }
        cx.background_spawn(async move {
            let result = archive::archived_ids().and_then(|have| {
                let missing: Vec<ArchiveEntry> = entries
                    .into_iter()
                    .filter(|e| !have.contains(&e.id))
                    .collect();
                archive::upsert(&missing)
            });
            if let Err(e) = result {
                tracing::warn!("Cannot fill the usage archive: {e:#}");
            }
        })
        .detach();
    }
}
