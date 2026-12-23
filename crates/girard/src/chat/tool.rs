use super::*;
use crate::file_ref::FileRef;

pub(super) struct ToolRow {
    /// The tool's name, without any MCP prefix.
    pub name: String,
    /// The MCP server the tool belongs to, if any.
    pub server: Option<String>,
    /// One line describing the call's input.
    pub summary: String,
    /// The file `summary` names.
    pub file: Option<FileRef>,
    pub has_result: bool,
    pub images: Vec<SavedImage>,
    pub is_error: bool,
    pub nested: bool,
    /// The subagent this call launched, which the canvas can show.
    pub inspect: Option<String>,
}
pub(super) fn render(
    session: &Entity<Session>,
    ix: usize,
    row: ToolRow,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let s = session.read(cx);
    let theme = cx.theme().clone();
    let ToolRow {
        name,
        server,
        summary,
        file,
        has_result,
        images,
        is_error,
        nested,
        inspect,
    } = row;
    let expanded = s.expanded.contains(&ix);
    let busy = s.is_busy();
    let toggle = {
        let session = session.clone();
        move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
            session.update(cx, |s, cx| s.toggle_expanded(ix, cx));
        }
    };
    let status: AnyElement = match (has_result, is_error) {
        (false, _) if busy => crate::design::stepped_spinner(theme.foreground).into_any_element(),
        (false, _) => Icon::new(IconName::Minus)
            .xsmall()
            .text_color(theme.muted_foreground)
            .into_any_element(),
        (true, true) => Icon::new(IconName::CircleX)
            .xsmall()
            .text_color(theme.danger)
            .into_any_element(),
        (true, false) => Icon::new(IconName::Check)
            .xsmall()
            .text_color(theme.success)
            .into_any_element(),
    };
    let summary = match file {
        Some(file) => {
            let path = peek::PathText {
                file,
                cwd: s.record.cwd.clone(),
                session: session.downgrade(),
                link: None,
            };
            let accent = crate::design::brand(cx).accent_text;
            let draw = |found: bool, d: Stateful<Div>| {
                d.max_w_full()
                    .truncate()
                    .when(found, |d| d.hover(|d| d.text_color(accent).underline()))
                    .child(summary)
            };
            let id = SharedString::from(format!("tool-path-{ix}"));
            h_flex()
                .w_full()
                .child(path.render(id, draw, window, cx))
                .into_any_element()
        }
        None => summary.into_any_element(),
    };
    v_flex()
        .w_full()
        .gap_1()
        .when(nested, |d| d.pl_6())
        .child(
            h_flex()
                .id(("tool", ix))
                .w_full()
                .gap_2()
                .px_2()
                .py_1()
                .rounded(theme.radius)
                .cursor_pointer()
                .hover(|s| s.bg(theme.muted))
                .text_xs()
                .child(status)
                .when_some(server, |d, server| {
                    d.child(
                        div()
                            .flex_shrink_0()
                            .text_color(theme.muted_foreground)
                            .child(format!("{server} ·")),
                    )
                })
                .child(
                    div()
                        .flex_shrink_0()
                        .font_semibold()
                        .text_color(theme.foreground)
                        .child(name.clone()),
                )
                .child(
                    div()
                        .flex_1()
                        .overflow_hidden()
                        .text_ellipsis()
                        .whitespace_nowrap()
                        .font_family(theme.mono_font_family.clone())
                        .text_color(theme.muted_foreground)
                        .child(summary),
                )
                .when_some(inspect, |d, launch_id| {
                    let session = session.clone();
                    d.child(
                        crate::design::compact_button(("tool-inspect", ix))
                            .label("Inspect")
                            .xsmall()
                            .ghost()
                            .h(px(20.))
                            .tooltip("Show what this subagent did in the canvas")
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                session.update(cx, |s, cx| {
                                    s.open_subagent(Some(launch_id.clone()), cx)
                                });
                            }),
                    )
                })
                .child(crate::motion::chevron(("tool", ix), expanded, window, cx).xsmall())
                .on_click(toggle),
        )
        .when(!images.is_empty(), |d| {
            d.child(
                h_flex().flex_wrap().gap_2().pl_2().children(
                    images
                        .iter()
                        .enumerate()
                        .map(|(i, image)| thumbnail(session, (ix, i), image, cx)),
                ),
            )
        })
        .children(crate::motion::reveal(
            ("tool-body", ix),
            expanded,
            window,
            cx,
            |window, cx| {
                let edited = session.read(cx).edit_paths(ix);
                let input = if edited.is_empty() {
                    part_view(session, ix, TextPart::ToolInput, cx).map(|view| {
                        mono_frame(cx)
                            .child(crate::markdown::plain_view(TextView::new(&view)))
                            .into_any_element()
                    })
                } else {
                    Some(edit::render(session, ix, edited, !has_result, window, cx))
                };
                v_flex()
                    .gap_1()
                    .pl_2()
                    .children(input)
                    .children(
                        part_view(session, ix, TextPart::ToolOutput, cx).map(|view| {
                            mono_frame(cx)
                                .child(crate::markdown::plain_view(TextView::new(&view)))
                                .when(is_error, |d| d.text_color(theme.danger))
                        }),
                    )
                    .into_any_element()
            },
        ))
        .into_any_element()
}
