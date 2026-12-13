//! The card above the composer when messages wait for the user to send them
//! on.

use super::*;
use crate::design::px;
use crate::session::{Paused, Why};

/// What the card says: what happened, then what waits for it.
fn paused_text(paused: Paused) -> (&'static str, String) {
    let messages = match paused.waiting {
        1 => "1 message is".to_string(),
        n => format!("{n} messages are"),
    };
    match paused.why {
        Why::Failed => ("The turn failed", format!("{messages} waiting")),
        Why::Stopped => ("Stopped", format!("{messages} waiting")),
        Why::Restarted => (
            "Not sent yet",
            match paused.waiting {
                1 => "1 message was waiting when Girard closed".into(),
                n => format!("{n} messages were waiting when Girard closed"),
            },
        ),
    }
}

impl Workspace {
    /// Says why the queue waits, and offers to send it on.
    pub(super) fn render_paused(
        &self,
        paused: Paused,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (what, waiting) = paused_text(paused);
        let send = design::compact_button("send-queue")
            .small()
            .when(!paused.retry, |b| b.primary())
            .when(paused.retry, |b| b.label("Skip and send queue"))
            .when(!paused.retry, |b| b.label("Send queue"))
            .tooltip("Send the waiting messages, one a turn")
            .on_click(cx.listener(|this, _, window, cx| this.resume_queue(window, cx)));
        h_flex()
            .id("queue-paused")
            .w_full()
            .flex_wrap()
            .gap_2()
            .items_center()
            .pl_3()
            .pr_2()
            .py_2()
            .rounded(px(9.))
            .border_1()
            .border_color(theme.border)
            .bg(theme.background)
            .child(
                div()
                    .text_sm()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(what),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(waiting),
            )
            .when(paused.retry, |d| {
                d.child(
                    design::compact_button("retry-turn")
                        .small()
                        .primary()
                        .icon(Icon::new(Lucide::RotateCw))
                        .label("Retry turn")
                        .tooltip("Send the message that failed again, then the waiting ones")
                        .on_click(cx.listener(|this, _, window, cx| {
                            if let Some(session) = this.active.clone() {
                                this.retry_turn(&session, window, cx);
                            }
                        })),
                )
            })
            .child(send)
            .into_any_element()
    }

    /// Sends the message whose turn failed in `session` again.
    pub(super) fn retry_turn(
        &mut self,
        session: &Entity<Session>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.fill_missing_model(cx);
        match self.spawn_context(session, cx) {
            Ok(ctx) => session.update(cx, |s, cx| s.as_yours(cx, |s, cx| s.retry_turn(&ctx, cx))),
            Err(err) => window.push_notification(err, cx),
        }
    }

    /// Sends the active conversation's waiting messages on.
    fn resume_queue(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(session) = self.active.clone() else {
            return;
        };
        self.fill_missing_model(cx);
        match self.spawn_context(&session, cx) {
            Ok(ctx) => session.update(cx, |s, cx| s.as_yours(cx, |s, cx| s.resume_queue(&ctx, cx))),
            Err(err) => window.push_notification(err, cx),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Paused, Why, paused_text};

    #[::core::prelude::v1::test]
    fn the_card_says_what_happened_and_how_many_wait() {
        let text = |why, waiting| {
            let (what, rest) = paused_text(Paused {
                why,
                retry: false,
                waiting,
            });
            format!("{what} · {rest}")
        };
        assert_eq!(
            text(Why::Failed, 2),
            "The turn failed · 2 messages are waiting"
        );
        assert_eq!(text(Why::Stopped, 1), "Stopped · 1 message is waiting");
        assert_eq!(
            text(Why::Restarted, 1),
            "Not sent yet · 1 message was waiting when Girard closed"
        );
    }
}
