//! The keys that stop the agent or send into its running turn.

use super::*;
use crate::session::QueuedMessage;
use std::time::Duration;

/// How long after one Esc a second one stops the turn.
const ESCAPE_AGAIN: Duration = Duration::from_millis(1200);

impl Workspace {
    /// Ctrl/Cmd+Enter: sends the draft into the running turn instead of
    /// queueing it. A slash command can't go into a turn, so it queues.
    pub(super) fn send_now(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(session) = self.active.clone() else {
            return;
        };
        let text = self.composer.read(cx).value().trim().to_string();
        let s = session.read(cx);
        if !s.is_busy() || s.read_only() || text.starts_with('/') {
            return self.send(window, cx);
        }
        if text.is_empty() && self.composer_attachments.is_empty() {
            return;
        }
        self.composer
            .update(cx, |c, cx| c.set_value("", window, cx));
        let message = QueuedMessage {
            text,
            presentation: None,
            attachments: std::mem::take(&mut self.composer_attachments),
        };
        let sent = session.update(cx, |s, cx| {
            s.as_yours(cx, |s, cx| s.deliver(message, None, cx))
        });
        if let Err(err) = sent {
            window.push_notification(err, cx);
        }
    }

    /// Esc in the conversation: a second one soon after the first stops the
    /// agent. Whether it did anything.
    pub(super) fn escape_pressed(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(session) = self.active.clone() else {
            return false;
        };
        let s = session.read(cx);
        if !s.is_working() || s.has_pending_action() {
            return false;
        }
        if self.stop_armed.take().is_some() {
            session.update(cx, |s, cx| s.request_stop(cx));
        } else {
            self.stop_armed = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(ESCAPE_AGAIN).await;
                this.update(cx, |this, cx| {
                    this.stop_armed = None;
                    cx.notify();
                })
                .ok();
            }));
        }
        cx.notify();
        true
    }
}
