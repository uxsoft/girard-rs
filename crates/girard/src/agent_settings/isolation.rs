//! The agent form's Isolation section: the sandbox the agent's sessions
//! each run a container of, or none; and the saved sandbox's image status.

use gpui_kit::component::spinner::Spinner;

use super::*;
use crate::containers::{self, images::ImageStatus};
use crate::sandbox_settings::status_text;

impl AgentSettings {
    fn set_sandbox(&mut self, sandbox: Option<String>, cx: &mut Context<Self>) {
        self.update_form(cx, |form| form.sandbox = sandbox);
    }

    pub(super) fn render_isolation(
        &self,
        form: &AgentForm,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let note = |text: String| {
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(text)
        };
        let mut section = v_flex()
            .gap_2()
            .pt_2()
            .border_t_1()
            .border_color(theme.border)
            .child(div().text_sm().font_medium().child("Isolation"));
        if let Some(reason) = containers::unsupported_reason() {
            return section.child(note(reason.into())).into_any_element();
        }
        let sandboxes = self.sandboxes.read(cx).sandboxes().to_vec();
        let selected = form.sandbox.clone();
        let current = selected
            .as_deref()
            .map(|id| sandboxes.iter().find(|s| s.id == id));
        let (label, missing) = match current {
            None => ("None".to_string(), false),
            Some(Some(sandbox)) => (sandbox.name().to_string(), false),
            Some(None) => ("Missing sandbox".to_string(), true),
        };
        let sees = current
            .flatten()
            .and_then(|s| s.config.as_ref().ok())
            .map(|c| format!(" {}", c.mounts.summary()))
            .unwrap_or_default();
        let weak = cx.entity().downgrade();
        let picker = crate::design::button("agent-sandbox")
            .secondary()
            .small()
            .label(label)
            .dropdown_caret(true)
            .tooltip("The sandbox the agent's sessions run in")
            .dropdown_menu(move |mut menu, _, _| {
                menu = menu.check_side(Side::Right);
                let choices = std::iter::once((None, "None — runs on this computer".to_string()))
                    .chain(sandboxes.iter().map(|s| {
                        let runtime = s
                            .config
                            .as_ref()
                            .map_or("", |c| c.runtime.label())
                            .to_string();
                        (Some(s.id.clone()), format!("{} ({runtime})", s.name()))
                    }));
                for (id, label) in choices {
                    let weak = weak.clone();
                    menu = menu.item(PopupMenuItem::new(label).checked(selected == id).on_click(
                        move |_, _, cx| {
                            let id = id.clone();
                            weak.update(cx, |this, cx| this.set_sandbox(id, cx)).ok();
                        },
                    ));
                }
                menu
            });
        let label = |text: &'static str| {
            div()
                .w(crate::design::layout_px(88.))
                .flex_shrink_0()
                .text_sm()
                .text_color(theme.muted_foreground)
                .child(text)
        };
        section = section.child(h_flex().gap_1().child(label("Sandbox")).child(picker));
        let explanation = if missing {
            div()
                .text_xs()
                .text_color(theme.danger)
                .child("That sandbox no longer exists, so the agent's sessions can't start. Pick another or none.")
        } else if form.sandbox.is_some() {
            note(format!(
                "Each session runs in a container of its own from the sandbox's image, which \
                 must install “{}”.{sees}",
                match form.harness.spec() {
                    spec if spec.in_process => "bash",
                    spec => spec.binary,
                },
            ))
        } else if self.sandboxes.read(cx).sandboxes().is_empty() {
            note(
                "The agent works directly on this computer, with your user's access. Add a \
                 sandbox in the Sandboxes tab to isolate it."
                    .into(),
            )
        } else {
            note("The agent works directly on this computer, with your user's access.".into())
        };
        section.child(explanation).into_any_element()
    }

    /// A saved agent's sandbox and that image's status.
    pub(super) fn render_card_sandbox(
        &self,
        agent: &Agent,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let id = agent.config.as_ref().ok()?.sandbox.clone()?;
        let sandbox = self.sandboxes.read(cx).get(&id).cloned();
        let row = h_flex().gap_1p5().text_xs();
        let Some(sandbox) = sandbox else {
            return Some(
                row.text_color(theme.danger)
                    .child(format!("Sandbox “{id}” no longer exists"))
                    .into_any_element(),
            );
        };
        let status = match &sandbox.dockerfile {
            Some(dockerfile) => images::hub(cx).read(cx).status(&sandbox.id, dockerfile),
            None => ImageStatus::Failed("No Dockerfile".into()),
        };
        let (icon, text) = status_text(&status);
        let color = match &status {
            ImageStatus::Ready(_) => theme.success,
            ImageStatus::Failed(_) => theme.danger,
            _ => theme.muted_foreground,
        };
        Some(
            row.child(
                div()
                    .text_color(theme.muted_foreground)
                    .child(format!("Sandbox: {} ·", sandbox.name())),
            )
            .child(
                h_flex()
                    .gap_1()
                    .text_color(color)
                    .child(match icon {
                        Some(icon) => gpui_kit::component::Icon::new(icon)
                            .xsmall()
                            .into_any_element(),
                        None => Spinner::new().xsmall().into_any_element(),
                    })
                    .child(text),
            )
            .into_any_element(),
        )
    }
}
