//! Pieces of the settings forms and editors: text inputs that clear the
//! form's error as they're edited, labelled fields, the card a form sits in,
//! its Cancel and Save buttons, and the heading of a list of things to edit.

use crate::design::px;
use gpui_kit::component::{
    Icon, IconName, Sizable as _, StyledExt as _, Theme,
    button::{Button, ButtonVariants as _},
    h_flex,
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
        .when_some(hint, |d, hint| d.child(muted(hint, theme)))
}

/// A form's or a row's error: small text in the danger color.
pub(crate) fn error_line(text: impl IntoElement, theme: &Theme) -> Div {
    div().text_xs().text_color(theme.danger).child(text)
}

/// A secondary line: small muted text.
pub(crate) fn muted(text: impl IntoElement, theme: &Theme) -> Div {
    div()
        .text_xs()
        .text_color(theme.muted_foreground)
        .child(text)
}

/// A bordered card for one item of a settings list: a device, a sandbox, a
/// tool group.
pub(crate) fn item_card(theme: &Theme) -> Div {
    v_flex()
        .gap_2()
        .p_3()
        .rounded(theme.radius_lg)
        .border_1()
        .border_color(theme.border)
}

/// The card a settings form sits in, headed by `title`.
pub(crate) fn form_card(title: impl Into<SharedString>, theme: &Theme) -> Div {
    v_flex()
        .gap_3()
        .p_4()
        .rounded(theme.radius_lg)
        .border_1()
        .border_color(theme.border)
        .bg(theme.sidebar)
        .child(div().text_sm().font_semibold().child(title.into()))
}

/// A form's Cancel (or Revert) button.
pub(crate) fn cancel_button(id: impl Into<ElementId>, label: &'static str) -> Button {
    crate::design::button(id).label(label).small().secondary()
}

/// A form's Save (or Add) button.
pub(crate) fn save_button(id: impl Into<ElementId>, label: &'static str) -> Button {
    crate::design::button(id).label(label).small().primary()
}

/// The end of a settings editor: its error, then "Unsaved changes" when
/// `unsaved`, and the buttons on the right.
pub(crate) fn editor_footer(
    error: Option<String>,
    unsaved: bool,
    cancel: Option<Button>,
    save: Button,
    theme: &Theme,
) -> impl IntoIterator<Item = AnyElement> {
    let error = error.map(|err| {
        div()
            .text_xs()
            .text_color(theme.danger)
            .child(err)
            .into_any_element()
    });
    let buttons = h_flex()
        .gap_2()
        .justify_end()
        .when(unsaved, |d| {
            d.child(
                div()
                    .flex_1()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child("Unsaved changes"),
            )
        })
        .children(cancel)
        .child(save)
        .into_any_element();
    error.into_iter().chain([buttons])
}

/// A provider form's error and its Cancel and Save buttons.
pub(crate) fn form_footer<V: 'static>(
    id: &'static str,
    editing: bool,
    error: Option<String>,
    theme: &Theme,
    cx: &mut Context<V>,
    cancel: fn(&mut V),
    save: fn(&mut V, &mut Window, &mut Context<V>),
) -> impl IntoIterator<Item = AnyElement> {
    let cancel = cancel_button(SharedString::from(format!("{id}-cancel")), "Cancel").on_click(
        cx.listener(move |this, _, _, cx| {
            cancel(this);
            cx.notify();
        }),
    );
    let label = if editing { "Save" } else { "Add and connect" };
    let save = save_button(SharedString::from(format!("{id}-save")), label)
        .on_click(cx.listener(move |this, _, window, cx| save(this, window, cx)));
    editor_footer(error, false, Some(cancel), save, theme)
}

/// The heading of a list of things to edit: its title, and a + button that
/// starts a new one.
pub(crate) fn list_header<V: 'static>(
    title: &'static str,
    id: &'static str,
    tooltip: &'static str,
    theme: &Theme,
    cx: &Context<V>,
    add: impl Fn(&mut V, &mut Window, &mut Context<V>) + 'static,
) -> Div {
    h_flex()
        .pb_1()
        .justify_between()
        .child(
            div()
                .text_xs()
                .font_medium()
                .text_color(theme.muted_foreground)
                .child(title),
        )
        .child(
            crate::design::compact_button(id)
                .icon(IconName::Plus)
                .xsmall()
                .ghost()
                .tooltip(tooltip)
                .on_click(cx.listener(move |this, _, window, cx| add(this, window, cx))),
        )
}

/// The row under a list standing for the one being added.
pub(crate) fn adding_row(label: &'static str, height: Pixels, theme: &Theme) -> Div {
    h_flex()
        .h(height)
        .px_2()
        .gap_2()
        .rounded(theme.radius)
        .bg(theme.sidebar_accent)
        .text_sm()
        .font_medium()
        .child(Icon::new(IconName::Plus).size(px(12.)))
        .child(label)
}
