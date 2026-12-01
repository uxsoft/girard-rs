//! The card for an agent's `AskUserQuestion`: one question at a time, each
//! option on its own line plus a free-text answer, Back / Next, and nothing
//! sent until Submit. Options with a `preview` (a mockup the agent drew for
//! them) show it in a pane beside the list.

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
    design,
    session::Session,
    store::{ChatItem, Decision},
};

struct Question {
    header: String,
    text: String,
    options: Vec<QuestionOption>,
    multi: bool,
}

struct QuestionOption {
    label: String,
    description: String,
    /// What the option would look like, drawn by the agent.
    preview: Option<String>,
}

impl Question {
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
    step: usize,
    /// The options picked for each question.
    picked: Vec<Vec<usize>>,
    /// The free-text answer for each question.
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
        let questions: Vec<Question> = input["questions"]
            .as_array()
            .into_iter()
            .flatten()
            .map(Question::parse)
            .collect();
        let other: Vec<Entity<InputState>> = questions
            .iter()
            .map(|_| cx.new(|cx| InputState::new(window, cx).placeholder("Something else…")))
            .collect();
        let subscriptions = other
            .iter()
            .enumerate()
            .map(|(q, state)| {
                cx.subscribe_in(state, window, move |this, state, event, window, cx| {
                    match event {
                        InputEvent::Change => {
                            // Typing an answer of your own replaces a single
                            // choice.
                            if !this.questions[q].multi && !state.read(cx).value().is_empty() {
                                this.picked[q].clear();
                            }
                            cx.notify();
                        }
                        InputEvent::PressEnter { .. } => this.advance(window, cx),
                        _ => {}
                    }
                })
            })
            .collect();
        Self {
            session,
            ix,
            picked: vec![Vec::new(); questions.len()],
            questions,
            step: 0,
            other,
            hovered: None,
            _subscriptions: subscriptions,
        }
    }

    fn other_text(&self, q: usize, cx: &App) -> String {
        self.other[q].read(cx).value().trim().to_string()
    }

    /// The answer to question `q`, if it has one.
    fn answer(&self, q: usize, cx: &App) -> Option<String> {
        let mut parts: Vec<String> = self.picked[q]
            .iter()
            .map(|&o| self.questions[q].options[o].label.clone())
            .collect();
        let other = self.other_text(q, cx);
        if !other.is_empty() {
            parts.push(other);
        }
        (!parts.is_empty()).then(|| parts.join(", "))
    }

    fn pick(&mut self, q: usize, o: usize, window: &mut Window, cx: &mut Context<Self>) {
        let picked = &mut self.picked[q];
        if self.questions[q].multi {
            match picked.iter().position(|&p| p == o) {
                Some(at) => {
                    picked.remove(at);
                }
                None => picked.push(o),
            }
        } else {
            *picked = vec![o];
            self.other[q].update(cx, |i, cx| i.set_value("", window, cx));
        }
        cx.notify();
    }

    /// Next question, or Submit on the last one.
    fn advance(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.answer(self.step, cx).is_none() {
            return;
        }
        if self.step + 1 < self.questions.len() {
            self.step += 1;
            cx.notify();
        } else {
            self.submit(window, cx);
        }
    }

    fn submit(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        let answers: Option<Vec<String>> = (0..self.questions.len())
            .map(|q| self.answer(q, cx))
            .collect();
        if let Some(answers) = answers {
            let ix = self.ix;
            self.session
                .update(cx, |s, cx| s.submit_answers(ix, answers, cx));
        }
    }

    fn render_option(
        &self,
        q: usize,
        o: usize,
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
        let selected = self.picked[q].contains(&o);
        let brand = design::brand(cx);
        let indicator = match (question.multi, selected) {
            (true, true) => Lucide::SquareCheck,
            (true, false) => Lucide::Square,
            (false, true) => Lucide::CircleCheck,
            (false, false) => Lucide::Circle,
        };
        h_flex()
            .id(("option", q * 1000 + o))
            .w_full()
            .gap_2()
            .items_start()
            .px_3()
            .py_2()
            .rounded(theme.radius)
            .border_1()
            .border_color(if selected { brand.accent } else { theme.border })
            .when(selected, |d| d.bg(brand.accent_soft))
            .cursor_pointer()
            .when(!selected, |d| d.hover(|s| s.bg(theme.muted)))
            .child(
                Icon::new(indicator)
                    .small()
                    .mt_0p5()
                    .text_color(if selected {
                        brand.accent_text
                    } else {
                        theme.muted_foreground
                    }),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(div().text_sm().font_medium().child(label.clone()))
                    .when(!description.is_empty(), |d| {
                        d.child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(description.clone()),
                        )
                    }),
            )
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
            .on_click(cx.listener(move |this, _, window, cx| this.pick(q, o, window, cx)))
    }

    /// The option of question `q` whose preview shows: the one under the
    /// pointer, else the last one picked, else the first with a preview.
    fn previewed(&self, q: usize) -> Option<usize> {
        let options = &self.questions[q].options;
        let has = |o: &usize| options.get(*o).is_some_and(|o| o.preview.is_some());
        self.hovered
            .filter(|(hq, _)| *hq == q)
            .map(|(_, o)| o)
            .filter(has)
            .or_else(|| self.picked[q].iter().rev().copied().find(has))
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

        let q = self.step.min(self.questions.len() - 1);
        let question = &self.questions[q];
        let total = self.questions.len();
        let last = q + 1 == total;
        let answered = self.answer(q, cx).is_some();
        let all_answered = (0..total).all(|q| self.answer(q, cx).is_some());
        let mut options = Vec::new();
        for o in 0..question.options.len() {
            options.push(self.render_option(q, o, &theme, cx).into_any_element());
        }
        let options = v_flex().gap_1().children(options).child(
            Input::new(&self.other[q])
                .small()
                .h(px(crate::design::CONTROL)),
        );
        // Side by side when there's room; the pane wraps below otherwise.
        let choices = match self.previewed(q).filter(|_| question.has_previews()) {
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
                                    this.step = this.step.saturating_sub(1);
                                    cx.notify();
                                })),
                        )
                    })
                    .child(if last {
                        crate::design::button("question-submit")
                            .label("Submit")
                            .small()
                            .primary()
                            .disabled(!all_answered)
                            .on_click(cx.listener(|this, _, window, cx| this.submit(window, cx)))
                    } else {
                        crate::design::button("question-next")
                            .label("Next")
                            .icon(IconName::ChevronRight)
                            .small()
                            .primary()
                            .disabled(!answered)
                            .on_click(cx.listener(|this, _, window, cx| this.advance(window, cx)))
                    }),
            )
    }
}
