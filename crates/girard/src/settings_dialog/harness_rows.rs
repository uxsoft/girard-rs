//! The Harnesses section: which coding agent can use which provider, and
//! how, as a table of harnesses against providers.

use crate::design::px;
use gpui_kit::assets::IconName as Lucide;
use gpui_kit::component::tooltip::Tooltip;

use super::*;
use crate::assets::harness_icon;

const PROVIDERS: [ProviderKind; 8] = [
    ProviderKind::ClaudeSubscription,
    ProviderKind::ChatGpt,
    ProviderKind::Copilot,
    ProviderKind::Grok,
    ProviderKind::Bedrock,
    ProviderKind::OpenAiCompatible,
    ProviderKind::Ollama,
    ProviderKind::AnthropicApi,
];

/// A column's heading: short enough for eight columns side by side.
fn column_label(kind: ProviderKind) -> &'static str {
    match kind {
        ProviderKind::ClaudeSubscription => "Claude",
        ProviderKind::ChatGpt => "ChatGPT",
        ProviderKind::Copilot => "Copilot",
        ProviderKind::Grok => "Grok",
        ProviderKind::Bedrock => "Bedrock",
        ProviderKind::OpenAiCompatible => "Endpoints",
        ProviderKind::Ollama => "Ollama",
        ProviderKind::AnthropicApi => "Anthropic",
    }
}

/// How much Girard's own harness decides for the model: Auto is what the
/// benchmark found best (docs/benchmarks.md).
fn profile_picker(cx: &mut Context<SettingsDialog>) -> impl IntoElement {
    let dir = crate::store::data_dir().join("harness");
    let current = girard_harness::saved_profile_choice(&dir);
    h_flex()
        .pt_1()
        .gap_1()
        .children(girard_harness::PROFILE_CHOICES.into_iter().map(|choice| {
            let selected = choice == current;
            let dir = dir.clone();
            crate::design::compact_button(SharedString::from(format!("harness-profile-{choice}")))
                .label(match choice {
                    "freehand" => "Freehand",
                    "guided" => "Guided",
                    _ => "Auto",
                })
                .xsmall()
                .when(selected, |b| b.secondary().toggled(true))
                .when(!selected, |b| b.ghost())
                .tooltip(match choice {
                    "freehand" => {
                        "A shell, its own context and a meter; the model decides the rest"
                    }
                    "guided" => "File tools, a step-by-step prompt and automatic compaction",
                    _ => "Freehand, which did as well as Guided on every model benchmarked, on fewer tokens",
                })
                .on_click(cx.listener(move |_, _, _, cx| {
                    if let Err(e) = girard_harness::save_profile_choice(&dir, choice) {
                        tracing::warn!("saving the harness profile: {e:#}");
                    }
                    cx.notify();
                }))
        }))
}

/// How a harness reaches a provider: its mark, and what the mark means.
fn route_mark(route: Option<Route>) -> (Lucide, &'static str) {
    match route {
        Some(Route::Native) => (Lucide::CircleDot, "Signs in itself"),
        Some(Route::Gateway(_)) => (Lucide::ArrowLeftRight, "Through Girard's gateway"),
        Some(Route::InProcess) => (Lucide::ArrowLeftRight, "Inside Girard"),
        None => (Lucide::Minus, "Can't use it"),
    }
}

/// Sized so every column fits the dialog at its full width.
const COLUMN: f32 = 71.;
const COLUMN_GAP: f32 = 4.;

impl SettingsDialog {
    pub(super) fn render_harnesses(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let hub = self.hub.read(cx);
        let connected: Vec<ProviderKind> = hub
            .providers()
            .iter()
            .filter(|p| matches!(hub.status(p.id()), ProviderStatus::Connected(_)))
            .map(|p| p.kind())
            .collect();
        let dot = || crate::design::dot(6.).bg(theme.success);

        let header = h_flex()
            .px_3()
            .py_1p5()
            .gap(px(COLUMN_GAP))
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
                    Some(_) if spec.in_process => div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child("Runs inside Girard")
                        .into_any_element(),
                    Some(path) => {
                        let path = crate::workspace::display_path(path);
                        div()
                            .id(SharedString::from(format!("harness-path-{}", kind.id())))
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
                                    kind.id()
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
                            kind.id(),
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
                    .gap(px(COLUMN_GAP))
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
                                    .child(status)
                                    .when(spec.in_process, |d| d.child(profile_picker(cx))),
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
                        .min_w(px(150.
                            + PROVIDERS.len() as f32 * (COLUMN + COLUMN_GAP)
                            + 24.))
                        .child(header)
                        .children(rows),
                ),
            )
            .child(legend)
            .into_any_element()
    }
}
