//! The settings dialog: providers to sign in to, the installed harnesses, MCP
//! servers, and (later) general preferences.

use std::collections::HashSet;

use agent_core::{HarnessKind, ProviderKind, Route};
use gpui_kit::component::{
    ActiveTheme as _, Icon, IconName, Sizable as _, Theme,
    button::{Button, ButtonVariants as _},
    checkbox::Checkbox,
    h_flex,
    input::{Input, InputEvent, InputState},
    spinner::Spinner,
    tab::{Tab, TabBar},
    v_flex,
};
use gpui_kit::component::{Disableable as _, StyledExt as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use providers::{LoginPrompt, PRESETS, Provider};

use crate::{
    harnesses,
    mcp::McpHub,
    mcp_settings::{McpSettings, keychain_warning},
    provider_hub::{self, ProviderHub, ProviderStatus},
};

const TABS: [&str; 4] = ["Providers", "Harnesses", "MCP servers", "General"];

/// Adding or editing an OpenAI-compatible endpoint.
struct EndpointForm {
    /// The endpoint being edited; `None` when adding one.
    id: Option<String>,
    name: Entity<InputState>,
    base_url: Entity<InputState>,
    api_key: Entity<InputState>,
    supports_responses: bool,
    error: Option<String>,
    _subscriptions: Vec<Subscription>,
}

pub struct SettingsDialog {
    hub: Entity<ProviderHub>,
    mcp: Entity<McpSettings>,
    tab: usize,
    form: Option<EndpointForm>,
    /// Providers whose model list is shown.
    expanded: HashSet<String>,
    _subscriptions: Vec<Subscription>,
}

impl SettingsDialog {
    #[cfg(test)]
    pub(crate) fn preview_general(&mut self) {
        self.tab = 3;
    }

    pub fn new(
        hub: Entity<ProviderHub>,
        mcp: Entity<McpHub>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let observe = cx.observe(&hub, |_, _, cx| cx.notify());
        let tab = std::env::var("ZEDPILOT_DEV_SETTINGS")
            .ok()
            .and_then(|t| t.parse().ok())
            .filter(|t| *t < TABS.len())
            .unwrap_or(0);
        Self {
            hub,
            mcp: cx.new(|cx| McpSettings::new(mcp, cx)),
            tab,
            form: None,
            expanded: HashSet::new(),
            _subscriptions: vec![observe],
        }
    }

    // MARK: Endpoint form

    fn render_general(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        use crate::design::{self, Appearance};
        v_flex()
            .gap_3()
            .child(div().text_sm().font_medium().child("Appearance"))
            .child(
                div()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child("Choose a theme, or follow your system appearance."),
            )
            .child(
                h_flex().gap_2().children(
                    [
                        ("System", Appearance::System),
                        ("Light", Appearance::Light),
                        ("Dark", Appearance::Dark),
                    ]
                    .into_iter()
                    .map(|(label, value)| {
                        crate::design::button(label)
                            .label(label)
                            .small()
                            .secondary()
                            .toggled(design::preference(cx) == value)
                            .when(design::preference(cx) == value, |b| b.primary())
                            .on_click(cx.listener(move |_, _, window, cx| {
                                design::set_appearance(value, window, cx);
                                cx.notify();
                            }))
                    }),
                ),
            )
            .into_any_element()
    }
}

fn open_button(id: &str, url: String) -> Button {
    crate::design::compact_button(SharedString::from(format!("open-{id}")))
        .icon(IconName::ExternalLink)
        .label("Open page")
        .xsmall()
        .secondary()
        .on_click(move |_, _, _| {
            if let Err(err) = open::that(&url) {
                tracing::warn!("open browser: {err}");
            }
        })
}

impl Render for SettingsDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let content = match self.tab {
            0 => self.render_providers(&theme, cx),
            1 => self.render_harnesses(&theme, cx),
            2 => self.mcp.clone().into_any_element(),
            _ => self.render_general(&theme, cx),
        };
        v_flex()
            .gap_3()
            .child(
                TabBar::new("settings-tabs")
                    .underline()
                    .selected_index(self.tab)
                    .on_click(cx.listener(|this, ix: &usize, _, cx| {
                        this.tab = *ix;
                        cx.notify();
                    }))
                    .children(TABS.iter().map(|t| Tab::new().label(*t))),
            )
            .child(
                div()
                    .id("settings-content")
                    .h((window.viewport_size().height - px(220.))
                        .min(crate::design::layout_px(480.))
                        .max(px(120.)))
                    .overflow_y_scroll()
                    .pr_1()
                    .child(content),
            )
    }
}

mod endpoints;
mod harness_rows;
mod provider_rows;
