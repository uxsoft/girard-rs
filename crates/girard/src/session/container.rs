//! A session whose agent has a sandbox holds its first message back until
//! the session's container runs: the sandbox's image is built when it is
//! missing, then the container starts. A card shows the build as it goes;
//! the message never goes to a harness on the host instead.

use std::time::Duration;

use agent_core::container::ContainerExec;
use futures::FutureExt as _;

use super::*;
use crate::containers::{ContainerSpec, images, sessions as containers};
use crate::store::{ContainerPhase, SetupStatus};

/// A message held back while the session's container is prepared.
pub(super) struct ContainerWait {
    message: QueuedMessage,
    implementation: bool,
    spec: ContainerSpec,
    /// The card showing the preparation, once there is one.
    card: Option<usize>,
    /// The preparation while it runs.
    task: Option<Task<()>>,
}

/// What the user asked of a container card.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContainerAction {
    Stop,
    Retry,
    /// Give up on the held message, keeping it in the queue.
    Cancel,
}

impl Session {
    /// Whether a message waits for the session's container.
    pub fn preparing_container(&self) -> bool {
        self.container_wait.is_some()
    }

    /// Whether the session's container is being prepared right now.
    pub fn container_preparing_now(&self) -> bool {
        self.container_wait
            .as_ref()
            .is_some_and(|w| w.task.is_some())
    }

    /// The running container `spec` asks for, if it runs.
    pub(super) fn running_container(spec: &ContainerSpec, cx: &mut App) -> Option<ContainerExec> {
        containers::hub(cx).read(cx).ready(spec)
    }

    /// Holds `message` back and prepares `spec`'s container, showing it on
    /// `card` when retrying; the workspace sends the message once the
    /// session emits [`SessionEvent::ContainerReady`].
    pub(super) fn wait_for_container(
        &mut self,
        message: QueuedMessage,
        implementation: bool,
        spec: &ContainerSpec,
        mut card: Option<usize>,
        cx: &mut Context<Self>,
    ) {
        let building = !matches!(
            images::hub(cx)
                .read(cx)
                .status(&spec.sandbox_id, &spec.dockerfile),
            images::ImageStatus::Ready(_)
        );
        let phase = if building {
            ContainerPhase::Building
        } else {
            ContainerPhase::Starting
        };
        // A quick start of a built image goes without a card; a build, or a
        // retry, shows one.
        if let Some(ix) = card {
            self.reset_container_card(ix, phase);
        } else if building {
            card = Some(self.push(ChatItem::ContainerPrep {
                status: SetupStatus::Running,
                sandbox: spec.sandbox_name.clone(),
                phase,
                output: String::new(),
                error: None,
                started_at: Utc::now(),
                finished_at: None,
            }));
        }
        let task = cx.spawn({
            let spec = spec.clone();
            async move |this, cx| {
                let result = prepare(&this, &spec, cx).await;
                this.update(cx, |this, cx| this.container_prepared(result, cx))
                    .ok();
            }
        });
        self.container_wait = Some(ContainerWait {
            message,
            implementation,
            spec: spec.clone(),
            card,
            task: Some(task),
        });
        self.save();
        self.changed(cx);
    }

    fn reset_container_card(&mut self, ix: usize, new_phase: ContainerPhase) {
        if let Some(ChatItem::ContainerPrep {
            status,
            phase,
            output,
            error,
            started_at,
            finished_at,
            ..
        }) = self.record.items.get_mut(ix)
        {
            *status = SetupStatus::Running;
            *phase = new_phase;
            output.clear();
            *error = None;
            *started_at = Utc::now();
            *finished_at = None;
            self.touch(ix);
        }
    }

    /// Shows the build's output on the card.
    fn show_container_build(&mut self, cx: &mut Context<Self>) {
        let Some(wait) = &self.container_wait else {
            return;
        };
        let Some(ix) = wait.card else {
            return;
        };
        let log = images::hub(cx)
            .read(cx)
            .build_of(&wait.spec.sandbox_id, &wait.spec.dockerfile)
            .map(|build| build.log.text.clone());
        if let Some(log) = log
            && let Some(ChatItem::ContainerPrep { output, .. }) = self.record.items.get_mut(ix)
            && *output != log
        {
            *output = log;
            self.touch(ix);
            self.changed(cx);
        }
    }

    fn container_starting(&mut self, cx: &mut Context<Self>) {
        self.show_container_build(cx);
        if let Some(ix) = self.container_wait.as_ref().and_then(|w| w.card)
            && let Some(ChatItem::ContainerPrep { phase, .. }) = self.record.items.get_mut(ix)
        {
            *phase = ContainerPhase::Starting;
            self.touch(ix);
            self.changed(cx);
        }
    }

    fn container_prepared(&mut self, result: Result<(), String>, cx: &mut Context<Self>) {
        let Some(wait) = &mut self.container_wait else {
            return;
        };
        wait.task = None;
        let card = wait.card;
        let sandbox = wait.spec.sandbox_name.clone();
        match result {
            Ok(()) => {
                if let Some(ix) = card {
                    self.finish_container_card(ix, SetupStatus::Done, None);
                }
                cx.emit(SessionEvent::ContainerReady);
            }
            Err(error) => {
                let ix = card.unwrap_or_else(|| {
                    self.push(ChatItem::ContainerPrep {
                        status: SetupStatus::Running,
                        sandbox,
                        phase: ContainerPhase::Starting,
                        output: String::new(),
                        error: None,
                        started_at: Utc::now(),
                        finished_at: None,
                    })
                });
                if let Some(wait) = &mut self.container_wait {
                    wait.card = Some(ix);
                }
                self.finish_container_card(ix, SetupStatus::Failed, Some(error));
            }
        }
        self.save();
        self.changed(cx);
    }

    fn finish_container_card(
        &mut self,
        ix: usize,
        new_status: SetupStatus,
        failure: Option<String>,
    ) {
        if let Some(ChatItem::ContainerPrep {
            status,
            error,
            finished_at,
            ..
        }) = self.record.items.get_mut(ix)
        {
            *status = new_status;
            *error = failure;
            *finished_at = Some(Utc::now());
            self.touch(ix);
        }
    }

    /// Sends the message held for the container, now that it runs, or
    /// prepares the container again (a retry) when it doesn't.
    pub fn continue_after_container(&mut self, spawn: &SpawnContext, cx: &mut Context<Self>) {
        self.ensure_transcript(cx);
        if self.container_preparing_now() {
            return;
        }
        let Some(wait) = self.container_wait.take() else {
            return;
        };
        if let Some(spec) = &spawn.container
            && Self::running_container(spec, cx).is_none()
        {
            return self.wait_for_container(wait.message, wait.implementation, spec, wait.card, cx);
        }
        self.dispatch_message(wait.message, wait.implementation, spawn, cx);
    }

    /// `text` held back by a container that couldn't start.
    #[cfg(test)]
    pub(crate) fn preview_failed_container(
        &mut self,
        text: &str,
        spec: ContainerSpec,
        cx: &mut Context<Self>,
    ) {
        let card = self.push(ChatItem::ContainerPrep {
            status: SetupStatus::Failed,
            sandbox: spec.sandbox_name.clone(),
            phase: ContainerPhase::Starting,
            output: String::new(),
            error: Some("podman isn't installed".into()),
            started_at: Utc::now(),
            finished_at: Some(Utc::now()),
        });
        self.container_wait = Some(ContainerWait {
            message: text.into(),
            implementation: false,
            spec,
            card: Some(card),
            task: None,
        });
        self.changed(cx);
    }

    /// A container card's button.
    pub fn container_action(&mut self, action: ContainerAction, cx: &mut Context<Self>) {
        match action {
            ContainerAction::Stop => {
                let Some(wait) = &mut self.container_wait else {
                    return;
                };
                let sandbox = wait.spec.sandbox_id.clone();
                // A build ends through its waiters; a start just stops.
                let building = images::hub(cx)
                    .read(cx)
                    .build_of(&wait.spec.sandbox_id, &wait.spec.dockerfile)
                    .is_some_and(|b| b.status.is_busy());
                if building {
                    images::hub(cx).update(cx, |hub, cx| hub.cancel(&sandbox, cx));
                } else {
                    self.container_prepared(Err("Stopped.".into()), cx);
                }
            }
            ContainerAction::Retry => cx.emit(SessionEvent::ContainerReady),
            ContainerAction::Cancel => {
                if let Some(wait) = self.container_wait.take() {
                    self.queue.insert(0, wait.message);
                    self.changed(cx);
                }
            }
        }
    }

    /// The row of the latest container card, the only one with buttons.
    pub fn last_container_item(&self) -> Option<usize> {
        self.record
            .items
            .iter()
            .rposition(|item| matches!(item, ChatItem::ContainerPrep { .. }))
    }
}

/// Builds `spec`'s image if needed, then starts its container, showing the
/// build on the session's card meanwhile.
async fn prepare(
    this: &WeakEntity<Session>,
    spec: &ContainerSpec,
    cx: &mut AsyncApp,
) -> Result<(), String> {
    let built = cx.update(|cx| {
        images::hub(cx).update(cx, |hub, cx| {
            hub.ensure_built(&spec.sandbox_id, &spec.dockerfile, spec.runtime, cx)
        })
    });
    let mut built = built.fuse();
    let built = loop {
        let mut tick = cx
            .background_executor()
            .timer(Duration::from_millis(250))
            .fuse();
        futures::select_biased! {
            result = built => break result,
            _ = tick => {
                if this.update(cx, |this, cx| this.show_container_build(cx)).is_err() {
                    return Err("The session closed.".into());
                }
            }
        }
    };
    built.unwrap_or_else(|_| Err("The image build stopped.".into()))?;
    this.update(cx, |this, cx| this.container_starting(cx))
        .map_err(|_| "The session closed.".to_string())?;
    let started =
        cx.update(|cx| containers::hub(cx).update(cx, |hub, cx| hub.ensure_running(spec, cx)));
    started
        .await
        .unwrap_or_else(|_| Err("The container didn't start.".into()))?;
    Ok(())
}
