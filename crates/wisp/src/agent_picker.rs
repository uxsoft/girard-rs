//! The dropdown that picks an agent preset (see [`crate::agents`]) for a
//! session or ticket, or the code reviewer: the composer, the ticket form and
//! Settings → Agents.

use std::{path::PathBuf, rc::Rc};

use agent_core::HarnessKind;
use gpui_kit::assets::IconName as Lucide;
use gpui_kit::component::{
    Icon, Side, Sizable as _,
    button::ButtonVariants as _,
    menu::{DropdownMenu as _, PopupMenuItem},
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::agents::AgentHub;

type OnSelect = Rc<dyn Fn(Option<String>, &mut Window, &mut App)>;

/// An agent the menu offers.
struct Choice {
    id: String,
    name: String,
    icon: Option<PathBuf>,
    harness: HarnessKind,
}

/// A button showing the selected agent's icon and name, or "No agent",
/// that lists the agents whose configs are readable.
#[derive(IntoElement)]
pub struct AgentPicker {
    id: ElementId,
    selected: Option<String>,
    /// The selected agent's name and icon; `None` when it no longer exists.
    current: Option<(String, Option<PathBuf>)>,
    choices: Vec<Choice>,
    /// The session's harness when it can't change any more.
    harness_locked: Option<HarnessKind>,
    ghost: bool,
    /// What the button and the first item say when no agent is picked.
    none_label: &'static str,
    tooltip: Option<SharedString>,
    on_select: Option<OnSelect>,
}

impl AgentPicker {
    pub fn new(id: impl Into<ElementId>, selected: Option<String>, hub: &AgentHub) -> Self {
        let current = selected.as_deref().and_then(|id| {
            hub.get(id)
                .filter(|a| a.config.is_ok())
                .map(|a| (a.name().to_string(), a.icon.clone()))
        });
        let choices = hub
            .agents()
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
            current,
            choices,
            harness_locked: None,
            ghost: false,
            none_label: "No agent",
            tooltip: None,
            on_select: None,
        }
    }

    /// The composer's borderless style, instead of a secondary button.
    pub fn ghost(mut self) -> Self {
        self.ghost = true;
        self
    }

    /// What to call no agent, instead of "No agent".
    pub fn none_label(mut self, label: &'static str) -> Self {
        self.none_label = label;
        self
    }

    /// Only agents running `harness` can be picked: the session started.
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
}

/// An agent's icon at `size`, or the generic bot.
pub fn agent_icon(icon: Option<PathBuf>, size: Pixels) -> AnyElement {
    match icon {
        Some(path) => img(path).size(size).flex_shrink_0().into_any_element(),
        None => Icon::new(Lucide::Bot).size(size).into_any_element(),
    }
}

impl RenderOnce for AgentPicker {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        let Self {
            id,
            selected,
            current,
            choices,
            harness_locked,
            ghost,
            none_label,
            tooltip,
            on_select,
        } = self;
        let (label, icon): (SharedString, _) = match (&selected, current) {
            (None, _) => (none_label.into(), None),
            (Some(_), None) => ("Missing agent".into(), None),
            (Some(_), Some((name, icon))) => (name.into(), icon),
        };
        crate::design::button(id)
            .small()
            .map(|b| if ghost { b.ghost() } else { b.secondary() })
            .map(|b| match icon {
                // Pictures go in as children, which follow the label.
                Some(path) => b
                    .accessibility_label(label.clone())
                    .child(agent_icon(Some(path), px(16.)))
                    .child(
                        div()
                            .min_w_0()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .child(label),
                    ),
                None => b.icon(Icon::new(Lucide::Bot)).label(label),
            })
            .dropdown_caret(true)
            .when_some(tooltip, |b, tooltip| b.tooltip(tooltip))
            .dropdown_menu(move |mut menu, _, _| {
                menu = menu.check_side(Side::Right);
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
                menu
            })
    }
}
