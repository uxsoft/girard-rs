//! Denying a request, or sending a plan back, with what to do instead.

use super::*;
use gpui_kit::component::input::{InputEvent, InputState};

/// The reason being typed on a permission or plan card.
pub(super) struct Refusal {
    ix: usize,
    input: Entity<InputState>,
    _subscription: Subscription,
}

impl Session {
    /// Swaps the choices on card `ix` for a field to say why not.
    pub fn start_refusal(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let placeholder = match self.record.items.get(ix) {
            Some(ChatItem::Plan { .. }) => "What should change?",
            _ => "What to do instead",
        };
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        input.update(cx, |input, cx| input.focus(window, cx));
        let subscription = cx.subscribe(&input, |this, _, event: &InputEvent, cx| {
            if let InputEvent::PressEnter { .. } = event {
                this.refuse(cx);
            }
        });
        self.end_refusal(cx);
        self.refusal = Some(Refusal {
            ix,
            input,
            _subscription: subscription,
        });
        self.touch(ix);
        self.changed(cx);
    }

    /// The field on card `ix`, when it asks for the reason.
    pub fn refusal_input(&self, ix: usize) -> Option<&Entity<InputState>> {
        self.refusal
            .as_ref()
            .filter(|refusal| refusal.ix == ix)
            .map(|refusal| &refusal.input)
    }

    /// Back to the choices.
    pub fn cancel_refusal(&mut self, cx: &mut Context<Self>) {
        self.end_refusal(cx);
        self.changed(cx);
    }

    fn end_refusal(&mut self, cx: &mut Context<Self>) {
        if let Some(refusal) = self.refusal.take() {
            self.touch(refusal.ix);
            // The field goes, and the keys with it.
            cx.emit(SessionEvent::RefusalEnded {
                focus: refusal.input.read(cx).focus_handle(cx),
            });
        }
    }

    /// Drops the field once its card was answered some other way.
    pub(super) fn follow_refusal(&mut self, cx: &mut Context<Self>) {
        if self
            .refusal
            .as_ref()
            .is_some_and(|r| !self.card_waits(r.ix))
        {
            self.end_refusal(cx);
        }
    }

    /// Esc in the field: denies without a reason while it's empty, so Esc
    /// twice denies; otherwise goes back to the choices.
    pub fn escape_refusal(&mut self, cx: &mut Context<Self>) {
        let empty = |r: &Refusal| r.input.read(cx).value().trim().is_empty();
        if self.refusal.as_ref().is_some_and(empty) {
            self.refuse(cx);
        } else {
            self.cancel_refusal(cx);
        }
    }

    /// Denies with the reason typed, if any.
    pub fn refuse(&mut self, cx: &mut Context<Self>) {
        let Some(refusal) = &self.refusal else {
            return;
        };
        let ix = refusal.ix;
        let reason = refusal.input.read(cx).value().trim().to_string();
        let reason = (!reason.is_empty()).then_some(reason);
        match self.record.items.get(ix) {
            Some(ChatItem::Plan { .. }) => self.keep_planning(ix, reason, cx),
            _ => self.deny_permission(ix, reason, cx),
        }
    }

    /// Denies permission card `ix`, telling the agent `reason`: in the denial
    /// when the harness can carry it, else as a message straight after. Either
    /// way it shows as your message.
    pub fn deny_permission(&mut self, ix: usize, reason: Option<String>, cx: &mut Context<Self>) {
        let Some(reason) = reason else {
            return self.respond_permission(ix, PermissionChoice::Deny, cx);
        };
        if !self.card_waits(ix) {
            return;
        }
        if self.denial_carries_text() {
            let message = format!("The user denied this action and said: {reason}");
            self.deny(ix, message, cx);
            self.show_reason(reason, cx);
            return;
        }
        self.respond_permission(ix, PermissionChoice::Deny, cx);
        if self.busy {
            self.queue.push(reason.into());
            self.as_yours(cx, |s, cx| s.steer_running(s.queue.len() - 1, cx));
        } else {
            cx.emit(SessionEvent::SendReply { text: reason });
        }
    }

    /// Sends plan card `ix` back, telling the agent the `feedback`.
    pub fn keep_planning(&mut self, ix: usize, feedback: Option<String>, cx: &mut Context<Self>) {
        let Some(feedback) = feedback else {
            return self.respond_plan(ix, None, cx);
        };
        if !self.card_waits(ix) {
            return;
        }
        if !self.busy {
            // The turn that proposed it is over.
            self.respond_plan(ix, None, cx);
            cx.emit(SessionEvent::SendReply { text: feedback });
        } else if self.denial_carries_text() {
            self.record.final_plan = None;
            let message = format!(
                "The user wants to keep planning. Revise the plan with their feedback, then \
propose it again: {feedback}"
            );
            self.deny(ix, message, cx);
            self.show_reason(feedback, cx);
        } else {
            self.queue.insert(0, feedback.into());
            self.steering = true;
            self.respond_plan(ix, None, cx);
        }
    }

    fn card_waits(&self, ix: usize) -> bool {
        matches!(
            self.record.items.get(ix),
            Some(
                ChatItem::Permission {
                    decision: Decision::Pending,
                    ..
                } | ChatItem::Plan {
                    decision: Decision::Pending,
                    ..
                }
            )
        )
    }

    fn denial_carries_text(&self) -> bool {
        self.busy
            && self.process.is_some()
            && harnesses::get(self.record.setup.harness).denial_carries_text()
    }

    /// Turns card `ix` down with `message`; the turn goes on.
    fn deny(&mut self, ix: usize, message: String, cx: &mut Context<Self>) {
        let Some(
            ChatItem::Permission {
                request_id,
                decision,
                ..
            }
            | ChatItem::Plan {
                request_id,
                decision,
                ..
            },
        ) = self.record.items.get_mut(ix)
        else {
            return;
        };
        *decision = Decision::Denied;
        if let Some(p) = &self.process {
            p.respond_permission(
                request_id,
                PermissionDecision::Deny {
                    message,
                    interrupt: false,
                },
            );
        }
        self.after_decision(ix, cx);
    }

    /// Shows a reason the denial carried as your message.
    fn show_reason(&mut self, text: String, cx: &mut Context<Self>) {
        self.as_yours(cx, |s, cx| {
            s.push(ChatItem::User {
                text,
                presentation: None,
                attachments: Vec::new(),
                at: Some(Utc::now()),
            });
            s.changed(cx);
            s.save();
        });
    }
}
