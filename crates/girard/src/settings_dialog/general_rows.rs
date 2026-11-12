//! The General section: which notifications to send, and the terminal font.

use super::*;
use crate::design;
use crate::notifications::{self, Alert};

const ALERTS: [(&str, Alert, &str); 3] = [
    ("finished", Alert::Finished, "A session finishes its turn"),
    (
        "needs-input",
        Alert::NeedsInput,
        "A session needs your input",
    ),
    ("failed", Alert::Failed, "A session fails"),
];

impl SettingsDialog {
    pub(super) fn render_general(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let heading = |title: &'static str| div().text_sm().font_medium().child(title);

        let prefs = notifications::preference(cx);
        let alerts = v_flex()
            .gap_2()
            .children(ALERTS.into_iter().map(|(id, alert, label)| {
                Checkbox::new(SharedString::from(format!("notify-{id}")))
                    .checked(*prefs.event(alert))
                    .disabled(!prefs.enabled)
                    .label(label)
                    .on_click(cx.listener(move |_, checked: &bool, window, cx| {
                        let mut prefs = notifications::preference(cx);
                        *prefs.event_mut(alert) = *checked;
                        notifications::set(prefs, window, cx);
                        cx.notify();
                    }))
            }));
        let notifications = v_flex()
            .gap_3()
            .child(
                h_flex()
                    .justify_between()
                    .child(heading("Notifications"))
                    .child(
                        design::switch("notifications", cx)
                            .checked(prefs.enabled)
                            .small()
                            .tooltip(if prefs.enabled { "On" } else { "Off" })
                            .on_click(cx.listener(move |_, checked: &bool, window, cx| {
                                let prefs = notifications::NotificationPrefs {
                                    enabled: *checked,
                                    ..notifications::preference(cx)
                                };
                                notifications::set(prefs, window, cx);
                                cx.notify();
                            })),
                    ),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child("Only while you're looking at something else. Notify me when:"),
            )
            .child(alerts);

        v_flex()
            .gap_6()
            .child(notifications)
            .child(self.render_terminal_font(theme, cx))
            .into_any_element()
    }
}
