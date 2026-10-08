use super::*;

impl SettingsDialog {
    pub(super) fn render_harnesses(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let hub = self.hub.read(cx);
        let rows = HarnessKind::ALL.into_iter().map(|kind| {
            let binary = harnesses::binary(kind);
            let installed = binary.is_some();
            let kinds: Vec<&str> = [
                ProviderKind::ClaudeSubscription,
                ProviderKind::ChatGpt,
                ProviderKind::Copilot,
                ProviderKind::OpenAiCompatible,
            ]
            .into_iter()
            .filter(|p| agent_core::route(kind, *p).is_some())
            .map(ProviderKind::label)
            .collect();
            let usable = hub.harness_usable(kind);
            v_flex()
                .gap_1()
                .p_3()
                .rounded(theme.radius)
                .border_1()
                .border_color(theme.border)
                .child(
                    h_flex()
                        .gap_2()
                        .child(
                            Icon::new(IconName::SquareTerminal)
                                .small()
                                .text_color(theme.muted_foreground),
                        )
                        .child(div().font_semibold().text_sm().child(kind.label()))
                        .child(
                            div()
                                .text_xs()
                                .text_color(if installed {
                                    theme.success
                                } else {
                                    theme.warning
                                })
                                .child(if installed {
                                    "Installed"
                                } else {
                                    "Not installed"
                                }),
                        ),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .font_family(if installed {
                            theme.mono_font_family.clone()
                        } else {
                            theme.font_family.clone()
                        })
                        .child(match &binary {
                            Some(path) => path.display().to_string(),
                            None => harnesses::install_hint(kind).to_string(),
                        }),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(format!(
                            "Uses {}{}",
                            kinds.join(", "),
                            if usable {
                                ""
                            } else {
                                " — none connected yet"
                            }
                        )),
                )
        });
        v_flex()
            .gap_2()
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .text_sm()
                            .text_color(theme.muted_foreground)
                            .child(
                                "The coding agents Wisp drives. Each session picks one; \
                                 its models come from the providers it can use.",
                            ),
                    )
                    .child(
                        crate::design::compact_button("rescan")
                            .icon(IconName::RefreshCw)
                            .label("Rescan")
                            .xsmall()
                            .secondary()
                            .on_click(cx.listener(|_, _, _, cx| {
                                harnesses::rescan();
                                cx.notify();
                            })),
                    ),
            )
            .children(rows)
            .into_any_element()
    }
}
