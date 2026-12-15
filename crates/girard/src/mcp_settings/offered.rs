//! The lists of what a running server offers: tools, skills and prompts.

use super::*;

/// Skills or prompts as a bordered list: the name, then what it does; six,
/// then how many more, with their names in a tooltip.
pub(super) fn offered_list(id: &str, items: &[Offered], theme: &Theme) -> AnyElement {
    const SHOWN: usize = 6;
    let rest = items.len().saturating_sub(SHOWN);
    let more: SharedString = items
        .iter()
        .skip(SHOWN)
        .map(|i| i.name.as_str())
        .collect::<Vec<_>>()
        .join(", ")
        .into();
    let shown = items.len().min(SHOWN);
    v_flex()
        .ml(px(30.))
        .rounded(theme.radius)
        .border_1()
        .border_color(theme.border)
        .children(items.iter().take(SHOWN).enumerate().map(|(ix, item)| {
            h_flex()
                .gap_2p5()
                .items_start()
                .px_2p5()
                .py_2()
                .when(ix + 1 < shown || rest > 0, |d| {
                    d.border_b_1().border_color(theme.border)
                })
                .child(
                    div()
                        .w(crate::design::layout_px(160.))
                        .flex_shrink_0()
                        .text_xs()
                        .font_family(theme.mono_font_family.clone())
                        .truncate()
                        .child(item.name.clone()),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .whitespace_normal()
                        .child(item.description.clone()),
                )
        }))
        .when(rest > 0, |d| {
            d.child(
                div()
                    .id(SharedString::from(format!("mcp-offered-more-{id}")))
                    .px_2p5()
                    .py_1p5()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(format!("+{rest} more"))
                    .tooltip(move |window, cx| {
                        gpui_kit::component::tooltip::Tooltip::new(more.clone()).build(window, cx)
                    }),
            )
        })
        .into_any_element()
}

/// The names of a server's tools, the first few as chips.
pub(super) fn tool_chips(id: &str, tools: &[String], theme: &Theme) -> AnyElement {
    const SHOWN: usize = 6;
    let rest = tools.len().saturating_sub(SHOWN);
    let all = tools.join(", ");
    h_flex()
        .pl(px(30.))
        .flex_wrap()
        .gap_1()
        .children(tools.iter().take(SHOWN).map(|tool| {
            div()
                .px_1p5()
                .py_0p5()
                .rounded(theme.radius)
                .bg(theme.muted)
                .text_xs()
                .font_family(theme.mono_font_family.clone())
                .text_color(theme.muted_foreground)
                .child(tool.clone())
        }))
        .when(rest > 0, |d| {
            d.child(
                div()
                    .id(SharedString::from(format!("mcp-tools-{id}")))
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(format!("+{rest} more"))
                    .tooltip(move |window, cx| {
                        gpui_kit::component::tooltip::Tooltip::new(all.clone()).build(window, cx)
                    }),
            )
        })
        .into_any_element()
}
