//! The To-dos tab: the open session's task list, as its agent keeps it with
//! its own to-do tool (see [`crate::todos`]). Read-only; the agent owns it.

use crate::design::px;
use gpui_kit::assets::IconName as Lucide;
use gpui_kit::component::{
    ActiveTheme as _, Icon, Sizable as _, StyledExt as _, Theme, h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::todos::{Todo, TodoStatus};

/// One item: its status icon and text, struck through once completed. The
/// in-progress item is emphasized and, when `detail`, shows what the agent is
/// doing beneath it.
pub(crate) fn todo_row(todo: &Todo, detail: bool, theme: &Theme, accent: Hsla) -> Div {
    let (icon, color) = match todo.status {
        TodoStatus::Pending => (Lucide::Circle, theme.muted_foreground),
        TodoStatus::InProgress => (Lucide::CircleDot, accent),
        TodoStatus::Completed => (Lucide::CircleCheck, theme.muted_foreground),
    };
    let in_progress = todo.status == TodoStatus::InProgress;
    let activity = (detail && in_progress && todo.active_form != todo.content)
        .then(|| todo.active_form.clone());
    h_flex()
        .gap_2()
        .items_start()
        .text_sm()
        .child(Icon::new(icon).xsmall().mt_0p5().text_color(color))
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .child(
                    div()
                        .when(todo.status == TodoStatus::Completed, |d| {
                            d.line_through().text_color(theme.muted_foreground)
                        })
                        .when(in_progress, |d| d.font_medium())
                        .child(todo.content.clone()),
                )
                .children(activity.map(|activity| {
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(activity)
                })),
        )
}

/// The tab's body for a session titled `title`, whose agent is working when
/// `busy`.
pub fn render(todos: Option<&[Todo]>, busy: bool, title: &str, cx: &App) -> AnyElement {
    let theme = cx.theme();
    let Some(todos) = todos.filter(|t| !t.is_empty()) else {
        return v_flex()
            .flex_1()
            .items_center()
            .justify_center()
            .gap_2()
            .p_4()
            .child(
                Icon::new(Lucide::ListChecks)
                    .size(px(32.))
                    .text_color(theme.muted_foreground),
            )
            .child(div().font_semibold().child("No to-dos yet"))
            .child(
                div()
                    .text_xs()
                    .text_center()
                    .text_color(theme.muted_foreground)
                    .child("Agents list their plan's steps here as they work."),
            )
            .into_any_element();
    };
    let accent = crate::design::brand(cx).accent;
    let done = todos
        .iter()
        .filter(|t| t.status == TodoStatus::Completed)
        .count();
    let total = todos.len();
    let status = if done == total {
        "All done".to_string()
    } else if busy {
        format!("{done} of {total} done · working")
    } else {
        format!("{done} of {total} done")
    };

    let header = v_flex()
        .gap_1p5()
        .child(
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .truncate()
                .child(title.to_string()),
        )
        .child(div().text_sm().font_semibold().child(status))
        .child(
            div()
                .h(px(4.))
                .w_full()
                .rounded_full()
                .bg(theme.muted)
                .child(
                    div()
                        .h_full()
                        .rounded_full()
                        .bg(accent)
                        .w(relative(done as f32 / total as f32)),
                ),
        );

    v_flex()
        .id("todo-panel")
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .gap_4()
        .px_4()
        .py_3()
        .child(header)
        .child(
            v_flex()
                .gap_2()
                .children(todos.iter().map(|todo| todo_row(todo, true, theme, accent))),
        )
        .into_any_element()
}
