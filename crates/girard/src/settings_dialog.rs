//! The settings dialog: providers to sign in to, the installed harnesses, MCP
//! servers and the marketplace of ready-made ones, global skills, the tools
//! Girard itself gives agents, agent presets, the sandboxes agents run in, the
//! appearance (theme and accent color), and general preferences
//! (notifications and the terminal font).

use crate::design::px;
use std::collections::HashSet;

use agent_core::{HarnessKind, ProviderKind, Route};
use gpui_kit::component::{
    ActiveTheme as _, Icon, IconName, Sizable as _, Theme,
    button::{Button, ButtonVariants as _},
    checkbox::Checkbox,
    h_flex,
    input::{Input, InputEvent, InputState},
    spinner::Spinner,
    v_flex,
};
use gpui_kit::component::{Disableable as _, StyledExt as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use providers::{LoginPrompt, PRESETS, Provider};

pub use nav::Section;

use crate::{
    form::field,
    harnesses,
    mcp::McpHub,
    mcp_settings::McpSettings,
    provider_hub::{self, ProviderHub, ProviderStatus},
};

/// The dialog's width; a smaller window narrows it.
pub const WIDTH: f32 = 960.;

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

/// Adding or editing a Bedrock connection: one AWS profile in one region.
struct BedrockForm {
    /// The connection being edited; `None` when adding one.
    id: Option<String>,
    name: Entity<InputState>,
    profile: Entity<InputState>,
    region: Entity<InputState>,
    /// The profiles found in `~/.aws/config`, offered as quick picks.
    profiles: Vec<bedrock::Profile>,
    error: Option<String>,
    _subscriptions: Vec<Subscription>,
}

pub struct SettingsDialog {
    hub: Entity<ProviderHub>,
    mcp: Entity<McpSettings>,
    marketplace: Entity<crate::marketplace_settings::MarketplaceSettings>,
    skills: Entity<crate::skill_settings::SkillSettings>,
    agents: Entity<crate::agent_settings::AgentSettings>,
    /// Made the first time Sandboxes shows: it looks for podman.
    sandboxes: Option<Entity<crate::sandbox_settings::SandboxSettings>>,
    graph: Entity<crate::graph_settings::GraphSettings>,
    auto_mode: Entity<crate::auto_mode_settings::AutoModeSettings>,
    remote: Entity<crate::remote::settings::RemoteSettings>,
    /// The section shown.
    tab: Section,
    nav_search: Entity<InputState>,
    mcp_hub: Entity<McpHub>,
    form: Option<EndpointForm>,
    bedrock: Option<BedrockForm>,
    /// Providers whose model list is shown.
    expanded: HashSet<String>,
    shortcut_search: Entity<InputState>,
    /// Girard tool groups whose tools are shown, by index in `TOOL_GROUPS`.
    tools_open: HashSet<usize>,
    /// Which browser the canvas runs and whether `npx` is installed, looked
    /// up once per opening rather than on every render.
    browser_status: SharedString,
    terminal: terminal_rows::TerminalFontForm,
    accent: appearance_rows::AccentForm,
    search: search_rows::SearchKeyForm,
    /// Ollama's models, downloads and library, under its provider row.
    local: local_models::LocalModelsForm,
    /// Analytics and Disk usage read the workspace; without one they say
    /// so.
    workspace: Option<WeakEntity<crate::workspace::Workspace>>,
    /// Made the first time their sections show.
    analytics: Option<Entity<crate::workspace::analytics_tab::AnalyticsTab>>,
    disk: Option<Entity<crate::workspace::disk_tab::DiskTab>>,
    /// How wide the dialog's content was last drawn; narrow, the sections
    /// are a dropdown above the page instead of a column beside it.
    width: std::rc::Rc<std::cell::Cell<Option<Pixels>>>,
    _subscriptions: Vec<Subscription>,
}

impl SettingsDialog {
    #[cfg(test)]
    pub(crate) fn endpoint_form_open(&self) -> bool {
        self.form.is_some()
    }

    #[cfg(test)]
    pub(crate) fn section(&self) -> Section {
        self.tab
    }

    #[cfg(test)]
    pub(crate) fn preview_nav_search(&mut self, query: &str, window: &mut Window, cx: &mut App) {
        let query = query.to_owned();
        self.nav_search
            .update(cx, |input, cx| input.set_value(query, window, cx));
    }

    #[cfg(test)]
    pub(crate) fn preview_section(&mut self, section: Section, cx: &mut Context<Self>) {
        self.tab = section;
        cx.notify();
    }

    #[cfg(test)]
    pub(crate) fn preview_tabs(
        &self,
    ) -> (
        Option<Entity<crate::workspace::analytics_tab::AnalyticsTab>>,
        Option<Entity<crate::workspace::disk_tab::DiskTab>>,
    ) {
        (self.analytics.clone(), self.disk.clone())
    }

    #[cfg(test)]
    pub(crate) fn preview_general(&mut self) {
        self.tab = Section::General;
    }

    #[cfg(test)]
    pub(crate) fn preview_appearance(&mut self) {
        self.tab = Section::Appearance;
    }

    #[cfg(test)]
    pub(crate) fn preview_microsoft_365(&mut self) -> Entity<crate::graph_settings::GraphSettings> {
        self.tab = Section::Microsoft365;
        self.graph.clone()
    }

    #[cfg(test)]
    pub(crate) fn preview_remote_access(
        &mut self,
    ) -> Entity<crate::remote::settings::RemoteSettings> {
        self.tab = Section::RemoteAccess;
        self.remote.clone()
    }

    #[cfg(test)]
    pub(crate) fn preview_harnesses(&mut self) {
        self.tab = Section::Harnesses;
    }

    #[cfg(test)]
    pub(crate) fn preview_mcp(&mut self, form: bool, window: &mut Window, cx: &mut App) {
        self.tab = Section::McpServers;
        if form {
            self.mcp.update(cx, |m, cx| m.preview_form(window, cx));
        }
    }

    /// Opens the MCP add form at `url` as its lookup left it: still
    /// looking (`looking`), or having found `found`.
    #[cfg(test)]
    pub(crate) fn preview_mcp_lookup(
        &mut self,
        url: &str,
        looking: bool,
        found: Option<crate::server_card::Found>,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.tab = Section::McpServers;
        self.mcp.update(cx, |m, cx| {
            m.preview_lookup(url, looking, found, window, cx)
        });
    }

    #[cfg(test)]
    pub(crate) fn mcp_settings(&self) -> Entity<crate::mcp_settings::McpSettings> {
        self.mcp.clone()
    }

    #[cfg(test)]
    pub(crate) fn preview_skills(&mut self) {
        self.tab = Section::Skills;
    }

    #[cfg(test)]
    pub(crate) fn skills(&self) -> Entity<crate::skill_settings::SkillSettings> {
        self.skills.clone()
    }

    #[cfg(test)]
    pub(crate) fn preview_agents(&mut self) {
        self.tab = Section::Agents;
    }

    #[cfg(test)]
    pub(crate) fn agents(&self) -> Entity<crate::agent_settings::AgentSettings> {
        self.agents.clone()
    }

    #[cfg(test)]
    pub(crate) fn preview_sandboxes(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Entity<crate::sandbox_settings::SandboxSettings> {
        self.tab = Section::Sandboxes;
        self.sandboxes_page(cx)
    }

    fn sandboxes_page(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Entity<crate::sandbox_settings::SandboxSettings> {
        self.sandboxes
            .get_or_insert_with(|| cx.new(crate::sandbox_settings::SandboxSettings::new))
            .clone()
    }

    #[cfg(test)]
    pub(crate) fn preview_girard_tools(&mut self, open: &[usize]) {
        self.tab = Section::GirardTools;
        self.tools_open = open.iter().copied().collect();
    }

    #[cfg(test)]
    pub(crate) fn preview_marketplace(
        &mut self,
        entries: Vec<crate::marketplace::Entry>,
        open: Option<&str>,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.tab = Section::Marketplace;
        self.marketplace
            .update(cx, |m, cx| m.preview(entries, open, window, cx));
    }

    #[cfg(test)]
    pub(crate) fn marketplace(&self) -> Entity<crate::marketplace_settings::MarketplaceSettings> {
        self.marketplace.clone()
    }

    #[cfg(test)]
    pub(crate) fn tools_open_contains(&self, ix: usize) -> bool {
        self.tools_open.contains(&ix)
    }

    #[cfg(test)]
    pub(crate) fn preview_shortcuts(&mut self, query: &str, window: &mut Window, cx: &mut App) {
        self.tab = Section::Shortcuts;
        let query = query.to_owned();
        self.shortcut_search
            .update(cx, |input, cx| input.set_value(query, window, cx));
    }

    pub fn new(
        hub: Entity<ProviderHub>,
        mcp: Entity<McpHub>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let observe = cx.observe(&hub, |_, _, cx| cx.notify());
        let shortcut_search =
            cx.new(|cx| InputState::new(window, cx).placeholder("Search shortcuts"));
        let search = cx.subscribe(&shortcut_search, |_, _, event: &InputEvent, cx| {
            if let InputEvent::Change = event {
                cx.notify();
            }
        });
        let tab = std::env::var("GIRARD_DEV_SETTINGS")
            .ok()
            .and_then(|id| Section::from_id(&id))
            .or_else(|| cx.try_global::<nav::LastSection>().map(|last| last.0))
            .unwrap_or(Section::Providers);
        let nav_search = cx.new(|cx| InputState::new(window, cx).placeholder("Search settings"));
        // Enter opens the first section the search finds.
        let nav_change = cx.subscribe(&nav_search, |this, _, event: &InputEvent, cx| match event {
            InputEvent::Change => cx.notify(),
            InputEvent::PressEnter { .. } => this.open_first_match(cx),
            _ => {}
        });
        let agents =
            cx.new(|cx| crate::agent_settings::AgentSettings::new(hub.clone(), mcp.clone(), cx));
        let marketplace = cx.new(|cx| {
            crate::marketplace_settings::MarketplaceSettings::new(mcp.clone(), window, cx)
        });
        // A server just added shows under MCP servers, where it is checked
        // and signed in to.
        let added = cx.subscribe(&marketplace, |this, _, _, cx| {
            this.select(Section::McpServers, cx)
        });
        // Skill updates found upstream show on the Marketplace's badge.
        let updates = crate::skill_install::updates(cx);
        let updated = cx.observe(&updates, |_, _, cx| cx.notify());
        let local = local_models::LocalModelsForm::new(&hub, window, cx);
        let auto_mode =
            cx.new(|cx| crate::auto_mode_settings::AutoModeSettings::new(hub.clone(), window, cx));
        Self {
            hub,
            auto_mode,
            agents,
            sandboxes: None,
            graph: cx.new(|cx| crate::graph_settings::GraphSettings::new(window, cx)),
            remote: cx.new(|cx| crate::remote::settings::RemoteSettings::new(window, cx)),
            marketplace,
            mcp_hub: mcp.clone(),
            nav_search,
            mcp: cx.new(|cx| McpSettings::new(mcp, cx)),
            skills: cx.new(|cx| crate::skill_settings::SkillSettings::new(window, cx)),
            tab,
            form: None,
            bedrock: None,
            expanded: HashSet::new(),
            shortcut_search,
            tools_open: HashSet::new(),
            browser_status: tool_rows::browser_status(),
            terminal: terminal_rows::TerminalFontForm::new(window, cx),
            accent: appearance_rows::AccentForm::new(window, cx),
            search: search_rows::SearchKeyForm::new(window, cx),
            local,
            workspace: None,
            analytics: None,
            disk: None,
            width: Default::default(),
            _subscriptions: vec![observe, search, added, nav_change, updated],
        }
    }

    /// Shows the Marketplace's skills, where updates are.
    pub(crate) fn open_marketplace_skills(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.select(Section::Marketplace, cx);
        self.marketplace
            .update(cx, |m, cx| m.show_skills(window, cx));
    }

    /// The rules saved by "All projects" on permission cards.
    fn render_permissions(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let Some(workspace) = self.workspace.as_ref().and_then(|w| w.upgrade()) else {
            return div()
                .text_sm()
                .text_color(theme.muted_foreground)
                .child("Open a window to see this.")
                .into_any_element();
        };
        let keys = workspace.read(cx).global_allowed().clone();
        let weak = workspace.downgrade();
        v_flex()
            .gap_3()
            .child(div().text_sm().text_color(theme.muted_foreground).child(
                "These run without asking in every session of every project. A permission \
                 card's \u{201c}All projects\u{201d} adds to them; rules for one project are in its settings.",
            ))
            .child(crate::allowed_rules::render(
                "global-allowed-remove",
                &keys,
                "Nothing yet.",
                theme,
                move |key, window, cx| {
                    weak.update(cx, |w, cx| w.remove_allowed(None, &key, window, cx))
                        .ok();
                },
            ))
            .into_any_element()
    }

    /// Lets Analytics and Disk usage read `workspace`.
    pub fn with_workspace(mut self, workspace: WeakEntity<crate::workspace::Workspace>) -> Self {
        self.workspace = Some(workspace);
        self
    }

    /// Analytics' or Disk usage's view, made when first shown.
    fn workspace_tab(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let workspace = self.workspace.as_ref()?.upgrade()?;
        match self.tab {
            Section::Analytics => {
                if self.analytics.is_none() {
                    let tab = cx.new(|cx| {
                        crate::workspace::analytics_tab::AnalyticsTab::new(&workspace, cx)
                    });
                    self._subscriptions
                        .push(cx.observe(&tab, |_, _, cx| cx.notify()));
                    self.analytics = Some(tab);
                }
                self.analytics.clone().map(|t| t.into_any_element())
            }
            Section::DiskUsage => {
                if self.disk.is_none() {
                    let tab = cx.new(|cx| crate::workspace::disk_tab::DiskTab::new(&workspace, cx));
                    self._subscriptions
                        .push(cx.observe(&tab, |_, _, cx| cx.notify()));
                    self.disk = Some(tab);
                }
                self.disk.clone().map(|t| t.into_any_element())
            }
            _ => None,
        }
    }

    // MARK: Endpoint form

    /// Every shortcut as a cheat sheet: a card per group, in two columns
    /// kept about the same height.
    fn render_shortcuts(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        use gpui_kit::component::kbd::Kbd;
        let query = self.shortcut_search.read(cx).value();
        let os = cx.platform_info().os;
        let groups = crate::shortcuts::search(&query, os);
        let card =
            |group: &'static str, shortcuts: Vec<&'static crate::shortcuts::Shortcut>| {
                crate::form::item_card(theme)
                    .gap_1p5()
                    .child(div().pb_0p5().text_sm().font_semibold().child(group))
                    .children(shortcuts.into_iter().map(|s| {
                        h_flex()
                            .gap_2()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(s.action),
                            )
                            .child(h_flex().gap_1().flex_shrink_0().children(
                                s.keys.iter().map(|key| {
                                    Kbd::new(crate::keystroke(key, os).unwrap()).outline()
                                }),
                            ))
                    }))
            };
        let (mut left, mut right) = (
            v_flex().flex_1().min_w_0().gap_3(),
            v_flex().flex_1().min_w_0().gap_3(),
        );
        // A card's height is about its rows plus its title.
        let (mut left_rows, mut right_rows) = (0, 0);
        let empty = groups.is_empty();
        for (group, shortcuts) in groups {
            let rows = shortcuts.len() + 1;
            if left_rows <= right_rows {
                left_rows += rows;
                left = left.child(card(group, shortcuts));
            } else {
                right_rows += rows;
                right = right.child(card(group, shortcuts));
            }
        }
        v_flex()
            .gap_3()
            .child(
                Input::new(&self.shortcut_search)
                    .small()
                    .prefix(Icon::new(IconName::Search).text_color(theme.muted_foreground))
                    .cleanable(true),
            )
            .when(empty, |d| {
                d.child(
                    div()
                        .text_sm()
                        .text_color(theme.muted_foreground)
                        .child(format!("No shortcuts match “{}”.", query.trim())),
                )
            })
            .when(!empty, |d| {
                d.child(h_flex().items_start().gap_3().child(left).child(right))
            })
            .into_any_element()
    }
}

/// "Start from" and a chip per choice; the one in use is raised.
fn start_from(chips: impl IntoIterator<Item = Button>, theme: &Theme) -> Div {
    h_flex()
        .gap_1()
        .flex_wrap()
        .child(
            div()
                .mr_1()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child("Start from"),
        )
        .children(chips)
}

fn open_button(id: &str, url: String) -> Button {
    crate::design::compact_button(SharedString::from(format!("open-{id}")))
        .icon(IconName::ExternalLink)
        .label("Open page")
        .xsmall()
        .secondary()
        .on_click(move |_, _, _| {
            crate::launch::open_url(&url);
        })
}

impl Render for SettingsDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let content = match self.tab {
            Section::Providers => self.render_providers(&theme, cx),
            Section::Harnesses => self.render_harnesses(&theme, cx),
            Section::AutoMode => self.auto_mode.clone().into_any_element(),
            Section::Permissions => self.render_permissions(&theme, cx),
            Section::McpServers => self.mcp.clone().into_any_element(),
            Section::Marketplace => self.marketplace.clone().into_any_element(),
            Section::Skills => self.skills.clone().into_any_element(),
            Section::GirardTools => self.render_girard_tools(&theme, cx),
            Section::Agents => self.agents.clone().into_any_element(),
            Section::Sandboxes => self.sandboxes_page(cx).into_any_element(),
            Section::General => self.render_general(&theme, cx),
            Section::Appearance => self.render_appearance(&theme, cx),
            Section::Microsoft365 => self.graph.clone().into_any_element(),
            Section::RemoteAccess => self.remote.clone().into_any_element(),
            Section::Shortcuts => self.render_shortcuts(&theme, cx),
            Section::Analytics | Section::DiskUsage => {
                self.workspace_tab(cx).unwrap_or_else(|| {
                    div()
                        .text_sm()
                        .text_color(theme.muted_foreground)
                        .child("Open a window to see this.")
                        .into_any_element()
                })
            }
        };
        // Fills a dialog resized taller or shorter; otherwise as tall as
        // its content's starting height.
        let content = div()
            .id("settings-content")
            // As tall as this when the window has room; a dialog
            // filling the window squeezes it (see `movable_dialog`).
            .h(crate::design::layout_px(540.))
            .flex_grow(1.)
            .flex_shrink(1.)
            .min_h(px(120.))
            .overflow_y_scroll()
            .pr_1()
            .child(content);
        #[cfg(test)]
        let content = content.test_support();
        let narrow = self.narrow(window, cx);
        // Measures the width it is drawn at; crossing the narrow width
        // draws it again in the other layout.
        let width = self.width.clone();
        let measure = canvas(
            move |bounds, window, _| {
                let was = width.replace(Some(bounds.size.width));
                if was.is_some_and(|was| nav::is_narrow(was) != nav::is_narrow(bounds.size.width)) {
                    window.refresh();
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .size_full();
        // The sidebar spans the column beside the content without adding to
        // its height, so the content alone sets how tall the dialog starts.
        // Narrow, a row with the search and the sections takes its place.
        v_flex()
            .id("settings-dialog")
            // Fills the dialog by flexing (see `fit_child`).
            .w_full()
            .flex_1()
            .min_h_0()
            .relative()
            .when(!narrow, |d| d.pl(px(nav::NAV_WIDTH) + px(20.)))
            .gap_3()
            .child(measure)
            // Cmd+F (Ctrl+F elsewhere) searches the sections.
            .capture_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "f" && event.keystroke.modifiers.secondary(cx) {
                    cx.stop_propagation();
                    this.nav_search.update(cx, |i, cx| i.focus(window, cx));
                }
            }))
            .map(|d| {
                if narrow {
                    d.child(self.render_nav_row(&theme, cx))
                } else {
                    d.child(self.render_nav(&theme, cx))
                }
            })
            .child(self.render_page_header(&theme, cx))
            // Each page fades in as it's picked.
            .child(crate::motion::enter(
                content,
                SharedString::from(format!("settings-page-{}", self.tab.id())),
            ))
            .into_any_element()
    }
}

mod appearance_rows;
mod bedrock_rows;
mod endpoints;
mod general_rows;
mod harness_rows;
mod local_models;
pub(crate) mod nav;
mod provider_rows;
mod search_rows;
mod terminal_rows;
mod tool_rows;
