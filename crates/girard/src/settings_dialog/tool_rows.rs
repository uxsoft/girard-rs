use crate::design::px;
use gpui_kit::assets::IconName as Lucide;

use super::*;
use crate::{
    girard_tools,
    local_server::{SEARCH_GROUP, TOOL_GROUPS, ToolGroup},
};

/// A group's icon in the grid.
fn group_icon(id: &str) -> Lucide {
    match id {
        "intercom" => Lucide::MessagesSquare,
        "tickets" => Lucide::Kanban,
        "canvas" => Lucide::PanelsTopLeft,
        "browser" => Lucide::Globe,
        "search" => Lucide::Search,
        "skills" => Lucide::BookOpen,
        "wakeups" => Lucide::AlarmClock,
        "microsoft365" => Lucide::Mail,
        "computer" => Lucide::Monitor,
        _ => Lucide::Network,
    }
}

/// How many of a group's tools are on, or what it's made of.
fn tools_label(group: &ToolGroup, on: bool, cx: &App) -> String {
    if !on {
        return "Off".into();
    }
    let all = group.tools.len();
    let enabled = group
        .tools
        .iter()
        .filter(|t| girard_tools::enabled(t.name, cx))
        .count();
    match (enabled, all) {
        (_, 0) => "Chrome DevTools".into(),
        (1, 1) => "1 tool".into(),
        (on, all) if on == all => format!("{all} tools"),
        (on, all) => format!("{on} of {all} tools"),
    }
}

impl SettingsDialog {
    /// A group's card: icon, switch, name, description, how many tools are
    /// on, and "Choose tools…" for the tools one by one.
    fn render_tool_group(&self, ix: usize, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let group = &TOOL_GROUPS[ix];
        let id = group.id;
        let on = girard_tools::enabled(id, cx);
        let open = self.tools_open.contains(&ix);
        v_flex()
            .flex_1()
            .min_w_0()
            .p_3()
            .gap_2()
            .rounded(theme.radius_lg)
            .border_1()
            .border_color(if open {
                theme.foreground.opacity(0.4)
            } else {
                theme.border
            })
            .child(
                h_flex()
                    .justify_between()
                    .child(
                        div()
                            .size(px(32.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(theme.radius)
                            .bg(theme.muted)
                            .child(Icon::new(group_icon(id)).size(px(18.)).text_color(if on {
                                theme.foreground
                            } else {
                                theme.muted_foreground
                            })),
                    )
                    .child(
                        crate::design::switch(("tool-group", ix), cx)
                            .checked(on)
                            .small()
                            .tooltip(if on { "On" } else { "Off" })
                            .on_click(cx.listener(move |_, checked: &bool, window, cx| {
                                girard_tools::set_enabled(id, *checked, window, cx);
                                cx.notify();
                            })),
                    ),
            )
            .child(
                div()
                    .text_sm()
                    .font_semibold()
                    .when(!on, |d| d.text_color(theme.muted_foreground))
                    .child(group.name),
            )
            .child(
                div()
                    .id(("tool-about", ix))
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .line_clamp(2)
                    .child(group.description)
                    .tooltip(move |window, cx| {
                        gpui_kit::component::tooltip::Tooltip::new(group.description)
                            .build(window, cx)
                    }),
            )
            .child(div().flex_1())
            .child(
                h_flex()
                    .justify_between()
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(tools_label(group, on, cx)),
                    )
                    .child(
                        crate::design::compact_button(("tool-choose", ix))
                            .label(if open { "Done" } else { "Choose tools…" })
                            .xsmall()
                            .ghost()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if !this.tools_open.remove(&ix) {
                                    this.tools_open.insert(ix);
                                }
                                cx.notify();
                            })),
                    ),
            )
            .into_any_element()
    }

    /// The open group's tools, one switch each, under its row of cards.
    fn render_tool_list(&self, ix: usize, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let group = &TOOL_GROUPS[ix];
        let on = girard_tools::enabled(group.id, cx);
        v_flex()
            .p_3()
            .gap_2()
            .rounded(theme.radius_lg)
            .bg(theme.sidebar)
            .border_1()
            .border_color(theme.border)
            .child(
                h_flex()
                    .gap_2()
                    .child(Icon::new(group_icon(group.id)).size(px(14.)))
                    .child(div().flex_1().text_sm().font_semibold().child(group.name))
                    .when(!on, |d| {
                        d.child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child("The group is off"),
                        )
                    }),
            )
            // The browser tools come from chrome-devtools-mcp: what they need.
            .when(group.tools.is_empty(), |d| {
                d.child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(self.browser_status.clone()),
                )
            })
            .when(group.id == SEARCH_GROUP, |d| {
                d.child(self.render_search_settings(theme, cx))
            })
            .children(group.tools.iter().map(|tool| {
                let description = tool.description;
                let tool = tool.name;
                let tool_on = girard_tools::enabled(tool, cx);
                h_flex()
                    .gap_3()
                    .pt_2()
                    .border_t_1()
                    .border_color(theme.border)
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
                        crate::design::switch(SharedString::from(format!("tool-{tool}")), cx)
                            .checked(tool_on)
                            .disabled(!on)
                            .xsmall()
                            .tooltip(if !on {
                                "The group is off"
                            } else if tool_on {
                                "On"
                            } else {
                                "Off"
                            })
                            .on_click(cx.listener(move |_, checked: &bool, window, cx| {
                                girard_tools::set_enabled(tool, *checked, window, cx);
                                cx.notify();
                            })),
                    )
            }))
            .into_any_element()
    }

    pub(super) fn render_girard_tools(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let mut grid = v_flex().gap_3();
        for pair in (0..TOOL_GROUPS.len()).collect::<Vec<_>>().chunks(2) {
            let cards: Vec<AnyElement> = pair
                .iter()
                .map(|ix| self.render_tool_group(*ix, theme, cx))
                .collect();
            grid = grid.child(h_flex().gap_3().items_stretch().children(cards));
            // A group's tools open under its row, across both columns.
            for ix in pair {
                if self.tools_open.contains(ix) {
                    grid = grid.child(self.render_tool_list(*ix, theme, cx));
                }
            }
        }
        v_flex()
            .gap_3()
            .child(div().text_sm().text_color(theme.muted_foreground).child(
                "Tools Girard gives the agents. Changes apply to new sessions; turned-off tools \
                 are refused right away.",
            ))
            .child(grid)
            .into_any_element()
    }
}

/// Which browser the canvas runs and whether Node.js can run the agents'
/// browser tools.
pub(super) fn browser_status() -> SharedString {
    let browser = match gpui_web::engine_error() {
        Some(error) => format!("built-in Chromium failed to start ({error})"),
        None => format!("built-in Chromium {}", gpui_web::chromium_version()),
    };
    let node = if crate::canvas::browser::npx().is_some() {
        "npx found"
    } else {
        "npx not found, install Node.js"
    };
    format!("Browser: {browser} · Node.js: {node}").into()
}
