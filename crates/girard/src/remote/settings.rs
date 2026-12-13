//! Settings › Remote access: the switch and the relay's status, Change
//! relay and Pause, and the paired devices and their activity in two tabs.

use crate::design::px;
use chrono::{DateTime, Local, Utc};
use gpui_kit::assets::IconName as Lucide;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Sizable as _, StyledExt as _, Theme, WindowExt as _,
    button::ButtonVariants as _, h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use remote_protocol::rpc::Role;

use super::dialogs::{ChangeRelayDialog, PairDialog};
use super::{RemoteHub, audit::ActivityEntry, devices::PairedDevice, host::HostStatus};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tab {
    #[default]
    Devices,
    Activity,
}

pub struct RemoteSettings {
    hub: Entity<RemoteHub>,
    tab: Tab,
    _subscriptions: Vec<Subscription>,
}

impl RemoteSettings {
    pub fn new(_window: &mut Window, cx: &mut Context<Self>) -> Self {
        let hub = super::hub(cx);
        hub.update(cx, |hub, cx| hub.load_activity(cx));
        let subscriptions = vec![cx.observe(&hub, |_, _, cx| cx.notify())];
        Self {
            hub,
            tab: Tab::Devices,
            _subscriptions: subscriptions,
        }
    }

    #[cfg(test)]
    pub fn tab(&self) -> Tab {
        self.tab
    }

    pub fn set_tab(&mut self, tab: Tab, cx: &mut Context<Self>) {
        self.tab = tab;
        cx.notify();
    }

    fn report(result: anyhow::Result<()>, window: &mut Window, cx: &mut App) {
        if let Err(err) = result {
            tracing::warn!("remote: {err:#}");
            window.push_notification(format!("Couldn't save: {err:#}"), cx);
        }
    }

    fn toggle(&mut self, on: bool, window: &mut Window, cx: &mut Context<Self>) {
        if on && self.hub.read(cx).prefs().relay_url.is_empty() {
            ChangeRelayDialog::open(self.hub.clone(), window, cx);
            cx.notify();
            return;
        }
        let result = self.hub.update(cx, |hub, cx| hub.set_enabled(on, cx));
        Self::report(result, window, cx);
    }

    fn render_connection(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let brand = crate::design::brand(cx);
        let hub = self.hub.read(cx);
        let prefs = hub.prefs().clone();
        let word = hub.status_word();
        let error = hub.error().map(str::to_owned);
        let dot = match (word, hub.status()) {
            ("Connected", _) => theme.success,
            ("Error", _) => theme.danger,
            ("Off" | "No relay set", _) => theme.muted_foreground.opacity(0.5),
            (_, HostStatus::Connecting) => brand.accent,
            _ => theme.muted_foreground,
        };
        let host = hub.relay_host().map(str::to_owned);
        let status_line = h_flex()
            .id("remote-status")
            .gap_1p5()
            .text_xs()
            .text_color(theme.muted_foreground)
            .min_w_0()
            .child(div().size(px(7.)).flex_shrink_0().rounded_full().bg(dot))
            .child(div().flex_shrink_0().child(word))
            .when(prefs.enabled, |d| {
                d.when_some(host, |d, host| {
                    d.child("·").child(
                        div()
                            .font_family(theme.mono_font_family.clone())
                            .truncate()
                            .child(host),
                    )
                })
            })
            .when_some(error.clone().filter(|_| prefs.enabled), |d, error| {
                d.child("·")
                    .child(div().text_color(theme.danger).truncate().child(error))
            });
        let row = h_flex()
            .gap_3()
            .p_3()
            .child(
                div()
                    .size(px(32.))
                    .flex_shrink_0()
                    .rounded(theme.radius)
                    .bg(brand.accent_soft)
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        Icon::new(Lucide::Smartphone)
                            .size(px(crate::design::ROW_ICON))
                            .text_color(brand.accent_text),
                    ),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_0p5()
                    .child(div().text_sm().font_medium().child("Allow remote control"))
                    .child(status_line),
            )
            .child(
                crate::design::switch("remote-enabled", cx)
                    .checked(prefs.enabled)
                    .on_click(
                        cx.listener(|this, on: &bool, window, cx| this.toggle(*on, window, cx)),
                    ),
            );
        let actions = h_flex()
            .gap_1()
            .px_2()
            .py_1p5()
            .border_t_1()
            .border_color(theme.border)
            .child(
                crate::design::compact_button("remote-change-relay")
                    .label("Change relay…")
                    .small()
                    .ghost()
                    .on_click(cx.listener(|this, _, window, cx| {
                        ChangeRelayDialog::open(this.hub.clone(), window, cx)
                    })),
            )
            .when(prefs.enabled && !prefs.relay_url.is_empty(), |d| {
                let paused = prefs.paused;
                d.child(
                    crate::design::compact_button("remote-pause")
                        .label(if paused { "Resume" } else { "Pause" })
                        .small()
                        .ghost()
                        .tooltip(if paused {
                            "Connect to the relay again"
                        } else {
                            "Disconnect every device until you resume"
                        })
                        .on_click(cx.listener(move |this, _, window, cx| {
                            let result = this.hub.update(cx, |hub, cx| hub.set_paused(!paused, cx));
                            Self::report(result, window, cx);
                        })),
                )
            });
        v_flex()
            .rounded(theme.radius_lg)
            .border_1()
            .border_color(theme.border)
            .child(row)
            .child(actions)
            .into_any_element()
    }

    fn render_tabs(&self, cx: &mut Context<Self>) -> AnyElement {
        let hub = self.hub.read(cx);
        let count = hub.devices().len();
        let can_pair = hub.can_pair();
        let tab = self.tab;
        h_flex()
            .gap_3()
            .child(
                crate::design::segmented(cx)
                    .child(
                        crate::design::segment("remote-tab-devices", tab == Tab::Devices, cx)
                            .label(format!("Devices · {count}"))
                            .tooltip("The devices that can connect")
                            .on_click(cx.listener(|this, _, _, cx| this.set_tab(Tab::Devices, cx))),
                    )
                    .child(
                        crate::design::segment("remote-tab-activity", tab == Tab::Activity, cx)
                            .label("Activity")
                            .tooltip("What paired devices did")
                            .on_click(
                                cx.listener(|this, _, _, cx| this.set_tab(Tab::Activity, cx)),
                            ),
                    ),
            )
            .child(div().flex_1())
            .child(
                crate::design::button("remote-pair")
                    .label("Pair a device")
                    .small()
                    .primary()
                    .disabled(!can_pair)
                    .when(!can_pair, |b| {
                        b.tooltip("Turn on remote control and connect to a relay first")
                    })
                    .on_click(cx.listener(|this, _, window, cx| {
                        PairDialog::open(this.hub.clone(), window, cx)
                    })),
            )
            .into_any_element()
    }

    fn render_devices(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let hub = self.hub.read(cx);
        let devices: Vec<(PairedDevice, bool)> = hub
            .devices()
            .iter()
            .map(|d| (d.clone(), hub.is_online(&d.device_id)))
            .collect();
        if devices.is_empty() {
            return empty(
                "No devices yet. Pair your phone or another computer to see sessions and answer cards from it.",
                theme,
            );
        }
        let mut rows = v_flex().gap_3();
        let cards: Vec<AnyElement> = devices
            .into_iter()
            .enumerate()
            .map(|(ix, (device, online))| self.device_card(ix, device, online, theme, cx))
            .collect();
        let mut cards = cards.into_iter();
        while let Some(first) = cards.next() {
            let second = cards
                .next()
                .unwrap_or_else(|| div().flex_1().into_any_element());
            rows = rows.child(h_flex().gap_3().items_start().child(first).child(second));
        }
        rows.into_any_element()
    }

    fn device_card(
        &self,
        ix: usize,
        device: PairedDevice,
        online: bool,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let seen = if online {
            "Connected".to_string()
        } else {
            device
                .last_seen
                .and_then(|at| DateTime::<Utc>::from_timestamp(at, 0))
                .map(|at| match crate::text::ago(at).as_str() {
                    "now" => "Just now".to_string(),
                    ago => format!("{ago} ago"),
                })
                .unwrap_or_else(|| "Never connected".into())
        };
        let paired = DateTime::<Utc>::from_timestamp(device.paired_at, 0)
            .map(|at| at.with_timezone(&Local).format("%-d %b").to_string())
            .unwrap_or_default();
        let meta = [
            platform_label(&device.platform).to_string(),
            format!("paired {paired}"),
            if device.apns_token.is_some() {
                String::new()
            } else {
                "notifications off on the device".into()
            },
        ]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" · ");
        let full = device.role == Role::Full;
        let id = device.device_id.clone();
        let role_segment = |label: &'static str, role: Role, selected: bool, tip: &'static str| {
            let id = id.clone();
            crate::design::segment(
                SharedString::from(format!("remote-role-{}-{ix}", role_key(role))),
                selected,
                cx,
            )
            .label(label)
            .tooltip(tip)
            .on_click(cx.listener(move |this, _, _, cx| {
                this.hub.update(cx, |hub, cx| hub.set_role(&id, role, cx));
            }))
        };
        // A device without a token hasn't turned notifications on itself.
        let can_push = device.apns_token.is_some();
        let push_id = device.device_id.clone();
        let push = h_flex()
            .gap_1p5()
            .child(
                crate::design::switch(SharedString::from(format!("remote-push-{ix}")), cx)
                    .checked(device.takes_pushes())
                    .small()
                    .disabled(!can_push)
                    .on_click(cx.listener(move |this, on: &bool, _, cx| {
                        this.hub
                            .update(cx, |hub, cx| hub.set_push_enabled(&push_id, *on, cx));
                    })),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child("Notifications"),
            );
        let revoke_id = device.device_id.clone();
        let name = device.name.clone();
        v_flex()
            .flex_1()
            .min_w_0()
            .gap_2()
            .p_3()
            .rounded(theme.radius_lg)
            .border_1()
            .border_color(theme.border)
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        div()
                            .size(px(7.))
                            .flex_shrink_0()
                            .rounded_full()
                            .bg(if online {
                                theme.success
                            } else {
                                theme.muted_foreground.opacity(0.5)
                            }),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_sm()
                            .font_semibold()
                            .child(device.name.clone()),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(seen),
                    ),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .truncate()
                    .child(meta),
            )
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        crate::design::segmented(cx)
                            .child(role_segment(
                                "Control",
                                Role::Full,
                                full,
                                "Can send messages, answer cards and move tickets",
                            ))
                            .child(role_segment(
                                "Only watch",
                                Role::View,
                                !full,
                                "Can see sessions and the board, and change nothing",
                            )),
                    )
                    .child(push)
                    .child(div().flex_1())
                    .child(
                        crate::design::compact_button(SharedString::from(format!(
                            "remote-revoke-{ix}"
                        )))
                        .label("Revoke")
                        .small()
                        .ghost()
                        .text_color(theme.danger)
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                this.confirm_revoke(revoke_id.clone(), name.clone(), window, cx)
                            },
                        )),
                    ),
            )
            .into_any_element()
    }

    fn confirm_revoke(
        &mut self,
        device_id: String,
        name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let hub = self.hub.downgrade();
        crate::confirm::Confirm::new(format!("Revoke “{name}”?"), "Revoke")
            .item(Lucide::Smartphone, "It disconnects and can't connect again")
            .item(
                Lucide::KeyRound,
                "Its keys are forgotten; pair it again to use it",
            )
            .irreversible()
            .open(window, cx, move |_, cx| {
                hub.update(cx, |hub, cx| hub.revoke(&device_id, cx)).ok();
                true
            });
    }

    fn render_activity(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let entries: Vec<ActivityEntry> = self.hub.read(cx).activity().to_vec();
        if entries.is_empty() {
            return empty("Nothing yet. What paired devices do shows here.", theme);
        }
        v_flex()
            .rounded(theme.radius_lg)
            .border_1()
            .border_color(theme.border)
            .children(entries.into_iter().enumerate().map(|(ix, entry)| {
                let at = DateTime::<Utc>::from_timestamp(entry.at, 0)
                    .map(|at| at.with_timezone(&Local))
                    .map(|at| {
                        if at.date_naive() == Local::now().date_naive() {
                            at.format("%H:%M").to_string()
                        } else {
                            at.format("%-d %b").to_string()
                        }
                    })
                    .unwrap_or_default();
                h_flex()
                    .h(px(36.))
                    .px_3()
                    .gap_3()
                    .when(ix > 0, |d| d.border_t_1().border_color(theme.border))
                    .child(
                        div()
                            .w(px(56.))
                            .flex_shrink_0()
                            .text_xs()
                            .font_family(theme.mono_font_family.clone())
                            .text_color(theme.muted_foreground)
                            .child(at),
                    )
                    .child(
                        div()
                            .w(px(120.))
                            .flex_shrink_0()
                            .truncate()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(entry.device_name),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_sm()
                            .font_medium()
                            .child(entry.what),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_sm()
                            .text_color(theme.muted_foreground)
                            .child(entry.detail),
                    )
            }))
            .into_any_element()
    }
}

fn empty(text: &'static str, theme: &Theme) -> AnyElement {
    div()
        .p_4()
        .rounded(theme.radius_lg)
        .border_1()
        .border_color(theme.border)
        .text_sm()
        .text_color(theme.muted_foreground)
        .child(text)
        .into_any_element()
}

fn role_key(role: Role) -> &'static str {
    match role {
        Role::Full => "full",
        _ => "view",
    }
}

fn platform_label(platform: &str) -> &str {
    match platform {
        "ios" => "iPhone",
        "macos" => "Mac",
        "linux" => "Linux",
        "windows" => "Windows",
        other => other,
    }
}

impl Render for RemoteSettings {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let file_error = self.hub.read(cx).file_error().map(str::to_owned);
        let body = match self.tab {
            Tab::Devices => self.render_devices(&theme, cx),
            Tab::Activity => self.render_activity(&theme, cx),
        };
        let footnote = match self.tab {
            Tab::Devices => {
                "Devices can never change settings, add MCP servers or secrets, turn on computer use, or pair other devices."
            }
            Tab::Activity => {
                "Kept for 30 days on this computer. Devices can never change settings, add MCP servers or secrets, turn on computer use, or pair other devices."
            }
        };
        v_flex()
            .gap_4()
            .child(div().text_sm().text_color(theme.muted_foreground).child(
                "Control Girard from your phone or another computer, end-to-end encrypted through a relay you host.",
            ))
            .when_some(file_error, |d, error| {
                d.child(crate::mcp_settings::file_warning(&error, &theme))
            })
            .child(self.render_connection(&theme, cx))
            .child(self.render_tabs(cx))
            .child(body)
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(footnote),
            )
            .children(crate::mcp_settings::keychain_warning(&theme))
    }
}
