use super::*;

pub(super) struct ToolRow {
    pub name: String,
    pub input: Value,
    pub result: Option<String>,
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
    let sid = s.record.id.clone();
    let theme = cx.theme().clone();
    let ToolRow {
        name,
        input,
        result,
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
    let summary = one_line(&tool_summary(&name, &input), 110);
    let status: AnyElement = match (&result, is_error) {
        (None, _) if busy => Spinner::new().xsmall().into_any_element(),
        (None, _) => Icon::new(IconName::Minus)
            .xsmall()
            .text_color(theme.muted_foreground)
            .into_any_element(),
        (Some(_), true) => Icon::new(IconName::CircleX)
            .xsmall()
            .text_color(theme.danger)
            .into_any_element(),
        (Some(_), false) => Icon::new(IconName::Check)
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
                .child(
                    div()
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
                h_flex()
                    .flex_wrap()
                    .gap_2()
                    .pl_2()
                    .children(images.iter().enumerate().map(|(i, image)| {
                        thumbnail(format!("tool-image-{sid}-{ix}-{i}").into(), image, cx)
                    })),
            )
        })
        .when(expanded, |d| {
            d.child(
                v_flex()
                    .gap_1()
                    .pl_2()
                    .child(mono_block(clip(&pretty_json(&input), MAX_BLOCK_CHARS), cx))
                    .when_some(result, |d, r| {
                        d.child(
                            mono_block(
                                if r.is_empty() {
                                    "(no output)".into()
                                } else {
                                    clip(&r, MAX_BLOCK_CHARS)
                                },
                                cx,
                            )
                            .when(is_error, |d| d.text_color(theme.danger)),
                        )
                    }),
            )
        })
        .into_any_element()
}
