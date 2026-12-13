use super::*;
use crate::design::px;

/// How often the active provider's usage is checked; the hub fetches it
/// again only once it is a few minutes old.
const USAGE_CHECK: std::time::Duration = std::time::Duration::from_secs(30);

/// How often the API price list behind token cost estimates is checked; it
/// is downloaded again only once a day old.
const PRICES_CHECK: std::time::Duration = std::time::Duration::from_secs(60 * 60);

impl Workspace {
    /// Refreshes the active session's provider usage when it's stale.
    pub(super) fn refresh_active_usage(&self, cx: &mut Context<Self>) {
        let Some(id) = self
            .active
            .as_ref()
            .map(|s| s.read(cx).record.setup.provider.clone())
        else {
            return;
        };
        if self.hub.read(cx).connection(&id).is_some() {
            self.hub
                .update(cx, |hub, cx| hub.refresh_usage(&id, false, cx));
        }
    }

    /// Loads the API price list sessions and tickets estimate their cost
    /// with, and redraws once it changes.
    pub(super) fn start_price_loading(cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                let before = providers::api_cost::loaded_prices();
                if let Err(err) = crate::runtime::on_tokio(providers::api_cost::prices()).await {
                    tracing::warn!("API prices: {err:#}");
                }
                let after = providers::api_cost::loaded_prices();
                let changed = match (&before, &after) {
                    (Some(a), Some(b)) => !std::sync::Arc::ptr_eq(a, b),
                    (a, b) => a.is_some() != b.is_some(),
                };
                if this
                    .update(cx, |_, cx| {
                        if changed {
                            cx.notify()
                        }
                    })
                    .is_err()
                {
                    break;
                }
                cx.background_executor().timer(PRICES_CHECK).await;
            }
        })
        .detach();
    }

    /// Keeps the sidebar's usage card current without checking on every draw.
    pub(super) fn start_usage_checks(cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                if this
                    .update(cx, |this, cx| this.refresh_active_usage(cx))
                    .is_err()
                {
                    break;
                }
                cx.background_executor().timer(USAGE_CHECK).await;
            }
        })
        .detach();
    }

    /// Shrinks the sidebar's usage card to a footer chip, or brings it back.
    fn set_usage_card_minimized(&mut self, minimized: bool, cx: &mut Context<Self>) {
        self.settings.usage_card_minimized = minimized;
        self.save_settings();
        cx.notify();
    }

    pub(super) fn render_active_usage(
        &mut self,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if self.settings.usage_card_minimized {
            return None;
        }
        let record = &self.active.as_ref()?.read(cx).record;
        let id = record.setup.provider.clone();
        let hub = self.hub.read(cx);
        let provider = hub.providers().iter().find(|p| p.id() == id)?.clone();
        let model = hub
            .models_for(record.setup.harness)
            .iter()
            .find(|c| c.provider_id == id && Some(&c.model.id) == record.setup.model.as_ref())
            .map(|c| c.model.display_name().to_string())
            .or_else(|| record.setup.model.clone())
            .unwrap_or_else(|| "Default model".into());
        let connected = hub.connection(&id).is_some();
        let entry = hub.usage(&id).cloned().unwrap_or_default();
        let hub_entity = self.hub.clone();
        let panel = self
            .usage_panels
            .entry(id.clone())
            .or_insert_with(|| cx.new(|cx| UsagePanel::new(hub_entity.clone(), id.clone(), cx)))
            .clone();
        let title = match entry.usage.as_ref().and_then(|u| u.plan.as_ref()) {
            Some(plan) => format!("{} · {plan}", provider.name()),
            None => provider.name().to_string(),
        };
        let mut card = v_flex()
            .gap_2()
            .p_3()
            .rounded(theme.radius)
            .bg(theme.background)
            .border_1()
            .border_color(theme.border)
            .child(
                h_flex()
                    .gap_1()
                    .child(
                        div().flex_1().min_w_0().child(
                            Popover::new("active-usage-details")
                                .anchor(Anchor::BottomLeft)
                                .w(crate::design::layout_px(300.))
                                .on_open_change(move |open, _, cx| {
                                    if *open {
                                        hub_entity.update(cx, |hub, cx| {
                                            hub.refresh_usage(&id, false, cx)
                                        });
                                    }
                                })
                                .trigger(
                                    crate::design::button("active-usage")
                                        .small()
                                        .ghost()
                                        .w_full()
                                        .px_0()
                                        .accessibility_label(format!(
                                            "{title}: quota and usage details"
                                        ))
                                        .child(
                                            h_flex()
                                                .w_full()
                                                .min_w_0()
                                                .gap_1()
                                                .child(provider_icon(&*provider).small())
                                                .child(div().min_w_0().truncate().child(title)),
                                        )
                                        .tooltip("Provider quota and usage details"),
                                )
                                .content(move |_, _, _| panel.clone()),
                        ),
                    )
                    .child(
                        crate::design::button("active-usage-minimize")
                            .icon(Lucide::X)
                            .xsmall()
                            .ghost()
                            .accessibility_label("Minimize usage card")
                            .tooltip("Minimize to toolbar")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.set_usage_card_minimized(true, cx)
                            })),
                    ),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .truncate()
                    .child(model),
            );
        if let Some(usage) = &entry.usage {
            // Keep the sidebar compact; every limit remains available in details.
            for (ix, meter) in usage.meters.iter().take(2).enumerate() {
                let color = meter_color(meter.used_percent, theme, cx);
                card = card.child(
                    v_flex()
                        .gap_1()
                        .child(
                            h_flex()
                                .gap_2()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .child(meter.label.clone()),
                                )
                                .child(format!("{:.0}% used", meter.used_percent)),
                        )
                        .child(
                            gpui_kit::component::progress::Progress::new(("active-quota", ix))
                                .value(meter.used_percent.clamp(0., 100.))
                                .accessibility_label(meter.label.clone())
                                .color(color)
                                .h(px(3.)),
                        ),
                );
            }
            if usage.meters.is_empty() {
                card = card.child(
                    div().text_xs().text_color(theme.muted_foreground).child(
                        usage
                            .spend
                            .as_ref()
                            .map(|s| s.summary())
                            .unwrap_or_else(|| "No quota reported".into()),
                    ),
                );
            }
        }
        let status = if !connected {
            Some("Provider disconnected")
        } else if entry.error.is_some() && entry.usage.is_some() {
            Some("Update failed · showing saved usage")
        } else if entry.error.is_some() {
            Some("Usage unavailable · open details to retry")
        } else if entry.unsupported {
            Some("Provider doesn't report usage")
        } else if entry.usage.is_none() {
            Some("Loading usage…")
        } else {
            None
        };
        if let Some(status) = status {
            card = card.child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(status),
            );
        }
        Some(
            div()
                .px_2()
                .pb_2()
                .flex_shrink_0()
                .child(card)
                .into_any_element(),
        )
    }

    /// The minimized usage card: the active provider's highest quota use,
    /// bringing the card back on click.
    fn render_usage_chip(&self, theme: &Theme, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.settings.usage_card_minimized {
            return None;
        }
        let id = self.active.as_ref()?.read(cx).record.setup.provider.clone();
        let hub = self.hub.read(cx);
        let provider = hub.providers().iter().find(|p| p.id() == id)?;
        let entry = hub.usage(&id);
        let usage = entry.and_then(|e| e.usage.as_ref());
        let title = match usage.and_then(|u| u.plan.as_ref()) {
            Some(plan) => format!("{} · {plan}", provider.name()),
            None => provider.name().to_string(),
        };
        let used = hub
            .connection(&id)
            .and(usage)
            .into_iter()
            .flat_map(|u| &u.meters)
            .map(|m| m.used_percent)
            .reduce(f32::max);
        let label = match used {
            Some(used) => div()
                .text_xs()
                .font_medium()
                .text_color(meter_color(used, theme, cx))
                .child(format!("{used:.0}%"))
                .into_any_element(),
            None => Icon::new(Lucide::ChartPie)
                .size(px(design::FOOTER_ICON))
                .text_color(theme.muted_foreground)
                .into_any_element(),
        };
        Some(
            crate::design::button("usage-restore")
                .child(label)
                .h(px(design::CONTROL))
                .min_w(px(design::CONTROL))
                .px_1()
                .small()
                .ghost()
                .accessibility_label("Show usage card")
                .tooltip(format!("{title} · show usage"))
                .on_click(cx.listener(|this, _, _, cx| this.set_usage_card_minimized(false, cx)))
                .into_any_element(),
        )
    }

    /// A logo per connected provider, opening its plan usage, then the
    /// appearance and Settings buttons.
    pub(super) fn render_sidebar_footer(
        &mut self,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let hub = self.hub.read(cx);
        let connected: Vec<(Arc<dyn providers::Provider>, String)> = hub
            .providers()
            .iter()
            .filter_map(|p| Some((p.clone(), hub.connection(p.id())?.account.clone())))
            .collect();
        let empty = match connected.is_empty() {
            true if hub.checking() => Some(("Connecting…", None)),
            true => Some(("No provider connected", Some("Open settings to sign in"))),
            false => None,
        };
        let mut row = h_flex()
            .px_2()
            .h(px(design::SIDEBAR_FOOTER))
            .flex_shrink_0()
            .gap_0p5()
            .border_t_1()
            .border_color(theme.sidebar_border);
        if let Some((title, detail)) = empty {
            row = row.child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .px_1()
                    .child(div().text_sm().truncate().child(title))
                    .when_some(detail, |d, detail| {
                        d.child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .truncate()
                                .child(detail),
                        )
                    }),
            );
        }
        let has_providers = !connected.is_empty();
        let mut logos = h_flex()
            .id("provider-shortcuts")
            .flex_1()
            .min_w_0()
            .h(px(40.))
            .gap_0p5()
            .overflow_x_scrollbar();
        for (provider, account) in connected {
            let id = provider.id().to_string();
            let hub = self.hub.clone();
            let panel = self
                .usage_panels
                .entry(id.clone())
                .or_insert_with(|| cx.new(|cx| UsagePanel::new(hub.clone(), id.clone(), cx)))
                .clone();
            logos = logos.child(
                Popover::new(SharedString::from(format!("usage-{id}")))
                    .anchor(Anchor::BottomLeft)
                    .w(crate::design::layout_px(300.))
                    .on_open_change(move |open, _, cx| {
                        if *open {
                            hub.update(cx, |hub, cx| hub.refresh_usage(&id, false, cx));
                        }
                    })
                    .trigger(
                        crate::design::button(SharedString::from(format!(
                            "provider-{}",
                            provider.id()
                        )))
                        .child(provider_icon(&*provider).size(px(design::FOOTER_ICON)))
                        .w(px(design::CONTROL))
                        .p_0()
                        .small()
                        .ghost()
                        .accessibility_label(format!("{} usage", provider.name()))
                        .tooltip(format!("{} · {account}", provider.name())),
                    )
                    .content(move |_, _, _| panel.clone()),
            );
        }
        let chip = self.render_usage_chip(theme, cx);
        row.when(has_providers, |row| row.child(logos))
            .children(chip)
            .when(!has_providers, |row| row.child(div().flex_1()))
            .child(self.appearance_button(theme))
            .child(self.settings_button(cx))
    }

    pub(super) fn appearance_button(&self, theme: &Theme) -> impl IntoElement {
        crate::design::button("appearance-toggle")
            .accessibility_label("Switch appearance")
            .child(
                Icon::new(if theme.is_dark() {
                    Lucide::Sun
                } else {
                    Lucide::Moon
                })
                .size(px(design::FOOTER_ICON)),
            )
            .w(px(design::CONTROL))
            .p_0()
            .small()
            .ghost()
            .tooltip(if theme.is_dark() {
                "Switch to light mode"
            } else {
                "Switch to dark mode"
            })
            .on_click(|_, window, cx| design::toggle_appearance(window, cx))
    }

    pub(super) fn settings_button(&self, cx: &mut Context<Self>) -> impl IntoElement {
        crate::design::button("settings")
            .accessibility_label("Settings")
            .child(Icon::new(IconName::Settings).size(px(design::FOOTER_ICON)))
            .w(px(design::CONTROL))
            .p_0()
            .small()
            .ghost()
            .tooltip("Settings (⌘,)")
            .on_click(cx.listener(|this, _, window, cx| this.open_settings(window, cx)))
    }
}

/// Quota meter color: accent until close to the limit.
fn meter_color(used_percent: f32, theme: &Theme, cx: &App) -> Hsla {
    if used_percent >= 90. {
        theme.danger
    } else if used_percent >= 75. {
        theme.warning
    } else {
        design::brand(cx).accent
    }
}
