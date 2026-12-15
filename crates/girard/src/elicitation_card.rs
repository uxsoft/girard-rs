//! The card for an MCP server's request for input (an MCP elicitation): a
//! small form built from the JSON schema it sent, or a page to complete in
//! the browser. Nothing goes back until Submit, Decline or Cancel.

use crate::design::px;
use agent_core::{ElicitationAction, ElicitationRequest};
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
use serde_json::{Map, Value};

use crate::{
    chat::{card, decided, icon_tile},
    design,
    question_card::{option_frame, option_mark},
    session::Session,
    store::{ChatItem, Decision},
};

/// What a form field asks for.
#[derive(Clone, Debug, PartialEq)]
pub enum FieldKind {
    Text,
    Number {
        integer: bool,
    },
    Bool,
    /// One of these `(value, label)`s.
    Choice(Vec<(Value, String)>),
    /// Any of these `(value, label)`s.
    Multi(Vec<(Value, String)>),
}

/// One field of the form, from a property of the request's schema.
#[derive(Clone, Debug, PartialEq)]
pub struct FieldSpec {
    pub key: String,
    pub label: String,
    pub help: Option<String>,
    pub required: bool,
    pub kind: FieldKind,
    pub default: Value,
}

/// The `(value, label)`s a schema offers through `enum` (labelled by
/// `enumNames`) or `oneOf`/`anyOf` of `{const, title}`.
fn choices(schema: &Value) -> Option<Vec<(Value, String)>> {
    let label = |v: &Value| match v {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    };
    if let Some(values) = schema["enum"].as_array() {
        let names = schema["enumNames"].as_array();
        return Some(
            values
                .iter()
                .enumerate()
                .map(|(i, v)| {
                    let name = names
                        .and_then(|n| n.get(i))
                        .and_then(Value::as_str)
                        .map(str::to_string)
                        .unwrap_or_else(|| label(v));
                    (v.clone(), name)
                })
                .collect(),
        );
    }
    let options = schema["oneOf"].as_array().or(schema["anyOf"].as_array())?;
    let options: Vec<(Value, String)> = options
        .iter()
        .filter(|o| !o["const"].is_null())
        .map(|o| {
            let name = o["title"]
                .as_str()
                .map(str::to_string)
                .unwrap_or_else(|| label(&o["const"]));
            (o["const"].clone(), name)
        })
        .collect();
    (!options.is_empty()).then_some(options)
}

/// The form's fields: the schema's top-level properties, in `order` (the
/// order the server listed them) and then any others.
pub fn fields(schema: &Value, order: &[String]) -> Vec<FieldSpec> {
    let Some(properties) = schema["properties"].as_object() else {
        return Vec::new();
    };
    let required: Vec<&str> = schema["required"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    let mut keys: Vec<&String> = order
        .iter()
        .filter(|k| properties.contains_key(*k))
        .collect();
    keys.extend(properties.keys().filter(|k| !order.contains(k)));
    keys.into_iter()
        .map(|key| {
            let p = &properties[key];
            let kind = match p["type"].as_str() {
                Some("boolean") => FieldKind::Bool,
                Some("number") => FieldKind::Number { integer: false },
                Some("integer") => FieldKind::Number { integer: true },
                Some("array") => match choices(&p["items"]) {
                    Some(options) => FieldKind::Multi(options),
                    None => FieldKind::Text,
                },
                _ => match choices(p) {
                    Some(options) => FieldKind::Choice(options),
                    None => FieldKind::Text,
                },
            };
            let text = |k: &str| {
                p[k].as_str()
                    .map(str::trim)
                    .filter(|t| !t.is_empty())
                    .map(str::to_string)
            };
            FieldSpec {
                key: key.clone(),
                label: text("title").unwrap_or_else(|| key.clone()),
                help: text("description"),
                required: required.contains(&key.as_str()),
                kind,
                default: p["default"].clone(),
            }
        })
        .collect()
}

/// What the user entered in a field.
enum FieldState {
    Text(Entity<InputState>),
    Bool(bool),
    Choice(Option<usize>),
    Multi(Vec<bool>),
}

/// The value typed into text or number field `spec`, here or on another
/// device: `Ok(None)` when left empty, `Err` when it isn't valid.
pub(crate) fn typed_value(spec: &FieldSpec, text: &str) -> Result<Option<Value>, String> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(None);
    }
    match spec.kind {
        FieldKind::Number { integer: true } => text
            .parse::<i64>()
            .map(|n| Some(Value::from(n)))
            .map_err(|_| format!("{} must be a whole number", spec.label)),
        FieldKind::Number { integer: false } => text
            .parse::<f64>()
            .ok()
            .and_then(serde_json::Number::from_f64)
            .map(|n| Some(Value::Number(n)))
            .ok_or_else(|| format!("{} must be a number", spec.label)),
        _ => Ok(Some(Value::String(text.to_string()))),
    }
}

/// The value field `spec` sends for `state`: `Ok(None)` when left empty,
/// `Err` when it isn't valid.
fn field_value(spec: &FieldSpec, state: &FieldState, cx: &App) -> Result<Option<Value>, String> {
    match (&spec.kind, state) {
        (FieldKind::Text | FieldKind::Number { .. }, FieldState::Text(input)) => {
            typed_value(spec, &input.read(cx).value())
        }
        (FieldKind::Bool, FieldState::Bool(on)) => Ok(Some(Value::Bool(*on))),
        (FieldKind::Choice(options), FieldState::Choice(picked)) => {
            Ok(picked.and_then(|i| options.get(i)).map(|(v, _)| v.clone()))
        }
        (FieldKind::Multi(options), FieldState::Multi(picked)) => {
            let values: Vec<Value> = options
                .iter()
                .zip(picked)
                .filter(|(_, on)| **on)
                .map(|((v, _), _)| v.clone())
                .collect();
            Ok((!values.is_empty()).then_some(Value::Array(values)))
        }
        _ => Ok(None),
    }
}

/// The form's values a device sent for `request`, checked as the card
/// checks what is typed into it: each value of its field's kind, every
/// required field present. Values for fields the form doesn't have are
/// dropped.
pub fn check_content(
    request: &ElicitationRequest,
    content: Option<&Value>,
) -> Result<Value, String> {
    let empty = Map::new();
    let given = match content {
        None | Some(Value::Null) => &empty,
        Some(Value::Object(map)) => map,
        Some(_) => return Err("The answer must be an object of the form's fields.".into()),
    };
    let mut map = Map::new();
    for spec in fields(&request.schema, &request.property_order) {
        let value = match given.get(&spec.key) {
            None | Some(Value::Null) => None,
            Some(value) => Some(value),
        };
        let Some(value) = value else {
            if spec.required {
                return Err(format!("{} is required", spec.label));
            }
            continue;
        };
        let fits = match &spec.kind {
            FieldKind::Text => value.is_string(),
            FieldKind::Number { integer: true } => value.is_i64() || value.is_u64(),
            FieldKind::Number { integer: false } => value.is_number(),
            FieldKind::Bool => value.is_boolean(),
            FieldKind::Choice(options) => options.iter().any(|(v, _)| v == value),
            FieldKind::Multi(options) => value
                .as_array()
                .is_some_and(|picked| picked.iter().all(|p| options.iter().any(|(v, _)| v == p))),
        };
        if !fits {
            return Err(format!("{} isn't a valid value", spec.label));
        }
        map.insert(spec.key.clone(), value.clone());
    }
    Ok(Value::Object(map))
}

pub struct ElicitationCard {
    session: Entity<Session>,
    ix: usize,
    request: ElicitationRequest,
    fields: Vec<(FieldSpec, FieldState)>,
    error: Option<String>,
    _subscriptions: Vec<Subscription>,
}

impl ElicitationCard {
    pub fn new(
        session: Entity<Session>,
        ix: usize,
        request: ElicitationRequest,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let specs = if request.url.is_some() {
            Vec::new()
        } else {
            fields(&request.schema, &request.property_order)
        };
        let mut subscriptions = Vec::new();
        let fields = specs
            .into_iter()
            .map(|spec| {
                let state = match &spec.kind {
                    FieldKind::Text | FieldKind::Number { .. } => {
                        let default = match &spec.default {
                            Value::String(s) => s.clone(),
                            Value::Number(n) => n.to_string(),
                            _ => String::new(),
                        };
                        let input = cx.new(|cx| {
                            InputState::new(window, cx)
                                .placeholder(if spec.required {
                                    "Required"
                                } else {
                                    "Optional"
                                })
                                .default_value(default)
                        });
                        subscriptions.push(cx.subscribe_in(
                            &input,
                            window,
                            |this, _, event, _, cx| {
                                if let InputEvent::Change = event {
                                    this.error = None;
                                    cx.notify();
                                }
                            },
                        ));
                        FieldState::Text(input)
                    }
                    FieldKind::Bool => FieldState::Bool(spec.default.as_bool().unwrap_or(false)),
                    FieldKind::Choice(options) => {
                        FieldState::Choice(options.iter().position(|(v, _)| *v == spec.default))
                    }
                    FieldKind::Multi(options) => FieldState::Multi(
                        options
                            .iter()
                            .map(|(v, _)| spec.default.as_array().is_some_and(|d| d.contains(v)))
                            .collect(),
                    ),
                };
                (spec, state)
            })
            .collect();
        Self {
            session,
            ix,
            request,
            fields,
            error: None,
            _subscriptions: subscriptions,
        }
    }

    /// The form's values, or what's missing or invalid.
    fn content(&self, cx: &App) -> Result<Value, String> {
        let mut map = Map::new();
        for (spec, state) in &self.fields {
            match field_value(spec, state, cx)? {
                Some(value) => {
                    map.insert(spec.key.clone(), value);
                }
                None if spec.required => return Err(format!("{} is required", spec.label)),
                None => {}
            }
        }
        Ok(Value::Object(map))
    }

    fn answer(&mut self, action: ElicitationAction, cx: &mut Context<Self>) {
        let content = match action {
            ElicitationAction::Accept if self.request.url.is_none() => match self.content(cx) {
                Ok(content) => Some(content),
                Err(error) => {
                    self.error = Some(error);
                    cx.notify();
                    return;
                }
            },
            _ => None,
        };
        let ix = self.ix;
        self.session
            .update(cx, |s, cx| s.respond_elicitation(ix, action, content, cx));
    }

    fn render_field(&self, f: usize, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let (spec, state) = &self.fields[f];
        let option = |id: (&'static str, usize),
                      label: String,
                      selected: bool,
                      multi: bool,
                      cx: &mut Context<Self>,
                      on: Box<dyn Fn(&mut Self)>| {
            option_frame(id, selected, cx)
                .items_center()
                .px_2()
                .py_1()
                .cursor_pointer()
                .text_sm()
                .child(option_mark(multi, selected, cx))
                .child(label)
                .on_click(cx.listener(move |this, _, _, cx| {
                    on(this);
                    this.error = None;
                    cx.notify();
                }))
                .into_any_element()
        };
        let control: AnyElement = match (&spec.kind, state) {
            (FieldKind::Bool, FieldState::Bool(on)) => option(
                ("elicitation-bool", f),
                if *on { "Yes" } else { "No" }.into(),
                *on,
                true,
                cx,
                Box::new(move |this| {
                    if let FieldState::Bool(on) = &mut this.fields[f].1 {
                        *on = !*on;
                    }
                }),
            ),
            (FieldKind::Choice(options), FieldState::Choice(picked)) => v_flex()
                .gap_1()
                .children(options.iter().enumerate().map(|(o, (_, label))| {
                    option(
                        ("elicitation-choice", f * 1000 + o),
                        label.clone(),
                        *picked == Some(o),
                        false,
                        cx,
                        Box::new(move |this| {
                            if let FieldState::Choice(picked) = &mut this.fields[f].1 {
                                *picked = Some(o);
                            }
                        }),
                    )
                }))
                .into_any_element(),
            (FieldKind::Multi(options), FieldState::Multi(picked)) => v_flex()
                .gap_1()
                .children(options.iter().enumerate().map(|(o, (_, label))| {
                    option(
                        ("elicitation-multi", f * 1000 + o),
                        label.clone(),
                        picked.get(o).copied().unwrap_or(false),
                        true,
                        cx,
                        Box::new(move |this| {
                            if let FieldState::Multi(picked) = &mut this.fields[f].1
                                && let Some(on) = picked.get_mut(o)
                            {
                                *on = !*on;
                            }
                        }),
                    )
                }))
                .into_any_element(),
            (_, FieldState::Text(input)) => Input::new(input)
                .small()
                .h(px(design::CONTROL))
                .into_any_element(),
            _ => div().into_any_element(),
        };
        v_flex()
            .gap_1()
            .child(
                h_flex()
                    .gap_1()
                    .text_xs()
                    .child(div().font_semibold().child(spec.label.clone()))
                    .when(spec.required, |d| {
                        d.child(div().text_color(theme.danger).child("*"))
                    }),
            )
            .when_some(spec.help.clone(), |d, help| {
                d.child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(help),
                )
            })
            .child(control)
            .into_any_element()
    }

    /// What was submitted, once answered.
    fn render_summary(&self, content: Option<&Value>, cx: &App) -> Option<AnyElement> {
        let content = content?.as_object()?;
        let theme = cx.theme();
        Some(
            v_flex()
                .gap_0p5()
                .text_xs()
                .children(self.fields.iter().filter_map(|(spec, _)| {
                    let value = content.get(&spec.key)?;
                    let value = match value {
                        Value::String(s) => s.clone(),
                        Value::Array(items) => items
                            .iter()
                            .map(|v| v.as_str().map(str::to_string).unwrap_or(v.to_string()))
                            .collect::<Vec<_>>()
                            .join(", "),
                        other => other.to_string(),
                    };
                    Some(
                        h_flex()
                            .gap_1()
                            .child(
                                div()
                                    .text_color(theme.muted_foreground)
                                    .child(format!("{}:", spec.label)),
                            )
                            .child(value),
                    )
                }))
                .into_any_element(),
        )
    }
}

impl Render for ElicitationCard {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let brand = design::brand(cx);
        let s = self.session.read(cx);
        let key = format!("{}-{}", s.record.id, self.ix);
        let (decision, content) = match s.record.items.get(self.ix) {
            Some(ChatItem::Elicitation {
                decision, content, ..
            }) => (*decision, content.clone()),
            _ => (Decision::Cancelled, None),
        };
        let pending = decision == Decision::Pending;
        let request = &self.request;
        let url = request.url.clone();
        let title = request
            .title
            .clone()
            .unwrap_or_else(|| format!("{} needs your input", request.server));
        let mut body = card(&theme, pending, cx)
            .child(
                h_flex()
                    .gap_2()
                    .child(icon_tile(
                        if url.is_some() {
                            IconName::ExternalLink
                        } else {
                            IconName::Network
                        },
                        &brand,
                    ))
                    .child(div().flex_1().font_semibold().child(title)),
            )
            .when(!request.message.trim().is_empty(), |d| {
                d.child(div().text_sm().child(SelectableText::new(
                    SharedString::from(format!("elicitation-message-{key}")),
                    request.message.trim().to_string(),
                )))
            })
            .when_some(url.clone(), |d, url| {
                d.child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(url),
                )
            });
        if !pending {
            return body
                .children(self.render_summary(content.as_ref(), cx))
                .child(decided(
                    &theme,
                    decision,
                    crate::chat::remote_mark(self.session.read(cx), self.ix),
                ))
                .into_any_element();
        }
        let fields: Vec<AnyElement> = (0..self.fields.len())
            .map(|f| self.render_field(f, cx))
            .collect();
        body = body
            .when(!fields.is_empty(), |d| {
                d.child(v_flex().gap_3().children(fields))
            })
            .when_some(self.error.clone(), |d, error| {
                d.child(div().text_xs().text_color(theme.danger).child(error))
            });
        let ix = self.ix;
        let mut buttons = h_flex().gap_2().flex_wrap();
        if let Some(url) = url {
            buttons = buttons.child(
                design::button(("elicitation-open", ix))
                    .label("Open link")
                    .icon(IconName::ExternalLink)
                    .small()
                    .secondary()
                    .on_click(move |_, _, cx| cx.open_url(&url)),
            );
        }
        body.child(
            buttons
                .child(
                    design::button(("elicitation-accept", ix))
                        .label(if self.request.url.is_some() {
                            "Done"
                        } else {
                            "Submit"
                        })
                        .small()
                        .primary()
                        .disabled(self.error.is_some())
                        .on_click(
                            cx.listener(|this, _, _, cx| {
                                this.answer(ElicitationAction::Accept, cx)
                            }),
                        ),
                )
                .child(
                    design::button(("elicitation-decline", ix))
                        .label("Decline")
                        .small()
                        .ghost()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.answer(ElicitationAction::Decline, cx)
                        })),
                )
                .child(
                    design::button(("elicitation-cancel", ix))
                        .label("Cancel")
                        .small()
                        .ghost()
                        .on_click(
                            cx.listener(|this, _, _, cx| {
                                this.answer(ElicitationAction::Cancel, cx)
                            }),
                        ),
                ),
        )
        .into_any_element()
    }
}

/// The schema a test form uses.
#[cfg(test)]
pub(crate) fn sample_schema() -> Value {
    serde_json::json!({
        "type": "object",
        "properties": {
            "project": {"type": "string", "title": "Project", "description": "Its key, like GIR"},
            "priority": {"type": "string", "enum": ["low", "high"], "enumNames": ["Low", "High"], "default": "low"},
            "points": {"type": "integer"},
            "notify": {"type": "boolean", "default": true},
            "labels": {"type": "array", "items": {"anyOf": [{"const": "ui", "title": "UI"}, {"const": "bug", "title": "Bug"}]}}
        },
        "required": ["project"]
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::prelude::v1::test;

    #[test]
    fn a_devices_answer_is_checked_like_the_form() {
        let request = ElicitationRequest {
            request_id: "e".into(),
            server: "github".into(),
            message: "Pick".into(),
            url: None,
            schema: json!({
                "type": "object",
                "properties": {
                    "repo": {"type": "string"},
                    "count": {"type": "integer"},
                    "kind": {"type": "string", "enum": ["bug", "idea"]},
                },
                "required": ["repo"],
            }),
            property_order: Vec::new(),
            title: None,
        };
        assert_eq!(
            check_content(&request, None),
            Err("repo is required".into())
        );
        assert!(check_content(&request, Some(&json!({"repo": 3}))).is_err());
        assert!(check_content(&request, Some(&json!({"repo": "g", "count": 1.5}))).is_err());
        assert!(check_content(&request, Some(&json!({"repo": "g", "kind": "other"}))).is_err());
        assert!(check_content(&request, Some(&json!("girard"))).is_err());
        assert_eq!(
            check_content(
                &request,
                Some(&json!({"repo": "girard", "kind": "bug", "extra": true}))
            ),
            Ok(json!({"repo": "girard", "kind": "bug"}))
        );
    }

    #[test]
    fn fields_follow_the_schema_in_the_servers_order() {
        let order: Vec<String> = ["priority", "project", "points", "notify", "labels"]
            .map(String::from)
            .to_vec();
        let fields = fields(&sample_schema(), &order);
        let keys: Vec<&str> = fields.iter().map(|f| f.key.as_str()).collect();
        assert_eq!(keys, ["priority", "project", "points", "notify", "labels"]);
        assert_eq!(
            fields[0].kind,
            FieldKind::Choice(vec![
                (json!("low"), "Low".into()),
                (json!("high"), "High".into())
            ])
        );
        assert_eq!(fields[0].default, json!("low"));
        assert_eq!(fields[1].label, "Project");
        assert_eq!(fields[1].help.as_deref(), Some("Its key, like GIR"));
        assert!(fields[1].required && !fields[0].required);
        assert_eq!(fields[2].kind, FieldKind::Number { integer: true });
        assert_eq!(fields[3].kind, FieldKind::Bool);
        assert_eq!(
            fields[4].kind,
            FieldKind::Multi(vec![
                (json!("ui"), "UI".into()),
                (json!("bug"), "Bug".into())
            ])
        );
    }

    #[test]
    fn a_schema_without_properties_has_no_fields() {
        assert!(fields(&json!({}), &[]).is_empty());
        // Properties the order leaves out still show.
        assert_eq!(fields(&sample_schema(), &[]).len(), 5);
    }

    #[test]
    fn typed_numbers_are_checked() {
        let spec = |integer| FieldSpec {
            key: "n".into(),
            label: "Count".into(),
            help: None,
            required: false,
            kind: FieldKind::Number { integer },
            default: Value::Null,
        };
        assert_eq!(typed_value(&spec(true), " 3 "), Ok(Some(json!(3))));
        assert_eq!(
            typed_value(&spec(true), "2.5"),
            Err("Count must be a whole number".into())
        );
        assert_eq!(typed_value(&spec(false), "2.5"), Ok(Some(json!(2.5))));
        for bad in ["NaN", "inf", "x"] {
            assert_eq!(
                typed_value(&spec(false), bad),
                Err("Count must be a number".into())
            );
        }
        assert_eq!(typed_value(&spec(false), "  "), Ok(None));
    }
}
