//! The dropdown that picks a model wherever one is chosen: the composer, the
//! ticket form and Settings' Code Review. Pinned models sit at the top; every
//! model is under More models, by provider.

use std::rc::Rc;

use gpui_kit::assets::IconName as Lucide;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Side, Sizable as _,
    button::ButtonVariants as _,
    h_flex,
    menu::{DropdownMenu as _, PopupMenu, PopupMenuItem},
    tooltip::Tooltip,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::{
    assets::model_icon,
    pinned_models::{self, PinnedModel},
    provider_hub::ModelChoice,
};

type OnSelect = Rc<dyn Fn(&ModelChoice, &mut Window, &mut App)>;

/// A button labelled with the selected model that lists the pinned models and,
/// under More models, every model the harness can use.
#[derive(IntoElement)]
pub struct ModelPicker {
    id: ElementId,
    choices: std::sync::Arc<[ModelChoice]>,
    /// Provider id and model id.
    selected: Option<(String, String)>,
    placeholder: SharedString,
    ghost: bool,
    disabled: bool,
    max_w: Option<Pixels>,
    tooltip: Option<SharedString>,
    on_select: Option<OnSelect>,
}

impl ModelPicker {
    pub fn new(
        id: impl Into<ElementId>,
        choices: impl Into<std::sync::Arc<[ModelChoice]>>,
        provider: &str,
        model: Option<&str>,
    ) -> Self {
        Self {
            id: id.into(),
            choices: choices.into(),
            selected: model.map(|model| (provider.to_string(), model.to_string())),
            placeholder: "Model".into(),
            ghost: false,
            disabled: false,
            max_w: None,
            tooltip: None,
            on_select: None,
        }
    }

    /// The composer's borderless style, instead of a secondary button.
    pub fn ghost(mut self) -> Self {
        self.ghost = true;
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// The label while no model is selected.
    pub fn placeholder(mut self, placeholder: impl Into<SharedString>) -> Self {
        self.placeholder = placeholder.into();
        self
    }

    pub fn max_w(mut self, max_w: Pixels) -> Self {
        self.max_w = Some(max_w);
        self
    }

    pub fn tooltip(mut self, tooltip: impl Into<SharedString>) -> Self {
        self.tooltip = Some(tooltip.into());
        self
    }

    pub fn on_select(mut self, f: impl Fn(&ModelChoice, &mut Window, &mut App) + 'static) -> Self {
        self.on_select = Some(Rc::new(f));
        self
    }
}

impl RenderOnce for ModelPicker {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        let Self {
            id,
            choices,
            selected,
            placeholder,
            ghost,
            disabled,
            max_w,
            tooltip,
            on_select,
        } = self;
        let label: SharedString = match &selected {
            Some((provider, model)) => choices
                .iter()
                .find(|c| c.provider_id == *provider && c.model.id == *model)
                .map_or_else(|| model.clone(), |c| c.model.display_name().to_string())
                .into(),
            None => placeholder,
        };
        let icon = selected.as_ref().map(|(_, model)| model_icon(model));
        let choices = Rc::new(choices);
        crate::design::button(id)
            .small()
            .map(|b| if ghost { b.ghost() } else { b.secondary() })
            .when_some(max_w, |b, w| b.max_w(w))
            .when_some(icon, |b, icon| b.icon(icon))
            .label(label)
            .dropdown_caret(true)
            .disabled(disabled)
            .when_some(tooltip, |b, tooltip| b.tooltip(tooltip))
            .dropdown_menu(move |menu, window, cx| {
                let builder = Menu {
                    selected: selected.clone(),
                    on_select: on_select.clone(),
                };
                let layout = layout(&choices, &pinned_models::pinned(cx), builder.selected());
                builder.build(menu, layout, window, cx)
            })
    }
}

/// The model's name, with Copilot's premium-request multiplier.
pub fn model_title(model: &agent_core::ModelInfo) -> String {
    match model.multiplier {
        Some(x) if x != 1.0 => format!("{} · {x}x", model.display_name()),
        _ => model.display_name().to_string(),
    }
}

/// What the menu lists: the top level, then each provider's models.
#[derive(Debug, PartialEq)]
struct Layout {
    top: Vec<ModelChoice>,
    groups: Vec<Group>,
}

#[derive(Debug, PartialEq)]
struct Group {
    provider_name: String,
    models: Vec<ModelChoice>,
}

/// The pinned models the harness can use, in pin order, then the selected
/// model if it isn't pinned. Groups keep the providers' registry order.
fn layout(choices: &[ModelChoice], pins: &[PinnedModel], selected: Option<(&str, &str)>) -> Layout {
    let find = |provider: &str, model: &str| {
        choices
            .iter()
            .find(|c| c.provider_id == provider && c.model.id == model)
    };
    let mut top: Vec<ModelChoice> = pins
        .iter()
        .filter_map(|pin| find(&pin.provider, &pin.model))
        .cloned()
        .collect();
    if let Some(current) = selected.and_then(|(provider, model)| find(provider, model))
        && !top.contains(current)
    {
        top.push(current.clone());
    }
    let mut groups: Vec<(String, Group)> = Vec::new();
    for choice in choices {
        match groups.last_mut() {
            Some((id, group)) if *id == choice.provider_id => group.models.push(choice.clone()),
            _ => groups.push((
                choice.provider_id.clone(),
                Group {
                    provider_name: choice.provider_name.clone(),
                    models: vec![choice.clone()],
                },
            )),
        }
    }
    Layout {
        top,
        groups: groups.into_iter().map(|(_, group)| group).collect(),
    }
}

/// Builds the menu and its submenus; cloned into each submenu's builder.
#[derive(Clone)]
struct Menu {
    selected: Option<(String, String)>,
    on_select: Option<OnSelect>,
}

impl Menu {
    fn selected(&self) -> Option<(&str, &str)> {
        self.selected
            .as_ref()
            .map(|(provider, model)| (provider.as_str(), model.as_str()))
    }

    fn build(
        self,
        menu: PopupMenu,
        layout: Layout,
        window: &mut Window,
        cx: &mut Context<PopupMenu>,
    ) -> PopupMenu {
        let mut menu = style(menu);
        if layout.groups.is_empty() {
            return menu.item(PopupMenuItem::new("No models available").disabled(true));
        }
        for choice in &layout.top {
            menu = menu.item(self.row(choice, true));
        }
        let groups = Rc::new(layout.groups);
        menu.separator()
            .submenu("More models", window, cx, move |menu, window, cx| {
                let mut menu = style(menu);
                // A lone provider's models need no submenu of their own.
                if let [group] = groups.as_slice() {
                    return self.models(scrolling(menu), &group.models);
                }
                for (ix, group) in groups.iter().enumerate() {
                    let (this, groups) = (self.clone(), groups.clone());
                    menu = menu.submenu(
                        group.provider_name.clone(),
                        window,
                        cx,
                        move |menu, _, _| this.models(scrolling(style(menu)), &groups[ix].models),
                    );
                }
                menu
            })
    }

    fn models(&self, mut menu: PopupMenu, models: &[ModelChoice]) -> PopupMenu {
        for choice in models {
            menu = menu.item(self.row(choice, false));
        }
        menu
    }

    /// A model, with its provider at the top level, where the same model may
    /// come from two providers.
    fn row(&self, choice: &ModelChoice, top: bool) -> PopupMenuItem {
        let checked =
            self.selected() == Some((choice.provider_id.as_str(), choice.model.id.as_str()));
        let title = model_title(&choice.model);
        let provider_name = top.then(|| choice.provider_name.clone());
        let (provider, model) = (choice.provider_id.clone(), choice.model.id.clone());
        let row_group = SharedString::from(format!("model-row:{provider}/{model}"));
        let (on_select, picked) = (self.on_select.clone(), choice.clone());
        PopupMenuItem::element(move |_, cx| {
            let muted = cx.theme().muted_foreground;
            h_flex()
                .w_full()
                .gap_2()
                .group(row_group.clone())
                .child(div().flex_1().min_w_0().truncate().child(title.clone()))
                .when_some(provider_name.clone(), |row, name| {
                    row.child(div().flex_none().text_xs().text_color(muted).child(name))
                })
                .child(pin_toggle(&provider, &model, row_group.clone(), cx))
        })
        .icon(model_icon(&choice.model.id))
        .checked(checked)
        .on_click(move |_, window, cx| {
            if let Some(f) = &on_select {
                f(&picked, window, cx);
            }
        })
    }
}

fn style(menu: PopupMenu) -> PopupMenu {
    menu.check_side(Side::Right)
        .min_w(crate::design::layout_px(260.))
}

/// Providers like Copilot and OpenRouter offer hundreds of models.
fn scrolling(menu: PopupMenu) -> PopupMenu {
    menu.scrollable(true).max_h(crate::design::layout_px(420.))
}

/// Pins or unpins the model without picking it or closing the menu. Shown on
/// hover until the model is pinned.
fn pin_toggle(provider: &str, model: &str, row_group: SharedString, cx: &App) -> impl IntoElement {
    let pinned = pinned_models::is_pinned(provider, model, cx);
    let (provider, model) = (provider.to_string(), model.to_string());
    div()
        .id(SharedString::from(format!("pin:{provider}/{model}")))
        .flex_none()
        .child(Icon::new(Lucide::Pin).xsmall())
        .when(!pinned, |pin| {
            pin.text_color(cx.theme().muted_foreground)
                .opacity(0.)
                .group_hover(row_group, |style| style.opacity(1.))
        })
        .tooltip(move |window, cx| {
            Tooltip::new(if pinned { "Unpin" } else { "Pin" }).build(window, cx)
        })
        // Keep the row from seeing the click, which would pick the model.
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(move |_, window, cx| {
            cx.stop_propagation();
            pinned_models::toggle(&provider, &model, window, cx);
            window.refresh();
        })
}

#[cfg(test)]
mod tests {
    use super::{Group, Layout, layout};
    use crate::{pinned_models::PinnedModel, provider_hub::ModelChoice};
    use agent_core::ModelInfo;

    fn choice(provider: &str, model: &str) -> ModelChoice {
        ModelChoice {
            provider_id: provider.into(),
            provider_name: provider.to_uppercase(),
            model: ModelInfo::new(model, ""),
        }
    }

    fn pin(provider: &str, model: &str) -> PinnedModel {
        PinnedModel {
            provider: provider.into(),
            model: model.into(),
        }
    }

    fn choices() -> Vec<ModelChoice> {
        vec![
            choice("copilot", "gpt-5"),
            choice("copilot", "opus"),
            choice("claude", "opus"),
            choice("claude", "sonnet"),
        ]
    }

    #[test]
    fn pins_lead_in_pin_order_and_hide_when_unavailable() {
        let pins = [
            pin("claude", "sonnet"),
            pin("gone", "x"),
            pin("copilot", "gpt-5"),
        ];
        let top = layout(&choices(), &pins, None).top;
        assert_eq!(
            top,
            [choice("claude", "sonnet"), choice("copilot", "gpt-5")]
        );
    }

    #[test]
    fn the_selected_model_follows_the_pins_once() {
        let pins = [pin("claude", "sonnet")];
        let top = layout(&choices(), &pins, Some(("copilot", "opus"))).top;
        assert_eq!(top, [choice("claude", "sonnet"), choice("copilot", "opus")]);
        let top = layout(&choices(), &pins, Some(("claude", "sonnet"))).top;
        assert_eq!(top, [choice("claude", "sonnet")]);
        // A model the harness can't use isn't offered.
        assert!(layout(&choices(), &[], Some(("gone", "x"))).top.is_empty());
    }

    #[test]
    fn groups_keep_the_provider_order() {
        let groups = layout(&choices(), &[], None).groups;
        assert_eq!(
            groups,
            [
                Group {
                    provider_name: "COPILOT".into(),
                    models: vec![choice("copilot", "gpt-5"), choice("copilot", "opus")],
                },
                Group {
                    provider_name: "CLAUDE".into(),
                    models: vec![choice("claude", "opus"), choice("claude", "sonnet")],
                },
            ]
        );
    }

    #[test]
    fn no_choices_lay_out_nothing() {
        assert_eq!(
            layout(&[], &[pin("claude", "opus")], Some(("claude", "opus"))),
            Layout {
                top: vec![],
                groups: vec![]
            }
        );
    }
}
