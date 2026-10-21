//! The dropdown that picks a coding agent, with its logo, wherever one is
//! chosen: the composer, the ticket form and Settings' Code Review.

use std::rc::Rc;

use agent_core::HarnessKind;
use gpui_kit::component::{
    Disableable as _, Side, Sizable as _,
    button::ButtonVariants as _,
    menu::{DropdownMenu as _, PopupMenuItem},
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::{assets::harness_icon, harnesses, provider_hub::ProviderHub};

type OnSelect = Rc<dyn Fn(HarnessKind, &mut Window, &mut App)>;
type OnUnset = Rc<dyn Fn(&mut Window, &mut App)>;

/// A button labelled with the selected harness that lists every harness,
/// saying why the unusable ones can't be picked.
#[derive(IntoElement)]
pub struct HarnessPicker {
    id: ElementId,
    selected: Option<HarnessKind>,
    /// Each harness, its menu title and whether it can be picked.
    choices: Vec<(HarnessKind, String, bool)>,
    ghost: bool,
    disabled: bool,
    tooltip: Option<SharedString>,
    unset: Option<(SharedString, OnUnset)>,
    on_select: Option<OnSelect>,
}

impl HarnessPicker {
    pub fn new(id: impl Into<ElementId>, selected: Option<HarnessKind>, hub: &ProviderHub) -> Self {
        let choices = HarnessKind::ALL
            .into_iter()
            .map(|kind| {
                let installed = harnesses::binary(kind).is_some();
                let usable = hub.harness_usable(kind);
                (kind, title(kind, installed, usable), installed && usable)
            })
            .collect();
        Self {
            id: id.into(),
            selected,
            choices,
            ghost: false,
            disabled: false,
            tooltip: None,
            unset: None,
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

    pub fn tooltip(mut self, tooltip: impl Into<SharedString>) -> Self {
        self.tooltip = Some(tooltip.into());
        self
    }

    /// Offers a first entry, `label`, that clears the choice.
    pub fn unset(
        mut self,
        label: impl Into<SharedString>,
        f: impl Fn(&mut Window, &mut App) + 'static,
    ) -> Self {
        self.unset = Some((label.into(), Rc::new(f)));
        self
    }

    pub fn on_select(mut self, f: impl Fn(HarnessKind, &mut Window, &mut App) + 'static) -> Self {
        self.on_select = Some(Rc::new(f));
        self
    }
}

impl RenderOnce for HarnessPicker {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        let Self {
            id,
            selected,
            choices,
            ghost,
            disabled,
            tooltip,
            unset,
            on_select,
        } = self;
        let label: SharedString = match (selected, &unset) {
            (Some(kind), _) => kind.label().into(),
            (None, Some((label, _))) => label.clone(),
            (None, None) => "Agent".into(),
        };
        crate::design::button(id)
            .small()
            .map(|b| if ghost { b.ghost() } else { b.secondary() })
            .when_some(selected, |b, kind| b.icon(harness_icon(kind)))
            .label(label)
            .dropdown_caret(true)
            .disabled(disabled)
            .when_some(tooltip, |b, tooltip| b.tooltip(tooltip))
            .dropdown_menu(move |mut menu, _, _| {
                // Keep the logos; the check goes on the right.
                menu = menu.check_side(Side::Right);
                if let Some((label, on_unset)) = &unset {
                    let on_unset = on_unset.clone();
                    menu = menu.item(
                        PopupMenuItem::new(label.clone())
                            .checked(selected.is_none())
                            .on_click(move |_, window, cx| on_unset(window, cx)),
                    );
                }
                for (kind, title, enabled) in &choices {
                    let (kind, on_select) = (*kind, on_select.clone());
                    menu = menu.item(
                        PopupMenuItem::new(title.clone())
                            .icon(harness_icon(kind))
                            .checked(selected == Some(kind))
                            .disabled(!enabled)
                            .on_click(move |_, window, cx| {
                                if let Some(f) = &on_select {
                                    f(kind, window, cx);
                                }
                            }),
                    );
                }
                menu
            })
    }
}

/// The harness's name, and why it can't be picked if it can't.
fn title(kind: HarnessKind, installed: bool, usable: bool) -> String {
    match (installed, usable) {
        (false, _) => format!("{} (not installed)", kind.label()),
        (true, false) => format!("{} (no provider)", kind.label()),
        (true, true) => kind.label().to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::title;
    use agent_core::HarnessKind;

    #[test]
    fn titles_say_why_a_harness_is_unavailable() {
        let kind = HarnessKind::Codex;
        let name = kind.label();
        assert_eq!(title(kind, true, true), name);
        assert_eq!(title(kind, true, false), format!("{name} (no provider)"));
        assert_eq!(title(kind, false, true), format!("{name} (not installed)"));
        assert_eq!(title(kind, false, false), format!("{name} (not installed)"));
    }
}
