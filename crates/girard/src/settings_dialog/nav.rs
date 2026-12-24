//! The settings sidebar: sections in four groups, a search that filters
//! them by what they hold, and a badge where a section needs you.

use super::*;
use crate::design::px;
use gpui_kit::assets::IconName as Lucide;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};

/// A section of Settings, in the order of [`SECTIONS`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Section {
    Providers,
    Harnesses,
    AutoMode,
    Permissions,
    McpServers,
    Marketplace,
    Skills,
    GirardTools,
    Agents,
    Sandboxes,
    General,
    Shortcuts,
    Analytics,
    DiskUsage,
    Appearance,
    Microsoft365,
    RemoteAccess,
}

impl Section {
    pub const ALL: [Section; 17] = [
        Section::Providers,
        Section::Harnesses,
        Section::AutoMode,
        Section::Permissions,
        Section::McpServers,
        Section::Marketplace,
        Section::Skills,
        Section::GirardTools,
        Section::Agents,
        Section::Sandboxes,
        Section::General,
        Section::Shortcuts,
        Section::Analytics,
        Section::DiskUsage,
        Section::Appearance,
        Section::Microsoft365,
        Section::RemoteAccess,
    ];

    fn info(self) -> &'static SectionInfo {
        &SECTIONS[self as usize]
    }

    pub fn label(self) -> &'static str {
        self.info().label
    }

    /// A stable name, for element ids and `GIRARD_DEV_SETTINGS`.
    pub fn id(self) -> &'static str {
        match self {
            Section::Providers => "providers",
            Section::Harnesses => "harnesses",
            Section::AutoMode => "auto-mode",
            Section::Permissions => "permissions",
            Section::McpServers => "mcp-servers",
            Section::Marketplace => "marketplace",
            Section::Skills => "skills",
            Section::GirardTools => "girard-tools",
            Section::Agents => "agents",
            Section::Sandboxes => "sandboxes",
            Section::General => "general",
            Section::Shortcuts => "shortcuts",
            Section::Analytics => "analytics",
            Section::DiskUsage => "disk-usage",
            Section::Appearance => "appearance",
            Section::Microsoft365 => "microsoft-365",
            Section::RemoteAccess => "remote-access",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|s| s.id() == id)
    }
}

struct SectionInfo {
    label: &'static str,
    icon: Lucide,
    /// What the section holds, for the search; lower case.
    keywords: &'static str,
}

const SECTIONS: [SectionInfo; 17] = [
    SectionInfo {
        label: "Providers",
        icon: Lucide::Cloud,
        keywords: "sign in subscription api key endpoint openai bedrock aws models ollama local models download pull delete",
    },
    SectionInfo {
        label: "Harnesses",
        icon: Lucide::SquareTerminal,
        keywords: "claude code codex copilot cli install binary path",
    },
    SectionInfo {
        label: "Auto mode",
        icon: Lucide::ShieldCheck,
        keywords: "auto mode permissions approve reviewer decider decision model jev laya ollaya haiku luna classifier safeguards",
    },
    SectionInfo {
        label: "Permissions",
        icon: Lucide::ListChecks,
        keywords: "permissions always allow allowed tools rules commands every project global",
    },
    SectionInfo {
        label: "MCP servers",
        icon: Lucide::Network,
        keywords: "mcp server tools secrets key sign in oauth",
    },
    SectionInfo {
        label: "Marketplace",
        icon: Lucide::Store,
        keywords: "install browse servers skills plugins hooks",
    },
    SectionInfo {
        label: "Skills",
        icon: Lucide::BookOpen,
        keywords: "skills global instructions",
    },
    SectionInfo {
        label: "Girard tools",
        icon: Lucide::Wrench,
        keywords: "tools web search api key browser tickets",
    },
    SectionInfo {
        label: "Agents",
        icon: Lucide::Bot,
        keywords: "agents presets model prompt isolation",
    },
    SectionInfo {
        label: "Sandboxes",
        icon: Lucide::Container,
        keywords: "containers podman docker image isolation",
    },
    SectionInfo {
        label: "General",
        icon: Lucide::SlidersHorizontal,
        keywords: "interface size zoom scale larger smaller notifications alerts terminal font",
    },
    SectionInfo {
        label: "Shortcuts",
        icon: Lucide::Keyboard,
        keywords: "shortcuts keys keyboard bindings",
    },
    SectionInfo {
        label: "Analytics",
        icon: Lucide::ChartColumn,
        keywords: "usage tokens cost spend price analytics speed throughput tok/s latency",
    },
    SectionInfo {
        label: "Disk usage",
        icon: Lucide::HardDrive,
        keywords: "disk storage space size clean up delete worktrees logs",
    },
    SectionInfo {
        label: "Appearance",
        icon: Lucide::Palette,
        keywords: "appearance theme dark light accent color colour highlight",
    },
    SectionInfo {
        label: "Microsoft 365",
        icon: Lucide::Mail,
        keywords: "microsoft 365 m365 outlook mail email calendar teams onedrive sharepoint entra graph transcripts",
    },
    SectionInfo {
        label: "Remote access",
        icon: Lucide::Smartphone,
        keywords: "remote phone iphone devices relay pair pairing",
    },
];

/// Sections by group, separated by hairlines in the sidebar.
const GROUPS: [&[Section]; 5] = {
    use Section::*;
    [
        &[Providers, Harnesses, AutoMode, Permissions],
        &[
            McpServers,
            Marketplace,
            Skills,
            GirardTools,
            Microsoft365,
            RemoteAccess,
        ],
        &[Agents, Sandboxes],
        &[Analytics, DiskUsage],
        &[Appearance, General, Shortcuts],
    ]
};

pub(super) const NAV_WIDTH: f32 = 220.;
/// Content narrower than this shows the sections as a dropdown instead of
/// the column beside the page, which would leave the page too little room.
const NARROW_BELOW: f32 = 700.;

/// Whether content `width` wide is too narrow for the sections' column.
pub(super) fn is_narrow(width: Pixels) -> bool {
    width < crate::design::layout_px(NARROW_BELOW)
}

/// The section Settings last showed, so it reopens there.
#[derive(Clone, Copy)]
pub(super) struct LastSection(pub(super) Section);

/// Opens Settings at `section` the next time it opens.
pub fn open_at(section: Section, cx: &mut App) {
    cx.set_global(LastSection(section));
}
impl Global for LastSection {}

/// The sections `query` finds, by label or by what they hold, in order.
pub(super) fn matching(query: &str) -> Vec<Section> {
    let query = query.trim().to_lowercase();
    Section::ALL
        .into_iter()
        .filter(|s| {
            query.is_empty()
                || s.label().to_lowercase().contains(&query)
                || s.info().keywords.contains(&query)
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
    pub(super) fn select(&mut self, section: Section, cx: &mut Context<Self>) {
        self.tab = section;
        cx.set_global(LastSection(section));
        cx.notify();
    }

    /// Opens the first section the search finds.
    pub(crate) fn open_first_match(&mut self, cx: &mut Context<Self>) {
        let query = self.nav_search.read(cx).value();
        if let Some(section) = matching(&query).first() {
            self.select(*section, cx);
        }
    }

    /// A section's status: the line under its heading and its sidebar badge.
    fn status(&self, section: Section, cx: &App) -> (Option<String>, Option<Badge>) {
        match section {
            Section::Providers => {
                let hub = self.hub.read(cx);
                let (on, all) = (hub.connected_count(), hub.providers().len());
                let badge = if on == 0 {
                    Badge::Warning
                } else {
                    Badge::Count(on)
                };
                (Some(format!("{on} of {all} connected")), Some(badge))
            }
            Section::McpServers => {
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
            Section::Analytics => (
                self.analytics.as_ref().and_then(|a| a.read(cx).status()),
                None,
            ),
            Section::DiskUsage => (self.disk.as_ref().and_then(|d| d.read(cx).status()), None),
            Section::Appearance => (Some(appearance_rows::status(cx)), None),
            Section::Microsoft365 => {
                let (status, warn) = crate::graph_settings::status(cx);
                (Some(status), warn.then_some(Badge::Warning))
            }
            Section::RemoteAccess => {
                let (status, warn) = crate::remote::status(cx);
                (Some(status), warn.then_some(Badge::Warning))
            }
            Section::Marketplace => {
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

    fn nav_row(&self, section: Section, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let selected = self.tab == section;
        let dot = |color: Hsla| crate::design::dot(7.).mr_1().bg(color).into_any_element();
        let badge = self.status(section, cx).1.map(|badge| match badge {
            Badge::Count(n) => div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(n.to_string())
                .into_any_element(),
            Badge::Warning => dot(theme.warning),
            Badge::Danger => dot(theme.danger),
        });
        h_flex()
            .id(SharedString::from(format!("settings-nav-{}", section.id())))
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
                Icon::new(section.info().icon)
                    .size(px(crate::design::ROW_ICON))
                    .text_color(if selected {
                        theme.foreground
                    } else {
                        theme.muted_foreground
                    }),
            )
            .child(div().flex_1().min_w_0().truncate().child(section.label()))
            .children(badge)
            .on_click(cx.listener(move |this, _, _, cx| this.select(section, cx)))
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
                for section in group.iter() {
                    rows = rows.child(self.nav_row(*section, theme, cx));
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
            for section in hits {
                rows = rows.child(self.nav_row(section, theme, cx));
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

    /// Whether the sections show as a dropdown: the content's width as last
    /// drawn, or before that the width the dialog will take in `window`.
    pub(super) fn narrow(&self, window: &Window, cx: &App) -> bool {
        let width = self.width.get().unwrap_or_else(|| {
            // As the dialog sizes its surface: the window's own paddings and
            // the theme's margin clear on each side, then its unscaled 16px
            // padding either side of the content.
            let paddings = gpui_kit::component::window_paddings(window);
            let margin = cx.theme().spacing_tokens().lg;
            let room = window.viewport_size().width - paddings.left - paddings.right - margin * 2.;
            crate::design::layout_px(super::WIDTH).min(room) - gpui_kit::px(32.)
        });
        is_narrow(width)
    }

    /// The search and a dropdown of the sections, in place of the sidebar
    /// when the dialog is narrow. The search narrows the dropdown, and Enter
    /// opens its first match.
    pub(super) fn render_nav_row(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let query = self.nav_search.read(cx).value().to_string();
        let current = self.tab;
        let weak = cx.entity().downgrade();
        let sections = h_flex().flex_shrink_0().child(
            crate::design::button("settings-sections")
                .outline()
                .icon(Icon::new(current.info().icon))
                .label(current.label())
                .dropdown_caret(true)
                .dropdown_menu(move |mut menu, _, _| {
                    let hits = matching(&query);
                    let mut first = true;
                    for group in GROUPS {
                        let shown: Vec<Section> =
                            group.iter().copied().filter(|s| hits.contains(s)).collect();
                        if shown.is_empty() {
                            continue;
                        }
                        if !first {
                            menu = menu.separator();
                        }
                        first = false;
                        for section in shown {
                            let weak = weak.clone();
                            menu = menu.item(
                                PopupMenuItem::new(section.label())
                                    .icon(Icon::new(section.info().icon))
                                    .checked(section == current)
                                    .on_click(move |_, _, cx| {
                                        weak.update(cx, |this, cx| this.select(section, cx)).ok();
                                    }),
                            );
                        }
                    }
                    if first {
                        menu = menu.label("No settings match.");
                    }
                    menu
                }),
        );
        h_flex()
            .id("settings-nav-row")
            .gap_2()
            .pb_3()
            .border_b_1()
            .border_color(theme.border)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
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
            .child(sections)
            .into_any_element()
    }

    pub(super) fn render_page_header(&self, theme: &Theme, cx: &App) -> AnyElement {
        v_flex()
            .gap_0p5()
            .child(div().text_lg().font_semibold().child(self.tab.label()))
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
    use super::{GROUPS, Section, matching};

    #[test]
    fn search_finds_sections_by_label_and_contents() {
        use Section::*;
        assert_eq!(matching("").len(), 17);
        assert_eq!(matching("jev"), vec![AutoMode]);
        assert_eq!(matching("iphone"), vec![RemoteAccess]);
        assert_eq!(matching("ollama"), vec![Providers]);
        assert_eq!(matching("cost"), vec![Analytics]);
        assert_eq!(matching("worktrees"), vec![DiskUsage]);
        assert_eq!(matching("  agents "), vec![Agents]);
        // "key" is in Providers (API keys), MCP servers (secrets), Girard
        // tools (search key) and Shortcuts (keys).
        assert_eq!(
            matching("KEY"),
            vec![Providers, McpServers, GirardTools, Shortcuts]
        );
        assert_eq!(matching("font"), vec![General]);
        assert!(matching("zzz").is_empty());
    }

    #[test]
    fn every_section_is_in_one_group_and_has_its_own_id() {
        let mut grouped: Vec<Section> = GROUPS.iter().flat_map(|g| g.iter().copied()).collect();
        grouped.sort_by_key(|s| *s as usize);
        assert_eq!(grouped, Section::ALL);
        for section in Section::ALL {
            assert_eq!(Section::from_id(section.id()), Some(section));
        }
    }
}
