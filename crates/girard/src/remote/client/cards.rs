//! The cards of a remote session: permission, question, plan and
//! elicitation, answered with `card.respond`. They look like the local
//! cards (`chat::card`, `chat::icon_tile`) without touching the local
//! transcript's code.

use crate::design::px;
use std::collections::HashSet;

use gpui_kit::assets::IconName as Lucide;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Sizable as _, StyledExt as _, Theme,
    button::ButtonVariants as _,
    checkbox::Checkbox,
    h_flex,
    input::{Input, InputState},
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use remote_protocol::rpc::{Answer, Call, Decision, ElicitationAction, PermissionChoice, Question};
use serde_json::Value;

use super::view::{CardState, RemoteSessionView};
use crate::chat::card;
use crate::design;
use crate::elicitation_card::{FieldKind, fields};

fn decided(decision: Decision, theme: &Theme) -> AnyElement {
    let (icon, label) = match decision {
        Decision::Allowed => (
            Some(Icon::new(Lucide::Check).text_color(theme.success)),
            "Allowed",
        ),
        Decision::AllowedAlways => (
            Some(Icon::new(Lucide::Check).text_color(theme.success)),
            "Always allowed",
        ),
        Decision::Denied => (
            Some(Icon::new(Lucide::X).text_color(theme.danger)),
            "Denied",
        ),
        Decision::Cancelled => (
            Some(Icon::new(Lucide::Minus).text_color(theme.muted_foreground)),
            "Cancelled",
        ),
        _ => (None, ""),
    };
    h_flex()
        .gap_1()
        .text_xs()
        .text_color(theme.muted_foreground)
        .children(icon.map(|i| i.xsmall()))
        .child(label)
        .into_any_element()
}

/// A card's heading: an icon on a soft accent tile, as `chat::icon_tile`.
fn title(icon: Lucide, text: String, cx: &App) -> Div {
    let brand = design::brand(cx);
    h_flex()
        .gap_2()
        .child(
            div()
                .size(px(24.))
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(7.))
                .bg(brand.accent_soft)
                .child(Icon::new(icon).xsmall().text_color(brand.accent_text)),
        )
        .child(div().flex_1().min_w_0().font_semibold().child(text))
}

impl RemoteSessionView {
    fn card_state(&mut self, request_id: &str) -> &mut CardState {
        self.cards.entry(request_id.to_string()).or_default()
    }

    fn sending(&self, request_id: &str) -> bool {
        self.cards.get(request_id).is_some_and(|c| c.sending)
    }

    /// Sends `answer` for card `request_id`.
    fn respond(&mut self, ix: u32, request_id: String, answer: Answer, cx: &mut Context<Self>) {
        if self.sending(&request_id) {
            return;
        }
        self.card_state(&request_id).sending = true;
        let session_id = self.session_id(cx);
        let id = request_id.clone();
        self.call(
            Call::CardRespond {
                session_id,
                request_id,
                answer,
            },
            cx,
            move |this, _, cx| {
                if let Some(card) = this.cards.get_mut(&id) {
                    card.sending = false;
                }
                this.transcript.update(cx, |t, _| t.mark(ix));
            },
        );
        self.transcript.update(cx, |t, _| t.mark(ix));
        cx.notify();
    }

    /// Who answers a card this computer can't.
    fn waiting_note(&self, theme: &Theme, cx: &App) -> AnyElement {
        div()
            .text_xs()
            .text_color(theme.muted_foreground)
            .child(format!(
                "Waiting for someone on {}.",
                self.computer_name(cx)
            ))
            .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn render_permission(
        &mut self,
        ix: u32,
        request_id: String,
        tool_name: String,
        summary: String,
        reason: Option<String>,
        can_always: bool,
        decision: Decision,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme().clone();
        let pending = decision == Decision::Pending;
        let can_act = self.can_act(cx);
        let sending = self.sending(&request_id);
        let button = |id: &'static str, label: &'static str, choice: PermissionChoice| {
            let request_id = request_id.clone();
            design::button(SharedString::from(format!("remote-{id}-{ix}")))
                .label(label)
                .small()
                .disabled(sending)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.respond(
                        ix,
                        request_id.clone(),
                        Answer::Permission {
                            choice,
                            message: None,
                        },
                        cx,
                    )
                }))
        };
        card(&theme, pending, cx)
            .id(SharedString::from(format!("remote-permission-{ix}")))
            .child(title(
                Lucide::SquareTerminal,
                format!("Allow {tool_name}?"),
                cx,
            ))
            .when(!summary.is_empty(), |d| {
                d.child(crate::chat::mono_block(
                    SharedString::from(format!("remote-permission-input-{ix}")),
                    summary,
                    cx,
                ))
            })
            .when_some(reason, |d, reason| {
                d.child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(reason),
                )
            })
            .child(if !pending {
                decided(decision, &theme)
            } else if !can_act {
                self.waiting_note(&theme, cx)
            } else {
                h_flex()
                    .gap_2()
                    .flex_wrap()
                    .child(button("allow", "Allow", PermissionChoice::Allow).primary())
                    .when(can_always, |d| {
                        d.child(
                            button("always", "Always allow", PermissionChoice::AllowAlways)
                                .secondary(),
                        )
                    })
                    .child(button("deny", "Deny", PermissionChoice::Deny).ghost())
                    .into_any_element()
            })
            .into_any_element()
    }

    pub(super) fn render_question(
        &mut self,
        ix: u32,
        request_id: String,
        questions: Vec<Question>,
        answers: Vec<String>,
        decision: Decision,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme().clone();
        let brand = design::brand(cx);
        let pending = decision == Decision::Pending;
        let can_act = pending && self.can_act(cx);
        let sending = self.sending(&request_id);
        let picks: Vec<HashSet<usize>> = {
            let state = self.card_state(&request_id);
            state.picks.resize(questions.len(), HashSet::new());
            state.picks.clone()
        };
        let complete = picks.iter().all(|p| !p.is_empty());
        let header = questions
            .first()
            .map(|q| q.header.clone())
            .filter(|h| !h.is_empty())
            .unwrap_or_else(|| "A question".into());
        let mut body = card(&theme, pending, cx)
            .id(SharedString::from(format!("remote-question-{ix}")))
            .child(title(Lucide::Lightbulb, header, cx));
        for (q, question) in questions.iter().enumerate() {
            body = body.child(div().text_sm().child(question.question.clone()));
            if !pending {
                let answer = answers.get(q).cloned().unwrap_or_default();
                body = body.child(div().text_sm().font_medium().child(if answer.is_empty() {
                    "—".into()
                } else {
                    answer
                }));
                continue;
            }
            for (o, option) in question.options.iter().enumerate() {
                let on = picks[q].contains(&o);
                let multi = question.multi_select;
                let request_id = request_id.clone();
                body = body.child(
                    h_flex()
                        .id(SharedString::from(format!("remote-option-{ix}-{q}-{o}")))
                        .gap_2p5()
                        .items_start()
                        .px_2p5()
                        .py_2()
                        .rounded(theme.radius)
                        .border_1()
                        .border_color(if on {
                            brand.accent.opacity(0.55)
                        } else {
                            theme.border
                        })
                        .when(on, |d| d.bg(brand.accent_soft.opacity(0.5)))
                        .when(can_act, |d| {
                            d.cursor_pointer()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    let picks = &mut this.card_state(&request_id).picks[q];
                                    if multi {
                                        if !picks.remove(&o) {
                                            picks.insert(o);
                                        }
                                    } else {
                                        picks.clear();
                                        picks.insert(o);
                                    }
                                    cx.notify();
                                }))
                        })
                        .child(
                            Icon::new(match (multi, on) {
                                (true, true) => Lucide::SquareCheck,
                                (true, false) => Lucide::Square,
                                (false, true) => Lucide::CircleDot,
                                (false, false) => Lucide::Circle,
                            })
                            .xsmall()
                            .mt_0p5()
                            .text_color(if on {
                                brand.accent
                            } else {
                                theme.muted_foreground
                            }),
                        )
                        .child(
                            v_flex()
                                .gap_0p5()
                                .child(div().text_sm().font_medium().child(option.label.clone()))
                                .when(!option.description.is_empty(), |d| {
                                    d.child(
                                        div()
                                            .text_xs()
                                            .text_color(theme.muted_foreground)
                                            .child(option.description.clone()),
                                    )
                                }),
                        ),
                );
            }
        }
        let footer = if !pending {
            decided(decision, &theme)
        } else if !can_act {
            self.waiting_note(&theme, cx)
        } else {
            let request_id = request_id.clone();
            let labels: Vec<Vec<String>> = questions
                .iter()
                .map(|q| q.options.iter().map(|o| o.label.clone()).collect())
                .collect();
            h_flex()
                .child(
                    design::button(SharedString::from(format!("remote-answer-{ix}")))
                        .label("Answer")
                        .small()
                        .primary()
                        .disabled(!complete || sending)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let answers = this
                                .card_state(&request_id)
                                .picks
                                .iter()
                                .zip(&labels)
                                .map(|(picked, labels)| {
                                    let mut picked: Vec<usize> = picked.iter().copied().collect();
                                    picked.sort();
                                    picked
                                        .into_iter()
                                        .filter_map(|o| labels.get(o).cloned())
                                        .collect::<Vec<_>>()
                                        .join(", ")
                                })
                                .collect();
                            this.respond(ix, request_id.clone(), Answer::Questions { answers }, cx);
                        })),
                )
                .into_any_element()
        };
        body.child(footer).into_any_element()
    }

    fn input(
        &mut self,
        request_id: &str,
        key: &str,
        placeholder: &str,
        default: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<InputState> {
        if let Some(input) = self.cards.get(request_id).and_then(|c| c.inputs.get(key)) {
            return input.clone();
        }
        let placeholder = placeholder.to_string();
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(placeholder)
                .default_value(default)
        });
        self.card_state(request_id)
            .inputs
            .insert(key.to_string(), input.clone());
        input
    }

    pub(super) fn render_plan(
        &mut self,
        ix: u32,
        request_id: String,
        plan: String,
        decision: Decision,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme().clone();
        let pending = decision == Decision::Pending;
        let can_act = pending && self.can_act(cx);
        let sending = self.sending(&request_id);
        let feedback = can_act.then(|| {
            self.input(
                &request_id,
                "feedback",
                "Feedback, if you want changes",
                String::new(),
                window,
                cx,
            )
        });
        let footer = if !pending {
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(match decision {
                    Decision::Allowed | Decision::AllowedAlways => "Approved",
                    _ => "Kept planning",
                })
                .into_any_element()
        } else if !can_act {
            self.waiting_note(&theme, cx)
        } else {
            let approve = request_id.clone();
            let keep = request_id.clone();
            let feedback_input = feedback.clone();
            h_flex()
                .gap_2()
                .child(
                    design::button(SharedString::from(format!("remote-approve-{ix}")))
                        .label("Approve")
                        .small()
                        .primary()
                        .disabled(sending)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.respond(
                                ix,
                                approve.clone(),
                                Answer::Plan {
                                    approve: true,
                                    mode: None,
                                    feedback: None,
                                },
                                cx,
                            )
                        })),
                )
                .child(
                    design::button(SharedString::from(format!("remote-keep-planning-{ix}")))
                        .label("Keep planning")
                        .small()
                        .ghost()
                        .disabled(sending)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let feedback = feedback_input
                                .as_ref()
                                .map(|i| i.read(cx).value().trim().to_string())
                                .filter(|f| !f.is_empty());
                            this.respond(
                                ix,
                                keep.clone(),
                                Answer::Plan {
                                    approve: false,
                                    mode: None,
                                    feedback,
                                },
                                cx,
                            )
                        })),
                )
                .into_any_element()
        };
        card(&theme, pending, cx)
            .id(SharedString::from(format!("remote-plan-{ix}")))
            .child(title(Lucide::ListChecks, "Plan".into(), cx))
            .child(
                div()
                    .px_3()
                    .py_2()
                    .rounded(theme.radius)
                    .bg(theme.muted)
                    .text_sm()
                    .child(crate::markdown::markdown(
                        SharedString::from(format!("remote-plan-text-{ix}")),
                        plan,
                        std::path::Path::new(""),
                    )),
            )
            .children(feedback.map(|input| Input::new(&input).small()))
            .child(footer)
            .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn render_elicitation(
        &mut self,
        ix: u32,
        request_id: String,
        server: String,
        message: String,
        url: Option<String>,
        schema: Option<Value>,
        decision: Decision,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme().clone();
        let pending = decision == Decision::Pending;
        let can_act = pending && self.can_act(cx);
        let sending = self.sending(&request_id);
        let specs = schema
            .as_ref()
            .map(|schema| fields(schema, &[]))
            .unwrap_or_default();
        // A form this card can't fill, or a sign-in page, is answered there.
        let answerable_here = url.is_none() && (schema.is_none() || !specs.is_empty());
        let mut body = card(&theme, pending, cx)
            .id(SharedString::from(format!("remote-elicitation-{ix}")))
            .child(title(
                Lucide::Puzzle,
                format!("{server} asks for details"),
                cx,
            ))
            .child(div().text_sm().child(message));
        if !pending {
            return body.child(decided(decision, &theme)).into_any_element();
        }
        if !answerable_here {
            return body
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(format!("Answer this on {}.", self.computer_name(cx))),
                )
                .into_any_element();
        }
        if !can_act {
            return body.child(self.waiting_note(&theme, cx)).into_any_element();
        }
        for spec in &specs {
            let key = spec.key.clone();
            let label = div().text_sm().font_medium().child(if spec.required {
                format!("{} *", spec.label)
            } else {
                spec.label.clone()
            });
            let field: AnyElement = match &spec.kind {
                FieldKind::Text | FieldKind::Number { .. } => {
                    let default = match &spec.default {
                        Value::String(s) => s.clone(),
                        Value::Number(n) => n.to_string(),
                        _ => String::new(),
                    };
                    let input = self.input(&request_id, &key, "", default, window, cx);
                    Input::new(&input).small().into_any_element()
                }
                FieldKind::Bool => {
                    let on = self
                        .cards
                        .get(&request_id)
                        .and_then(|c| c.values.get(&key))
                        .or(Some(&spec.default))
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    let request_id = request_id.clone();
                    let key = key.clone();
                    Checkbox::new(SharedString::from(format!("remote-field-{ix}-{key}")))
                        .checked(on)
                        .on_click(cx.listener(move |this, on: &bool, _, cx| {
                            this.card_state(&request_id)
                                .values
                                .insert(key.clone(), Value::Bool(*on));
                            cx.notify();
                        }))
                        .into_any_element()
                }
                FieldKind::Choice(options) | FieldKind::Multi(options) => {
                    let multi = matches!(spec.kind, FieldKind::Multi(_));
                    let current = self
                        .cards
                        .get(&request_id)
                        .and_then(|c| c.values.get(&key))
                        .cloned()
                        .unwrap_or_else(|| spec.default.clone());
                    h_flex()
                        .gap_1p5()
                        .flex_wrap()
                        .children(options.iter().enumerate().map(|(o, (value, label))| {
                            let on = if multi {
                                current.as_array().is_some_and(|a| a.contains(value))
                            } else {
                                current == *value
                            };
                            let request_id = request_id.clone();
                            let key = key.clone();
                            let value = value.clone();
                            let button = design::button(SharedString::from(format!(
                                "remote-field-{ix}-{key}-{o}"
                            )))
                            .label(label.clone())
                            .xsmall();
                            let button = if on {
                                button.primary()
                            } else {
                                button.secondary()
                            };
                            button.on_click(cx.listener(move |this, _, _, cx| {
                                let values = &mut this.card_state(&request_id).values;
                                if multi {
                                    let mut picked = values
                                        .get(&key)
                                        .and_then(Value::as_array)
                                        .cloned()
                                        .unwrap_or_default();
                                    match picked.iter().position(|v| *v == value) {
                                        Some(at) => {
                                            picked.remove(at);
                                        }
                                        None => picked.push(value.clone()),
                                    }
                                    values.insert(key.clone(), Value::Array(picked));
                                } else {
                                    values.insert(key.clone(), value.clone());
                                }
                                cx.notify();
                            }))
                        }))
                        .into_any_element()
                }
            };
            body = body.child(v_flex().gap_1().child(label).child(field));
        }
        let send = |id: &'static str, label: &'static str, action: ElicitationAction| {
            let request_id = request_id.clone();
            let specs = specs.clone();
            design::button(SharedString::from(format!("remote-{id}-{ix}")))
                .label(label)
                .small()
                .disabled(sending)
                .on_click(cx.listener(move |this, _, _, cx| {
                    let content = (action == ElicitationAction::Accept)
                        .then(|| this.elicitation_content(&request_id, &specs, cx));
                    let content = match content {
                        Some(Err(error)) => {
                            this.error = Some(error);
                            cx.notify();
                            return;
                        }
                        Some(Ok(content)) => Some(content),
                        None => None,
                    };
                    this.respond(
                        ix,
                        request_id.clone(),
                        Answer::Elicitation { action, content },
                        cx,
                    )
                }))
        };
        body.child(
            h_flex()
                .gap_2()
                .child(send("elicit-accept", "Send", ElicitationAction::Accept).primary())
                .child(send("elicit-decline", "Decline", ElicitationAction::Decline).secondary())
                .child(send("elicit-cancel", "Cancel", ElicitationAction::Cancel).ghost()),
        )
        .into_any_element()
    }

    /// The form's answer, typed as its schema says.
    fn elicitation_content(
        &self,
        request_id: &str,
        specs: &[crate::elicitation_card::FieldSpec],
        cx: &App,
    ) -> Result<Value, String> {
        let state = self.cards.get(request_id);
        let mut map = serde_json::Map::new();
        for spec in specs {
            let value = match &spec.kind {
                FieldKind::Text | FieldKind::Number { .. } => {
                    let text = state
                        .and_then(|s| s.inputs.get(&spec.key))
                        .map(|i| i.read(cx).value().trim().to_string())
                        .unwrap_or_default();
                    if text.is_empty() {
                        None
                    } else {
                        match spec.kind {
                            FieldKind::Number { integer: true } => {
                                Some(Value::from(text.parse::<i64>().map_err(|_| {
                                    format!("{} must be a whole number", spec.label)
                                })?))
                            }
                            FieldKind::Number { integer: false } => Some(Value::from(
                                text.parse::<f64>()
                                    .map_err(|_| format!("{} must be a number", spec.label))?,
                            )),
                            _ => Some(Value::String(text)),
                        }
                    }
                }
                _ => state
                    .and_then(|s| s.values.get(&spec.key).cloned())
                    .or_else(|| (!spec.default.is_null()).then(|| spec.default.clone())),
            };
            match value {
                Some(value) => {
                    map.insert(spec.key.clone(), value);
                }
                None if spec.required => return Err(format!("{} is required", spec.label)),
                None => {}
            }
        }
        Ok(Value::Object(map))
    }
}
