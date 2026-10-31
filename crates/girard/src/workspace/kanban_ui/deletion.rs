use super::*;
use crate::confirm::Confirm;
use gpui_kit::assets::IconName as Lucide;

/// The worktree's line in Delete ticket's list until git has counted its
/// uncommitted files.
const WORKTREE: &str = "The worktree and everything in it";

impl Workspace {
    pub(in crate::workspace) fn session_is_orchestrator(&self, session: &Session) -> bool {
        session.record.project_orchestrator
            || self
                .projects
                .iter()
                .any(|p| p.orchestrator_session_id.as_deref() == Some(session.id()))
    }

    pub(in crate::workspace) fn deletion_running(&self, project: &str) -> bool {
        self.workflow.tickets.iter().any(|t| {
            t.project_id == project
                && t.deletion_pending
                && self.workflow.ticket_operations.contains(&t.id)
        })
    }

    /// Build shared project/session deletion checks once per render,
    /// rather than scanning every ticket and transcript for every sidebar row.
    pub(in crate::workspace) fn refresh_ticket_delete_reasons(&mut self, cx: &App) {
        if self.workflow.tickets.is_empty() {
            self.workflow.ticket_delete_reasons.clear();
            return;
        }
        let ticket_sessions: std::collections::HashSet<_> = self
            .workflow
            .tickets
            .iter()
            .map(|ticket| ticket.session_id.as_str())
            .collect();
        let orchestrators: std::collections::HashSet<_> = self
            .projects
            .iter()
            .filter_map(|p| p.orchestrator_session_id.as_deref())
            .collect();
        let sessions: HashMap<_, _> = self
            .sessions
            .iter()
            .map(|entity| entity.read(cx))
            .filter(|session| ticket_sessions.contains(session.id()))
            .map(|session| {
                (
                    session.id(),
                    (
                        session.deletion_idle(),
                        session.record.project_orchestrator || orchestrators.contains(session.id()),
                    ),
                )
            })
            .collect();
        let busy_projects: std::collections::HashSet<_> = self
            .workflow
            .tickets
            .iter()
            .filter(|t| {
                self.workflow.ticket_operations.contains(&t.id)
                    || (self.workflow.merge_assisting.contains(&t.id)
                        && sessions
                            .get(t.session_id.as_str())
                            .is_some_and(|(idle, _)| !idle))
            })
            .map(|t| t.project_id.as_str())
            .collect();
        self.workflow.ticket_delete_reasons = self
            .workflow
            .tickets
            .iter()
            .map(|ticket| {
                let (idle, orchestrator) = sessions
                    .get(ticket.session_id.as_str())
                    .copied()
                    .unwrap_or((true, false));
                let reason = deletion_reason(
                    self.workflow.workflow_error.is_some(),
                    orchestrator || orchestrators.contains(ticket.session_id.as_str()),
                    busy_projects.contains(ticket.project_id.as_str()),
                    idle,
                );
                (ticket.session_id.clone(), reason)
            })
            .collect();
    }

    pub(in crate::workspace) fn render_ticket_delete_reason(
        &self,
        ticket: &Ticket,
    ) -> Option<&'static str> {
        self.workflow.ticket_delete_reasons[&ticket.session_id]
    }

    pub(in crate::workspace) fn ticket_delete_reason(
        &self,
        ticket: &Ticket,
        cx: &App,
    ) -> Option<&'static str> {
        if ticket.remote {
            return Some("Started on another computer; close its issue on GitHub to remove it");
        }
        if self.setup_running(&ticket.id) {
            return Some(super::SETUP_RUNNING);
        }
        let session = self.ticket_session(ticket, cx);
        deletion_reason(
            self.workflow.workflow_error.is_some(),
            self.projects
                .iter()
                .any(|p| p.orchestrator_session_id.as_deref() == Some(&ticket.session_id))
                || session
                    .as_ref()
                    .is_some_and(|s| self.session_is_orchestrator(s.read(cx))),
            self.workflow.tickets.iter().any(|t| {
                t.project_id == ticket.project_id
                    && (self.workflow.ticket_operations.contains(&t.id)
                        || (self.workflow.merge_assisting.contains(&t.id)
                            && self
                                .ticket_session(t, cx)
                                .is_some_and(|s| !s.read(cx).deletion_idle())))
            }),
            session.as_ref().is_none_or(|s| s.read(cx).deletion_idle()),
        )
    }

    pub(in crate::workspace) fn delete_ticket(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(ticket) = self.workflow.tickets.iter().find(|t| t.id == id).cloned() else {
            return;
        };
        if let Some(reason) = self.ticket_delete_reason(&ticket, cx) {
            window.push_notification(reason, cx);
            return;
        }
        // A finished ticket has no worktree or branch left, and its usage
        // stays in the archive: it goes in one click.
        if ticket.stage == Stage::Done {
            self.delete_ticket_now(&ticket.id, window, cx);
            return;
        }
        let closes = self
            .project(&ticket.project_id)
            .and_then(|project| kanban::issue_to_close(project, &ticket))
            .map(|link| link.number);
        let this = cx.entity().downgrade();
        let id = ticket.id.clone();
        let mut confirm = Confirm::new(
            format!("Delete “{}”?", ticket.title),
            if ticket.deletion_pending {
                "Retry deletion"
            } else {
                "Delete"
            },
        )
        .item(Lucide::MessageSquare, "Its session and chat history")
        .item(Lucide::FileText, "Its agent CLI logs")
        .item(Lucide::FolderGit2, WORKTREE)
        .item(Lucide::GitBranch, format!("Local branch {}", ticket.branch))
        .irreversible();
        if let Some(number) = closes {
            confirm = confirm.item(
                Lucide::Github,
                format!("Closes issue #{number} as not planned"),
            );
        }
        let items = confirm.open(window, cx, move |window, cx| {
            this.update(cx, |this, cx| this.delete_ticket_now(&id, window, cx))
                .ok();
            true
        });
        // Say how much uncommitted work goes with the worktree, once git knows.
        let worktree = ticket.worktree.clone();
        cx.spawn_in(window, async move |_, cx| {
            let changed = cx
                .background_executor()
                .spawn(async move { kanban::uncommitted_files(&worktree) })
                .await;
            let Some(changed) = changed else { return };
            if let Some(item) = items.borrow_mut().get_mut(2) {
                item.1 = match changed {
                    0 => "The worktree, with nothing uncommitted".into(),
                    1 => "The worktree, with 1 uncommitted file".into(),
                    n => format!("The worktree, with {n} uncommitted files"),
                };
            }
            cx.update(|window, _| window.refresh()).ok();
        })
        .detach();
    }

    pub(in crate::workspace) fn delete_ticket_now(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.delete_tickets_now(&[id.to_string()], window, cx);
    }

    /// Deletes tickets `ids` one after another in the background, each
    /// archived first; those that can't be deleted now say why.
    pub(in crate::workspace) fn delete_tickets_now(
        &mut self,
        ids: &[String],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // All are checked before any is marked busy, which would block the
        // rest of its project.
        let mut ready = Vec::new();
        for id in ids {
            let Some(ticket) = self.workflow.tickets.iter().find(|t| &t.id == id).cloned() else {
                continue;
            };
            if let Some(reason) = self.ticket_delete_reason(&ticket, cx) {
                window.push_notification(format!("“{}”: {reason}", ticket.title), cx);
                continue;
            }
            if let Some(job) = self.begin_ticket_deletion(ticket, window, cx) {
                ready.push(job);
            }
        }
        if ready.is_empty() {
            return;
        }
        for (ticket, _, _) in &ready {
            self.workflow.ticket_operations.insert(ticket.id.clone());
        }
        let task = cx.background_executor().spawn(async move {
            ready
                .into_iter()
                .map(|(ticket, project, entry)| {
                    let result = crate::archive::upsert(&[entry])
                        .map_err(|e| e.context("Cannot keep its usage in the archive"))
                        .and_then(|()| kanban::delete_ticket(&project, &ticket));
                    (ticket, result)
                })
                .collect::<Vec<_>>()
        });
        cx.spawn_in(window, async move |this, cx| {
            let results = task.await;
            this.update_in(cx, |this, window, cx| {
                for (ticket, result) in results {
                    this.finish_ticket_deletion(ticket, result, window, cx);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// Marks `ticket` as being deleted and takes what the archive keeps of
    /// it, while its sessions are still here.
    fn begin_ticket_deletion(
        &mut self,
        mut ticket: Ticket,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<(Ticket, ProjectRecord, crate::archive::ArchiveEntry)> {
        let project = self.project(&ticket.project_id).cloned()?;
        ticket.deletion_pending = true;
        ticket.error = None;
        if let Err(error) = ticket.save() {
            window.push_notification(format!("Cannot start deletion: {error:#}"), cx);
            return None;
        }
        if let Some(session) = self.ticket_session(&ticket, cx) {
            session.update(cx, |s, cx| s.detach_for_deletion(cx));
        }
        if let Some(reviewer) = self.reviewer_session(&ticket, cx) {
            reviewer.update(cx, |s, cx| s.detach_for_deletion(cx));
        }
        // Its analytics are kept before anything is deleted.
        let entry = self.ticket_archive_entry(&ticket, cx);
        self.replace_ticket(ticket.clone());
        Some((ticket, project, entry))
    }

    fn finish_ticket_deletion(
        &mut self,
        mut ticket: Ticket,
        result: anyhow::Result<()>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.workflow.ticket_operations.remove(&ticket.id);
        match result {
            Ok(()) => {
                let reviewer = ticket.review.as_ref().map(|r| r.session_id.as_str());
                let gone = |id: &str| id == ticket.session_id || Some(id) == reviewer;
                let active = self.active.as_ref().is_some_and(|s| gone(s.read(cx).id()));
                self.sessions.retain(|s| !gone(s.read(cx).id()));
                self.workflow.tickets.retain(|t| t.id != ticket.id);
                self.workflow.pending_board_moves.remove(&ticket.id);
                self.workflow.background_tickets.remove(&ticket.id);
                self.save_board_order(&ticket.project_id, None, window, cx);
                self.workflow.merge_assisting.remove(&ticket.id);
                if self.settings.active_session.as_deref().is_some_and(gone) {
                    self.settings.active_session = None;
                }
                if active {
                    self.open_board(&ticket.project_id, cx);
                }
                self.save_settings();
            }
            Err(error) => {
                let message =
                    format!("Deletion failed: {error:#}. Retry deletion to finish cleanup.");
                ticket.error = Some(message.clone());
                self.notify_ticket_error(&ticket, message, window, cx);
                if let Err(save_error) = ticket.save() {
                    window.push_notification(
                        format!("Cannot save deletion error: {save_error:#}"),
                        cx,
                    );
                }
                if let Some(saved) = self.workflow.tickets.iter_mut().find(|t| t.id == ticket.id) {
                    *saved = ticket;
                }
            }
        }
    }
}
