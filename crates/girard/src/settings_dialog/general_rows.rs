//! The General section: the appearance as pictures of the app, which
//! notifications to send, and the terminal font.

use super::*;
use crate::design::{self, Appearance};
use crate::notifications::{self, Alert};

const APPEARANCES: [(&str, Appearance); 3] = [
    ("System", Appearance::System),
    ("Light", Appearance::Light),
    ("Dark", Appearance::Dark),
];

const ALERTS: [(&str, Alert, &str); 3] = [
    ("finished", Alert::Finished, "A session finishes its turn"),
    (
        "needs-input",
        Alert::NeedsInput,
        "A session needs your input",
    ),
    ("failed", Alert::Failed, "A session fails"),
];

/// A miniature of the app in light or dark: sidebar, transcript, composer.
/// The colors are the themes' own (assets/themes/girard.json).
fn miniature(dark: bool) -> Div {
    let (background, sidebar, line) = if dark {
        (rgb(0x1F1F1F), rgb(0x171717), rgb(0x3A3A3A))
    } else {
        (rgb(0xFFFFFF), rgb(0xF4F4F4), rgb(0xDDDDDD))
    };
    let bar = |width: f32, height: f32| div().h(px(height)).w(px(width)).rounded_full().bg(line);
    h_flex()
        .size_full()
        .bg(background)
        .child(
            v_flex()
                .w(px(30.))
                .h_full()
                .p_1p5()
                .gap_1()
                .bg(sidebar)
                .child(
                    div()
                        .h(px(4.))
                        .w(px(16.))
                        .rounded_full()
                        .bg(rgb(design::ACCENT)),
                )
                .child(bar(18., 4.))
                .child(bar(18., 4.)),
        )
        .child(
            v_flex()
                .flex_1()
                .p_2()
                .gap_1()
                .child(bar(48., 5.))
                .child(bar(64., 5.))
                .child(bar(36., 5.))
                .child(div().flex_1())
                .child(
                    div()
                        .h(px(12.))
                        .w_full()
                        .rounded(px(3.))
                        .border_1()
                        .border_color(line),
                ),
        )
}

impl SettingsDialog {
    pub(super) fn render_general(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let heading = |title: &'static str| div().text_sm().font_medium().child(title);
        let current = design::preference(cx);
        let brand = design::brand(cx);
        let appearance =
            h_flex()
                .gap_3()
                .children(APPEARANCES.into_iter().map(|(label, value)| {
                    let selected = current == value;
                    let picture = match value {
                        Appearance::System => h_flex()
                            .size_full()
                            .child(
                                div()
                                    .w_1_2()
                                    .h_full()
                                    .overflow_hidden()
                                    .child(miniature(false)),
                            )
                            .child(
                                div()
                                    .w_1_2()
                                    .h_full()
                                    .overflow_hidden()
                                    .child(miniature(true)),
                            ),
                        Appearance::Light => miniature(false),
                        Appearance::Dark => miniature(true),
                    };
                    Button::new(label)
                        .ghost()
                        .p_1()
                        .h_auto()
                        .child(
                            v_flex()
                                .gap_1p5()
                                .child(
                                    div()
                                        .w(px(132.))
                                        .h(px(84.))
                                        .rounded(theme.radius)
                                        .overflow_hidden()
                                        .border_2()
                                        .border_color(if selected {
                                            brand.accent
                                        } else {
                                            theme.border
                                        })
                                        .child(picture),
                                )
                                .child(
                                    div()
                                        .text_sm()
                                        .when(selected, |d| d.font_medium())
                                        .when(!selected, |d| d.text_color(theme.muted_foreground))
                                        .child(label),
                                ),
                        )
                        .on_click(cx.listener(move |_, _, window, cx| {
                            design::set_appearance(value, window, cx);
                            cx.notify();
                        }))
                }));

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
                        design::switch("notifications")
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
            .child(
                v_flex()
                    .gap_3()
                    .child(heading("Appearance"))
                    .child(appearance),
            )
            .child(notifications)
            .child(self.render_terminal_font(theme, cx))
            .into_any_element()
    }
}
