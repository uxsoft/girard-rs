//! The General section: the interface's size, which notifications to send,
//! the app icon's badge, and the terminal font.

use super::*;
use crate::design::{self, KeyOn, ZoomStep, key_hint, px};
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
            .child(Self::preference_switch(
                "notifications",
                "Notifications",
                prefs.enabled,
                |prefs, on| prefs.enabled = on,
                cx,
            ))
            .child(
                div()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child("Only while you're looking at something else. Notify me when:"),
            )
            .child(alerts);
        let badge = crate::app_badge::SUPPORTED.then(|| {
            v_flex()
                .gap_3()
                .child(Self::preference_switch(
                    "app-icon-badge",
                    "App icon badge",
                    prefs.badge,
                    |prefs, on| prefs.badge = on,
                    cx,
                ))
                .child(div().text_sm().text_color(theme.muted_foreground).child(
                    if cfg!(target_os = "macos") {
                        "How many sessions need you, on Girard's icon in the Dock."
                    } else {
                        "How many sessions need you, on Girard's icon in docks that show \
                             badges, such as KDE Plasma's and Ubuntu's."
                    },
                ))
        });

        v_flex()
            .gap_6()
            .child(Self::interface_size(theme, cx))
            .child(notifications)
            .children(badge)
            .child(self.render_terminal_font(theme, cx))
            .into_any_element()
    }

    fn interface_size(theme: &Theme, cx: &mut Context<Self>) -> Div {
        let percent = design::zoom(cx).percent();
        let os = cx.platform_info().os;
        let key = |key: &'static str| {
            let label = match os {
                OperatingSystem::Mac => format!("⌘{key}"),
                _ => format!("Ctrl {key}"),
            };
            key_hint(label, KeyOn::Plain, cx)
        };
        let step = |id: &'static str, label: &'static str, step: ZoomStep| {
            design::compact_button(id)
                .small()
                .ghost()
                .tooltip(label)
                .accessibility_label(label)
                .on_click(cx.listener(move |_, _, window, cx| {
                    design::zoom_by(step, window, cx);
                    cx.notify();
                }))
        };
        let stepper = h_flex()
            .rounded(theme.radius)
            .bg(theme.secondary)
            .child(
                step("interface-smaller", "Smaller", ZoomStep::Out)
                    .icon(IconName::Minus)
                    .disabled(percent <= design::MIN_ZOOM),
            )
            .child(
                div()
                    .w(px(48.))
                    .text_center()
                    .text_sm()
                    .font_semibold()
                    .child(format!("{percent}%")),
            )
            .child(
                step("interface-larger", "Larger", ZoomStep::In)
                    .icon(IconName::Plus)
                    .disabled(percent >= design::MAX_ZOOM),
            );
        h_flex()
            .justify_between()
            .gap_4()
            .child(
                v_flex()
                    .min_w_0()
                    .gap_1()
                    .child(div().text_sm().font_medium().child("Interface size"))
                    .child(
                        h_flex()
                            .flex_wrap()
                            .gap_1()
                            .text_sm()
                            .text_color(theme.muted_foreground)
                            .child(div().mr_1().child("Text, icons and spacing."))
                            .child(key("+"))
                            .child(key("−"))
                            .child(key("0")),
                    ),
            )
            .child(
                h_flex()
                    .flex_shrink_0()
                    .gap_1()
                    .when(percent != 100, |row| {
                        row.child(
                            step("interface-reset", "Back to 100%", ZoomStep::Reset).label("Reset"),
                        )
                    })
                    .child(stepper),
            )
    }

    /// A block's heading with its switch, which has `set` change the
    /// notification settings.
    fn preference_switch(
        id: &'static str,
        title: &'static str,
        on: bool,
        set: fn(&mut notifications::NotificationPrefs, bool),
        cx: &mut Context<Self>,
    ) -> Div {
        h_flex()
            .justify_between()
            .child(div().text_sm().font_medium().child(title))
            .child(
                design::switch(id, cx)
                    .checked(on)
                    .small()
                    .tooltip(if on { "On" } else { "Off" })
                    .on_click(cx.listener(move |_, checked: &bool, window, cx| {
                        let mut prefs = notifications::preference(cx);
                        set(&mut prefs, *checked);
                        notifications::set(prefs, window, cx);
                        cx.notify();
                    })),
            )
    }
}
