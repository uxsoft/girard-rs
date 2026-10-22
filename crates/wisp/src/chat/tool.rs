use super::*;

pub(super) struct ToolRow {
    /// The tool's name, without any MCP prefix.
    pub name: String,
    /// The MCP server the tool belongs to, if any.
    pub server: Option<String>,
    /// One line describing the call's input.
    pub summary: String,
    pub has_result: bool,
    pub images: Vec<SavedImage>,
    pub is_error: bool,
    pub nested: bool,
}
pub(super) fn render(
    session: &Entity<Session>,
    ix: usize,
    row: ToolRow,
    cx: &mut App,
) -> AnyElement {
    let s = session.read(cx);
    let theme = cx.theme().clone();
    let ToolRow {
        name,
        server,
        summary,
        has_result,
        images,
        is_error,
        nested,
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
                .child(
                    Icon::new(if expanded {
                        IconName::ChevronDown
                    } else {
                        IconName::ChevronRight
                    })
                    .xsmall(),
                )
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
        .when(expanded, |d| {
            d.child(
                v_flex()
                    .gap_1()
                    .pl_2()
                    .children(
                        part_view(session, ix, TextPart::ToolInput, cx).map(|view| {
                            mono_frame(cx).child(TextView::new(&view).selectable(true))
                        }),
                    )
                    .children(
                        part_view(session, ix, TextPart::ToolOutput, cx).map(|view| {
                            mono_frame(cx)
                                .child(TextView::new(&view).selectable(true))
                                .when(is_error, |d| d.text_color(theme.danger))
                        }),
                    ),
            )
        })
        .into_any_element()
}
