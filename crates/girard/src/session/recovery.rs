//! Getting a failed conversation going again: one that grew too large to
//! send is compacted once on its own, else the user is offered ways out;
//! one whose harness lost its sign-in gets a button to sign in again. Any
//! other failed turn can be retried, and messages that waited for it, or for
//! one that was stopped, wait for the user to send them on.

use super::*;
use agent_core::HarnessKind;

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

/// Whether a failed turn's message is `harness`'s own report that its
/// sign-in failed. Only how each CLI starts that report counts, so a tool's
/// error quoted further on (or an MCP server's) never does.
pub(super) fn auth_failure(harness: HarnessKind, message: &str) -> bool {
    let message = message.trim_start();
    let message = message.strip_prefix("Error: ").unwrap_or(message);
    let starts: &[&str] = match harness {
        HarnessKind::ClaudeCode => &[
            "Failed to authenticate",
            "OAuth token has expired",
            "OAuth token revoked",
            "Invalid API key · Please run /login",
            "Not logged in · Please run /login",
        ],
        HarnessKind::Codex => &[
            "Your access token could not be refreshed",
            "Your authentication session could not be refreshed",
        ],
        HarnessKind::Girard => &[girard_harness::AUTH_FAILED],
        HarnessKind::CopilotCli => &[
            "Could not obtain an authentication token",
            "Authentication failed due to invalid credentials",
        ],
    };
    starts.iter().any(|start| message.starts_with(start))
        // Copilot CLI's whole message, not one that merely begins so.
        || harness == HarnessKind::CopilotCli && message.trim_end() == "You are not logged in."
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

/// How a turn that didn't finish by itself ended.
#[derive(Debug)]
pub(super) struct TurnEnd {
    why: Why,
    /// The message it was for, and whether that asks to implement a plan;
    /// none when the harness began the turn, or the failure is past retrying.
    message: Option<TurnMessage>,
    /// The notice that says it failed.
    notice: Option<usize>,
}

/// Why messages wait in the queue.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Why {
    Failed,
    Stopped,
    /// They were waiting when Girard closed.
    Restarted,
}

/// A queue that waits for the user to send it on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Paused {
    pub why: Why,
    /// The failed turn's message can be sent again.
    pub retry: bool,
    pub waiting: usize,
}

impl Session {
    /// Takes back the messages that were waiting when Girard closed.
    pub fn restore_queue(&mut self, queue: Vec<QueuedMessage>) {
        self.queue_held = !queue.is_empty();
        self.queue = queue;
    }

    /// Notes that the turn begun at item `turn_start` failed, saying so in
    /// notice `notice`, if recovery isn't already on its way.
    pub(super) fn note_failure(&mut self, turn_start: Option<usize>, notice: Option<usize>) {
        self.turn_end = Some(TurnEnd {
            why: Why::Failed,
            message: turn_start.and_then(|ix| self.turn_message(ix)),
            notice,
        });
    }

    /// A turn for `text` that failed; the row of its notice.
    #[cfg(test)]
    pub(crate) fn preview_failed_turn(&mut self, text: &str, cx: &mut Context<Self>) -> usize {
        let message = self.push(ChatItem::User {
            text: text.into(),
            presentation: None,
            attachments: Vec::new(),
            at: None,
        });
        let notice = self.push(ChatItem::Notice {
            kind: NoticeKind::Error,
            text: "API Error: 529 Overloaded".into(),
            action: None,
        });
        self.note_failure(Some(message), Some(notice));
        self.changed(cx);
        notice
    }

    pub(super) fn note_stop(&mut self) {
        self.turn_end = Some(TurnEnd {
            why: Why::Stopped,
            message: None,
            notice: None,
        });
    }

    /// Whether a turn could start now.
    fn can_start_turn(&self) -> bool {
        !self.busy && !self.workflow_running && !self.read_only() && !self.preparing_container()
    }

    /// Whether the failed turn can be tried again as it was. A notice with a
    /// way out of its own (signing in, compacting) needs that first.
    fn can_retry(&self) -> bool {
        let Some(end) = &self.turn_end else {
            return false;
        };
        end.message.is_some()
            && self.can_start_turn()
            && !end.notice.is_some_and(|ix| {
                self.record.items.is_loaded()
                    && matches!(
                        self.record.items.get(ix),
                        Some(ChatItem::Notice {
                            action: Some(_),
                            ..
                        })
                    )
            })
    }

    /// The messages waiting for the user to send them on, if any do.
    pub fn paused(&self) -> Option<Paused> {
        if self.queue.is_empty() || !self.can_start_turn() {
            return None;
        }
        let why = match &self.turn_end {
            Some(end) => end.why,
            None if self.queue_held => Why::Restarted,
            None => return None,
        };
        Some(Paused {
            why,
            retry: self.can_retry(),
            waiting: self.queue.len(),
        })
    }

    /// Whether notice `ix` offers to retry its turn: with messages waiting,
    /// the card above the composer does instead.
    pub fn retries_at(&self, ix: usize) -> bool {
        self.queue.is_empty()
            && self.turn_end.as_ref().is_some_and(|e| e.notice == Some(ix))
            && self.can_retry()
    }

    /// Sends the message whose turn failed again. The queue follows once
    /// that turn is done.
    pub fn retry_turn(&mut self, spawn: &SpawnContext, cx: &mut Context<Self>) {
        self.ensure_transcript(cx);
        if !self.can_retry() {
            return;
        }
        if let Some(turn) = self.turn_end.take().and_then(|end| end.message) {
            self.queue_held = false;
            self.dispatch_message(turn.message, turn.implementation, spawn, cx);
        }
    }

    /// Sends the waiting messages on, one a turn.
    pub fn resume_queue(&mut self, spawn: &SpawnContext, cx: &mut Context<Self>) {
        self.queue_held = false;
        self.send_queued(spawn, cx);
    }

    /// Moves recovery along when a turn ends: queues its next automatic step,
    /// or gives the turn's error notice (item `error_notice`) buttons. The
    /// turn started at item `turn_start`.
    pub(super) fn recover(
        &mut self,
        info: &agent_core::ResultInfo,
        error_notice: Option<usize>,
        turn_start: Option<usize>,
    ) {
        let was = std::mem::take(&mut self.recovery);
        if info.subtype == "interrupted" {
            return;
        }
        if info.is_error
            && info
                .result
                .as_deref()
                .is_some_and(|r| auth_failure(self.process_harness, r))
            && let Some(provider) = self.own_sign_in()
        {
            if let Some(ChatItem::Notice { action, .. }) =
                error_notice.and_then(|ix| self.record.items.get_mut(ix))
            {
                *action = Some(NoticeAction::ProviderSignIn {
                    provider: provider.into(),
                });
            }
            self.auth_retry = turn_start.and_then(|ix| Some((ix, self.turn_message(ix)?)));
            if provider == providers::CLAUDE_ID {
                // Reading the Keychain may wait on the user.
                std::thread::spawn(
                    || claude_harness::log_auth_failure(providers::sign_in_expiry()),
                );
            }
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
                let notice = self.push(ChatItem::Notice {
                    kind: NoticeKind::Error,
                    text: "Compacting didn't make the conversation small enough to send. Start a new conversation to continue.".into(),
                    action,
                });
                self.note_failure(None, Some(notice));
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

    /// The provider whose sign-in the running harness uses itself: its own,
    /// not one reached through Girard's gateway.
    fn own_sign_in(&self) -> Option<&'static str> {
        let own = crate::harnesses::own_provider(self.process_harness)?;
        (self.process_provider == own).then_some(own)
    }

    /// The notices that offer to sign in to `provider` again; none while
    /// the conversation isn't loaded.
    fn sign_in_notices(&self, provider: &str) -> Vec<usize> {
        if !self.record.items.is_loaded() {
            return Vec::new();
        }
        self.record
            .items
            .iter()
            .enumerate()
            .filter(|(_, item)| {
                matches!(item, ChatItem::Notice { action: Some(NoticeAction::ProviderSignIn { provider: p }), .. } if p == provider)
            })
            .map(|(ix, _)| ix)
            .collect()
    }

    /// The user signed in to `provider` again: its Sign in buttons go, the
    /// harness restarts with the new sign-in, and the message whose turn
    /// failed for it is sent again unless another was sent since.
    pub fn provider_signed_in(&mut self, provider: &str, cx: &mut Context<Self>) {
        let notices = self.sign_in_notices(provider);
        if notices.is_empty() {
            return;
        }
        for ix in notices {
            if let Some(ChatItem::Notice { action, .. }) = self.record.items.get_mut(ix) {
                *action = None;
            }
        }
        self.configuration_changed(cx);
        if self.busy {
            // Once the turn ends, then the harness restarts.
            self.auth_resend_pending = true;
        } else {
            self.resend_after_sign_in(cx);
        }
        self.save();
        self.changed(cx);
    }

    /// Sends the message whose turn failed for the sign-in again, unless
    /// another was sent since, or it is gone.
    pub(super) fn resend_after_sign_in(&mut self, cx: &mut Context<Self>) {
        self.auth_resend_pending = false;
        let Some((ix, turn)) = self.auth_retry.take() else {
            return;
        };
        if self.read_only()
            || self.turn_message(ix).as_ref() != Some(&turn)
            || self.record.items.iter().skip(ix + 1).any(|item| {
                matches!(
                    item,
                    ChatItem::User { .. } | ChatItem::ImplementationRequest { .. }
                )
            })
        {
            return;
        }
        // Taken out of the transcript: sending it again shows it again.
        self.record.items.remove(ix);
        self.resend = Some(turn);
        self.queue_ready = true;
        cx.emit(SessionEvent::SendQueued);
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
    use super::{Oversize, auth_failure, oversize};

    #[test]
    fn reads_each_clis_sign_in_errors() {
        use agent_core::HarnessKind::{ClaudeCode, Codex, CopilotCli};
        for (harness, failed) in [
            (
                ClaudeCode,
                "Failed to authenticate: OAuth session expired and could not be refreshed",
            ),
            (
                ClaudeCode,
                "Failed to authenticate: OAuth token revoked. Please log in again or contact your administrator.",
            ),
            (
                ClaudeCode,
                r#"Failed to authenticate. API Error: 401 {"type":"error","error":{"type":"authentication_error","message":"OAuth token has expired."}}"#,
            ),
            (
                ClaudeCode,
                "Failed to authenticate (MCP servers reconnecting)",
            ),
            (ClaudeCode, "Invalid API key · Please run /login"),
            (
                Codex,
                "Your access token could not be refreshed because your refresh token was already used. Please log out and sign in again.",
            ),
            (
                CopilotCli,
                "Could not obtain an authentication token. Please log out and log in again with /login.",
            ),
            (CopilotCli, "You are not logged in."),
        ] {
            assert!(auth_failure(harness, failed), "{failed}");
        }
        for (harness, other) in [
            (ClaudeCode, "Request too large (max 32MB)."),
            (
                ClaudeCode,
                "MCP OAuth refresh token was rejected; reauthorization required",
            ),
            (ClaudeCode, "API Error: 529 overloaded"),
            (ClaudeCode, "The tool said: Invalid API key"),
            (CopilotCli, "You are not logged in to npm. Run npm login."),
            (CopilotCli, "npm: You are not logged in."),
            // Another CLI's words.
            (
                Codex,
                "Failed to authenticate: OAuth session expired and could not be refreshed",
            ),
        ] {
            assert!(!auth_failure(harness, other), "{other}");
        }
    }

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
