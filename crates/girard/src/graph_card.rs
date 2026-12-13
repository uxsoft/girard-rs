//! The card for an agent's Microsoft 365 write: the email, message, event
//! or task it would send or change, which runs only once the user
//! approves. Kept in the transcript as an MCP request item whose request
//! is marked `graph`.

use crate::design::px;
use gpui_kit::base::SelectableText;
use gpui_kit::component::StyledExt as _;
use gpui_kit::component::{
    ActiveTheme as _, IconName, Sizable as _, button::ButtonVariants as _, h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{
    chat::{card, icon_tile},
    design,
    graph::{Area, api},
    session::Session,
    store::{ChatItem, Decision},
};

/// What the card shows, saved in the transcript.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct GraphRequestView {
    /// Always true: tells it from an MCP server request.
    pub graph: bool,
    pub tool: String,
    pub area: Area,
    pub title: String,
    #[serde(default)]
    pub fields: Vec<(String, String)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body: Option<String>,
}

impl GraphRequestView {
    pub fn new(tool: &str, area: Area, args: &Value) -> Self {
        let preview = api::preview(tool, args);
        Self {
            graph: true,
            tool: tool.to_string(),
            area,
            title: preview.title,
            fields: preview.fields,
            body: preview.body,
        }
    }

    pub fn to_value(&self) -> Value {
        serde_json::to_value(self).unwrap_or_default()
    }

    /// Whether `request` (an MCP request item's) is one of these.
    pub fn is(request: &Value) -> bool {
        request.get("graph").and_then(Value::as_bool) == Some(true)
    }

    /// The approve button's label.
    fn allow_label(&self) -> &'static str {
        match self.tool.as_str() {
            "send_mail" | "send_draft" | "reply_mail" | "send_chat_message" => "Send",
            "post_channel_message" | "reply_channel_message" => "Post",
            "create_event" | "create_todo_task" | "create_planner_task" => "Create",
            _ => "Allow",
        }
    }
}

pub struct GraphCard {
    session: Entity<Session>,
    ix: usize,
    view: Option<GraphRequestView>,
}

impl GraphCard {
    pub fn new(session: Entity<Session>, ix: usize, request: &Value) -> Self {
        Self {
            session,
            ix,
            view: serde_json::from_value(request.clone()).ok(),
        }
    }

    fn answer(&mut self, allow: bool, cx: &mut Context<Self>) {
        let ix = self.ix;
        self.session
            .update(cx, |s, cx| s.decide_mcp_request(ix, allow, Vec::new(), cx));
    }
}

impl Render for GraphCard {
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
            return card(&theme, false, cx)
                .child(
                    div()
                        .text_sm()
                        .child("A Microsoft 365 request Girard can't show."),
                )
                .into_any_element();
        };
        let muted = |text: String| {
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(text)
        };
        let icon = match view.area {
            Area::Mail => IconName::Inbox,
            Area::Calendar | Area::Meetings => IconName::Calendar,
            Area::Chats | Area::Channels => IconName::Globe,
            _ => IconName::CircleCheck,
        };
        let fields = view.fields.iter().enumerate().map(|(n, (label, value))| {
            h_flex()
                .gap_3()
                .items_start()
                .text_sm()
                .child(
                    div()
                        .w(px(84.))
                        .flex_shrink_0()
                        .text_color(theme.muted_foreground)
                        .child(label.clone()),
                )
                .child(div().flex_1().min_w_0().child(SelectableText::new(
                    SharedString::from(format!("graph-field-{key}-{n}")),
                    value.clone(),
                )))
        });
        let body = card(&theme, pending, cx)
            .child(
                h_flex().gap_2().child(icon_tile(icon, &brand)).child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .child(div().font_semibold().child(view.title.clone()))
                        .child(muted(format!("Microsoft 365 · {}", view.tool))),
                ),
            )
            .child(v_flex().gap_1p5().children(fields))
            .when_some(view.body.clone(), |d, text| {
                // All of it: what is approved is what is sent.
                d.child(
                    div()
                        .id(SharedString::from(format!("graph-body-scroll-{key}")))
                        .max_h(px(360.))
                        .overflow_y_scroll()
                        .p_3()
                        .rounded(px(9.))
                        .bg(theme.muted)
                        .text_sm()
                        .child(SelectableText::new(
                            SharedString::from(format!("graph-body-{key}")),
                            text,
                        )),
                )
            });
        if !pending {
            let label = match decision {
                Decision::Allowed | Decision::AllowedAlways => "Approved",
                Decision::Denied => "Declined",
                Decision::Cancelled => "Cancelled",
                Decision::Pending => "",
            };
            return body.child(muted(label.into())).into_any_element();
        }
        let ix = self.ix;
        body.child(
            h_flex()
                .gap_2()
                .flex_wrap()
                .child(
                    design::button(("graph-allow", ix))
                        .label(view.allow_label())
                        .small()
                        .primary()
                        .on_click(cx.listener(|this, _, _, cx| this.answer(true, cx))),
                )
                .child(
                    design::button(("graph-deny", ix))
                        .label("Decline")
                        .small()
                        .ghost()
                        .on_click(cx.listener(|this, _, _, cx| this.answer(false, cx))),
                ),
        )
        .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn request_view_round_trips_and_is_told_apart() {
        let view = GraphRequestView::new(
            "send_mail",
            Area::Mail,
            &serde_json::json!({ "to": ["a@b.c"], "subject": "Hi", "body": "Hello" }),
        );
        let value = view.to_value();
        assert!(GraphRequestView::is(&value));
        assert!(!GraphRequestView::is(
            &serde_json::json!({ "action": "create" })
        ));
        assert_eq!(
            serde_json::from_value::<GraphRequestView>(value).unwrap(),
            view
        );
        assert_eq!(view.allow_label(), "Send");
    }
}
