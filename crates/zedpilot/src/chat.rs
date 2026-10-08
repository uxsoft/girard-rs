//! Rendering of transcript rows.

use gpui_kit::base::TextView;
use gpui_kit::component::StyledExt as _;
use gpui_kit::component::clipboard::Clipboard;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, IconName, Sizable as _, button::ButtonVariants as _,
    h_flex, message_scroller::MessageScroller, spinner::Spinner, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use serde_json::Value;

use crate::{
    design, harnesses,
    markdown::{markdown, plain_text_markdown},
    question_card::QuestionCard,
    session::{PermissionChoice, Session, pretty_json, tool_summary},
    store::{ChatItem, ChatPresentation, Decision, NoticeKind, SavedImage},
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
                .gap_3()
                .child(crate::assets::app_logo(px(52.)).opacity(0.6))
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
            move |ix, window, cx| {
                let gap = gap_before(&session, ix, cx);
                div().w_full().flex().justify_center().px_4().pt(gap).child(
                    div()
                        .w_full()
                        .max_w(px(design::CONTENT_WIDTH))
                        .child(render_item(&session, ix, window, cx)),
                )
            },
        )
        .with_row_style(StyleRefinement::default().pb_0())
        .size_full()
        .into_any_element()
    }
}

const MAX_BLOCK_CHARS: usize = 6000;

/// Largest size a tool's image is shown at; click it for the full picture.
const THUMBNAIL: Size<f32> = Size {
    width: 616.,
    height: 352.,
};

/// A tool's image at most [`THUMBNAIL`] big, opening in the system viewer.
fn thumbnail(id: SharedString, image: &SavedImage, cx: &App) -> impl IntoElement {
    let theme = cx.theme();
    let (w, h) = (image.width.max(1) as f32, image.height.max(1) as f32);
    let scale = (THUMBNAIL.width / w).min(THUMBNAIL.height / h).min(1.);
    let path = image.path.clone();
    div()
        .id(id)
        .flex_shrink_0()
        .rounded(theme.radius)
        .border_1()
        .border_color(theme.border)
        .overflow_hidden()
        .cursor_pointer()
        .hover(|s| s.border_color(theme.ring))
        .child(img(image.path.clone()).w(px(w * scale)).h(px(h * scale)))
        .on_click(move |_, _, _| {
            if let Err(err) = open::that(&path) {
                tracing::warn!("Couldn't open {}: {err}", path.display());
            }
        })
}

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

/// Only hide the terminal protocol marker, never the response's prose.
fn merge_message_body(text: &str, presentation: ChatPresentation) -> &str {
    if presentation == ChatPresentation::MergeReady {
        text.trim_end()
            .strip_suffix("<wisp_merge_ready/>")
            .unwrap_or(text)
            .trim_end()
    } else {
        text
    }
}

fn merge_message(
    session: &Entity<Session>,
    ix: usize,
    text: String,
    presentation: ChatPresentation,
    cx: &App,
) -> AnyElement {
    let s = session.read(cx);
    let sid = &s.record.id;
    let cwd = &s.record.cwd;
    let expanded = s.expanded.contains(&ix);
    let label = match presentation {
        ChatPresentation::MergeInstructions => "Merge instructions",
        ChatPresentation::MergeReady => "Ready to Merge",
    };
    let session = session.clone();
    let body = merge_message_body(&text, presentation);
    v_flex()
        .w_full()
        .items_start()
        .gap_1()
        .child(
            crate::design::compact_button(SharedString::from(format!("merge-message-{sid}-{ix}")))
                .ghost()
                .xsmall()
                .icon(
                    Icon::new(if expanded {
                        IconName::ChevronDown
                    } else {
                        IconName::ChevronRight
                    })
                    .xsmall(),
                )
                .label(label)
                .toggled(expanded)
                .text_color(cx.theme().muted_foreground)
                .tooltip(if expanded {
                    "Collapse message"
                } else {
                    "Expand message"
                })
                .on_click(move |_, _, cx| {
                    session.update(cx, |s, cx| s.toggle_expanded(ix, cx));
                }),
        )
        .when(expanded, |row| {
            row.child(
                v_flex()
                    .w_full()
                    .pl_4()
                    .gap_1()
                    .text_sm()
                    .when(!body.is_empty(), |details| {
                        details.child(if presentation == ChatPresentation::MergeInstructions {
                            TextView::markdown(
                                SharedString::from(format!("merge-text-{sid}-{ix}")),
                                plain_text_markdown(body),
                            )
                            .selectable(true)
                            .into_any_element()
                        } else {
                            markdown(
                                SharedString::from(format!("merge-text-{sid}-{ix}")),
                                body.to_owned(),
                                cwd,
                            )
                            .into_any_element()
                        })
                    })
                    .child(
                        Clipboard::new(SharedString::from(format!("merge-copy-{sid}-{ix}")))
                            .tooltip("Copy message")
                            .value(text.clone()),
                    ),
            )
        })
        .into_any_element()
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
        Some(ChatItem::User {
            presentation: None, ..
        }) => crate::design::layout_px(32.),
        item if compact(item) && compact(items.get(ix - 1)) => px(4.4),
        _ => px(17.6),
    }
}

pub fn render_item(
    session: &Entity<Session>,
    ix: usize,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let s = session.read(cx);
    let Some(item) = s.record.items.get(ix).cloned() else {
        return div().into_any_element();
    };
    let expanded = s.expanded.contains(&ix);
    let busy = s.is_busy();
    let sid = s.record.id.clone();
    let harness = s.record.harness;
    let cwd = s.record.cwd.clone();
    let theme = cx.theme().clone();
    let brand = design::brand(cx);

    let toggle = {
        let session = session.clone();
        move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
            session.update(cx, |s, cx| s.toggle_expanded(ix, cx));
        }
    };

    match item {
        ChatItem::User {
            text,
            presentation: Some(ChatPresentation::MergeInstructions),
        } => merge_message(session, ix, text, ChatPresentation::MergeInstructions, cx),
        ChatItem::Assistant {
            text,
            presentation: Some(ChatPresentation::MergeReady),
        } => merge_message(session, ix, text, ChatPresentation::MergeReady, cx),
        ChatItem::User { text, .. } => {
            let group = SharedString::from(format!("user-{sid}-{ix}"));
            v_flex()
                .group(group.clone())
                .w_full()
                .items_end()
                .gap_1()
                .child(
                    div()
                        .max_w(relative(0.85))
                        .px_3()
                        .py_2()
                        .rounded(theme.radius_lg)
                        .bg(theme.muted)
                        .text_color(theme.foreground)
                        .text_sm()
                        .child(
                            TextView::markdown(
                                SharedString::from(format!("user-text-{sid}-{ix}")),
                                plain_text_markdown(&text),
                            )
                            .selectable(true),
                        ),
                )
                // Shown while the pointer is over the message.
                .child(
                    div()
                        .opacity(0.)
                        .group_hover(group, |s| s.opacity(1.))
                        .child(
                            Clipboard::new(SharedString::from(format!("user-copy-{sid}-{ix}")))
                                .tooltip("Copy message")
                                .value(text),
                        ),
                )
                .into_any_element()
        }

        ChatItem::Assistant { text, .. } => v_flex()
            .gap_2()
            .w_full()
            .text_sm()
            .child(markdown(
                SharedString::from(format!("md-{sid}-{ix}")),
                crate::plan_text::parse(&text, busy).display,
                &cwd,
            ))
            .when_some(ticket_plan_action(session, ix, cx), |row, action| {
                row.child(h_flex().child(action))
            })
            .into_any_element(),

        ChatItem::ImplementationRequest { text } => v_flex()
            .w_full()
            .gap_2()
            .child(
                h_flex().child(
                    crate::design::button(("implementation-request", ix))
                        .ghost()
                        .small()
                        .icon(if expanded {
                            IconName::ChevronDown
                        } else {
                            IconName::ChevronRight
                        })
                        .label("Implementation requested")
                        .on_click(toggle),
                ),
            )
            .when(expanded, |row| {
                row.child(
                    v_flex()
                        .w_full()
                        .p_3()
                        .gap_2()
                        .rounded(theme.radius)
                        .bg(theme.muted)
                        .text_sm()
                        .child(
                            TextView::markdown(
                                SharedString::from(format!("implementation-text-{sid}-{ix}")),
                                plain_text_markdown(&text),
                            )
                            .selectable(true),
                        )
                        .child(
                            h_flex().child(
                                Clipboard::new(SharedString::from(format!(
                                    "implementation-copy-{sid}-{ix}"
                                )))
                                .tooltip("Copy message")
                                .value(text),
                            ),
                        ),
                )
            })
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
            images,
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
                        .py_1()
                        .rounded(theme.radius)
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
                .when(!images.is_empty(), |d| {
                    d.child(h_flex().flex_wrap().gap_2().pl_2().children(
                        images.iter().enumerate().map(|(i, image)| {
                            thumbnail(format!("tool-image-{sid}-{ix}-{i}").into(), image, cx)
                        }),
                    ))
                })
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
                        .child(icon_tile(IconName::SquareTerminal, &brand))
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
                        .flex_wrap()
                        .child(
                            crate::design::button(("allow", ix))
                                .label("Allow")
                                .small()
                                .primary()
                                .on_click(respond(PermissionChoice::Allow)),
                        )
                        .when(can_always, |d| {
                            d.child(
                                crate::design::button(("always", ix))
                                    .label("Always allow")
                                    .small()
                                    .secondary()
                                    .on_click(respond(PermissionChoice::AllowAlways)),
                            )
                        })
                        .child(
                            crate::design::button(("deny", ix))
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
                .filter(|text| !text.trim().is_empty())
                .or_else(|| {
                    (s.plan_approval_item() == Some(ix))
                        .then_some(s.record.final_plan.as_deref())
                        .flatten()
                })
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
                        .child(icon_tile(IconName::Map, &brand))
                        .child(div().font_semibold().child(
                            if session.read(cx).record.ticket_stage.is_some() {
                                "Plan"
                            } else {
                                "Plan ready for review"
                            },
                        )),
                )
                .child(div().text_sm().child(markdown(
                    SharedString::from(format!("plan-{sid}-{ix}")),
                    crate::plan_text::parse(&plan, false).display,
                    &cwd,
                )))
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
                        .filter(|_| {
                            session.read(cx).record.ticket_stage
                                != Some(crate::kanban::Stage::Planning)
                        })
                        .collect();
                    h_flex()
                        .gap_2()
                        .flex_wrap()
                        .children(ticket_plan_action(session, ix, cx))
                        .children(modes.into_iter().enumerate().map(|(i, m)| {
                            crate::design::button(SharedString::from(format!("plan-{ix}-{}", m.id)))
                                .label(format!("Approve · {}", m.label))
                                .small()
                                .map(|b| if i == 0 { b.primary() } else { b.secondary() })
                                .on_click(respond(Some(m.id)))
                        }))
                        .child(
                            crate::design::button(("plan-no", ix))
                                .label("Keep planning")
                                .small()
                                .ghost()
                                .on_click(respond(None)),
                        )
                        .into_any_element()
                } else {
                    ticket_plan_action(session, ix, cx)
                        .map(|action| h_flex().child(action).into_any_element())
                        .unwrap_or_else(|| decided(&theme, decision))
                })
                .into_any_element()
        }

        ChatItem::Question { input, .. } => {
            let session = session.clone();
            let key = SharedString::from(format!("question-{sid}-{ix}"));
            window
                .use_keyed_state(key, cx, |window, cx| {
                    QuestionCard::new(session, ix, &input, window, cx)
                })
                .into_any_element()
        }

        ChatItem::Result {
            is_error,
            duration_ms,
            num_turns,
            input_tokens,
            output_tokens,
            ..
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

/// Ticket approval is routed through the workspace so board and chat share gates.
fn ticket_plan_action(session: &Entity<Session>, ix: usize, cx: &App) -> Option<AnyElement> {
    let s = session.read(cx);
    if s.record.approved_plan_item == Some(ix) {
        return Some(
            div()
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .child("Plan approved")
                .into_any_element(),
        );
    }
    if s.plan_approval_item() != Some(ix) {
        return None;
    }
    let ready = s.plan_ready();
    let session = session.clone();
    Some(
        crate::design::button(("approve-ticket-plan", ix))
            .primary()
            .small()
            .label("Approve plan")
            .disabled(!ready)
            .tooltip(if ready {
                "Move ticket to In Progress and start implementation"
            } else {
                "Finish planning and answer all pending questions before approving"
            })
            .on_click(move |_, _, cx| {
                session.update(cx, |s, cx| s.request_plan_approval(ix, cx));
            })
            .into_any_element(),
    )
}

/// A flat card: hairline border, orange while it waits for the user.
pub(crate) fn card(theme: &gpui_kit::component::Theme, pending: bool) -> Div {
    v_flex()
        .w_full()
        .gap_2()
        .p_3()
        .rounded(theme.radius_lg)
        .border_1()
        .border_color(if pending {
            Hsla::from(rgb(design::ACCENT)).opacity(0.55)
        } else {
            theme.border
        })
        .bg(theme.background)
        .text_color(theme.foreground)
}

/// A small icon on a soft orange tile, heading a card.
pub(crate) fn icon_tile(icon: IconName, brand: &design::Brand) -> Div {
    div()
        .size(px(24.))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(7.))
        .bg(brand.accent_soft)
        .child(Icon::new(icon).xsmall().text_color(brand.accent_text))
}

pub(crate) fn decided(theme: &gpui_kit::component::Theme, decision: Decision) -> AnyElement {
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

    #[test]
    fn merge_details_preserve_full_content_and_hide_only_terminal_marker() {
        let text = format!("{}\n<wisp_merge_ready/> \n", "Long response ".repeat(1000));
        assert_eq!(
            merge_message_body(&text, ChatPresentation::MergeInstructions),
            text
        );
        assert_eq!(
            merge_message_body(&text, ChatPresentation::MergeReady),
            "Long response ".repeat(1000).trim_end()
        );
        assert_eq!(
            merge_message_body("<wisp_merge_ready/>", ChatPresentation::MergeReady),
            ""
        );
        let quoted = "Mention <wisp_merge_ready/> in your explanation.";
        assert_eq!(
            merge_message_body(quoted, ChatPresentation::MergeReady),
            quoted
        );
    }

    #[gpui_kit::test]
    fn merge_disclosure_supports_keyboard_and_read_only_history(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let project = ProjectRecord::new("Test".into(), "/tmp".into());
        let mut record = SessionRecord::new(&project, SessionDefaults::default());
        record.ticket_stage = Some(crate::kanban::Stage::Done);
        record.items.push(ChatItem::Assistant {
            text: "Ready. <wisp_merge_ready/>".into(),
            presentation: Some(ChatPresentation::MergeReady),
        });
        let (session, cx) = cx.add_window_view(|_, cx| Session::new(record, cx));
        cx.update(|window, cx| {
            assert!(session.read(cx).read_only());
            assert!(session.read(cx).expanded.is_empty());
            window.draw(cx).clear(cx);
            window.focus_next(cx);
            window.draw(cx).clear(cx);
        });
        for (key, expanded) in [("enter", true), ("space", false)] {
            let keystroke = Keystroke::parse(key).unwrap();
            cx.simulate_event(KeyDownEvent {
                keystroke: keystroke.clone(),
                is_held: false,
                prefer_character_input: false,
            });
            cx.simulate_event(KeyUpEvent { keystroke });
            cx.update(|window, cx| {
                assert_eq!(session.read(cx).expanded.contains(&0), expanded);
                window.draw(cx).clear(cx);
            });
        }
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

    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "requires Vulkan; writes isolated screenshots under target/plan-ui-test"]
    fn plan_ui_preview() {
        use crate::{kanban::Stage, session::SessionEvent};
        use gpui_kit::{
            HeadlessAppContext,
            component::{Theme, ThemeMode},
            test::TestWindowExt as _,
        };
        use std::{
            sync::{
                Arc,
                atomic::{AtomicUsize, Ordering},
            },
            time::Duration,
        };

        let output = std::env::current_dir()
            .unwrap()
            .join("../../target/plan-ui-test");
        std::fs::create_dir_all(&output).unwrap();
        let temp = tempfile::tempdir().unwrap();
        let _data = crate::store::TestDataDir::new(temp.path().into());
        for (appearance, mode) in [("light", ThemeMode::Light), ("dark", ThemeMode::Dark)] {
            for approved in [false, true] {
                let mut cx = HeadlessAppContext::with_platform(
                    Arc::new(gpui_wgpu::CosmicTextSystem::new("DejaVu Sans")),
                    Arc::new(crate::assets::Assets),
                    gpui_kit::platform::current_headless_renderer,
                );
                cx.update(|cx| {
                    gpui_kit::init(cx);
                    design::init(cx);
                    Theme::change(mode, None, cx);
                });
                let mut session = None;
                let handle = cx.open_window(size(px(760.), px(560.)), |window, cx| {
                    let project = ProjectRecord::new("Test".into(), temp.path().into());
                    let mut record = SessionRecord::new(&project, SessionDefaults::default());
                    record.ticket_stage = Some(if approved { Stage::InProgress } else { Stage::Planning });
                    record.final_plan = Some("# Improve project search\n\n- Add keyboard navigation.\n- Keep the current selection visible.\n- Verify both appearances.".into());
                    record.items.push(ChatItem::Plan {
                        request_id: "preview".into(),
                        input: serde_json::json!({"plan":format!("<proposed_plan>\n<wisp_plan>\n{}\n</wisp_plan>\n</proposed_plan>", record.final_plan.as_ref().unwrap())}),
                        decision: if approved { Decision::Allowed } else { Decision::Pending },
                    });
                    if approved {
                        record.approved_plan_item = Some(0);
                        record.items.push(ChatItem::ImplementationRequest { text: format!("Implement the approved plan:\n{}", record.final_plan.as_ref().unwrap()) });
                    }
                    let view = cx.new(|cx| Session::new(record, cx));
                    session = Some(view.clone());
                    cx.new(|cx| gpui_kit::base::Root::new(view, window, cx))
                }).unwrap();
                let session = session.unwrap();
                let requests = Arc::new(AtomicUsize::new(0));
                let received = requests.clone();
                let _sub = cx.update(|cx| {
                    cx.subscribe(&session, move |_, event, _| {
                        if matches!(event, SessionEvent::ApprovePlan { item: 0 }) {
                            received.fetch_add(1, Ordering::SeqCst);
                        }
                    })
                });
                cx.run_until_parked();
                cx.advance_clock(Duration::from_millis(250));
                cx.update_window(handle.into(), |_, window, cx| window.render_frame(cx))
                    .unwrap();
                cx.capture_screenshot(handle.into())
                    .unwrap()
                    .save(output.join(format!("plan-{appearance}-{approved}.png")))
                    .unwrap();
                cx.update_window(handle.into(), |_, window, cx| {
                    if approved {
                        assert!(window.try_find(("approve-ticket-plan", 0usize)).is_none());
                    }
                    // A transcript-only fixture starts without the workspace composer focus.
                    window.focus_next(cx);
                    window.render_frame(cx);
                    window.press("tab", cx);
                    window.press("shift-tab", cx);
                    window.press("enter", cx);
                })
                .unwrap();
                cx.run_until_parked();
                if approved {
                    cx.update(|cx| assert!(session.read(cx).expanded.contains(&1)));
                    cx.update_window(handle.into(), |_, window, cx| window.render_frame(cx))
                        .unwrap();
                    cx.capture_screenshot(handle.into())
                        .unwrap()
                        .save(output.join(format!("message-expanded-{appearance}.png")))
                        .unwrap();
                    cx.update_window(handle.into(), |_, window, cx| {
                        let sid = session.read(cx).id().to_string();
                        window.click(
                            SharedString::from(format!("implementation-copy-{sid}-1")),
                            cx,
                        );
                        let expected = match &session.read(cx).record.items[1] {
                            ChatItem::ImplementationRequest { text } => text.clone(),
                            _ => unreachable!(),
                        };
                        assert_eq!(
                            cx.read_from_clipboard().unwrap().text().as_deref(),
                            Some(expected.as_str())
                        );
                        window.click(("implementation-request", 1usize), cx);
                    })
                    .unwrap();
                    cx.update(|cx| assert!(!session.read(cx).expanded.contains(&1)));
                } else {
                    assert_eq!(requests.load(Ordering::SeqCst), 1);
                    cx.update_window(handle.into(), |_, window, cx| {
                        window.click(("approve-ticket-plan", 0usize), cx);
                    })
                    .unwrap();
                    cx.run_until_parked();
                    assert_eq!(requests.load(Ordering::SeqCst), 2);
                }
            }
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
                                presentation: None,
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

#[cfg(all(test, target_os = "linux"))]
mod merge_preview {
    use super::*;
    use crate::store::{ProjectRecord, SessionDefaults, SessionRecord, TestDataDir};
    use gpui_kit::{
        HeadlessAppContext,
        component::{Theme, ThemeMode},
        test::TestWindowExt as _,
    };
    use std::{sync::Arc, time::Duration};

    #[::core::prelude::v1::test]
    #[ignore = "requires Vulkan; writes screenshots under target/merge-ui-test"]
    fn merge_message_ui_preview() {
        let output = std::env::current_dir()
            .unwrap()
            .join("../../target/merge-ui-test");
        std::fs::create_dir_all(&output).unwrap();
        let temp = tempfile::tempdir().unwrap();
        let _data = TestDataDir::new(temp.path().join("data"));
        for width in [860., 420.] {
            for (appearance, mode) in [("light", ThemeMode::Light), ("dark", ThemeMode::Dark)] {
                let mut cx = HeadlessAppContext::with_platform(
                    Arc::new(gpui_wgpu::CosmicTextSystem::new("DejaVu Sans")),
                    Arc::new(crate::assets::Assets),
                    gpui_kit::platform::current_headless_renderer,
                );
                cx.update(|cx| {
                    gpui_kit::init(cx);
                    design::init(cx);
                    Theme::change(mode, None, cx);
                });
                let project = ProjectRecord::new("Preview".into(), temp.path().into());
                let mut record = SessionRecord::new(&project, SessionDefaults::default());
                record.ticket_stage = Some(crate::kanban::Stage::Done);
                record.items = vec![
                    ChatItem::User { text: "Please merge this ticket.".into(), presentation: None },
                    ChatItem::User { text: format!("Merge this ticket using this chat. The target is branch main on remote origin.\n\n{}", crate::kanban::MERGE_INSTRUCTIONS), presentation: Some(ChatPresentation::MergeInstructions) },
                    ChatItem::Assistant { text: "Committed the changes and merged **main** into the worktree.\n\n- Conflicts resolved.\n- Relevant checks passed.\n- Worktree is clean.\n\n<wisp_merge_ready/>".into(), presentation: Some(ChatPresentation::MergeReady) },
                ];
                let mut session = None;
                let handle = cx
                    .open_window(size(px(width), px(900.)), |window, cx| {
                        let view = cx.new(|cx| Session::new(record, cx));
                        session = Some(view.clone());
                        cx.new(|cx| gpui_kit::base::Root::new(view, window, cx))
                    })
                    .unwrap();
                for expanded in [false, true] {
                    if expanded {
                        cx.update(|cx| {
                            session.as_ref().unwrap().update(cx, |s, cx| {
                                s.toggle_expanded(1, cx);
                                s.toggle_expanded(2, cx);
                            })
                        });
                    }
                    cx.run_until_parked();
                    cx.advance_clock(Duration::from_secs(1));
                    cx.run_until_parked();
                    cx.update_window(handle.into(), |_, window, cx| window.render_frame(cx))
                        .unwrap();
                    cx.run_until_parked();
                    cx.capture_screenshot(handle.into())
                        .unwrap()
                        .save(output.join(format!("merge-{appearance}-{width}-{expanded}.png")))
                        .unwrap();
                }
            }
        }
    }
}
