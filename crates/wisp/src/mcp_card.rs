//! The card for an agent's MCP request: a server to add, change or remove,
//! secret values to enter, or a server to sign in to. Secret values are
//! typed into masked inputs here and leave only with the user's answer, on
//! their way to the keychain.

use gpui_kit::base::SelectableText;
use gpui_kit::component::{
    ActiveTheme as _, IconName, Sizable as _,
    button::ButtonVariants as _,
    h_flex,
    input::{Input, InputEvent, InputState},
    v_flex,
};
use gpui_kit::component::{Disableable as _, StyledExt as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{
    chat::{card, icon_tile, mono_block},
    design,
    mcp::McpKind,
    session::Session,
    store::{ChatItem, Decision},
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum McpAction {
    #[default]
    Create,
    Update,
    Delete,
    Secrets,
    SignIn,
}

/// One changed field of an update, as text.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FieldChange {
    pub field: String,
    pub before: String,
    pub after: String,
}

/// What the card shows, saved in the transcript. It names secrets, but
/// never holds their values.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct McpRequestView {
    pub action: McpAction,
    /// The assistant whose own servers change; `None` for the servers of
    /// every Wisp session.
    #[serde(default)]
    pub assistant: Option<String>,
    pub id: String,
    pub name: String,
    pub kind: McpKind,
    /// The command line or URL, after the change.
    pub target: String,
    #[serde(default)]
    pub changes: Vec<FieldChange>,
    /// Secret names the user can enter values for.
    #[serde(default)]
    pub secrets: Vec<String>,
    /// Those of `secrets` that already have a stored value.
    #[serde(default)]
    pub stored: Vec<String>,
    /// Whether the user signs in to it with OAuth, after the change.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub oauth: bool,
    #[serde(default)]
    pub reason: Option<String>,
}

impl McpRequestView {
    pub fn to_value(&self) -> Value {
        serde_json::to_value(self).unwrap_or_default()
    }

    fn title(&self) -> String {
        match self.action {
            McpAction::Create => format!("Add MCP server {}?", self.name),
            McpAction::Update => format!("Change MCP server {}?", self.name),
            McpAction::Delete => format!("Remove MCP server {}?", self.name),
            McpAction::Secrets => format!("Enter secrets for {}", self.name),
            McpAction::SignIn => format!("Sign in to {}?", self.name),
        }
    }

    fn scope(&self) -> String {
        match &self.assistant {
            Some(name) => format!("Only for assistant {name}"),
            None => "For every Wisp session".into(),
        }
    }
}

pub struct McpCard {
    session: Entity<Session>,
    ix: usize,
    view: Option<McpRequestView>,
    /// A masked input per secret name.
    inputs: Vec<(String, Entity<InputState>)>,
    _subscriptions: Vec<Subscription>,
}

impl McpCard {
    pub fn new(
        session: Entity<Session>,
        ix: usize,
        request: &Value,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let view = serde_json::from_value::<McpRequestView>(request.clone()).ok();
        let inputs: Vec<(String, Entity<InputState>)> = view
            .iter()
            .flat_map(|v| {
                v.secrets
                    .iter()
                    .map(|name| (name.clone(), v.stored.contains(name)))
            })
            .map(|(name, stored)| {
                let placeholder = if stored {
                    "Leave empty to keep the stored value"
                } else {
                    "Value"
                };
                let input = cx.new(|cx| {
                    InputState::new(window, cx)
                        .placeholder(placeholder)
                        .masked(true)
                });
                (name, input)
            })
            .collect();
        let subscriptions = inputs
            .iter()
            .map(|(_, input)| {
                cx.subscribe_in(input, window, |this, _, event, window, cx| match event {
                    InputEvent::Change => cx.notify(),
                    InputEvent::PressEnter { .. }
                        if this.view.as_ref().map(|v| v.action) == Some(McpAction::Secrets)
                            && this.any_value(cx) =>
                    {
                        this.answer(true, window, cx)
                    }
                    _ => {}
                })
            })
            .collect();
        Self {
            session,
            ix,
            view,
            inputs,
            _subscriptions: subscriptions,
        }
    }

    fn any_value(&self, cx: &App) -> bool {
        self.inputs
            .iter()
            .any(|(_, input)| !input.read(cx).value().trim().is_empty())
    }

    /// Answers the request, handing over the values typed, then clears the
    /// inputs so the values don't stay on screen.
    fn answer(&mut self, allow: bool, window: &mut Window, cx: &mut Context<Self>) {
        let values: Vec<(String, String)> = if allow {
            self.inputs
                .iter()
                .filter_map(|(name, input)| {
                    let value = input.read(cx).value().trim().to_string();
                    (!value.is_empty()).then(|| (name.clone(), value))
                })
                .collect()
        } else {
            Vec::new()
        };
        for (_, input) in &self.inputs {
            input.update(cx, |i, cx| i.set_value("", window, cx));
        }
        let ix = self.ix;
        self.session
            .update(cx, |s, cx| s.decide_mcp_request(ix, allow, values, cx));
    }

    fn decided_label(&self, decision: Decision) -> &'static str {
        let action = self.view.as_ref().map(|v| v.action);
        let secrets = action == Some(McpAction::Secrets);
        let sign_in = action == Some(McpAction::SignIn);
        match decision {
            Decision::Allowed | Decision::AllowedAlways if sign_in => {
                "Sign-in opened in your browser"
            }
            Decision::Denied if sign_in => "Dismissed",
            Decision::Allowed | Decision::AllowedAlways if secrets => "Saved",
            Decision::Allowed | Decision::AllowedAlways => "Allowed",
            Decision::Denied if secrets => "Dismissed",
            Decision::Denied => "Denied",
            Decision::Cancelled => "Cancelled",
            Decision::Pending => "",
        }
    }
}

impl Render for McpCard {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let brand = design::brand(cx);
        let decision = match self.session.read(cx).record.items.get(self.ix) {
            Some(ChatItem::McpRequest { decision, .. }) => *decision,
            _ => Decision::Cancelled,
        };
        let pending = decision == Decision::Pending;
        let key = format!("{}-{}", self.session.read(cx).record.id, self.ix);
        let Some(view) = self.view.clone() else {
            return card(&theme, false)
                .child(div().text_sm().child("An MCP request Wisp can't show."))
                .into_any_element();
        };
        let secrets = view.action == McpAction::Secrets;
        let sign_in = view.action == McpAction::SignIn;
        let header = h_flex()
            .gap_2()
            .child(icon_tile(
                match view.action {
                    McpAction::Secrets => IconName::EyeOff,
                    McpAction::SignIn => IconName::ExternalLink,
                    _ => IconName::Network,
                },
                &brand,
            ))
            .child(div().flex_1().font_semibold().child(view.title()));
        let muted = |text: String| {
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(text)
        };
        let kind = match view.kind {
            McpKind::Stdio => "Command",
            McpKind::Http => "URL",
        };
        let changes = view.changes.iter().enumerate().map(|(n, c)| {
            v_flex()
                .gap_0p5()
                .child(muted(c.field.clone()))
                .child(mono_block(
                    SharedString::from(format!("mcp-change-{key}-{n}")),
                    format!("{}\n→ {}", empty_dash(&c.before), empty_dash(&c.after)),
                    cx,
                ))
        });
        let mut body = card(&theme, pending).child(header).child(muted(format!(
            "{} · id {}",
            view.scope(),
            view.id
        )));
        if view.changes.is_empty() || view.action != McpAction::Update {
            body = body.child(muted(kind.into())).child(mono_block(
                SharedString::from(format!("mcp-target-{key}")),
                crate::local_server::excerpt(&view.target, 2000),
                cx,
            ));
        }
        body = body
            .children(changes)
            .when(view.action == McpAction::Delete, |d| {
                d.child(
                    div()
                        .text_sm()
                        .child("Its stored secret values are deleted from the keychain too."),
                )
            })
            .when(view.oauth && !sign_in, |d| {
                d.child(muted("Signs in with OAuth in your browser.".into()))
            })
            .when(sign_in, |d| {
                d.child(muted(
                    "Wisp opens your browser to sign in and keeps the tokens in the system \
keychain. The agent never sees them."
                        .into(),
                ))
            })
            .when_some(view.reason.clone(), |d, reason| {
                d.child(div().text_sm().child(SelectableText::new(
                    SharedString::from(format!("mcp-reason-{key}")),
                    reason,
                )))
            });
        if !pending {
            return body
                .child(muted(self.decided_label(decision).into()))
                .into_any_element();
        }
        if !self.inputs.is_empty() {
            let rows = self.inputs.iter().map(|(name, input)| {
                let stored = view.stored.contains(name);
                v_flex()
                    .gap_1()
                    .child(
                        h_flex()
                            .gap_1()
                            .child(
                                div()
                                    .text_xs()
                                    .font_family(theme.mono_font_family.clone())
                                    .child(name.clone()),
                            )
                            .when(stored, |d| d.child(muted("· stored".into()))),
                    )
                    .child(Input::new(input).small().h(px(design::CONTROL)))
            });
            body = body
                .child(v_flex().gap_2().children(rows))
                .child(muted(
                    "Saved in the system keychain. The agent never sees these values.".into(),
                ))
                .children(crate::mcp_settings::keychain_warning(&theme));
        }
        let (allow, deny) = if secrets {
            ("Save", "Dismiss")
        } else if sign_in {
            ("Sign in", "Dismiss")
        } else {
            ("Allow", "Deny")
        };
        let ix = self.ix;
        body.child(
            h_flex()
                .gap_2()
                .flex_wrap()
                .child(
                    design::button(("mcp-allow", ix))
                        .label(allow)
                        .small()
                        .primary()
                        .disabled(secrets && !self.any_value(cx))
                        .on_click(cx.listener(|this, _, window, cx| this.answer(true, window, cx))),
                )
                .child(
                    design::button(("mcp-deny", ix))
                        .label(deny)
                        .small()
                        .ghost()
                        .on_click(
                            cx.listener(|this, _, window, cx| this.answer(false, window, cx)),
                        ),
                ),
        )
        .into_any_element()
    }
}

fn empty_dash(text: &str) -> &str {
    if text.is_empty() { "—" } else { text }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn request_view_round_trips_without_values() {
        let view = McpRequestView {
            action: McpAction::Update,
            assistant: Some("Archivist".into()),
            id: "github".into(),
            name: "GitHub".into(),
            kind: McpKind::Stdio,
            target: "npx -y github".into(),
            changes: vec![FieldChange {
                field: "Secret names".into(),
                before: String::new(),
                after: "GITHUB_TOKEN".into(),
            }],
            secrets: vec!["GITHUB_TOKEN".into()],
            stored: Vec::new(),
            oauth: false,
            reason: None,
        };
        let value = view.to_value();
        assert_eq!(value["action"], "update");
        assert_eq!(
            serde_json::from_value::<McpRequestView>(value).unwrap(),
            view
        );
        assert_eq!(view.title(), "Change MCP server GitHub?");
        assert_eq!(view.scope(), "Only for assistant Archivist");
    }
}
