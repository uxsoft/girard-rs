//! The Processes tab's side of the workspace: what each scope's tickets and
//! sessions are, and the links from a failed merge or deletion.

use std::rc::Rc;

use gpui_kit::component::{button::Button, notification::Notification};

use super::kanban_ui::resource_meter::AgentRef;
use super::*;
use crate::canvas::{CanvasTool, processes::ProcessesView};
use crate::processes::{GroupKey, ProcessContext, SessionRef, TicketRef};

impl Workspace {
    /// The tickets and sessions of canvas scope `scope` (a project id, or
    /// `session:<id>`), as the Processes tab groups by them.
    pub(super) fn process_context(&self, scope: &str, cx: &App) -> Option<ProcessContext> {
        let session_ref = |session: &Entity<Session>| {
            let s = session.read(cx);
            SessionRef {
                id: s.record.id.clone(),
                title: s.record.title.clone(),
                harness_pid: s.harness_pid(),
                sandboxed: s.in_container() || self.session_container(session, cx).is_some(),
            }
        };
        let mut ctx = ProcessContext {
            live_sessions: self
                .sessions
                .iter()
                .map(|s| s.read(cx).record.id.clone())
                .collect(),
            live_tickets: self.workflow.tickets.iter().map(|t| t.id.clone()).collect(),
            ..ProcessContext::default()
        };
        if let Some(id) = scope.strip_prefix("session:") {
            let session = self.session_by_id(id, cx)?;
            ctx.folder = Some(session.read(cx).record.cwd.clone());
            ctx.sessions.push(session_ref(&session));
            return Some(ctx);
        }
        let project = self.project(scope)?;
        ctx.folder = Some(project.path.clone());
        ctx.worktrees_root = Some(crate::store::data_dir().join("worktrees").join(&project.id));
        for ticket in self
            .workflow
            .tickets
            .iter()
            .filter(|t| t.project_id == project.id)
        {
            let sessions: Vec<String> = std::iter::once(ticket.session_id.clone())
                .chain(ticket.review.as_ref().map(|r| r.session_id.clone()))
                .collect();
            ctx.ticket_sessions.extend(
                sessions
                    .iter()
                    .filter_map(|id| self.session_by_id(id, cx))
                    .map(|s| session_ref(&s)),
            );
            ctx.tickets.push(TicketRef {
                id: ticket.id.clone(),
                title: ticket.title.clone(),
                worktree: ticket.worktree.clone(),
                sessions,
            });
        }
        let in_tickets: std::collections::HashSet<&str> = ctx
            .tickets
            .iter()
            .flat_map(|t| &t.sessions)
            .map(String::as_str)
            .collect();
        let others: Vec<SessionRef> = self
            .sessions
            .iter()
            .filter(|s| {
                let r = &s.read(cx).record;
                r.project_id.as_deref() == Some(project.id.as_str())
                    && !in_tickets.contains(r.id.as_str())
            })
            .map(session_ref)
            .collect();
        ctx.sessions = others;
        Some(ctx)
    }

    /// Every project's sessions with a process, for the header's resource
    /// meter.
    pub(super) fn resource_agents(&self, cx: &App) -> Vec<AgentRef> {
        let agents = crate::agents::try_hub(cx);
        self.sessions
            .iter()
            .filter_map(|session| {
                let s = session.read(cx);
                if !s.has_process() && !s.is_busy() {
                    return None;
                }
                let r = &s.record;
                let (agent, _) = crate::agent_picker::label_for(
                    r.setup.agent.as_deref(),
                    agents.as_ref().map(|hub| hub.read(cx)),
                    Some((
                        &crate::agent_picker::CustomPick::of(&r.setup),
                        self.hub.read(cx),
                    )),
                    r.setup.harness.label(),
                );
                Some(AgentRef {
                    id: r.id.clone(),
                    title: r.title.clone().into(),
                    project: r
                        .project_id
                        .as_deref()
                        .and_then(|id| self.project(id))
                        .map(|p| p.name.clone().into()),
                    agent,
                    working: s.is_busy(),
                    // Its process runs in the container, if it has one.
                    sandboxed: s.in_container(),
                })
            })
            .collect()
    }

    /// The view of Processes tab `id` in `scope`, made on first use.
    pub(super) fn processes_view(
        &mut self,
        id: &str,
        scope: &str,
        cx: &mut Context<Self>,
    ) -> Entity<ProcessesView> {
        if let Some(view) = self.processes.get(id) {
            return view.clone();
        }
        let workspace = cx.entity().downgrade();
        let scope = scope.to_string();
        let source: crate::canvas::processes::ContextSource = Rc::new(move |cx: &App| {
            workspace
                .upgrade()
                .and_then(|w| w.read(cx).process_context(&scope, cx))
        });
        let view = cx.new(|cx| ProcessesView::new(source, cx));
        self.processes.insert(id.to_string(), view.clone());
        view
    }

    /// Shows ticket `ticket`'s merge or deletion `error`; one about
    /// processes still running in its worktree gets a button to them.
    pub(super) fn notify_ticket_error(
        &self,
        ticket: &crate::kanban::Ticket,
        error: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !error.contains(crate::kanban::hooks::PROCESSES_RUNNING) {
            window.push_notification(error, cx);
            return;
        }
        let workspace = cx.entity().downgrade();
        let (project, id) = (ticket.project_id.clone(), ticket.id.clone());
        let note = Notification::error(error).action(move |_, _, cx| {
            let (workspace, project, id) = (workspace.clone(), project.clone(), id.clone());
            Button::new("show-processes")
                .label("Show processes")
                .on_click(cx.listener(move |note, _, window, cx| {
                    workspace
                        .update(cx, |w, cx| w.show_processes(&project, Some(&id), cx))
                        .ok();
                    note.dismiss(window, cx);
                }))
        });
        window.push_notification(note, cx);
    }

    /// Opens the Processes tab of ticket `id`'s project on its processes.
    pub(super) fn show_ticket_processes(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(project) = self
            .workflow
            .tickets
            .iter()
            .find(|t| t.id == id)
            .map(|t| t.project_id.clone())
        else {
            return;
        };
        self.show_processes(&project, Some(id), cx);
    }

    /// Opens the Processes tab of `project_id` on `ticket_id`'s processes:
    /// where a merge or deletion blocked by them sends the user.
    pub(super) fn show_processes(
        &mut self,
        project_id: &str,
        ticket_id: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        let tabs = self
            .settings
            .canvas_tabs
            .entry(project_id.to_string())
            .or_default();
        tabs.ensure(CanvasTool::Processes);
        let Some(id) = tabs
            .tabs
            .iter()
            .find(|t| t.tool == CanvasTool::Processes)
            .map(|t| t.id.clone())
        else {
            return;
        };
        tabs.select(&id);
        self.settings.canvas_open = true;
        self.save_settings();
        let view = self.processes_view(&id, project_id, cx);
        view.update(cx, |view, cx| match ticket_id {
            Some(ticket) => view.focus(GroupKey::Ticket(ticket.to_string()), cx),
            None => cx.notify(),
        });
        cx.notify();
    }
}
