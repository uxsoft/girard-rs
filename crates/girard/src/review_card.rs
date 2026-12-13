//! The card for a code review's findings in the ticket's chat: each finding
//! with a checkbox and editable text, and nothing sent to the ticket's agent
//! until Send.

use crate::design::px;
use gpui_kit::assets::IconName as Lucide;
use gpui_kit::base::SelectableText;
use gpui_kit::component::{
    ActiveTheme as _, Icon, Sizable as _,
    button::ButtonVariants as _,
    checkbox::Checkbox,
    h_flex,
    input::{InputEvent, Textarea, TextareaState},
    v_flex,
};
use gpui_kit::component::{Disableable as _, StyledExt as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::{
    chat::card,
    design,
    session::{Session, SessionEvent},
    store::{ChatItem, Decision, ReviewItem},
};

pub struct ReviewCard {
    session: Entity<Session>,
    ix: usize,
    /// One editor per finding, in the checklist's order.
    editors: Vec<Entity<TextareaState>>,
    _subscriptions: Vec<Subscription>,
}

impl ReviewCard {
    pub fn new(
        session: Entity<Session>,
        ix: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut this = Self {
            session,
            ix,
            editors: Vec::new(),
            _subscriptions: Vec::new(),
        };
        for item in this.items(cx) {
            this.add_editor(&item.text, window, cx);
        }
        this
    }

    fn items(&self, cx: &App) -> Vec<ReviewItem> {
        match self.session.read(cx).record.items.get(self.ix) {
            Some(ChatItem::ReviewFindings { findings, .. }) => findings.clone(),
            _ => Vec::new(),
        }
    }

    fn add_editor(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let editor = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 10)
                .placeholder("Describe what to fix")
                .default_value(text.to_string())
        });
        // Edits are kept when the editor loses focus, and before any action.
        self._subscriptions.push(cx.subscribe_in(
            &editor,
            window,
            |this, _, event: &InputEvent, _, cx| match event {
                InputEvent::Blur => this.store_text(cx),
                InputEvent::Change => cx.notify(),
                _ => {}
            },
        ));
        self.editors.push(editor);
    }

    /// Writes the editors' text back into the checklist.
    fn store_text(&self, cx: &mut Context<Self>) {
        let texts: Vec<String> = self
            .editors
            .iter()
            .map(|e| e.read(cx).value().to_string())
            .collect();
        let ix = self.ix;
        self.session.update(cx, |s, cx| {
            s.edit_review(
                ix,
                |items| {
                    for (item, text) in items.iter_mut().zip(texts) {
                        if item.text != text {
                            item.text = text;
                        }
                    }
                },
                cx,
            )
        });
    }

    fn toggle(&mut self, n: usize, checked: bool, cx: &mut Context<Self>) {
        self.store_text(cx);
        let ix = self.ix;
        self.session.update(cx, |s, cx| {
            s.edit_review(
                ix,
                |items| {
                    if let Some(item) = items.get_mut(n) {
                        item.checked = checked;
                    }
                },
                cx,
            )
        });
        cx.notify();
    }

    fn remove(&mut self, n: usize, cx: &mut Context<Self>) {
        self.store_text(cx);
        let ix = self.ix;
        let removed = self.session.update(cx, |s, cx| {
            s.edit_review(
                ix,
                |items| {
                    if n < items.len() {
                        items.remove(n);
                    }
                },
                cx,
            )
        });
        if removed && n < self.editors.len() {
            self.editors.remove(n);
            drop(self._subscriptions.remove(n));
        }
        cx.notify();
    }

    fn add(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.store_text(cx);
        let ix = self.ix;
        let added = self.session.update(cx, |s, cx| {
            s.edit_review(
                ix,
                |items| {
                    items.push(ReviewItem {
                        checked: true,
                        text: String::new(),
                        severity: None,
                    })
                },
                cx,
            )
        });
        if added {
            self.add_editor("", window, cx);
            if let Some(editor) = self.editors.last() {
                editor.update(cx, |e, cx| e.focus(window, cx));
            }
        }
        cx.notify();
    }

    fn decide(&mut self, send: bool, cx: &mut Context<Self>) {
        self.store_text(cx);
        let ix = self.ix;
        self.session
            .update(cx, |s, cx| s.decide_review(ix, send, cx));
    }
}

/// A finding's severity, `high`, `medium` or `low`, as a colored tag.
pub(crate) fn severity_tag(severity: &str, cx: &App) -> Div {
    let theme = cx.theme();
    let color = match severity {
        "high" => theme.danger,
        "medium" => theme.warning,
        _ => theme.muted_foreground,
    };
    div()
        .flex_shrink_0()
        .px_1p5()
        .rounded(px(4.))
        .text_xs()
        .font_semibold()
        .text_color(color)
        .bg(color.opacity(0.1))
        .child(match severity {
            "high" => "High",
            "medium" => "Medium",
            _ => "Low",
        })
}

impl Render for ReviewCard {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let s = self.session.read(cx);
        let key = format!("{}-{}", s.record.id, self.ix);
        let (reviewer, items, decision) = match s.record.items.get(self.ix) {
            Some(ChatItem::ReviewFindings {
                reviewer,
                findings,
                decision,
            }) => (reviewer.clone(), findings.clone(), *decision),
            _ => (String::new(), Vec::new(), Decision::Cancelled),
        };
        let pending = decision == Decision::Pending;
        // The reviewer's conversation goes when the ticket is Done.
        let reviewer_kept = s.record.ticket != Some(crate::session::TicketPhase::Done);
        let open = {
            let session = self.session.clone();
            move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
                cx.stop_propagation();
                session.update(cx, |_, cx| cx.emit(SessionEvent::OpenReview));
            }
        };
        let header = h_flex()
            .id(SharedString::from(format!("review-header-{key}")))
            .gap_2()
            .rounded(theme.radius)
            .when(reviewer_kept, |d| {
                d.cursor_pointer()
                    .hover(|s| s.bg(theme.muted))
                    .on_click(open.clone())
            })
            .child({
                let brand = design::brand(cx);
                div()
                    .size(px(24.))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(7.))
                    .bg(brand.accent_soft)
                    .child(
                        Icon::new(Lucide::ListChecks)
                            .xsmall()
                            .text_color(brand.accent_text),
                    )
            })
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(div().font_semibold().child("Code review"))
                    .child(div().text_xs().text_color(theme.muted_foreground).child(
                        match items.len() {
                            0 => format!("{reviewer} · no problems found"),
                            1 => format!("{reviewer} · 1 finding"),
                            n => format!("{reviewer} · {n} findings"),
                        },
                    )),
            )
            .when(reviewer_kept, |d| {
                d.child(
                    crate::design::compact_button(SharedString::from(format!("review-open-{key}")))
                        .ghost()
                        .xsmall()
                        .icon(Icon::new(Lucide::ChevronRight).xsmall())
                        .accessibility_label("Open the code review")
                        .tooltip_with_action("Open the code review", &crate::ToggleCodeReview, None)
                        .on_click(open),
                )
            })
            .test_support();
        if !pending {
            let outcome = match decision {
                Decision::Allowed => "Sent to the agent",
                _ if items.is_empty() => "Nothing to fix",
                _ => "Dismissed",
            };
            return card(&theme, false, cx)
                .child(header)
                .children(items.iter().enumerate().map(|(n, item)| {
                    h_flex()
                        .gap_2()
                        .items_start()
                        .when(!item.checked || decision != Decision::Allowed, |d| {
                            d.text_color(theme.muted_foreground)
                        })
                        .child(
                            Icon::new(if item.checked && decision == Decision::Allowed {
                                Lucide::SquareCheck
                            } else {
                                Lucide::Square
                            })
                            .small()
                            .mt_0p5(),
                        )
                        .when_some(item.severity.clone(), |d, severity| {
                            d.child(severity_tag(&severity, cx))
                        })
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_sm()
                                .child(SelectableText::new(
                                    SharedString::from(format!("review-text-{key}-{n}")),
                                    item.text.clone(),
                                )),
                        )
                }))
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(outcome),
                );
        }

        let checked = items
            .iter()
            .zip(&self.editors)
            .filter(|(item, editor)| item.checked && !editor.read(cx).value().trim().is_empty())
            .count();
        let rows = items
            .iter()
            .zip(self.editors.clone())
            .enumerate()
            .map(|(n, (item, editor))| {
                h_flex()
                    .w_full()
                    .gap_2()
                    .items_start()
                    .child(
                        div().pt_1().child(
                            Checkbox::new(SharedString::from(format!("review-check-{key}-{n}")))
                                .checked(item.checked)
                                .tooltip(if item.checked {
                                    "Will be sent"
                                } else {
                                    "Won't be sent"
                                })
                                .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                                    this.toggle(n, *checked, cx)
                                })),
                        ),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_1()
                            .when_some(item.severity.clone(), |d, severity| {
                                d.child(h_flex().child(severity_tag(&severity, cx)))
                            })
                            .child(Textarea::new(&editor).w_full().small()),
                    )
                    .child(
                        crate::design::compact_button(SharedString::from(format!(
                            "review-remove-{key}-{n}"
                        )))
                        .ghost()
                        .xsmall()
                        .icon(Icon::new(Lucide::Trash).xsmall())
                        .tooltip("Remove finding")
                        .on_click(cx.listener(move |this, _, _, cx| this.remove(n, cx))),
                    )
            })
            .collect::<Vec<_>>();
        card(&theme, true, cx)
            .child(header)
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child("Choose and edit what the agent should fix."),
            )
            .child(v_flex().gap_2().children(rows))
            .child(
                h_flex()
                    .gap_2()
                    .flex_wrap()
                    .child(
                        crate::design::button("review-add")
                            .icon(Icon::new(Lucide::Plus).small())
                            .label("Add finding")
                            .small()
                            .ghost()
                            .on_click(cx.listener(|this, _, window, cx| this.add(window, cx))),
                    )
                    .child(div().flex_1())
                    .child(
                        crate::design::button("review-dismiss")
                            .label("Dismiss")
                            .small()
                            .ghost()
                            .tooltip("Send nothing; the ticket can move to Merging")
                            .on_click(cx.listener(|this, _, _, cx| this.decide(false, cx))),
                    )
                    .child(
                        crate::design::button("review-send")
                            .label(match checked {
                                1 => "Send 1 to agent".to_string(),
                                n => format!("Send {n} to agent"),
                            })
                            .small()
                            .primary()
                            .disabled(checked == 0)
                            .on_click(cx.listener(|this, _, _, cx| this.decide(true, cx))),
                    ),
            )
    }
}
