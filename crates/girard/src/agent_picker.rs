//! The dropdown that picks who runs a session or ticket: an agent preset
//! (see [`crate::agents`]) or, under Custom, a provider, model and harness.
//! Used by the composer, the ticket form, the ticket cards and, for the code
//! reviewer, Settings → Agents, which offers agents only.

use std::{path::PathBuf, rc::Rc, sync::Arc};

use agent_core::{HarnessKind, ModelInfo};
use gpui_kit::assets::IconName as Lucide;
use gpui_kit::component::{
    Icon, Side, Sizable as _,
    button::{Button, ButtonVariants as _},
    menu::{DropdownMenu as _, PopupMenu, PopupMenuItem},
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::{
    agents::AgentHub,
    assets::harness_icon,
    harnesses,
    model_picker::{model_title, scrolling, style},
    pinned_models::{self, PinnedModel},
    provider_hub::{ModelChoice, ProviderHub},
    store::AgentSetup,
};

type OnSelect = Rc<dyn Fn(Option<String>, &mut Window, &mut App)>;
type OnCustom = Rc<dyn Fn(&CustomPick, &mut Window, &mut App)>;

/// A harness, provider and model picked without an agent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CustomPick {
    pub harness: HarnessKind,
    pub provider: String,
    pub model: Option<String>,
}

impl CustomPick {
    pub fn of(setup: &AgentSetup) -> Self {
        Self {
            harness: setup.harness,
            provider: setup.provider.clone(),
            model: setup.model.clone(),
        }
    }
}

/// Puts `pick` into `setup` and drops its agent. A new harness gets its
/// default mode; the caller checks the effort.
pub fn apply_custom(setup: &mut AgentSetup, pick: &CustomPick) {
    if setup.harness != pick.harness {
        setup.harness = pick.harness;
        setup.mode = harnesses::get(pick.harness).default_mode();
    }
    setup.provider = pick.provider.clone();
    setup.model = pick.model.clone();
    setup.agent = None;
}

/// What the button shows next to its label.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ButtonIcon {
    /// An agent's picture, or the generic bot.
    Agent(Option<PathBuf>),
    Harness(HarnessKind),
}

/// The button's label and icon for agent `selected` or, without one, the
/// custom choice (when offered) or `none_label`.
pub fn label_for(
    selected: Option<&str>,
    agents: Option<&AgentHub>,
    custom: Option<(&CustomPick, &ProviderHub)>,
    none_label: &str,
) -> (SharedString, ButtonIcon) {
    match (selected, custom) {
        (Some(id), _) => match agents
            .and_then(|hub| hub.get(id))
            .filter(|a| a.config.is_ok())
        {
            Some(agent) => (
                agent.name().to_string().into(),
                ButtonIcon::Agent(agent.icon.clone()),
            ),
            None => ("Missing agent".into(), ButtonIcon::Agent(None)),
        },
        (None, Some((pick, providers))) => {
            let label = match &pick.model {
                Some(model) => providers
                    .models_for(pick.harness)
                    .iter()
                    .find(|c| c.provider_id == pick.provider && c.model.id == *model)
                    .map_or_else(|| model.clone(), |c| c.model.display_name().to_string()),
                None => "Choose model".into(),
            };
            (label.into(), ButtonIcon::Harness(pick.harness))
        }
        (None, None) => (none_label.to_string().into(), ButtonIcon::Agent(None)),
    }
}

/// The picker's button, without its menu: also the read-only version.
pub fn button(id: impl Into<ElementId>, label: SharedString, icon: ButtonIcon) -> Button {
    let button = crate::design::button(id).small();
    match icon {
        // Pictures go in as children, which follow the label.
        ButtonIcon::Agent(Some(path)) => button
            .accessibility_label(label.clone())
            .child(agent_icon(Some(path), px(16.)))
            .child(
                div()
                    .min_w_0()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .child(label),
            ),
        ButtonIcon::Agent(None) => button.icon(Icon::new(Lucide::Bot)).label(label),
        ButtonIcon::Harness(kind) => button.icon(harness_icon(kind)).label(label),
    }
}

/// An agent the menu offers.
struct Choice {
    id: String,
    name: String,
    icon: Option<PathBuf>,
    harness: HarnessKind,
}

/// A button showing the selected agent, or the custom model, that lists the
/// agents whose configs are readable and, under Custom, every provider's
/// models and the harnesses that run them.
#[derive(IntoElement)]
pub struct AgentPicker {
    id: ElementId,
    selected: Option<String>,
    agents: Option<Entity<AgentHub>>,
    choices: Vec<Choice>,
    /// Offers Custom, with the current custom choice.
    custom: Option<(Entity<ProviderHub>, CustomPick)>,
    /// The session's harness when it can't change any more.
    harness_locked: Option<HarnessKind>,
    ghost: bool,
    /// What the button and the first item say when no agent is picked; no
    /// such item while Custom is offered, unless set.
    none_label: Option<&'static str>,
    tooltip: Option<SharedString>,
    on_select: Option<OnSelect>,
    on_custom: Option<OnCustom>,
}

impl AgentPicker {
    pub fn new(
        id: impl Into<ElementId>,
        selected: Option<String>,
        hub: Option<&Entity<AgentHub>>,
        cx: &App,
    ) -> Self {
        let choices = hub
            .map(|hub| hub.read(cx).agents())
            .unwrap_or_default()
            .iter()
            .filter_map(|a| {
                let config = a.config.as_ref().ok()?;
                Some(Choice {
                    id: a.id.clone(),
                    name: config.name.clone(),
                    icon: a.icon.clone(),
                    harness: config.harness,
                })
            })
            .collect();
        Self {
            id: id.into(),
            selected,
            agents: hub.cloned(),
            choices,
            custom: None,
            harness_locked: None,
            ghost: false,
            none_label: None,
            tooltip: None,
            on_select: None,
            on_custom: None,
        }
    }

    /// Offers Custom: the provider, model and harness of `current`, which
    /// is picked while no agent is.
    pub fn custom(mut self, providers: Entity<ProviderHub>, current: CustomPick) -> Self {
        self.custom = Some((providers, current));
        self
    }

    /// Lists no agents, only Custom: the session can't take one.
    pub fn without_agents(mut self) -> Self {
        self.choices.clear();
        self
    }

    /// The composer's borderless style, instead of a secondary button.
    pub fn ghost(mut self) -> Self {
        self.ghost = true;
        self
    }

    /// Offers no agent as a first item called `label`.
    pub fn none_label(mut self, label: &'static str) -> Self {
        self.none_label = Some(label);
        self
    }

    /// Only agents and harnesses matching `harness` can be picked: the
    /// session started.
    pub fn harness_locked(mut self, harness: Option<HarnessKind>) -> Self {
        self.harness_locked = harness;
        self
    }

    pub fn tooltip(mut self, tooltip: impl Into<SharedString>) -> Self {
        self.tooltip = Some(tooltip.into());
        self
    }

    pub fn on_select(
        mut self,
        f: impl Fn(Option<String>, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_select = Some(Rc::new(f));
        self
    }

    pub fn on_custom(mut self, f: impl Fn(&CustomPick, &mut Window, &mut App) + 'static) -> Self {
        self.on_custom = Some(Rc::new(f));
        self
    }
}

/// An agent's icon at `size`, or the generic bot.
pub fn agent_icon(icon: Option<PathBuf>, size: Pixels) -> AnyElement {
    match icon {
        Some(path) => img(path).size(size).flex_shrink_0().into_any_element(),
        None => Icon::new(Lucide::Bot).size(size).into_any_element(),
    }
}

impl RenderOnce for AgentPicker {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let Self {
            id,
            selected,
            agents,
            choices,
            custom,
            harness_locked,
            ghost,
            none_label,
            tooltip,
            on_select,
            on_custom,
        } = self;
        let (label, icon) = label_for(
            selected.as_deref(),
            agents.as_ref().map(|hub| hub.read(cx)),
            custom
                .as_ref()
                .map(|(providers, pick)| (pick, providers.read(cx))),
            none_label.unwrap_or("No agent"),
        );
        // A custom choice says where its model comes from.
        let tooltip = tooltip.or_else(|| {
            let (providers, pick) = custom.as_ref().filter(|_| selected.is_none())?;
            let provider = providers
                .read(cx)
                .providers()
                .iter()
                .find(|p| p.id() == pick.provider)
                .map_or_else(|| pick.provider.clone(), |p| p.name());
            Some(format!("Custom · {provider} · {}", pick.harness.label()).into())
        });
        // Without Custom, no agent is always an item.
        let none_label = none_label.or(custom.is_none().then_some("No agent"));
        let custom = custom.map(|(providers, pick)| CustomMenu {
            providers,
            current: selected.is_none().then_some(pick),
            harness_locked,
            on_custom,
        });
        button(id, label, icon)
            .map(|b| if ghost { b.ghost() } else { b.secondary() })
            .dropdown_caret(true)
            .when_some(tooltip, |b, tooltip| b.tooltip(tooltip))
            .dropdown_menu(move |mut menu, window, cx| {
                menu = menu.check_side(Side::Right);
                if let Some(none_label) = none_label {
                    let on_none = on_select.clone();
                    menu = menu.item(
                        PopupMenuItem::new(none_label)
                            .checked(selected.is_none())
                            .on_click(move |_, window, cx| {
                                if let Some(f) = &on_none {
                                    f(None, window, cx);
                                }
                            }),
                    );
                }
                for choice in &choices {
                    let enabled = harness_locked.is_none_or(|h| h == choice.harness);
                    let (id, name, icon) =
                        (choice.id.clone(), choice.name.clone(), choice.icon.clone());
                    let title = if enabled {
                        name.clone()
                    } else {
                        format!("{name} (different harness than this session)")
                    };
                    let on_select = on_select.clone();
                    menu = menu.item(
                        PopupMenuItem::element(move |_, _| {
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(agent_icon(icon.clone(), px(16.)))
                                .child(title.clone())
                        })
                        .checked(selected.as_deref() == Some(id.as_str()))
                        .disabled(!enabled)
                        .on_click(move |_, window, cx| {
                            if let Some(f) = &on_select {
                                f(Some(id.clone()), window, cx);
                            }
                        }),
                    );
                }
                if let Some(custom) = &custom {
                    if none_label.is_some() || !choices.is_empty() {
                        menu = menu.separator();
                    }
                    let (custom, layout) = (custom.clone(), Rc::new(custom.layout(cx)));
                    menu = menu.submenu_with_icon(
                        Some(Icon::new(Lucide::SlidersHorizontal)),
                        "Custom",
                        window,
                        cx,
                        move |menu, window, cx| custom.build(menu, &layout, window, cx),
                    );
                }
                menu
            })
    }
}

/// What Custom lists: the pinned models, then each provider's models, each
/// with the harnesses that can run it.
#[derive(Debug, PartialEq)]
struct CustomLayout {
    pinned: Vec<CustomModel>,
    providers: Vec<CustomProvider>,
}

#[derive(Debug, PartialEq)]
struct CustomProvider {
    name: String,
    models: Vec<CustomModel>,
}

#[derive(Clone, Debug, PartialEq)]
struct CustomModel {
    provider_id: String,
    provider_name: String,
    model: ModelInfo,
    harnesses: Vec<HarnessKind>,
}

/// Merges each harness's models (see [`ProviderHub::models_for`]) by
/// provider, in `order`, and by model, in the order they first appear.
fn custom_layout(
    per_harness: &[(HarnessKind, Arc<[ModelChoice]>)],
    order: &[String],
    pins: &[PinnedModel],
) -> CustomLayout {
    let mut models: Vec<CustomModel> = Vec::new();
    for (harness, choices) in per_harness {
        for choice in choices.iter() {
            match models
                .iter_mut()
                .find(|m| m.provider_id == choice.provider_id && m.model.id == choice.model.id)
            {
                Some(model) => model.harnesses.push(*harness),
                None => models.push(CustomModel {
                    provider_id: choice.provider_id.clone(),
                    provider_name: choice.provider_name.clone(),
                    model: choice.model.clone(),
                    harnesses: vec![*harness],
                }),
            }
        }
    }
    let pinned = pins
        .iter()
        .filter_map(|pin| {
            models
                .iter()
                .find(|m| m.provider_id == pin.provider && m.model.id == pin.model)
                .cloned()
        })
        .collect();
    let rank = |id: &str| order.iter().position(|o| o == id).unwrap_or(order.len());
    let mut providers: Vec<(String, CustomProvider)> = Vec::new();
    for model in models {
        match providers
            .iter_mut()
            .find(|(id, _)| *id == model.provider_id)
        {
            Some((_, provider)) => provider.models.push(model),
            None => providers.push((
                model.provider_id.clone(),
                CustomProvider {
                    name: model.provider_name.clone(),
                    models: vec![model],
                },
            )),
        }
    }
    providers.sort_by_key(|(id, _)| rank(id));
    CustomLayout {
        pinned,
        providers: providers.into_iter().map(|(_, p)| p).collect(),
    }
}

/// Builds Custom's submenus; cloned into each one's builder.
#[derive(Clone)]
struct CustomMenu {
    providers: Entity<ProviderHub>,
    /// The custom choice while no agent is picked, to check.
    current: Option<CustomPick>,
    harness_locked: Option<HarnessKind>,
    on_custom: Option<OnCustom>,
}

impl CustomMenu {
    fn layout(&self, cx: &App) -> CustomLayout {
        let hub = self.providers.read(cx);
        let per_harness: Vec<_> = HarnessKind::ALL
            .into_iter()
            .map(|kind| (kind, hub.models_for(kind)))
            .collect();
        let order: Vec<String> = hub.providers().iter().map(|p| p.id().to_string()).collect();
        custom_layout(&per_harness, &order, &pinned_models::pinned(cx))
    }

    fn build(
        &self,
        menu: PopupMenu,
        layout: &Rc<CustomLayout>,
        window: &mut Window,
        cx: &mut Context<PopupMenu>,
    ) -> PopupMenu {
        let mut menu = style(menu);
        if layout.providers.is_empty() {
            return menu.item(PopupMenuItem::new("No models available").disabled(true));
        }
        for model in &layout.pinned {
            let title = format!("{} · {}", model_title(&model.model), model.provider_name);
            menu = self.model(menu, model, title, window, cx);
        }
        if !layout.pinned.is_empty() {
            menu = menu.separator();
        }
        for (ix, provider) in layout.providers.iter().enumerate() {
            let (this, layout) = (self.clone(), layout.clone());
            menu = menu.submenu(
                provider.name.clone(),
                window,
                cx,
                move |menu, window, cx| {
                    let mut menu = scrolling(style(menu));
                    for model in &layout.providers[ix].models {
                        menu = this.model(menu, model, model_title(&model.model), window, cx);
                    }
                    menu
                },
            );
        }
        menu
    }

    /// `model`'s submenu: the harnesses that run it, and its pin.
    fn model(
        &self,
        menu: PopupMenu,
        model: &CustomModel,
        title: String,
        window: &mut Window,
        cx: &mut Context<PopupMenu>,
    ) -> PopupMenu {
        let (this, model) = (self.clone(), model.clone());
        let icon = crate::assets::model_icon(&model.model.id);
        menu.submenu_with_icon(Some(icon), title, window, cx, move |menu, _, cx| {
            let mut menu = style(menu);
            for &kind in &model.harnesses {
                menu = menu.item(this.harness(&model, kind));
            }
            let pinned = pinned_models::is_pinned(&model.provider_id, &model.model.id, cx);
            let (provider, id) = (model.provider_id.clone(), model.model.id.clone());
            menu.separator().item(
                PopupMenuItem::new(if pinned { "Unpin model" } else { "Pin model" })
                    .icon(Icon::new(Lucide::Pin))
                    .on_click(move |_, window, cx| {
                        pinned_models::toggle(&provider, &id, window, cx);
                    }),
            )
        })
    }

    fn harness(&self, model: &CustomModel, kind: HarnessKind) -> PopupMenuItem {
        let pick = CustomPick {
            harness: kind,
            provider: model.provider_id.clone(),
            model: Some(model.model.id.clone()),
        };
        let installed = harnesses::binary(kind).is_some();
        let locked = self.harness_locked.is_some_and(|h| h != kind);
        let title = if locked {
            format!("{} (different harness than this session)", kind.label())
        } else {
            crate::harness_picker::title(kind, installed, true)
        };
        let on_custom = self.on_custom.clone();
        PopupMenuItem::new(title)
            .icon(harness_icon(kind))
            .checked(self.current.as_ref() == Some(&pick))
            .disabled(!installed || locked)
            .on_click(move |_, window, cx| {
                if let Some(f) = &on_custom {
                    f(&pick, window, cx);
                }
            })
    }
}

#[cfg(test)]
mod tests {
    use super::{CustomPick, apply_custom, custom_layout};
    use crate::{pinned_models::PinnedModel, provider_hub::ModelChoice, store::AgentSetup};
    use agent_core::{HarnessKind, ModelInfo};
    use std::sync::Arc;

    fn choice(provider: &str, model: &str) -> ModelChoice {
        ModelChoice {
            provider_id: provider.into(),
            provider_name: provider.to_uppercase(),
            model: ModelInfo::new(model, ""),
        }
    }

    fn per_harness() -> Vec<(HarnessKind, Arc<[ModelChoice]>)> {
        vec![
            (
                HarnessKind::ClaudeCode,
                vec![choice("claude", "opus"), choice("copilot", "opus")].into(),
            ),
            (
                HarnessKind::CopilotCli,
                vec![choice("copilot", "gpt-5"), choice("copilot", "opus")].into(),
            ),
        ]
    }

    fn order() -> Vec<String> {
        vec!["copilot".into(), "claude".into()]
    }

    /// A provider's name and its models' ids, with their harnesses.
    type Summary = Vec<(String, Vec<(String, Vec<HarnessKind>)>)>;

    fn summary(per_harness: &[(HarnessKind, Arc<[ModelChoice]>)]) -> Summary {
        custom_layout(per_harness, &order(), &[])
            .providers
            .into_iter()
            .map(|p| {
                let models = p
                    .models
                    .into_iter()
                    .map(|m| (m.model.id, m.harnesses))
                    .collect();
                (p.name, models)
            })
            .collect()
    }

    #[test]
    fn models_merge_across_harnesses_in_provider_order() {
        use HarnessKind::{ClaudeCode, CopilotCli};
        assert_eq!(
            summary(&per_harness()),
            [
                (
                    "COPILOT".to_string(),
                    vec![
                        ("opus".to_string(), vec![ClaudeCode, CopilotCli]),
                        ("gpt-5".to_string(), vec![CopilotCli]),
                    ]
                ),
                (
                    "CLAUDE".to_string(),
                    vec![("opus".to_string(), vec![ClaudeCode])]
                ),
            ]
        );
    }

    #[test]
    fn pins_lead_in_pin_order_and_hide_when_unavailable() {
        let pins = [
            PinnedModel {
                provider: "copilot".into(),
                model: "gpt-5".into(),
            },
            PinnedModel {
                provider: "gone".into(),
                model: "x".into(),
            },
            PinnedModel {
                provider: "claude".into(),
                model: "opus".into(),
            },
        ];
        let pinned: Vec<_> = custom_layout(&per_harness(), &order(), &pins)
            .pinned
            .into_iter()
            .map(|m| (m.provider_id, m.model.id))
            .collect();
        assert_eq!(
            pinned,
            [
                ("copilot".to_string(), "gpt-5".to_string()),
                ("claude".to_string(), "opus".to_string())
            ]
        );
    }

    #[test]
    fn no_models_lay_out_nothing() {
        let layout = custom_layout(&[(HarnessKind::Codex, Arc::from([]))], &order(), &[]);
        assert!(layout.providers.is_empty() && layout.pinned.is_empty());
    }

    #[test]
    fn a_custom_pick_drops_the_agent_and_resets_a_new_harness_mode() {
        let mut setup = AgentSetup {
            harness: HarnessKind::Codex,
            mode: "custom-mode".into(),
            agent: Some("reviewer".into()),
            effort: Some("high".into()),
            ..Default::default()
        };
        let same = CustomPick {
            harness: HarnessKind::Codex,
            provider: "chatgpt".into(),
            model: Some("gpt-5".into()),
        };
        apply_custom(&mut setup, &same);
        assert_eq!(setup.agent, None);
        assert_eq!(setup.mode, "custom-mode");
        assert_eq!(CustomPick::of(&setup), same);
        let other = CustomPick {
            harness: HarnessKind::ClaudeCode,
            ..same
        };
        apply_custom(&mut setup, &other);
        assert_eq!(
            setup.mode,
            crate::harnesses::get(HarnessKind::ClaudeCode).default_mode()
        );
        assert_eq!(CustomPick::of(&setup), other);
        // Effort is the caller's to check.
        assert_eq!(setup.effort.as_deref(), Some("high"));
    }
}
