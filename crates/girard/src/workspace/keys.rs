//! The keys that stop the agent, send into its running turn or answer its
//! cards.

use super::*;
use crate::session::{CardKey, QueuedMessage};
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

    /// Alt+Up and Alt+Down: your previous or next message, unless a terminal,
    /// an editor or another text field has the keys. Whether it went there.
    pub(super) fn jump_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let by = match event.keystroke.key.as_str() {
            "up" => -1,
            "down" => 1,
            _ => return false,
        };
        let alt = event.keystroke.modifiers == Modifiers::alt();
        let typing = self.composer.read(cx).focus_handle(cx).is_focused(window);
        if !alt
            || !typing && window.has_focused_input(cx)
            || self.settings.ui.active_board.is_some()
        {
            return false;
        }
        let Some(session) = self.active.clone() else {
            return false;
        };
        session.update(cx, |s, cx| s.jump_message(by, cx));
        true
    }

    /// Sends what you told the agent while turning down its plan.
    pub(super) fn send_reply(
        &mut self,
        session: &Entity<Session>,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let sent = self.spawn_context(session, cx).and_then(|ctx| {
            session.update(cx, |s, cx| {
                s.as_yours(cx, |s, cx| s.deliver(text.into(), Some(&ctx), cx))
            })
        });
        if let Err(err) = sent {
            window.push_notification(err, cx);
        }
    }

    /// Whether nothing is typed or attached, so the keys answer cards.
    pub(super) fn follow_message_box(&mut self, cx: &mut Context<Self>) {
        if let Some(session) = self.active.clone() {
            let empty =
                self.composer.read(cx).value().is_empty() && self.composer_attachments.is_empty();
            session.update(cx, |s, cx| s.set_answers_keys(empty, cx));
        }
    }

    /// Answers the waiting card with `key`, unless it's for something else:
    /// another text field, or a button reached with Tab. Whether it did.
    pub(super) fn card_key(
        &mut self,
        key: CardKey,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(session) = self.active.clone() else {
            return false;
        };
        self.follow_message_box(cx);
        let typing = self.composer.read(cx).focus_handle(cx).is_focused(window);
        let presses = matches!(key, CardKey::Enter | CardKey::ShiftEnter)
            && window.focused(cx).is_some_and(|focus| focus.tab_stop);
        if !typing && (window.has_focused_input(cx) || presses) {
            return false;
        }
        session.update(cx, |s, cx| s.answer_key(key, window, cx))
    }
}

/// The [`CardKey`] of a key press.
pub(super) fn card_key_of(event: &KeyDownEvent) -> Option<CardKey> {
    let Keystroke {
        key,
        key_char,
        modifiers,
        ..
    } = &event.keystroke;
    if event.is_held || modifiers.control || modifiers.alt || modifiers.platform {
        return None;
    }
    match key.as_str() {
        "enter" if modifiers.shift => return Some(CardKey::ShiftEnter),
        "enter" => return Some(CardKey::Enter),
        "escape" if !modifiers.shift => return Some(CardKey::Escape),
        _ => {}
    }
    // What it types: digits need Shift on some layouts, such as Czech.
    let digit = key_char.as_ref().unwrap_or(key).parse().ok()?;
    (1..=9).contains(&digit).then_some(CardKey::Digit(digit))
}
