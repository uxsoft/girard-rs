//! The settings sidebar: sections in four groups, a search that filters
//! them by what they hold, and a badge where a section needs you.

use super::*;
use crate::design::px;
use gpui_kit::assets::IconName as Lucide;

pub(super) struct Section {
    pub(super) label: &'static str,
    icon: Lucide,
    /// What the section holds, for the search; lower case.
    keywords: &'static str,
}

pub(super) const SECTIONS: [Section; 15] = [
    Section {
        label: "Providers",
        icon: Lucide::Cloud,
        keywords: "sign in subscription api key endpoint openai bedrock aws models ollama local models download pull delete",
    },
    Section {
        label: "Harnesses",
        icon: Lucide::SquareTerminal,
        keywords: "claude code codex copilot cli install binary path",
    },
    Section {
        label: "MCP servers",
        icon: Lucide::Network,
        keywords: "mcp server tools secrets key sign in oauth",
    },
    Section {
        label: "Marketplace",
        icon: Lucide::Store,
        keywords: "install browse servers skills plugins hooks",
    },
    Section {
        label: "Skills",
        icon: Lucide::BookOpen,
        keywords: "skills global instructions",
    },
    Section {
        label: "Girard tools",
        icon: Lucide::Wrench,
        keywords: "tools web search api key browser tickets",
    },
    Section {
        label: "Agents",
        icon: Lucide::Bot,
        keywords: "agents presets model prompt isolation",
    },
    Section {
        label: "Sandboxes",
        icon: Lucide::Container,
        keywords: "containers podman docker image isolation",
    },
    Section {
        label: "General",
        icon: Lucide::SlidersHorizontal,
        keywords: "interface size zoom scale larger smaller notifications alerts terminal font",
    },
    Section {
        label: "Shortcuts",
        icon: Lucide::Keyboard,
        keywords: "shortcuts keys keyboard bindings",
    },
    Section {
        label: "Analytics",
        icon: Lucide::ChartColumn,
        keywords: "usage tokens cost spend price analytics speed throughput tok/s latency",
    },
    Section {
        label: "Disk usage",
        icon: Lucide::HardDrive,
        keywords: "disk storage space size clean up delete worktrees logs",
    },
    Section {
        label: "Appearance",
        icon: Lucide::Palette,
        keywords: "appearance theme dark light accent color colour highlight",
    },
    Section {
        label: "Microsoft 365",
        icon: Lucide::Mail,
        keywords: "microsoft 365 m365 outlook mail email calendar teams onedrive sharepoint entra graph transcripts",
    },
    Section {
        label: "Remote access",
        icon: Lucide::Smartphone,
        keywords: "remote phone iphone devices relay pair pairing",
    },
];

/// The Marketplace section's index.
pub const MARKETPLACE: usize = 3;
/// The Microsoft 365 section's index.
pub const MICROSOFT_365: usize = 13;
/// The Remote access section's index.
pub const REMOTE_ACCESS: usize = 14;
/// The Providers section's index; Ollama's local models are in its row.
pub const PROVIDERS: usize = 0;

/// Sections by group, separated by hairlines in the sidebar. Sections added
/// later keep their index, so the last one opened stays valid: Analytics and
/// Disk usage sit above General, Appearance first in its group.
const GROUPS: [&[usize]; 5] = [
    &[0, 1],
    &[2, 3, 4, 5, 13, 14],
    &[6, 7],
    &[10, 11],
    &[12, 8, 9],
];

pub(super) const NAV_WIDTH: f32 = 220.;

/// The section Settings last showed, so it reopens there.
#[derive(Clone, Copy, Default)]
pub(super) struct LastSection(pub(super) usize);

/// Opens Settings at section `ix` the next time it opens.
pub fn open_at(ix: usize, cx: &mut App) {
    cx.set_global(LastSection(ix));
}
impl Global for LastSection {}

/// The sections `query` finds, by label or by what they hold, in order.
pub(super) fn matching(query: &str) -> Vec<usize> {
    let query = query.trim().to_lowercase();
    (0..SECTIONS.len())
        .filter(|ix| {
            query.is_empty()
                || SECTIONS[*ix].label.to_lowercase().contains(&query)
                || SECTIONS[*ix].keywords.contains(&query)
        })
        .collect()
}

/// What a section's badge shows.
enum Badge {
    Count(usize),
    Warning,
    Danger,
}

impl SettingsDialog {
    pub(super) fn select(&mut self, ix: usize, cx: &mut Context<Self>) {
        self.tab = ix;
        cx.set_global(LastSection(ix));
        cx.notify();
    }

    /// Opens the first section the search finds.
    pub(crate) fn open_first_match(&mut self, cx: &mut Context<Self>) {
        let query = self.nav_search.read(cx).value();
        if let Some(ix) = matching(&query).first() {
            self.select(*ix, cx);
        }
    }

    /// A section's status: the line under its heading and its sidebar badge.
    fn status(&self, ix: usize, cx: &App) -> (Option<String>, Option<Badge>) {
        match ix {
            0 => {
                let hub = self.hub.read(cx);
                let (on, all) = (hub.connected_count(), hub.providers().len());
                let badge = if on == 0 {
                    Badge::Warning
                } else {
                    Badge::Count(on)
                };
                (Some(format!("{on} of {all} connected")), Some(badge))
            }
            2 => {
                let hub = self.mcp_hub.read(cx);
                let all = hub.servers().len();
                // A server can't start, or started and failed its check.
                let problems = hub
                    .servers()
                    .iter()
                    .filter(|s| s.enabled)
                    .filter(|s| {
                        hub.problem(&s.id).is_some()
                            || matches!(
                                hub.check(s, cx),
                                Some(
                                    crate::mcp::McpCheck::NeedsAuth
                                        | crate::mcp::McpCheck::Failed(_)
                                )
                            )
                    })
                    .count();
                if problems > 0 {
                    let status = format!(
                        "{}, {problems} {} attention",
                        crate::text::count(all, "server", "servers"),
                        if problems == 1 { "needs" } else { "need" },
                    );
                    (Some(status), Some(Badge::Danger))
                } else {
                    let status = match all {
                        0 => "No servers yet".to_string(),
                        n => crate::text::count(n, "server", "servers"),
                    };
                    (Some(status), (all > 0).then_some(Badge::Count(all)))
                }
            }
            10 => (
                self.analytics.as_ref().and_then(|a| a.read(cx).status()),
                None,
            ),
            11 => (self.disk.as_ref().and_then(|d| d.read(cx).status()), None),
            12 => (Some(appearance_rows::status(cx)), None),
            MICROSOFT_365 => {
                let (status, warn) = crate::graph_settings::status(cx);
                (Some(status), warn.then_some(Badge::Warning))
            }
            REMOTE_ACCESS => {
                let (status, warn) = crate::remote::status(cx);
                (Some(status), warn.then_some(Badge::Warning))
            }
            MARKETPLACE => {
                let updates = crate::hub::try_get::<crate::skill_install::SkillUpdates>(cx)
                    .map_or(0, |u| u.read(cx).count());
                if updates == 0 {
                    return (None, None);
                }
                let status = format!(
                    "{} available",
                    crate::text::count(updates, "skill update", "skill updates")
                );
                (Some(status), Some(Badge::Count(updates)))
            }
            _ => (None, None),
        }
    }

    fn nav_row(&self, ix: usize, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let selected = self.tab == ix;
        let dot = |color: Hsla| {
            div()
                .size(px(7.))
                .mr_1()
                .rounded_full()
                .bg(color)
                .into_any_element()
        };
        let badge = self.status(ix, cx).1.map(|badge| match badge {
            Badge::Count(n) => div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(n.to_string())
                .into_any_element(),
            Badge::Warning => dot(theme.warning),
            Badge::Danger => dot(theme.danger),
        });
        h_flex()
            .id(SharedString::from(format!("settings-nav-{ix}")))
            .h(px(crate::design::CONTROL))
            .flex_shrink_0()
            .px_2()
            .gap_2()
            .rounded(theme.radius)
            .text_sm()
            .cursor_pointer()
            .when(selected, |d| d.bg(theme.sidebar_accent).font_medium())
            .when(!selected, |d| {
                d.hover(|d| d.bg(theme.sidebar_accent.opacity(0.5)))
            })
            .child(
                Icon::new(SECTIONS[ix].icon)
                    .size(px(crate::design::ROW_ICON))
                    .text_color(if selected {
                        theme.foreground
                    } else {
                        theme.muted_foreground
                    }),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(SECTIONS[ix].label),
            )
            .children(badge)
            .on_click(cx.listener(move |this, _, _, cx| this.select(ix, cx)))
            .into_any_element()
    }

    pub(super) fn render_nav(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let query = self.nav_search.read(cx).value().to_string();
        let mut rows = v_flex()
            .id("settings-nav")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .gap_0p5();
        if query.trim().is_empty() {
            for (gix, group) in GROUPS.iter().enumerate() {
                if gix > 0 {
                    rows = rows.child(div().my_1p5().mx_2().h(px(1.)).bg(theme.border));
                }
                for ix in group.iter() {
                    rows = rows.child(self.nav_row(*ix, theme, cx));
                }
            }
        } else {
            let hits = matching(&query);
            if hits.is_empty() {
                rows = rows.child(
                    div()
                        .px_2()
                        .text_sm()
                        .text_color(theme.muted_foreground)
                        .child("No settings match."),
                );
            }
            for ix in hits {
                rows = rows.child(self.nav_row(ix, theme, cx));
            }
        }
        v_flex()
            .absolute()
            .top_0()
            .bottom_0()
            .left_0()
            .w(px(NAV_WIDTH))
            .gap_2()
            .pr_3()
            .border_r_1()
            .border_color(theme.border)
            .child(
                div()
                    // Esc clears a search before it closes the dialog.
                    .capture_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                        if event.keystroke.key == "escape"
                            && !this.nav_search.read(cx).value().is_empty()
                        {
                            cx.stop_propagation();
                            this.nav_search
                                .update(cx, |input, cx| input.set_value("", window, cx));
                        }
                    }))
                    .child(
                        Input::new(&self.nav_search)
                            .prefix(Icon::new(IconName::Search).text_color(theme.muted_foreground))
                            .cleanable(true),
                    ),
            )
            .child(rows)
            .child(
                div()
                    .px_2()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child("Changes save automatically."),
            )
            .into_any_element()
    }

    pub(super) fn render_page_header(&self, theme: &Theme, cx: &App) -> AnyElement {
        v_flex()
            .gap_0p5()
            .child(
                div()
                    .text_lg()
                    .font_semibold()
                    .child(SECTIONS[self.tab].label),
            )
            .children(self.status(self.tab, cx).0.map(|status| {
                div()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child(status)
            }))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{PROVIDERS, matching};

    #[test]
    fn search_finds_sections_by_label_and_contents() {
        assert_eq!(matching("").len(), 15);
        assert_eq!(matching("iphone"), vec![14]);
        assert_eq!(matching("ollama"), vec![PROVIDERS]);
        assert_eq!(matching("cost"), vec![10]);
        assert_eq!(matching("worktrees"), vec![11]);
        assert_eq!(matching("  agents "), vec![6]);
        // "key" is in Providers (API keys), MCP servers (secrets), Girard
        // tools (search key) and Shortcuts (keys).
        assert_eq!(matching("KEY"), vec![0, 2, 5, 9]);
        assert_eq!(matching("font"), vec![8]);
        assert!(matching("zzz").is_empty());
    }
}
