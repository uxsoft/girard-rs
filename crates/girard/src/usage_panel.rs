//! A provider's plan, usage limits and cost, shown in a popover from its
//! logo in the sidebar footer: the limits first, each with its reset, then
//! what the plan costs and what its use is worth in a line or two.

use agent_core::ProviderKind;
use chrono::{DateTime, Local, Utc};
use gpui_kit::assets::IconName as Lucide;
use gpui_kit::component::StyledExt as _;
use gpui_kit::component::{
    ActiveTheme as _, Icon, IconName, Sizable as _, Theme, button::ButtonVariants as _, h_flex,
    progress::Progress, spinner::Spinner, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use providers::{Provider, Usage, UsageMeter, api_cost, money};

use crate::{assets::BrandIcon, chat::human_tokens, design, provider_hub::ProviderHub};

/// The provider's logo: the brand for subscriptions, a cloud for Bedrock,
/// a globe for endpoints.
pub fn provider_icon(provider: &dyn Provider) -> Icon {
    match provider.kind() {
        ProviderKind::ClaudeSubscription => Icon::new(BrandIcon::Claude),
        ProviderKind::ChatGpt => Icon::new(BrandIcon::OpenAi),
        ProviderKind::Copilot => Icon::new(BrandIcon::Copilot),
        ProviderKind::Bedrock => Icon::new(Lucide::Cloud),
        _ => Icon::new(Lucide::Globe),
    }
}

/// "in 3 h 12 m", "in 4 min", or "Oct 10" when days away.
fn until(at: DateTime<Utc>) -> String {
    let secs = (at - Utc::now()).num_seconds();
    match secs {
        ..=59 => "soon".into(),
        60..3_600 => format!("in {} min", secs / 60),
        3_600..86_400 => format!("in {} h {} m", secs / 3_600, secs % 3_600 / 60),
        86_400..172_800 => format!("tomorrow {}", at.with_timezone(&Local).format("%H:%M")),
        _ => at.with_timezone(&Local).format("%b %-d").to_string(),
    }
}

fn ago(at: DateTime<Utc>) -> String {
    match (Utc::now() - at).num_seconds() {
        ..=59 => "just now".into(),
        s if s < 3_600 => format!("{} min ago", s / 60),
        s => format!("{} h ago", s / 3_600),
    }
}

pub struct UsagePanel {
    hub: Entity<ProviderHub>,
    provider_id: String,
    _subscription: Subscription,
}

impl UsagePanel {
    pub fn new(hub: Entity<ProviderHub>, provider_id: String, cx: &mut Context<Self>) -> Self {
        let subscription = cx.observe(&hub, |_, _, cx| cx.notify());
        Self {
            hub,
            provider_id,
            _subscription: subscription,
        }
    }

    /// A limit: its name, then how much is used and when it resets, over
    /// its bar.
    fn render_meter(&self, ix: usize, meter: &UsageMeter, theme: &Theme) -> impl IntoElement {
        let color = match meter.used_percent {
            p if p >= 90. => theme.danger,
            p if p >= 75. => theme.warning,
            _ => Hsla::from(rgb(design::ACCENT)),
        };
        let mut status = match &meter.detail {
            Some(detail) => format!("{detail} · {:.0}%", meter.used_percent),
            None => format!("{:.0}%", meter.used_percent),
        };
        if let Some(at) = meter.resets_at {
            status.push_str(&format!(" · resets {}", until(at)));
        }
        v_flex()
            .gap_1()
            .child(
                h_flex()
                    .gap_2()
                    .text_xs()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_medium()
                            .child(meter.label.clone()),
                    )
                    .child(div().text_color(theme.muted_foreground).child(status)),
            )
            .child(
                Progress::new(("usage-meter", ix))
                    .value(meter.used_percent)
                    .color(color)
                    .accessibility_label(meter.label.clone()),
            )
    }

    /// What the plan costs and its use is worth, as a line or two.
    fn render_cost(&self, usage: &Usage, theme: &Theme) -> Option<impl IntoElement> {
        if usage.monthly_price.is_none() && usage.spend.is_none() && usage.api_value.is_none() {
            return None;
        }
        let line = |id: &'static str, icon: Lucide, text: String| {
            h_flex()
                .id(id)
                .items_start()
                .gap_1p5()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(div().pt(px(2.)).child(Icon::new(icon).xsmall()))
                .child(div().flex_1().min_w_0().child(text))
        };
        let price = usage.monthly_price.map(|price| {
            if price == 0. {
                "Free plan".to_string()
            } else {
                format!("{} / month", money(price, "USD"))
            }
        });
        Some(
            v_flex()
                .gap_1()
                .map(|d| match &usage.api_value {
                    Some(value) => {
                        let mut text = format!(
                            "Worth {} at API prices this month",
                            money(value.amount_usd, "USD")
                        );
                        if let Some(price) = usage.monthly_price.filter(|p| *p > 0.) {
                            text.push_str(&format!(" · {:.1}× the plan", value.amount_usd / price));
                        }
                        let mut detail = format!(
                            "{} since {} · {} tokens",
                            value.source,
                            api_cost::month_start()
                                .with_timezone(&Local)
                                .format("%b %-d"),
                            human_tokens(value.tokens)
                        );
                        if let Some(price) = &price {
                            detail.push_str(&format!("\nThe plan: {price}"));
                        }
                        if !value.unpriced.is_empty() {
                            detail.push_str(&format!(
                                "\nNo public price for {}",
                                value.unpriced.join(", ")
                            ));
                        }
                        d.child(line("usage-worth", Lucide::Receipt, text).tooltip(
                            move |window, cx| {
                                gpui_kit::component::tooltip::Tooltip::new(detail.clone())
                                    .build(window, cx)
                            },
                        ))
                    }
                    None => d.when_some(price.clone(), |d, price| {
                        d.child(line(
                            "usage-plan",
                            Lucide::Receipt,
                            format!("Plan · {price}"),
                        ))
                    }),
                })
                .when_some(usage.spend.as_ref(), |d, spend| {
                    d.child(line(
                        "usage-spend",
                        Lucide::Wallet,
                        format!("{} · {}", spend.label, spend.summary()),
                    ))
                }),
        )
    }
}

impl Render for UsagePanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let hub = self.hub.read(cx);
        let Some(provider) = hub
            .providers()
            .iter()
            .find(|p| p.id() == self.provider_id)
            .cloned()
        else {
            return v_flex().into_any_element();
        };
        let account = hub.connection(&self.provider_id).map(|c| c.account.clone());
        let entry = hub.usage(&self.provider_id).cloned().unwrap_or_default();
        let usage = entry.usage.clone();

        let header = h_flex()
            .gap_2()
            .child(provider_icon(&*provider))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(div().text_sm().font_semibold().child(provider.name()))
                    .when_some(account, |d, account| {
                        d.child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .truncate()
                                .child(account),
                        )
                    }),
            )
            .when_some(usage.as_ref().and_then(|u| u.plan.clone()), |d, plan| {
                d.child(
                    div()
                        .px_1p5()
                        .rounded(theme.radius)
                        .bg(theme.secondary)
                        .text_xs()
                        .font_medium()
                        .child(plan),
                )
            });

        let mut body = v_flex().gap_3();
        if let Some(usage) = &usage {
            for (ix, meter) in usage.meters.iter().enumerate() {
                body = body.child(self.render_meter(ix, meter, &theme));
            }
            if let Some(cost) = self.render_cost(usage, &theme) {
                body = body.child(cost);
            }
            if let Some(note) = &usage.note {
                body = body.child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(note.clone()),
                );
            }
        } else if entry.unsupported {
            body = body.child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child("This provider doesn't report plan usage."),
            );
        } else if entry.loading {
            body = body.child(
                h_flex()
                    .gap_2()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(Spinner::new().xsmall())
                    .child("Loading usage…"),
            );
        }
        if let Some(err) = &entry.error {
            body = body.child(div().text_xs().text_color(theme.danger).child(err.clone()));
        }

        let id = self.provider_id.clone();
        let footer = h_flex()
            .gap_2()
            .text_xs()
            .text_color(theme.muted_foreground)
            .child(div().flex_1().child(match &usage {
                Some(u) if entry.loading => format!("Updated {} · refreshing…", ago(u.fetched_at)),
                Some(u) => format!("Updated {}", ago(u.fetched_at)),
                None => String::new(),
            }))
            .child(
                crate::design::compact_button("usage-refresh")
                    .icon(IconName::RefreshCw)
                    .xsmall()
                    .ghost()
                    .tooltip("Refresh")
                    .loading(entry.loading)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.hub
                            .update(cx, |hub, cx| hub.refresh_usage(&id, true, cx))
                    })),
            );

        v_flex()
            .gap_3()
            .child(header)
            .child(body)
            .child(footer)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    #[ignore = "requires Vulkan; writes isolated screenshots under target/usage-ui-test"]
    fn usage_ui_preview() {
        use crate::{assets::Assets, store};
        use gpui_kit::component::ThemeMode;
        use gpui_kit::test::TestWindowExt as _;
        use std::sync::Arc;

        struct Host(Entity<UsagePanel>);
        impl Render for Host {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let theme = cx.theme();
                div().size_full().bg(theme.background).child(
                    div()
                        .absolute()
                        .bottom(px(16.))
                        .left(px(16.))
                        .w(px(300.))
                        .p_3()
                        .rounded(theme.radius_lg)
                        .border_1()
                        .border_color(theme.border)
                        .bg(theme.popover)
                        .child(self.0.clone()),
                )
            }
        }
        let output =
            std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/usage-ui-test");
        std::fs::create_dir_all(&output).unwrap();
        let temp = tempfile::tempdir().unwrap();
        let _data = store::TestDataDir::new(temp.path().join("data"));
        for (appearance, mode) in [("light", ThemeMode::Light), ("dark", ThemeMode::Dark)] {
            let mut cx = HeadlessAppContext::with_platform(
                Arc::new(gpui_wgpu::CosmicTextSystem::new("DejaVu Sans")),
                Arc::new(Assets),
                gpui_kit::platform::current_headless_renderer,
            );
            cx.update(|cx| {
                gpui_kit::init(cx);
                crate::design::init(cx);
                Theme::change(mode, None, cx);
            });
            let handle = cx
                .open_window(size(px(560.), px(400.)), |window, cx| {
                    let hub = cx.new(ProviderHub::new);
                    hub.update(cx, |h, _| h.seed_claude_usage_preview());
                    let panel = cx.new(|cx| UsagePanel::new(hub, providers::CLAUDE_ID.into(), cx));
                    let host = cx.new(|_| Host(panel));
                    cx.new(|cx| gpui_kit::base::Root::new(host, window, cx))
                })
                .unwrap();
            for _ in 0..3 {
                cx.run_until_parked();
                cx.update_window(handle.into(), |_, window, cx| window.render_frame(cx))
                    .unwrap();
            }
            cx.capture_screenshot(handle.into())
                .unwrap()
                .save(output.join(format!("usage-{appearance}.png")))
                .unwrap();
        }
    }
}
