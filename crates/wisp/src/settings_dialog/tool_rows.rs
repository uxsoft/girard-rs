use gpui_kit::component::{accordion::Accordion, switch::Switch};

use super::*;
use crate::{
    local_server::{SEARCH_GROUP, TOOL_GROUPS},
    wisp_tools,
};

impl SettingsDialog {
    pub(super) fn render_wisp_tools(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let this = cx.entity().downgrade();
        let browser_status = browser_status(cx);
        let accordion = TOOL_GROUPS.iter().enumerate().fold(
            // Separate cards rather than one card split by dividers.
            Accordion::new("wisp-tools")
                .bordered(false)
                .gap_2()
                .multiple(true)
                .on_toggle_click(move |open, _, cx| {
                    this.update(cx, |this, cx| {
                        this.tools_open = open.iter().copied().collect();
                        cx.notify();
                    })
                    .ok();
                }),
            |accordion, (ix, group)| {
                let on = wisp_tools::enabled(group.id, cx);
                let id = group.id;
                accordion.item(|item| {
                    item.open(self.tools_open.contains(&ix))
                        .border_1()
                        .border_color(theme.border)
                        .rounded(theme.radius_lg)
                        .title(
                            h_flex()
                                .w_full()
                                .gap_3()
                                .child(
                                    v_flex()
                                        .flex_1()
                                        .min_w_0()
                                        .child(div().text_sm().font_medium().child(group.name))
                                        .child(
                                            div()
                                                .text_xs()
                                                .font_normal()
                                                .text_color(theme.muted_foreground)
                                                .child(group.description),
                                        ),
                                )
                                .child(
                                    Switch::new(("tool-group", ix))
                                        .checked(on)
                                        .small()
                                        .tooltip(if on { "Enabled" } else { "Disabled" })
                                        .on_click(cx.listener(
                                            move |_, checked: &bool, window, cx| {
                                                // Toggling must not also expand the group.
                                                cx.stop_propagation();
                                                wisp_tools::set_enabled(id, *checked, window, cx);
                                                cx.notify();
                                            },
                                        )),
                                ),
                        )
                        // The browser tools come from chrome-devtools-mcp: what they need.
                        .when(group.tools.is_empty(), |item| {
                            item.child(
                                div()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(browser_status.clone()),
                            )
                        })
                        .when(id == SEARCH_GROUP, |item| {
                            item.child(self.render_search_settings(theme, cx))
                        })
                        .child(v_flex().gap_2().children(group.tools.iter().map(|tool| {
                            let description = tool.description;
                            let tool = tool.name;
                            let tool_on = wisp_tools::enabled(tool, cx);
                            h_flex()
                                .gap_3()
                                .child(
                                    v_flex()
                                        .flex_1()
                                        .min_w_0()
                                        .gap_0p5()
                                        .child(
                                            div()
                                                .text_xs()
                                                .font_family(theme.mono_font_family.clone())
                                                .text_color(if on && tool_on {
                                                    theme.foreground
                                                } else {
                                                    theme.muted_foreground
                                                })
                                                .child(tool),
                                        )
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(theme.muted_foreground)
                                                .child(description),
                                        ),
                                )
                                .child(
                                    Switch::new(SharedString::from(format!("tool-{tool}")))
                                        .checked(tool_on)
                                        .disabled(!on)
                                        .small()
                                        .tooltip(if !on {
                                            "The group is off"
                                        } else if tool_on {
                                            "Enabled"
                                        } else {
                                            "Disabled"
                                        })
                                        .on_click(cx.listener(
                                            move |_, checked: &bool, window, cx| {
                                                wisp_tools::set_enabled(tool, *checked, window, cx);
                                                cx.notify();
                                            },
                                        )),
                                )
                        })))
                })
            },
        );
        v_flex()
            .gap_2()
            .child(div().text_sm().text_color(theme.muted_foreground).child(
                "Tools Wisp gives the agents in your projects and your assistants. Changes apply to \
                 new sessions; turned-off tools are refused right away.",
            ))
            .child(accordion)
            .into_any_element()
    }
}

/// Which browser the canvas runs and whether Node.js can run the agents'
/// browser tools.
fn browser_status(_cx: &mut App) -> SharedString {
    let browser = format!("built-in Chromium {}", gpui_web::chromium_version());
    let node = if crate::canvas::browser::npx().is_some() {
        "npx found"
    } else {
        "npx not found, install Node.js"
    };
    format!("Browser: {browser} · Node.js: {node}").into()
}
