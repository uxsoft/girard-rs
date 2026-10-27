//! Pieces of the settings forms: text inputs that clear the form's error as
//! they're edited, and labelled fields.

use gpui_kit::component::StyledExt as _;
use gpui_kit::component::{
    Theme,
    input::{InputEvent, InputState},
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

/// A text input showing `placeholder` until filled, starting at `value`.
pub(crate) fn input<V: 'static>(
    placeholder: &str,
    value: impl Into<SharedString>,
    masked: bool,
    window: &mut Window,
    cx: &mut Context<V>,
) -> Entity<InputState> {
    let placeholder = placeholder.to_string();
    let value = value.into();
    cx.new(|cx| {
        InputState::new(window, cx)
            .placeholder(placeholder)
            .masked(masked)
            .default_value(value)
    })
}

/// Calls `clear_error` on every edit, redrawing when it returns true, and
/// `on_enter`, when given, on Enter.
pub(crate) fn watch<V: 'static>(
    state: &Entity<InputState>,
    clear_error: fn(&mut V) -> bool,
    on_enter: Option<fn(&mut V, &mut Window, &mut Context<V>)>,
    window: &mut Window,
    cx: &mut Context<V>,
) -> Subscription {
    cx.subscribe_in(
        state,
        window,
        move |this, _, event, window, cx| match event {
            InputEvent::Change => {
                if clear_error(this) {
                    cx.notify();
                }
            }
            InputEvent::PressEnter { .. } => {
                if let Some(on_enter) = on_enter {
                    on_enter(this, window, cx);
                }
            }
            _ => {}
        },
    )
}

/// A form field: its label above the input, and an optional hint below.
pub(crate) fn field(
    label: &'static str,
    hint: Option<&'static str>,
    input: impl IntoElement,
    theme: &Theme,
) -> Div {
    v_flex()
        .gap_1()
        .child(div().text_sm().font_medium().child(label))
        .child(input)
        .when_some(hint, |d, hint| {
            d.child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(hint),
            )
        })
}
