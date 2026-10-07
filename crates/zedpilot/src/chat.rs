//! Rendering of transcript rows.

use gpui_kit::component::{
    ActiveTheme as _, Icon, IconName, Sizable as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    message_scroller::MessageScroller,
    spinner::Spinner,
    text::TextView,
    v_flex,
};
use gpui_kit::component::{Disableable as _, StyledExt as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use serde_json::Value;

use crate::{
    harnesses,
    session::{PermissionChoice, Session, pretty_json, tool_summary},
    store::{ChatItem, Decision, NoticeKind},
};

/// A bounded viewport allows GPUI to cache the transcript's layout and paint.
pub fn transcript(session: &Entity<Session>) -> Div {
    div().flex_1().min_h_0().child(
        session
            .clone()
            .cached(StyleRefinement::default().size_full()),
    )
}

// Keep transcript rendering behind the session's entity boundary. Ordinary
// composer redraws can then reuse it; Session::changed invalidates it when the
// conversation changes.
impl Render for Session {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(test)]
        if tests::TRACKED.get() == Some(cx.entity_id()) {
            tests::RENDERS.with(|count| count.set(count.get() + 1));
        }
        if self.record.items.is_empty() {
            return v_flex()
                .size_full()
                .items_center()
                .justify_center()
                .text_sm()
                .text_color(cx.theme().muted_foreground)
                .child(format!(
                    "Describe a task and {} will work on it in this folder.",
                    self.record.harness.label()
                ))
                .into_any_element();
        }

        let session = cx.entity();
        MessageScroller::new(
            SharedString::from(format!("scroller-{}", self.record.id)),
            self.scroller.clone(),
            move |ix, _, cx| {
                let gap = gap_before(&session, ix, cx);
                div().w_full().flex().justify_center().px_4().pt(gap).child(
                    div()
                        .w_full()
                        .max_w(px(860.))
                        .child(render_item(&session, ix, cx)),
                )
            },
        )
        .with_row_style(StyleRefinement::default().pb_0())
        .size_full()
        .into_any_element()
    }
}

const MAX_BLOCK_CHARS: usize = 6000;

fn clip(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let mut out: String = s.chars().take(max).collect();
        out.push_str("\n… (truncated)");
        out
    }
}

fn one_line(s: &str, max: usize) -> String {
    let line = s.lines().next().unwrap_or("");
    let mut out: String = line.chars().take(max).collect();
    if line.chars().count() > max || s.lines().nth(1).is_some() {
        out.push('…');
    }
    out
}

fn decision_label(d: Decision) -> &'static str {
    match d {
        Decision::Pending => "",
        Decision::Allowed => "Allowed",
        Decision::AllowedAlways => "Always allowed",
        Decision::Denied => "Denied",
        Decision::Cancelled => "Cancelled",
    }
}

fn mono_block(text: String, cx: &App) -> Div {
    let theme = cx.theme();
    div()
        .w_full()
        .px_2()
        .py_1p5()
        .rounded(theme.radius)
        .bg(theme.muted)
        .text_xs()
        .font_family(theme.mono_font_family.clone())
        .text_color(theme.foreground)
        .child(text)
}

/// Space above transcript row `ix`: tight between consecutive tool calls and
/// thinking, roomier around prose and cards, most before the user's messages.
pub fn gap_before(session: &Entity<Session>, ix: usize, cx: &App) -> Pixels {
    let items = &session.read(cx).record.items;
    let compact = |item: Option<&ChatItem>| {
        matches!(
            item,
            Some(ChatItem::Tool { .. } | ChatItem::Thinking { .. })
        )
    };
    match items.get(ix) {
        _ if ix == 0 => px(0.),
        Some(ChatItem::User { .. }) => px(32.),
        item if compact(item) && compact(items.get(ix - 1)) => px(4.),
        _ => px(16.),
    }
}

pub fn render_item(session: &Entity<Session>, ix: usize, cx: &mut App) -> AnyElement {
    let s = session.read(cx);
    let Some(item) = s.record.items.get(ix).cloned() else {
        return div().into_any_element();
    };
    let expanded = s.expanded.contains(&ix);
    let busy = s.is_busy();
    let sid = s.record.id.clone();
    let harness = s.record.harness;
    let theme = cx.theme().clone();

    let toggle = {
        let session = session.clone();
        move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
            session.update(cx, |s, cx| s.toggle_expanded(ix, cx));
        }
    };

    match item {
        ChatItem::User { text } => h_flex()
            .w_full()
            .justify_end()
            .child(
                div()
                    .max_w(relative(0.85))
                    .px_3()
                    .py_2()
                    .rounded(theme.radius_lg)
                    .bg(theme.secondary)
                    .text_color(theme.secondary_foreground)
                    .text_sm()
                    .child(text),
            )
            .into_any_element(),

        ChatItem::Assistant { text } => div()
            .w_full()
            .text_sm()
            .child(
                TextView::markdown(SharedString::from(format!("md-{sid}-{ix}")), text)
                    .selectable(true),
            )
            .into_any_element(),

        ChatItem::Thinking { text } => v_flex()
            .w_full()
            .gap_1()
            .child(
                h_flex()
                    .id(("think", ix))
                    .gap_1()
                    .cursor_pointer()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(
                        Icon::new(if expanded {
                            IconName::ChevronDown
                        } else {
                            IconName::ChevronRight
                        })
                        .xsmall(),
                    )
                    .child("Thinking")
                    .when(!expanded, |d| {
                        d.child(div().italic().child(one_line(&text, 90)))
                    })
                    .on_click(toggle),
            )
            .when(expanded, |d| {
                d.child(
                    div()
                        .pl_4()
                        .text_xs()
                        .italic()
                        .text_color(theme.muted_foreground)
                        .child(clip(&text, MAX_BLOCK_CHARS)),
                )
            })
            .into_any_element(),

        ChatItem::Tool {
            name,
            input,
            result,
            is_error,
            nested,
            ..
        } => {
            let summary = one_line(&tool_summary(&name, &input), 110);
            let status: AnyElement = match (&result, is_error) {
                (None, _) if busy => Spinner::new().xsmall().into_any_element(),
                (None, _) => Icon::new(IconName::Minus)
                    .xsmall()
                    .text_color(theme.muted_foreground)
                    .into_any_element(),
                (Some(_), true) => Icon::new(IconName::CircleX)
                    .xsmall()
                    .text_color(theme.danger)
                    .into_any_element(),
                (Some(_), false) => Icon::new(IconName::Check)
                    .xsmall()
                    .text_color(theme.success)
                    .into_any_element(),
            };
            v_flex()
                .w_full()
                .gap_1()
                .when(nested, |d| d.pl_6())
                .child(
                    h_flex()
                        .id(("tool", ix))
                        .w_full()
                        .gap_2()
                        .px_2()
                        .py_0p5()
                        .rounded(theme.radius)
                        .border_1()
                        .border_color(theme.border)
                        .cursor_pointer()
                        .hover(|s| s.bg(theme.muted))
                        .text_xs()
                        .child(status)
                        .child(
                            div()
                                .font_semibold()
                                .text_color(theme.foreground)
                                .child(name.clone()),
                        )
                        .child(
                            div()
                                .flex_1()
                                .overflow_hidden()
                                .text_ellipsis()
                                .whitespace_nowrap()
                                .font_family(theme.mono_font_family.clone())
                                .text_color(theme.muted_foreground)
                                .child(summary),
                        )
                        .child(
                            Icon::new(if expanded {
                                IconName::ChevronDown
                            } else {
                                IconName::ChevronRight
                            })
                            .xsmall(),
                        )
                        .on_click(toggle),
                )
                .when(expanded, |d| {
                    d.child(
                        v_flex()
                            .gap_1()
                            .pl_2()
                            .child(mono_block(clip(&pretty_json(&input), MAX_BLOCK_CHARS), cx))
                            .when_some(result, |d, r| {
                                d.child(
                                    mono_block(
                                        if r.is_empty() {
                                            "(no output)".into()
                                        } else {
                                            clip(&r, MAX_BLOCK_CHARS)
                                        },
                                        cx,
                                    )
                                    .when(is_error, |d| d.text_color(theme.danger)),
                                )
                            }),
                    )
                })
                .into_any_element()
        }

        ChatItem::Permission {
            tool_name,
            input,
            reason,
            suggestions,
            decision,
            ..
        } => {
            let pending = decision == Decision::Pending;
            let can_always = suggestions.as_array().is_some_and(|a| !a.is_empty());
            let respond = |choice: PermissionChoice| {
                let session = session.clone();
                move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
                    session.update(cx, |s, cx| s.respond_permission(ix, choice, cx));
                }
            };
            card(&theme, pending)
                .child(
                    h_flex()
                        .gap_2()
                        .child(
                            Icon::new(IconName::TriangleAlert)
                                .small()
                                .text_color(theme.warning),
                        )
                        .child(div().font_semibold().child(format!("Allow {tool_name}?"))),
                )
                .child(mono_block(
                    clip(&tool_summary(&tool_name, &input), 2000),
                    cx,
                ))
                .when_some(reason, |d, r| {
                    d.child(div().text_xs().text_color(theme.muted_foreground).child(r))
                })
                .child(if pending {
                    h_flex()
                        .gap_2()
                        .child(
                            Button::new(("allow", ix))
                                .label("Allow")
                                .small()
                                .primary()
                                .on_click(respond(PermissionChoice::Allow)),
                        )
                        .when(can_always, |d| {
                            d.child(
                                Button::new(("always", ix))
                                    .label("Always allow")
                                    .small()
                                    .on_click(respond(PermissionChoice::AllowAlways)),
                            )
                        })
                        .child(
                            Button::new(("deny", ix))
                                .label("Deny")
                                .small()
                                .ghost()
                                .on_click(respond(PermissionChoice::Deny)),
                        )
                        .into_any_element()
                } else {
                    decided(&theme, decision)
                })
                .into_any_element()
        }

        ChatItem::Plan {
            input, decision, ..
        } => {
            let pending = decision == Decision::Pending;
            let plan = input
                .get("plan")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let respond = |mode: Option<String>| {
                let session = session.clone();
                move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
                    session.update(cx, |s, cx| s.respond_plan(ix, mode.clone(), cx));
                }
            };
            card(&theme, pending)
                .child(
                    h_flex()
                        .gap_2()
                        .child(Icon::new(IconName::Map).small().text_color(theme.info))
                        .child(div().font_semibold().child("Plan ready for review")),
                )
                .child(
                    div().text_sm().child(
                        TextView::markdown(SharedString::from(format!("plan-{sid}-{ix}")), plan)
                            .selectable(true),
                    ),
                )
                .child(if pending {
                    // Most autonomous first; the plan mode itself is what
                    // "Keep planning" stays in.
                    let h = harnesses::get(harness);
                    let plan_mode = h.plan_mode();
                    let modes: Vec<_> = h
                        .modes()
                        .into_iter()
                        .rev()
                        .filter(|m| Some(&m.id) != plan_mode.as_ref())
                        .collect();
                    h_flex()
                        .gap_2()
                        .flex_wrap()
                        .children(modes.into_iter().enumerate().map(|(i, m)| {
                            Button::new(SharedString::from(format!("plan-{ix}-{}", m.id)))
                                .label(format!("Approve · {}", m.label))
                                .small()
                                .when(i == 0, |b| b.primary())
                                .on_click(respond(Some(m.id)))
                        }))
                        .child(
                            Button::new(("plan-no", ix))
                                .label("Keep planning")
                                .small()
                                .ghost()
                                .on_click(respond(None)),
                        )
                        .into_any_element()
                } else {
                    decided(&theme, decision)
                })
                .into_any_element()
        }

        ChatItem::Question {
            input,
            answers,
            decision,
            ..
        } => {
            let pending = decision == Decision::Pending;
            let questions = input
                .get("questions")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let mut body = card(&theme, pending).child(
                h_flex()
                    .gap_2()
                    .child(Icon::new(IconName::Info).small().text_color(theme.info))
                    .child(
                        div()
                            .font_semibold()
                            .child(format!("{} has a question", harness.label())),
                    ),
            );
            for (q, question) in questions.iter().enumerate() {
                let text = question
                    .get("question")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let chosen = answers.get(q).cloned().flatten();
                let options = question
                    .get("options")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                let mut row = h_flex().gap_2().flex_wrap();
                for (o, option) in options.iter().enumerate() {
                    let label = option
                        .get("label")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    let selected = chosen.as_deref() == Some(label.as_str());
                    let session = session.clone();
                    let value = label.clone();
                    row = row.child(
                        Button::new(SharedString::from(format!("q-{ix}-{q}-{o}")))
                            .label(label)
                            .small()
                            .when(selected, |b| b.primary())
                            .disabled(!pending)
                            .tooltip(
                                option
                                    .get("description")
                                    .and_then(Value::as_str)
                                    .unwrap_or("")
                                    .to_string(),
                            )
                            .on_click(move |_, _, cx| {
                                session.update(cx, |s, cx| {
                                    s.answer_question(ix, q, value.clone(), cx)
                                });
                            }),
                    );
                }
                body = body.child(div().text_sm().child(text)).child(row);
            }
            if !pending {
                body = body.child(decided(&theme, decision));
            }
            body.into_any_element()
        }

        ChatItem::Result {
            is_error,
            duration_ms,
            num_turns,
            input_tokens,
            output_tokens,
        } => h_flex()
            .w_full()
            .justify_center()
            .gap_1()
            .text_xs()
            .text_color(theme.muted_foreground)
            .child(
                Icon::new(if is_error {
                    IconName::CircleAlert
                } else {
                    IconName::CircleCheck
                })
                .xsmall()
                .text_color(if is_error {
                    theme.danger
                } else {
                    theme.muted_foreground
                }),
            )
            .child(format!(
                "{:.1}s · {num_turns} turn{} · {} in · {} out",
                duration_ms as f64 / 1000.0,
                if num_turns == 1 { "" } else { "s" },
                human_tokens(input_tokens),
                human_tokens(output_tokens)
            ))
            .into_any_element(),

        ChatItem::Notice { kind, text } => {
            let color = match kind {
                NoticeKind::Error => theme.danger,
                NoticeKind::Info => theme.info,
            };
            div()
                .w_full()
                .px_3()
                .py_2()
                .rounded(theme.radius)
                .border_1()
                .border_color(color.opacity(0.5))
                .bg(color.opacity(0.08))
                .text_xs()
                .text_color(theme.foreground)
                .child(clip(text.trim(), MAX_BLOCK_CHARS))
                .into_any_element()
        }
    }
}

fn card(theme: &gpui_kit::component::Theme, pending: bool) -> Div {
    v_flex()
        .w_full()
        .gap_2()
        .p_3()
        .rounded(theme.radius_lg)
        .border_1()
        .border_color(if pending {
            theme.warning.opacity(0.7)
        } else {
            theme.border
        })
        .bg(theme.background)
        .text_color(theme.foreground)
}

fn decided(theme: &gpui_kit::component::Theme, decision: Decision) -> AnyElement {
    div()
        .text_xs()
        .text_color(theme.muted_foreground)
        .child(decision_label(decision))
        .into_any_element()
}

pub fn human_tokens(n: u64) -> String {
    if n >= 1_000_000 {
        format!("{:.1}M", n as f64 / 1e6)
    } else if n >= 1000 {
        format!("{:.1}k", n as f64 / 1e3)
    } else {
        n.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{ProjectRecord, SessionDefaults, SessionRecord};
    use gpui_kit::component::input::{Textarea, TextareaState};
    use std::{cell::Cell, prelude::v1::test};

    thread_local! {
        pub(super) static RENDERS: Cell<usize> = const { Cell::new(0) };
        pub(super) static TRACKED: Cell<Option<EntityId>> = const { Cell::new(None) };
    }

    struct TypingFixture {
        session: Entity<Session>,
        composer: Entity<TextareaState>,
        cached: bool,
    }

    impl Render for TypingFixture {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let transcript = if self.cached {
                transcript(&self.session)
            } else {
                div().flex_1().min_h_0().child(self.session.clone())
            };
            v_flex()
                .size_full()
                .child(transcript)
                .child(Textarea::new(&self.composer))
        }
    }

    #[gpui_kit::test]
    fn typing_reuses_transcript_but_session_and_viewport_changes_refresh_it(
        cx: &mut TestAppContext,
    ) {
        cx.update(gpui_kit::init);
        for cached in [false, true] {
            let (handle, fixture) = cx.update(|cx| {
                gpui_kit::open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds {
                            origin: Point::default(),
                            size: size(px(800.), px(600.)),
                        })),
                        ..Default::default()
                    },
                    cx,
                    |window, cx| {
                        cx.new(|cx| {
                            let project = ProjectRecord::new("Test".into(), "/tmp".into());
                            let mut record =
                                SessionRecord::new(&project, SessionDefaults::default());
                            record.items.push(ChatItem::Assistant {
                                text: "# Conversation\n\nA response with **markdown**.".repeat(50),
                            });
                            TypingFixture {
                                session: cx.new(|cx| Session::new(record, cx)),
                                composer: cx.new(|cx| TextareaState::new(window, cx).rows(2)),
                                cached,
                            }
                        })
                    },
                )
                .unwrap()
            });
            let (session, composer) = cx.update(|cx| {
                let f = fixture.read(cx);
                (f.session.clone(), f.composer.clone())
            });
            TRACKED.set(Some(session.entity_id()));
            cx.update_window(handle, |_, window, cx| {
                composer.update(cx, |c, cx| c.focus(window, cx));
                window.draw(cx).clear(cx);
            })
            .unwrap();
            cx.run_until_parked();
            let before = RENDERS.get();
            for _ in 0..20 {
                cx.update_window(handle, |_, window, cx| {
                    composer.update(cx, |c, cx| c.insert("a", window, cx));
                    // Match the workspace's completion-change notification.
                    fixture.update(cx, |_, cx| cx.notify());
                    window.draw(cx).clear(cx);
                })
                .unwrap();
                cx.run_until_parked();
            }
            let renders = RENDERS.get() - before;
            eprintln!("cached={cached}: {renders} transcript renders for 20 input events");
            assert_eq!(
                cx.update(|cx| composer.read(cx).value().to_string()),
                "a".repeat(20)
            );
            if !cached {
                assert!(renders >= 20);
                continue;
            }
            assert_eq!(renders, 0, "typing must reuse the transcript");

            let before = RENDERS.get();
            session.update(cx, |s, cx| s.toggle_expanded(0, cx));
            cx.run_until_parked();
            cx.update_window(handle, |_, window, cx| window.draw(cx).clear(cx))
                .unwrap();
            assert!(RENDERS.get() > before, "session changes must redraw");

            let before = RENDERS.get();
            let scroller = cx.update(|cx| session.read(cx).scroller.clone());
            scroller.update(cx, |_, cx| cx.notify());
            cx.run_until_parked();
            cx.update_window(handle, |_, window, cx| window.draw(cx).clear(cx))
                .unwrap();
            assert!(RENDERS.get() > before, "scroller changes must redraw");

            let before = RENDERS.get();
            cx.simulate_window_resize(handle, size(px(650.), px(500.)));
            cx.update_window(handle, |_, window, cx| window.draw(cx).clear(cx))
                .unwrap();
            assert!(RENDERS.get() > before, "viewport changes must redraw");
        }
    }
}
