//! Getting a conversation that grew too large to send going again: compact
//! it once on its own and carry on, else offer the user ways out.

use super::*;

const CONTINUE: &str = "Continue where you left off.";

/// A turn that failed because the conversation is too large to send.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Oversize {
    /// Compacting, which drops images and documents, can make it fit.
    Compactable,
    /// The text alone exceeds the limit; only a new conversation helps.
    Unrecoverable,
}

/// Reads a failed turn's message. Claude Code words both cases itself; the
/// others are the API's own error.
pub(super) fn oversize(message: &str) -> Option<Oversize> {
    if message.contains("Request too large for the API's") {
        Some(Oversize::Unrecoverable)
    } else if [
        "Request too large (max",
        "request_too_large",
        "Request exceeds the maximum allowed number of bytes",
    ]
    .iter()
    .any(|m| message.contains(m))
    {
        Some(Oversize::Compactable)
    } else {
        None
    }
}

/// Where automatic recovery from an oversized conversation is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Recovery {
    #[default]
    Idle,
    /// `/compact` was sent; continue once it compacts.
    Compacting,
    /// The agent was asked to continue after compacting; failing again
    /// only offers buttons.
    Continuing,
}

impl Session {
    /// Moves recovery along when a turn ends: queues its next automatic step,
    /// or gives the turn's error notice (item `error_notice`) buttons.
    pub(super) fn recover(&mut self, info: &agent_core::ResultInfo, error_notice: Option<usize>) {
        let was = std::mem::take(&mut self.recovery);
        if info.subtype == "interrupted" {
            return;
        }
        if was == Recovery::Compacting {
            if self.compacted {
                self.recovery = Recovery::Continuing;
                self.queue_step(CONTINUE);
            } else {
                // Claude Code reports a failed compaction as plain text. The
                // conversation still doesn't fit: keep the queue, like a
                // failed turn does.
                self.queue_ready = false;
                let action = self.offer(Oversize::Unrecoverable);
                self.push(ChatItem::Notice {
                    kind: NoticeKind::Error,
                    text: "Compacting didn't make the conversation small enough to send. Start a new conversation to continue.".into(),
                    action,
                });
            }
            return;
        }
        let Some(kind) = info
            .is_error
            .then(|| info.result.as_deref().and_then(oversize))
            .flatten()
        else {
            return;
        };
        if kind == Oversize::Compactable && was == Recovery::Idle && self.offers("compact") {
            self.recovery = Recovery::Compacting;
            self.queue_step("/compact");
            self.notice(
                NoticeKind::Info,
                "The conversation is too large to send. Compacting it, then continuing.".into(),
            );
        } else {
            let offer = self.offer(kind);
            if let Some(ChatItem::Notice { action, .. }) =
                error_notice.and_then(|ix| self.record.items.get_mut(ix))
            {
                *action = offer;
            }
        }
    }

    /// Whether the oversized-conversation buttons can act now.
    pub fn can_recover(&self) -> bool {
        !self.busy && !self.workflow_running && !self.read_only()
    }

    /// The notice's Compact & continue button.
    pub fn compact_and_continue(&mut self, cx: &mut Context<Self>) {
        self.run_recovery(Recovery::Compacting, "/compact", cx);
    }

    /// Compacts the conversation now, from the context window popover.
    pub fn compact(&mut self, cx: &mut Context<Self>) {
        self.run_recovery(Recovery::Idle, "/compact", cx);
    }

    /// The notice's Start new conversation button.
    pub fn start_new_conversation(&mut self, cx: &mut Context<Self>) {
        self.run_recovery(Recovery::Idle, "/clear", cx);
    }

    fn run_recovery(&mut self, recovery: Recovery, command: &str, cx: &mut Context<Self>) {
        if !self.can_recover() {
            return;
        }
        self.recovery = recovery;
        self.queue.insert(0, command.into());
        cx.emit(SessionEvent::SendQueued);
        self.changed(cx);
    }

    /// Sends `text` before anything the user queued, as soon as the turn ends.
    fn queue_step(&mut self, text: &str) {
        self.queue.insert(0, text.into());
        self.queue_ready = true;
    }

    /// The buttons that can help with `kind`, by the harness's commands.
    fn offer(&self, kind: Oversize) -> Option<NoticeAction> {
        let compact = kind == Oversize::Compactable && self.offers("compact");
        let clear = self.offers("clear");
        (compact || clear).then_some(NoticeAction::Oversized { compact, clear })
    }

    /// Whether the harness takes slash command `command`.
    pub(crate) fn offers(&self, command: &str) -> bool {
        self.commands.iter().any(|c| c.name == command)
    }
}

#[cfg(test)]
mod tests {
    use super::{Oversize, oversize};

    #[test]
    fn reads_claude_code_and_api_size_errors() {
        // Claude Code 2.1's own wording.
        for compactable in [
            "Request too large (max 32MB). Accumulated images and attachments in the conversation pushed the request over the limit. Remove older images or compact the conversation.",
            "Request too large (max 32MB; 30MB of about 33MB is images or documents). Accumulated images and attachments in the conversation pushed the request over the limit. Run /compact, or double press esc to go back and remove attachments.",
            r#"API Error: 413 {"type":"error","error":{"type":"request_too_large","message":"Request exceeds the maximum allowed number of bytes."}}"#,
        ] {
            assert_eq!(oversize(compactable), Some(Oversize::Compactable));
        }
        assert_eq!(
            oversize(
                "Request too large for the API's 32MB request limit: this conversation is about 33MB, and none of it is images or documents that could be removed, so removing attachments or compacting cannot make it fit."
            ),
            Some(Oversize::Unrecoverable)
        );
        assert_eq!(oversize("Prompt is too long"), None);
        assert_eq!(
            oversize("Request too large for the local browser connection"),
            None
        );
    }
}
