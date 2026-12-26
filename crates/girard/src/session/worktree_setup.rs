//! The card of a ticket worktree's setup in its conversation: the setup's
//! output as it runs, and what the user may do about it.
use super::*;
use crate::store::SetupStatus;

/// What the user asked of a worktree setup from its card.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SetupAction {
    Retry,
    /// Start the agent without it.
    Continue,
    Stop,
}

impl Session {
    /// Adds a running setup's card; returns its row.
    pub fn begin_worktree_setup(&mut self, command: String, cx: &mut Context<Self>) -> usize {
        self.ensure_transcript(cx);
        let ix = self.push(ChatItem::WorktreeSetup {
            status: SetupStatus::Running,
            command,
            output: String::new(),
            exit: None,
            started_at: Utc::now(),
            finished_at: None,
        });
        self.save();
        self.changed(cx);
        ix
    }

    /// Shows `text` as setup card `ix`'s output; saves it when `save`.
    pub fn set_setup_output(&mut self, ix: usize, text: &str, save: bool, cx: &mut Context<Self>) {
        let Some(ChatItem::WorktreeSetup { output, .. }) = self.record.items.get_mut(ix) else {
            return;
        };
        if output != text {
            text.clone_into(output);
            self.touch(ix);
            self.changed(cx);
        }
        if save {
            self.save();
        }
    }

    /// Ends setup card `ix` with `status`.
    pub fn finish_worktree_setup(
        &mut self,
        ix: usize,
        status: SetupStatus,
        code: Option<i32>,
        cx: &mut Context<Self>,
    ) {
        let Some(ChatItem::WorktreeSetup {
            status: s,
            exit,
            finished_at,
            ..
        }) = self.record.items.get_mut(ix)
        else {
            return;
        };
        *s = status;
        *exit = code;
        *finished_at = Some(Utc::now());
        self.touch(ix);
        self.save();
        self.changed(cx);
    }

    /// A setup card that failed; its row.
    #[cfg(test)]
    pub(crate) fn push_failed_setup(&mut self, cx: &mut Context<Self>) -> usize {
        let ix = self.begin_worktree_setup("npm ci".into(), cx);
        self.finish_worktree_setup(ix, SetupStatus::Failed, Some(1), cx);
        ix
    }

    /// Marks the last setup card skipped, once the user went on without it.
    pub fn skip_worktree_setup(&mut self, cx: &mut Context<Self>) {
        self.ensure_transcript(cx);
        if let Some(ix) = self.last_setup_item()
            && let Some(ChatItem::WorktreeSetup { status, .. }) = self.record.items.get_mut(ix)
            && *status == SetupStatus::Failed
        {
            *status = SetupStatus::Skipped;
            self.touch(ix);
            self.save();
            self.changed(cx);
        }
    }

    /// The row of the latest setup card, the only one with buttons.
    pub fn last_setup_item(&self) -> Option<usize> {
        self.record
            .items
            .iter()
            .rposition(|item| matches!(item, ChatItem::WorktreeSetup { .. }))
    }

    /// Whether setup card `ix` has buttons. An unfinished setup itself keeps
    /// the session from running, which mustn't take away the way out of it.
    pub fn setup_answerable(&self, ix: usize) -> bool {
        self.last_setup_item() == Some(ix)
            && !self.deletion_detached
            && !self.record.review_done()
            && self.record.ticket != Some(TicketPhase::Done)
    }

    /// A setup card's button: the workspace runs the setup.
    pub fn request_setup_action(&mut self, action: SetupAction, cx: &mut Context<Self>) {
        cx.emit(SessionEvent::WorktreeSetup(action));
    }
}

/// Marks a setup card left running when Girard closed as failed.
pub fn interrupt_worktree_setup(record: &mut SessionRecord) -> bool {
    // Only a ticket whose setup ran has the card; read it back to find it.
    if let Err(err) = record.items.load() {
        tracing::warn!("Can't read conversation {}: {err:#}", record.id);
        return false;
    }
    let running: Vec<usize> = record
        .items
        .iter()
        .enumerate()
        .filter(|(_, item)| {
            matches!(
                item,
                ChatItem::WorktreeSetup {
                    status: SetupStatus::Running,
                    ..
                }
            )
        })
        .map(|(ix, _)| ix)
        .collect();
    for &ix in &running {
        if let Some(ChatItem::WorktreeSetup { status, output, .. }) = record.items.get_mut(ix) {
            *status = SetupStatus::Failed;
            output.push_str("\nGirard closed while setup was running.\n");
        }
    }
    !running.is_empty()
}
