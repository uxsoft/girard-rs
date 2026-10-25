//! The Harnesses section: which coding agent can use which provider, and
//! how, as a table of harnesses against providers.

use gpui_kit::assets::IconName as Lucide;
use gpui_kit::component::tooltip::Tooltip;

use super::*;
use crate::assets::harness_icon;

const PROVIDERS: [ProviderKind; 5] = [
    ProviderKind::ClaudeSubscription,
    ProviderKind::ChatGpt,
    ProviderKind::Copilot,
    ProviderKind::Bedrock,
    ProviderKind::OpenAiCompatible,
];

/// A column's heading: short enough for five columns side by side.
fn column_label(kind: ProviderKind) -> &'static str {
    match kind {
        ProviderKind::ClaudeSubscription => "Claude",
        ProviderKind::ChatGpt => "ChatGPT",
        ProviderKind::Copilot => "Copilot",
        ProviderKind::Bedrock => "Bedrock",
        ProviderKind::OpenAiCompatible => "Endpoints",
    }
}

/// How a harness reaches a provider: its mark, and what the mark means.
fn route_mark(route: Option<Route>) -> (Lucide, &'static str) {
    match route {
        Some(Route::Native) => (Lucide::CircleDot, "Signs in itself"),
        Some(Route::Direct(_)) => (Lucide::ArrowUpRight, "Calls it directly"),
        Some(Route::Gateway(_)) => (Lucide::ArrowLeftRight, "Through Girard's gateway"),
        None => (Lucide::Minus, "Can't use it"),
    }
}

/// The path with the home folder as `~`.
fn tilde(path: &std::path::Path) -> String {
    let path = path.display().to_string();
    match std::env::var("HOME") {
        Ok(home) if !home.is_empty() && path.starts_with(&home) => {
            format!("~{}", &path[home.len()..])
        }
        _ => path,
    }
}

const COLUMN: f32 = 76.;

impl SettingsDialog {
    pub(super) fn render_harnesses(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let hub = self.hub.read(cx);
        let connected: Vec<ProviderKind> = hub
            .providers()
            .iter()
            .filter(|p| matches!(hub.status(p.id()), ProviderStatus::Connected(_)))
            .map(|p| p.kind())
            .collect();
        let dot = || div().size(px(6.)).rounded_full().bg(theme.success);

        let header = h_flex()
            .px_3()
            .py_1p5()
            .gap_2()
            .text_xs()
            .font_medium()
            .border_b_1()
            .border_color(theme.border)
            .child(
                div()
                    .flex_1()
                    .min_w(px(150.))
                    .text_color(theme.muted_foreground)
                    .child("Harness"),
            )
            .children(PROVIDERS.into_iter().map(|p| {
                let on = connected.contains(&p);
                h_flex()
                    .w(px(COLUMN))
                    .flex_shrink_0()
                    .justify_center()
                    .gap_1()
                    .text_color(if on {
                        theme.foreground
                    } else {
                        theme.muted_foreground
                    })
                    .when(on, |d| d.child(dot()))
                    .child(column_label(p))
            }));

        let rows: Vec<AnyElement> = HarnessKind::ALL
            .into_iter()
            .map(|kind| {
                let binary = harnesses::binary(kind);
                let spec = kind.spec();
                let status = match &binary {
                    Some(path) => {
                        let path = tilde(path);
                        div()
                            .id(SharedString::from(format!("harness-path-{}", spec.binary)))
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child("Installed")
                            .tooltip(move |window, cx| Tooltip::new(path.clone()).build(window, cx))
                            .into_any_element()
                    }
                    None => {
                        let command = format!("npm i -g {}", spec.npm_package);
                        h_flex()
                            .gap_1()
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.warning)
                                    .child("Not installed"),
                            )
                            .child(
                                crate::design::compact_button(SharedString::from(format!(
                                    "copy-install-{}",
                                    spec.binary
                                )))
                                .icon(IconName::Copy)
                                .xsmall()
                                .ghost()
                                .h(px(20.))
                                .min_w(px(20.))
                                .tooltip(format!(
                                    "Copy “{command}”. Then press Rescan, or set {}.",
                                    spec.env_override
                                ))
                                .on_click(move |_, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(
                                        command.clone(),
                                    ))
                                }),
                            )
                            .into_any_element()
                    }
                };
                let cells = PROVIDERS.into_iter().map(|p| {
                    let route = agent_core::route(kind, p);
                    let (mark, meaning) = route_mark(route);
                    let color = match route {
                        None => theme.border,
                        Some(_) if connected.contains(&p) => theme.success,
                        Some(_) => theme.muted_foreground,
                    };
                    let tip = format!(
                        "{} → {}: {}",
                        kind.label(),
                        p.label(),
                        meaning.to_lowercase()
                    );
                    div()
                        .id(SharedString::from(format!(
                            "route-{}-{}",
                            spec.binary,
                            column_label(p)
                        )))
                        .w(px(COLUMN))
                        .flex_shrink_0()
                        .flex()
                        .justify_center()
                        .child(Icon::new(mark).size(px(16.)).text_color(color))
                        .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                });
                h_flex()
                    .px_3()
                    .py_2()
                    .gap_2()
                    .border_b_1()
                    .border_color(theme.border)
                    .child(
                        h_flex()
                            .flex_1()
                            .min_w(px(150.))
                            .gap_2()
                            .child(harness_icon(kind).size(px(16.)))
                            .child(
                                v_flex()
                                    .min_w_0()
                                    .child(div().text_sm().font_medium().child(kind.label()))
                                    .child(status),
                            ),
                    )
                    .children(cells)
                    .into_any_element()
            })
            .collect();

        let legend = h_flex()
            .gap_4()
            .flex_wrap()
            .text_xs()
            .text_color(theme.muted_foreground)
            .children(
                [
                    Some(Route::Native),
                    Some(Route::Direct(agent_core::WireApi::ChatCompletions)),
                    Some(Route::Gateway(agent_core::WireApi::ChatCompletions)),
                ]
                .into_iter()
                .map(|route| {
                    let (mark, meaning) = route_mark(route);
                    h_flex()
                        .gap_1()
                        .child(Icon::new(mark).size(px(14.)))
                        .child(meaning)
                }),
            )
            .child(h_flex().gap_1().child(dot()).child("Connected"));

        v_flex()
            .gap_3()
            .child(
                h_flex()
                    .gap_4()
                    .justify_between()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_sm()
                            .text_color(theme.muted_foreground)
                            .child(
                                "Which coding agent can use which provider, and how. Each \
                                 session picks one; green is what you can run now.",
                            ),
                    )
                    .child(
                        crate::design::compact_button("rescan")
                            .icon(IconName::RefreshCw)
                            .label("Rescan")
                            .xsmall()
                            .secondary()
                            .tooltip("Look for the CLIs again")
                            .on_click(cx.listener(|_, _, _, cx| {
                                harnesses::rescan();
                                cx.notify();
                            })),
                    ),
            )
            // Scrolls sideways when the dialog is too narrow for every column.
            .child(
                div().id("harness-matrix").overflow_x_scroll().child(
                    v_flex()
                        .min_w(px(150. + 5. * (COLUMN + 8.) + 24.))
                        .child(header)
                        .children(rows),
                ),
            )
            .child(legend)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::tilde;

    #[test]
    fn paths_in_the_home_folder_start_with_a_tilde() {
        let home = std::env::var("HOME").unwrap();
        let inside = std::path::Path::new(&home).join(".local/bin/claude");
        assert_eq!(tilde(&inside), "~/.local/bin/claude");
        assert_eq!(
            tilde(std::path::Path::new("/usr/bin/codex")),
            "/usr/bin/codex"
        );
    }
}
