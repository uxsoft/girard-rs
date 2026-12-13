//! The card for an agent's computer use request: which apps, why, and what
//! approving them grants. Allowing starts or extends the session.

use crate::design::px;
use gpui_kit::assets::IconName as Lucide;
use gpui_kit::component::{
    ActiveTheme as _, Icon, Sizable as _, StyledExt as _, button::ButtonVariants as _, h_flex,
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{indicator::exempt, policy::Warning};
use crate::{
    chat::{card, decided},
    design,
    session::Session,
    store::Decision,
};

/// One requested app.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AppRequest {
    pub name: String,
    /// A [`Warning`] id, for apps that grant more than themselves.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
}

/// What the card shows, saved in the transcript.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AccessView {
    pub apps: Vec<AppRequest>,
    pub reason: String,
    /// The desktop can't keep the agent to these apps (Wayland).
    #[serde(default)]
    pub whole_desktop: bool,
    /// The apps a running session has already, which it keeps; the card
    /// asks to add `apps` to them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub kept: Vec<String>,
}

impl AccessView {
    pub fn new(apps: &[String], reason: String, whole_desktop: bool, kept: Vec<String>) -> Self {
        Self {
            apps: apps
                .iter()
                .map(|name| AppRequest {
                    name: name.clone(),
                    warning: super::policy::warning(name).map(|w| w.id().to_string()),
                })
                .collect(),
            reason,
            whole_desktop,
            kept,
        }
    }

    pub fn to_value(&self) -> Value {
        serde_json::to_value(self).unwrap_or_default()
    }

    pub fn names(&self) -> Vec<String> {
        self.apps.iter().map(|a| a.name.clone()).collect()
    }

    fn title(&self) -> String {
        let names = self.names().join(", ");
        if !self.kept.is_empty() {
            format!("Also use {names}?")
        } else {
            format!("Use your computer: {names}?")
        }
    }
}

/// The card for item `ix` of `session`.
pub fn render(
    session: &Entity<Session>,
    ix: usize,
    request: &Value,
    decision: Decision,
    cx: &App,
) -> AnyElement {
    let theme = cx.theme().clone();
    let brand = design::brand(cx);
    let pending = decision == Decision::Pending;
    let Ok(view) = serde_json::from_value::<AccessView>(request.clone()) else {
        return card(&theme, false, cx)
            .child(
                div()
                    .text_sm()
                    .child("A computer use request Girard can't show."),
            )
            .into_any_element();
    };
    let muted = |text: String| {
        div()
            .text_xs()
            .text_color(theme.muted_foreground)
            .child(text)
    };
    let tile = div()
        .size(px(24.))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(7.))
        .bg(brand.accent_soft)
        .child(
            Icon::new(Lucide::Monitor)
                .xsmall()
                .text_color(brand.accent_text),
        );
    let header = h_flex()
        .gap_2()
        .child(tile)
        .child(div().flex_1().font_semibold().child(view.title()));
    let apps = view.apps.iter().map(|app| {
        let warning = app.warning.as_deref().and_then(Warning::from_id);
        h_flex()
            .gap_2()
            .flex_wrap()
            .child(div().text_sm().child(app.name.clone()))
            .when_some(warning, |row, warning| {
                row.child(
                    h_flex()
                        .gap_1()
                        .px_1p5()
                        .rounded(px(5.))
                        .bg(theme.warning.opacity(0.1))
                        .text_xs()
                        .text_color(theme.warning)
                        .child(Icon::new(Lucide::TriangleAlert).xsmall())
                        .child(warning.label()),
                )
            })
    });
    let kept = (!view.kept.is_empty())
        .then(|| muted(format!("Keeps access to {}.", view.kept.join(", "))));
    let mut body = card(&theme, pending, cx)
        .child(header)
        .child(v_flex().gap_1().children(apps))
        .children(kept)
        .child(div().text_sm().child(view.reason.clone()));
    if view.whole_desktop {
        body = body.child(
            h_flex()
                .gap_2()
                .p_2()
                .rounded(px(7.))
                .border_1()
                .border_color(theme.warning.opacity(0.5))
                .bg(theme.warning.opacity(0.08))
                .text_xs()
                .text_color(theme.warning)
                .child(Icon::new(Lucide::TriangleAlert).xsmall())
                .child(
                    "This desktop can't limit Girard to these apps: allowing gives the agent \
your whole screen, mouse and keyboard.",
                ),
        );
    }
    if !pending {
        return body
            .child(decided(&theme, decision, None))
            .into_any_element();
    }
    body = body.child(muted(
        "Until the turn ends, the agent stops, or 5 idle minutes. Click or type in Girard to \
stop it at any time."
            .into(),
    ));
    let allow = {
        let session = session.clone();
        move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
            session.update(cx, |s, cx| s.decide_computer_access(ix, true, cx));
        }
    };
    let deny = {
        let session = session.clone();
        move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
            session.update(cx, |s, cx| s.decide_computer_access(ix, false, cx));
        }
    };
    body.child(
        h_flex()
            .gap_2()
            .flex_wrap()
            .child(
                exempt(div()).child(
                    design::button(("computer-allow", ix))
                        .label("Allow for this task")
                        .small()
                        .primary()
                        .on_click(allow),
                ),
            )
            .child(
                exempt(div()).child(
                    design::button(("computer-deny", ix))
                        .label("Deny")
                        .small()
                        .ghost()
                        .on_click(deny),
                ),
            ),
    )
    .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn view_round_trips_with_warnings() {
        let view = AccessView::new(
            &["Kate".into(), "Konsole".into()],
            "Type a note.".into(),
            true,
            Vec::new(),
        );
        assert_eq!(view.apps[1].warning.as_deref(), Some("shell"));
        assert_eq!(view.apps[0].warning, None);
        let value = view.to_value();
        assert_eq!(serde_json::from_value::<AccessView>(value).unwrap(), view);
        assert_eq!(view.title(), "Use your computer: Kate, Konsole?");
        let adding = AccessView::new(
            &["Firefox".into()],
            "Look it up.".into(),
            false,
            vec!["Kate".into()],
        );
        assert_eq!(adding.title(), "Also use Firefox?");
    }
}
