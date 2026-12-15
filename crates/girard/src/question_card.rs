//! The card for an agent's `AskUserQuestion`: one question at a time, each
//! option on its own line plus a free-text answer, Back / Next, and nothing
//! sent until Submit. Options with a `preview` (a mockup the agent drew for
//! them) show it in a pane beside the list.

use crate::design::px;
use gpui_kit::assets::IconName as Lucide;
use gpui_kit::base::SelectableText;
use gpui_kit::component::{
    ActiveTheme as _, Icon, IconName, Sizable as _,
    button::ButtonVariants as _,
    h_flex,
    input::{Input, InputEvent, InputState},
    v_flex,
};
use gpui_kit::component::{Disableable as _, StyledExt as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use serde_json::Value;

use crate::{
    chat::{card, decided, icon_tile},
    design::{self, KeyOn},
    session::{QuestionPicks, Session},
    store::{ChatItem, Decision},
};

/// An answer to pick: a bordered row, accented once picked. Callers set its
/// padding and what it holds.
pub(crate) fn option_frame(id: impl Into<ElementId>, selected: bool, cx: &App) -> Stateful<Div> {
    let theme = cx.theme();
    let brand = design::brand(cx);
    h_flex()
        .id(id)
        .gap_2()
        .rounded(theme.radius)
        .border_1()
        .border_color(if selected { brand.accent } else { theme.border })
        .when(selected, |d| d.bg(brand.accent_soft))
}

/// An option's check box, or its radio button when only one may be picked.
pub(crate) fn option_mark(multi: bool, selected: bool, cx: &App) -> Icon {
    let icon = match (multi, selected) {
        (true, true) => Lucide::SquareCheck,
        (true, false) => Lucide::Square,
        (false, true) => Lucide::CircleCheck,
        (false, false) => Lucide::Circle,
    };
    Icon::new(icon).small().text_color(if selected {
        design::brand(cx).accent_text
    } else {
        cx.theme().muted_foreground
    })
}

/// An option's label over its description.
pub(crate) fn option_text(label: String, description: String, cx: &App) -> Div {
    v_flex()
        .flex_1()
        .min_w_0()
        .child(div().text_sm().font_medium().child(label))
        .when(!description.is_empty(), |d| {
            d.child(
                div()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(description),
            )
        })
}

pub(crate) struct Question {
    header: String,
    text: String,
    pub(crate) options: Vec<QuestionOption>,
    pub(crate) multi: bool,
}

pub(crate) struct QuestionOption {
    label: String,
    description: String,
    /// What the option would look like, drawn by the agent.
    preview: Option<String>,
}

impl Question {
    /// The questions of an `AskUserQuestion` request's `input`.
    pub(crate) fn all(input: &Value) -> Vec<Self> {
        input["questions"]
            .as_array()
            .into_iter()
            .flatten()
            .map(Self::parse)
            .collect()
    }

    /// The answer to this, question `q` of its card, if it has one.
    pub(crate) fn answer(&self, picks: &QuestionPicks, q: usize) -> Option<String> {
        let mut parts: Vec<&str> = picks.picked[q]
            .iter()
            .map(|&o| self.options[o].label.as_str())
            .collect();
        let other = picks.other[q].trim();
        if !other.is_empty() {
            parts.push(other);
        }
        (!parts.is_empty()).then(|| parts.join(", "))
    }

    fn parse(v: &Value) -> Self {
        let s = |v: &Value| v.as_str().unwrap_or_default().to_string();
        Self {
            header: s(&v["header"]),
            text: s(&v["question"]),
            options: v["options"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|o| QuestionOption {
                    label: s(&o["label"]),
                    description: s(&o["description"]),
                    preview: preview(o),
                })
                .collect(),
            multi: v["multiSelect"].as_bool().unwrap_or(false),
        }
    }

    fn has_previews(&self) -> bool {
        self.options.iter().any(|o| o.preview.is_some())
    }
}

/// The key of Next or Submit, which is in the accent once `enabled`.
fn submit_key(enabled: bool, cx: &App) -> Div {
    let on = if enabled {
        KeyOn::Accent
    } else {
        KeyOn::Filled
    };
    design::key_hint("↵", on, cx)
}

/// An option's preview, if it has a non-blank one.
pub(crate) fn preview(option: &Value) -> Option<String> {
    option["preview"]
        .as_str()
        .filter(|p| !p.trim().is_empty())
        .map(|p| p.trim_end().to_string())
}

pub struct QuestionCard {
    session: Entity<Session>,
    ix: usize,
    questions: Vec<Question>,
    /// The free-text answer for each question, typed.
    other: Vec<Entity<InputState>>,
    /// The option under the pointer, whose preview shows.
    hovered: Option<(usize, usize)>,
    _subscriptions: Vec<Subscription>,
}

impl QuestionCard {
    pub fn new(
        session: Entity<Session>,
        ix: usize,
        input: &Value,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let questions = Question::all(input);
        let other: Vec<Entity<InputState>> = session
            .read(cx)
            .question_picks(ix)
            .other
            .into_iter()
            .map(|text| {
                cx.new(|cx| {
                    InputState::new(window, cx)
                        .placeholder("Something else…")
                        .default_value(text)
                })
            })
            .collect();
        let mut subscriptions: Vec<Subscription> = other
            .iter()
            .enumerate()
            .map(|(q, state)| {
                cx.subscribe(state, move |this, state, event, cx| match event {
                    InputEvent::Change => {
                        let text = state.read(cx).value().to_string();
                        let ix = this.ix;
                        this.session
                            .update(cx, |s, cx| s.type_answer(ix, q, text, cx));
                    }
                    InputEvent::PressEnter { .. } => this.advance(cx),
                    _ => {}
                })
            })
            .collect();
        subscriptions.push(
            cx.observe_in(&session, window, |this, session, window, cx| {
                // Picking a single choice clears the answer typed.
                let picks = session.read(cx).question_picks(this.ix);
                for (input, text) in this.other.iter().zip(picks.other) {
                    if text.is_empty() && !input.read(cx).value().is_empty() {
                        input.update(cx, |i, cx| i.set_value("", window, cx));
                    }
                }
            }),
        );
        Self {
            session,
            ix,
            questions,
            other,
            hovered: None,
            _subscriptions: subscriptions,
        }
    }

    fn advance(&mut self, cx: &mut Context<Self>) {
        let ix = self.ix;
        self.session.update(cx, |s, cx| s.advance_question(ix, cx));
    }

    fn render_option(
        &self,
        q: usize,
        o: usize,
        picks: &QuestionPicks,
        theme: &gpui_kit::component::Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let question = &self.questions[q];
        let QuestionOption {
            label,
            description,
            preview,
        } = &question.options[o];
        let has_preview = preview.is_some();
        let selected = picks.picked[q].contains(&o);
        let keyed = o < 9 && self.session.read(cx).shows_keys(self.ix);
        option_frame(("option", q * 1000 + o), selected, cx)
            .w_full()
            .items_start()
            .px_3()
            .py_2()
            .cursor_pointer()
            .when(!selected, |d| d.hover(|s| s.bg(theme.muted)))
            .child(match keyed {
                true => div()
                    .mt_0p5()
                    .child(design::key_hint((o + 1).to_string(), KeyOn::Plain, cx))
                    .into_any_element(),
                false => option_mark(question.multi, selected, cx)
                    .mt_0p5()
                    .into_any_element(),
            })
            .child(option_text(label.clone(), description.clone(), cx))
            .when(has_preview, |d| {
                d.on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                    if *hovered {
                        this.hovered = Some((q, o));
                    } else if this.hovered == Some((q, o)) {
                        this.hovered = None;
                    }
                    cx.notify();
                }))
            })
            .on_click(cx.listener(move |this, _, _, cx| {
                let ix = this.ix;
                this.session.update(cx, |s, cx| s.pick_answer(ix, q, o, cx));
            }))
    }

    /// The option of question `q` whose preview shows: the one under the
    /// pointer, else the last one picked, else the first with a preview.
    fn previewed(&self, q: usize, picks: &QuestionPicks) -> Option<usize> {
        let options = &self.questions[q].options;
        let has = |o: &usize| options.get(*o).is_some_and(|o| o.preview.is_some());
        self.hovered
            .filter(|(hq, _)| *hq == q)
            .map(|(_, o)| o)
            .filter(has)
            .or_else(|| picks.picked[q].iter().rev().copied().find(has))
            .or_else(|| (0..options.len()).find(has))
    }

    /// The pane showing option `o`'s preview, monospaced so drawings line up.
    fn render_preview(&self, key: &str, q: usize, o: usize, cx: &App) -> impl IntoElement {
        let theme = cx.theme();
        let option = &self.questions[q].options[o];
        v_flex()
            .id(SharedString::from(format!("question-preview-{key}-{q}")))
            .flex_grow(1.)
            .flex_shrink(1.)
            .flex_basis(px(320.))
            .min_w(px(260.))
            .max_h(px(360.))
            .overflow_scroll()
            .gap_1()
            .px_3()
            .py_2()
            .rounded(theme.radius)
            .border_1()
            .border_color(theme.border)
            .bg(theme.muted)
            .child(
                div()
                    .text_xs()
                    .font_semibold()
                    .text_color(theme.muted_foreground)
                    .child(option.label.clone()),
            )
            .child(
                div()
                    .text_xs()
                    .font_family(theme.mono_font_family.clone())
                    .text_color(theme.foreground)
                    .whitespace_nowrap()
                    .child(SelectableText::new(
                        SharedString::from(format!("question-preview-text-{key}-{q}-{o}")),
                        option.preview.clone().unwrap_or_default(),
                    )),
            )
    }

    /// What was answered, once the card is no longer pending.
    fn render_summary(
        &self,
        key: &str,
        answers: &[Option<String>],
        theme: &gpui_kit::component::Theme,
    ) -> impl IntoElement {
        v_flex()
            .gap_1()
            .children(self.questions.iter().zip(answers).enumerate().map(
                |(q, (question, answer))| {
                    v_flex()
                        .child(div().text_xs().text_color(theme.muted_foreground).child(
                            SelectableText::new(
                                SharedString::from(format!("question-text-{key}-{q}")),
                                question.text.clone(),
                            ),
                        ))
                        .child(div().text_sm().child(SelectableText::new(
                            SharedString::from(format!("question-answer-{key}-{q}")),
                            answer.clone().unwrap_or_else(|| "—".into()),
                        )))
                },
            ))
    }
}

impl Render for QuestionCard {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let s = self.session.read(cx);
        let harness = s.record.setup.harness;
        let key = format!("{}-{}", s.record.id, self.ix);
        let (answers, decision) = match s.record.items.get(self.ix) {
            Some(ChatItem::Question {
                answers, decision, ..
            }) => (answers.clone(), *decision),
            _ => (Vec::new(), Decision::Cancelled),
        };
        let pending = decision == Decision::Pending;
        let header = h_flex()
            .gap_2()
            .child(icon_tile(IconName::Info, &design::brand(cx)))
            .child(
                div()
                    .flex_1()
                    .font_semibold()
                    .child(format!("{} has a question", harness.label())),
            );
        if !pending || self.questions.is_empty() {
            return card(&theme, false, cx)
                .child(header)
                .child(self.render_summary(&key, &answers, &theme))
                .child(decided(
                    &theme,
                    decision,
                    crate::chat::remote_mark(self.session.read(cx), self.ix),
                ));
        }

        let picks = self.session.read(cx).question_picks(self.ix);
        let keys = self.session.read(cx).shows_keys(self.ix);
        let q = picks.step.min(self.questions.len() - 1);
        let question = &self.questions[q];
        let total = self.questions.len();
        let last = q + 1 == total;
        let answered = question.answer(&picks, q).is_some();
        let all_answered = self
            .questions
            .iter()
            .enumerate()
            .all(|(q, question)| question.answer(&picks, q).is_some());
        let mut options = Vec::new();
        for o in 0..question.options.len() {
            options.push(
                self.render_option(q, o, &picks, &theme, cx)
                    .into_any_element(),
            );
        }
        let options = v_flex().gap_1().children(options).child(
            Input::new(&self.other[q])
                .small()
                .h(px(crate::design::CONTROL)),
        );
        // Side by side when there's room; the pane wraps below otherwise.
        let choices = match self
            .previewed(q, &picks)
            .filter(|_| question.has_previews())
        {
            Some(o) => h_flex()
                .w_full()
                .flex_wrap()
                .items_start()
                .gap_3()
                .child(
                    options
                        .flex_grow(1.)
                        .flex_shrink(1.)
                        .flex_basis(px(260.))
                        .min_w(px(240.)),
                )
                .child(self.render_preview(&key, q, o, cx))
                .into_any_element(),
            None => options.into_any_element(),
        };
        card(&theme, true, cx)
            .child(header.when(total > 1, |h| {
                h.child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(format!("{} of {total}", q + 1)),
                )
            }))
            .when(!question.header.is_empty(), |d| {
                d.child(
                    div()
                        .text_xs()
                        .font_semibold()
                        .text_color(theme.muted_foreground)
                        .child(question.header.to_uppercase()),
                )
            })
            .child(div().text_sm().child(SelectableText::new(
                SharedString::from(format!("question-text-{key}-{q}")),
                question.text.clone(),
            )))
            .when(question.multi, |d| {
                d.child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child("Pick any that apply."),
                )
            })
            .child(choices)
            .child(
                h_flex()
                    .gap_2()
                    .flex_wrap()
                    .justify_end()
                    .when(q > 0, |d| {
                        d.child(
                            crate::design::button("question-back")
                                .icon(IconName::ChevronLeft)
                                .label("Back")
                                .small()
                                .ghost()
                                .on_click(cx.listener(|this, _, _, cx| {
                                    let ix = this.ix;
                                    this.session.update(cx, |s, cx| s.question_back(ix, cx));
                                })),
                        )
                    })
                    .child(if last {
                        crate::design::button("question-submit")
                            .label("Submit")
                            .small()
                            .primary()
                            .disabled(!all_answered)
                            .when(keys, |b| b.child(submit_key(all_answered, cx)))
                            .on_click(cx.listener(|this, _, _, cx| this.advance(cx)))
                    } else {
                        crate::design::button("question-next")
                            .label("Next")
                            .icon(IconName::ChevronRight)
                            .small()
                            .primary()
                            .disabled(!answered)
                            .when(keys, |b| b.child(submit_key(answered, cx)))
                            .on_click(cx.listener(|this, _, _, cx| this.advance(cx)))
                    }),
            )
    }
}
