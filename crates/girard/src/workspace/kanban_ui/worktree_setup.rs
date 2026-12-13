//! Runs a new ticket worktree's setup with its output in the ticket's
//! conversation, holding the agent back until it succeeds or the user goes
//! on without it.
use super::*;
use crate::kanban::{
    SetupState,
    hooks::{self, Hook, OutputTail, SetupEnd},
};
use crate::session::SetupAction;
use crate::store::SetupStatus;
use futures::StreamExt as _;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::{Duration, Instant};

/// How often a running setup's output is saved with its conversation.
const SAVE_EVERY: Duration = Duration::from_secs(2);

/// A setup running for a ticket.
pub(in crate::workspace) struct SetupRun {
    cancel: Arc<AtomicBool>,
}

/// Appended to the first prompt of a ticket whose agent starts without a
/// finished setup.
pub(in crate::workspace) const SETUP_SKIPPED_NOTE: &str = "\n\nNote: Girard's worktree setup failed or was skipped; dependencies or ignored files such as .env may be missing from this worktree.";

impl Workspace {
    pub(in crate::workspace) fn setup_running(&self, id: &str) -> bool {
        self.workflow.setup_runs.contains_key(id)
    }

    /// Copies the ticket's files and runs its setup script, streaming the
    /// output to a card in its conversation.
    pub(in crate::workspace) fn start_worktree_setup(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.setup_running(id) || self.workflow.ticket_operations.contains(id) {
            return;
        }
        let Some(mut ticket) = self.workflow.tickets.iter().find(|t| t.id == id).cloned() else {
            return;
        };
        if ticket.prepared || ticket.deletion_pending || ticket.remote {
            return;
        }
        let (Some(project), Some(session)) = (
            self.project(&ticket.project_id).cloned(),
            self.ticket_session(&ticket, cx),
        ) else {
            return;
        };
        let command = match hooks::resolve(&project, &ticket.worktree, Hook::Setup) {
            Some(script) => script.label(&ticket.worktree),
            None => format!("Copy {}", hooks::copy_patterns(&project).join(", ")),
        };
        ticket.worktree_setup = Some(SetupState {
            status: SetupStatus::Running,
            error: None,
        });
        ticket.error = None;
        if let Err(error) = ticket.save() {
            window.push_notification(format!("Cannot start worktree setup: {error:#}"), cx);
            return;
        }
        self.replace_ticket(ticket.clone());
        session.update(cx, |s, cx| {
            s.record.workflow_blocked = true;
            cx.notify();
        });
        let ix = session.update(cx, |s, cx| s.begin_worktree_setup(command, cx));
        let cancel = Arc::new(AtomicBool::new(false));
        self.workflow.setup_runs.insert(
            id.to_string(),
            SetupRun {
                cancel: cancel.clone(),
            },
        );
        let container = self.ticket_container_spec(&ticket, cx);
        let id = id.to_string();
        cx.spawn_in(window, async move |this, cx| {
            let mut tail = OutputTail::default();
            // A container agent's setup runs in its session's container.
            let exec = match container {
                None => None,
                Some(spec) => {
                    match prepare_container(spec, &session, ix, &mut tail, &cancel, cx).await {
                        Ok(exec) => Some(exec),
                        Err(error) => {
                            let end = SetupEnd {
                                exit: None,
                                error: Some(format!("{}: {error}", hooks::SETUP_FAILED)),
                            };
                            tail.push(&format!("{error}\n"));
                            this.update_in(cx, |this, window, cx| {
                                this.worktree_setup_finished(&id, ix, &tail.text, end, window, cx)
                            })
                            .ok();
                            return;
                        }
                    }
                }
            };
            let (output, mut chunks) = futures::channel::mpsc::unbounded::<String>();
            let (done, end) = futures::channel::oneshot::channel::<SetupEnd>();
            // Setups take minutes; they get a thread rather than an executor's.
            std::thread::spawn(move || {
                let end = hooks::run_setup(
                    &project,
                    &ticket,
                    &mut |chunk| {
                        let _ = output.unbounded_send(chunk.to_string());
                    },
                    &cancel,
                    exec.as_ref(),
                );
                let _ = done.send(end);
            });
            let mut saved = Instant::now();
            while let Some(chunk) = chunks.next().await {
                tail.push(&chunk);
                while let Ok(chunk) = chunks.try_recv() {
                    tail.push(&chunk);
                }
                let save = saved.elapsed() >= SAVE_EVERY;
                if save {
                    saved = Instant::now();
                }
                session.update(cx, |s, cx| s.set_setup_output(ix, &tail.text, save, cx));
                cx.background_executor()
                    .timer(Duration::from_millis(100))
                    .await;
            }
            let end = end.await.unwrap_or(SetupEnd {
                exit: None,
                error: Some(format!("{}: it stopped unexpectedly", hooks::SETUP_FAILED)),
            });
            this.update_in(cx, |this, window, cx| {
                this.worktree_setup_finished(&id, ix, &tail.text, end, window, cx)
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// The container ticket `ticket`'s session runs in, when its agent has a
    /// sandbox.
    fn ticket_container_spec(
        &self,
        ticket: &crate::kanban::Ticket,
        cx: &App,
    ) -> Option<Result<crate::containers::ContainerSpec, String>> {
        let id = ticket.setup.agent.as_deref()?;
        let agent = crate::agents::try_hub(cx)?.read(cx).get(id)?.clone();
        crate::agents::container_spec(
            &agent,
            &crate::sandboxes::current(cx),
            ticket.setup.harness,
            &ticket.session_id,
            &ticket.worktree,
        )
    }

    fn worktree_setup_finished(
        &mut self,
        id: &str,
        ix: usize,
        output: &str,
        end: SetupEnd,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.workflow.setup_runs.remove(id);
        let status = if end.error.is_some() {
            SetupStatus::Failed
        } else {
            SetupStatus::Done
        };
        let Some(ticket) = self.ticket_mut(id) else {
            cx.notify();
            return;
        };
        ticket.worktree_setup = Some(SetupState {
            status,
            error: end.error.clone(),
        });
        ticket.prepared = end.error.is_none();
        ticket.error = end.error.clone();
        let saved = ticket.save();
        let ticket = ticket.clone();
        if let Some(session) = self.ticket_session(&ticket, cx) {
            session.update(cx, |s, cx| {
                s.set_setup_output(ix, output, false, cx);
                s.finish_worktree_setup(ix, status, end.exit, cx);
            });
        }
        if let Err(error) = saved {
            window.push_notification(format!("Cannot save worktree setup: {error:#}"), cx);
        }
        match end.error {
            Some(error) => window.push_notification(format!("“{}”: {error}", ticket.title), cx),
            None => self.release_prepared_ticket(&ticket, false, window, cx),
        }
        cx.notify();
    }

    /// Starts the agent of a ticket whose setup failed, without it.
    pub(in crate::workspace) fn continue_without_setup(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.setup_running(id) || self.workflow.ticket_operations.contains(id) {
            return;
        }
        let Some(ticket) = self.ticket_mut(id) else {
            return;
        };
        if ticket.prepared
            || ticket.deletion_pending
            || !ticket
                .worktree_setup
                .as_ref()
                .is_some_and(|s| s.status == SetupStatus::Failed)
            || !ticket.worktree.join(".git").exists()
        {
            return;
        }
        ticket.worktree_setup = Some(SetupState {
            status: SetupStatus::Skipped,
            error: ticket.worktree_setup.take().and_then(|s| s.error),
        });
        ticket.prepared = true;
        ticket.error = None;
        let saved = ticket.save();
        let ticket = ticket.clone();
        if let Err(error) = saved {
            window.push_notification(format!("Cannot save worktree setup: {error:#}"), cx);
            return;
        }
        if let Some(session) = self.ticket_session(&ticket, cx) {
            session.update(cx, |s, cx| s.skip_worktree_setup(cx));
        }
        self.release_prepared_ticket(&ticket, true, window, cx);
        cx.notify();
    }

    pub(in crate::workspace) fn stop_worktree_setup(&mut self, id: &str, cx: &mut Context<Self>) {
        if let Some(run) = self.workflow.setup_runs.get(id) {
            run.cancel.store(true, Ordering::Relaxed);
            cx.notify();
        }
    }

    /// Retries a merge or deletion that a failed teardown stopped, without
    /// the teardown.
    pub(in crate::workspace) fn remove_without_teardown(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.workflow.ticket_operations.contains(id) {
            return;
        }
        let Some(ticket) = self.ticket_mut(id) else {
            return;
        };
        if !teardown_failed(ticket) {
            return;
        }
        ticket.skip_teardown = true;
        if let Err(error) = ticket.save() {
            window.push_notification(format!("Cannot save ticket: {error:#}"), cx);
            return;
        }
        let (deleting, stage) = (ticket.deletion_pending, ticket.stage);
        if deleting {
            self.delete_ticket_now(id, window, cx);
        } else if stage == Stage::Merge {
            self.start_merge_chat(id, window, cx);
        }
    }

    /// A setup card's button, from the ticket session `session`.
    pub(in crate::workspace) fn setup_action(
        &mut self,
        session: &Entity<Session>,
        action: SetupAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let session_id = session.read(cx).id().to_string();
        let Some(id) = self
            .workflow
            .tickets
            .iter()
            .find(|t| t.session_id == session_id)
            .map(|t| t.id.clone())
        else {
            return;
        };
        match action {
            SetupAction::Retry => self.start_worktree_setup(&id, window, cx),
            SetupAction::Continue => self.continue_without_setup(&id, window, cx),
            SetupAction::Stop => self.stop_worktree_setup(&id, cx),
        }
    }

    /// Lets a prepared ticket's session run, and sends a planning ticket's
    /// first prompt; `skipped` notes in it that setup didn't finish.
    pub(in crate::workspace) fn release_prepared_ticket(
        &mut self,
        ticket: &Ticket,
        skipped: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(session) = self.ticket_session(ticket, cx) else {
            return;
        };
        session.update(cx, |s, cx| {
            s.record.workflow_blocked = ticket.deletion_pending || ticket.stage == Stage::Done;
            s.save();
            cx.notify();
        });
        if ticket.stage == Stage::Planning && !ticket.initial_sent {
            let prompt = if skipped {
                format!("{}{SETUP_SKIPPED_NOTE}", ticket.agent_prompt())
            } else {
                ticket.agent_prompt().to_owned()
            };
            self.send_initial_prompt(&ticket.id, prompt, session, window, cx);
        }
    }

    /// Sends a planning ticket's first prompt to its session, once.
    pub(in crate::workspace) fn send_initial_prompt(
        &mut self,
        id: &str,
        prompt: String,
        session: Entity<Session>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match self.spawn_context(&session, cx) {
            Ok(ctx) => {
                // Persist intent first; explicit resume avoids duplicating a request after a crash.
                let Some(t) = self.ticket_mut(id) else {
                    return;
                };
                t.initial_sent = true;
                if let Err(error) = t.save() {
                    window.push_notification(format!("Cannot save send intent: {error:#}"), cx);
                    return;
                }
                let message = kanban::ticket_message(t, prompt);
                session.update(cx, |s, cx| s.send(message, &ctx, cx));
                self.activate_workflow_session(session, window, cx);
            }
            Err(error) => window.push_notification(error, cx),
        }
    }
}

/// Whether `ticket`'s merge or deletion stopped at its failed teardown.
pub(in crate::workspace) fn teardown_failed(ticket: &Ticket) -> bool {
    !ticket.skip_teardown
        && ticket
            .error
            .as_deref()
            .is_some_and(|e| e.contains(hooks::TEARDOWN_FAILED))
}

/// Whether `ticket`'s merge or deletion stopped at processes still running
/// in its worktree.
pub(in crate::workspace) fn processes_running(ticket: &Ticket) -> bool {
    ticket
        .error
        .as_deref()
        .is_some_and(|e| e.contains(hooks::PROCESSES_RUNNING))
}

/// Whether `ticket`'s worktree waits for a setup that isn't running: it
/// failed, or never started.
pub(in crate::workspace) fn setup_stalled(ticket: &Ticket) -> bool {
    !ticket.prepared && ticket.worktree_setup.as_ref().is_some_and(|s| !s.settled())
}

/// Marks setups left running when Girard closed as failed, on their tickets
/// and in their conversations.
pub(in crate::workspace) fn interrupt_setups(
    tickets: &mut [Ticket],
    records: &mut [SessionRecord],
) {
    const CLOSED: &str = "Worktree setup failed: Girard closed while it was running";
    for ticket in tickets.iter_mut() {
        let Some(setup) = &mut ticket.worktree_setup else {
            continue;
        };
        if setup.status != SetupStatus::Running || ticket.prepared {
            continue;
        }
        // Not started yet when there is no card: the board offers to run it.
        let Some(record) = records.iter_mut().find(|r| r.id == ticket.session_id) else {
            continue;
        };
        if !crate::session::interrupt_worktree_setup(record) {
            continue;
        }
        setup.status = SetupStatus::Failed;
        setup.error = Some(CLOSED.into());
        ticket.error = Some(CLOSED.into());
        if let Err(e) = ticket.save() {
            tracing::warn!("Cannot save interrupted worktree setup: {e:#}");
        }
        if let Err(e) = store::save_session(record) {
            tracing::warn!("Cannot save interrupted worktree setup: {e:#}");
        }
    }
}

/// Builds the image and starts the container `spec` names for a worktree's
/// setup, showing the build in setup card `ix`.
async fn prepare_container(
    spec: Result<crate::containers::ContainerSpec, String>,
    session: &Entity<crate::session::Session>,
    ix: usize,
    tail: &mut OutputTail,
    cancel: &AtomicBool,
    cx: &mut AsyncWindowContext,
) -> Result<agent_core::container::ContainerExec, String> {
    use crate::containers::{images, sessions};
    use futures::FutureExt as _;
    let spec = spec?;
    tail.push(&format!("Preparing the “{}” sandbox…\n", spec.sandbox_name));
    session.update(cx, |s, cx| s.set_setup_output(ix, &tail.text, false, cx));
    let built = cx.update(|_, cx| {
        images::hub(cx).update(cx, |hub, cx| {
            hub.ensure_built(&spec.sandbox_id, &spec.dockerfile, spec.runtime, cx)
        })
    });
    let built = built.map_err(|_| "Girard is closing.".to_string())?;
    let start = tail.text.clone();
    let mut built = built.fuse();
    let built = loop {
        let mut tick = cx
            .background_executor()
            .timer(Duration::from_millis(250))
            .fuse();
        futures::select_biased! {
            result = built => break result,
            _ = tick => {
                if cancel.load(Ordering::Relaxed) {
                    return Err("stopped".into());
                }
                let log = cx.update(|_, cx| {
                    images::hub(cx)
                        .read(cx)
                        .build_of(&spec.sandbox_id, &spec.dockerfile)
                        .map(|b| b.log.text.clone())
                });
                if let Ok(Some(log)) = log {
                    *tail = OutputTail::default();
                    tail.push(&start);
                    tail.push(&log);
                    session.update(cx, |s, cx| s.set_setup_output(ix, &tail.text, false, cx));
                }
            }
        }
    };
    built.unwrap_or_else(|_| Err("The image build stopped.".into()))?;
    if cancel.load(Ordering::Relaxed) {
        return Err("stopped".into());
    }
    let started = cx
        .update(|_, cx| sessions::hub(cx).update(cx, |hub, cx| hub.ensure_running(&spec, cx)))
        .map_err(|_| "Girard is closing.".to_string())?;
    let exec = started
        .await
        .unwrap_or_else(|_| Err("The container didn't start.".into()))?;
    tail.push("The container runs; setup continues in it.\n");
    session.update(cx, |s, cx| s.set_setup_output(ix, &tail.text, false, cx));
    Ok(exec)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn setups_left_running_fail_at_startup() {
        let temp = tempfile::tempdir().unwrap();
        let _data = store::TestDataDir::new(temp.path().join("data"));
        let project = ProjectRecord::new("P".into(), temp.path().into());
        let running = SetupState {
            status: SetupStatus::Running,
            error: None,
        };
        // One ran when Girard closed; the other never started.
        let mut tickets: Vec<Ticket> = (0..2)
            .map(|_| {
                let mut t = Ticket::new(&project, "T".into(), "P".into(), Default::default());
                t.set_stage(Stage::Planning);
                t.worktree_setup = Some(running.clone());
                t
            })
            .collect();
        let mut records: Vec<SessionRecord> = tickets
            .iter()
            .map(|t| {
                let mut r = SessionRecord::new(&project, Default::default());
                r.id = t.session_id.clone();
                r
            })
            .collect();
        records[0].items.push(store::ChatItem::WorktreeSetup {
            status: SetupStatus::Running,
            command: "npm install".into(),
            output: String::new(),
            exit: None,
            started_at: chrono::Utc::now(),
            finished_at: None,
        });
        interrupt_setups(&mut tickets, &mut records);
        assert_eq!(
            tickets[0].worktree_setup.as_ref().unwrap().status,
            SetupStatus::Failed
        );
        assert!(
            tickets[0]
                .error
                .as_deref()
                .unwrap()
                .contains("Girard closed")
        );
        assert!(matches!(
            records[0].items[0],
            store::ChatItem::WorktreeSetup {
                status: SetupStatus::Failed,
                ..
            }
        ));
        assert_eq!(tickets[1].worktree_setup, Some(running));
        assert!(setup_stalled(&tickets[1]) && setup_stalled(&tickets[0]));
    }

    #[::core::prelude::v1::test]
    fn only_teardown_failures_offer_removing_anyway() {
        let project = ProjectRecord::new("P".into(), "/p".into());
        let mut t = Ticket::new(&project, "T".into(), "P".into(), Default::default());
        t.error = Some("Orchestrator has uncommitted files".into());
        assert!(!teardown_failed(&t));
        t.error = Some(format!(
            "Deletion failed: {} (exit 1)",
            hooks::TEARDOWN_FAILED
        ));
        assert!(teardown_failed(&t));
        t.skip_teardown = true;
        assert!(!teardown_failed(&t));
    }

    #[::core::prelude::v1::test]
    fn running_processes_offer_showing_them() {
        let project = ProjectRecord::new("P".into(), "/p".into());
        let mut t = Ticket::new(&project, "T".into(), "P".into(), Default::default());
        assert!(!processes_running(&t));
        t.error = Some(format!(
            "Deletion failed: {}: node (42). Stop them in Processes, then retry. Retry deletion to finish cleanup.",
            hooks::PROCESSES_RUNNING
        ));
        assert!(processes_running(&t));
        assert!(!teardown_failed(&t));
    }
}
