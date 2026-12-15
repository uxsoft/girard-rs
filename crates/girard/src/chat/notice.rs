//! A notice in the conversation: an error, warning or note, with what the
//! user can do about it.

use super::*;

/// A small button on notice `ix` that acts on its session.
fn notice_button(
    session: &Entity<Session>,
    id: &'static str,
    ix: usize,
    label: &'static str,
    tooltip: &'static str,
    act: impl Fn(&mut Session, &mut Context<Session>) + 'static,
) -> gpui_kit::component::button::Button {
    let session = session.clone();
    crate::design::compact_button((id, ix))
        .label(label)
        .xsmall()
        .tooltip(tooltip)
        .on_click(move |_, _, cx| session.update(cx, |s, cx| act(s, cx)))
}

pub(super) fn render(
    session: &Entity<Session>,
    ix: usize,
    kind: NoticeKind,
    text: String,
    action: Option<NoticeAction>,
    cx: &mut App,
) -> AnyElement {
    let sid = session.read(cx).record.id.clone();
    let theme = cx.theme().clone();
    let color = match kind {
        NoticeKind::Error => theme.danger,
        NoticeKind::Warning => theme.warning,
        NoticeKind::Info => theme.info,
    };
    let actions: Vec<_> = match action {
        None if session.read(cx).retries_at(ix) => {
            let retry = |_: &mut Session, cx: &mut Context<Session>| {
                cx.emit(crate::session::SessionEvent::RetryTurn)
            };
            vec![
                notice_button(
                    session,
                    "notice-retry",
                    ix,
                    "Retry",
                    "Send the message again",
                    retry,
                )
                .icon(Icon::new(gpui_kit::assets::IconName::RotateCw))
                .primary(),
            ]
        }
        None => Vec::new(),
        Some(NoticeAction::McpSignIn { server }) => vec![
            notice_button(
                session,
                "notice-sign-in",
                ix,
                "Sign in",
                "Sign in to this MCP server in your browser",
                move |s, cx| s.request_mcp_sign_in(server.clone(), cx),
            )
            .primary(),
        ],
        Some(NoticeAction::ProviderSignIn { provider }) => vec![
            notice_button(
                session,
                "notice-provider-sign-in",
                ix,
                "Sign in",
                "Sign in again in your browser, then send the message again",
                move |s, cx| s.request_provider_sign_in(provider.clone(), cx),
            )
            .primary()
            .disabled(session.read(cx).read_only()),
        ],
        Some(NoticeAction::Oversized { compact, clear }) => {
            let disabled = !session.read(cx).can_recover();
            let mut buttons = Vec::new();
            if compact {
                buttons.push(
                    notice_button(
                        session,
                        "notice-compact",
                        ix,
                        "Compact & continue",
                        "Summarise the conversation without its images, then carry on",
                        |s, cx| s.compact_and_continue(cx),
                    )
                    .primary()
                    .disabled(disabled),
                );
            }
            if clear {
                buttons.push(
                    notice_button(
                        session,
                        "notice-clear",
                        ix,
                        "Start new conversation",
                        "Clear the conversation; the transcript stays here",
                        |s, cx| s.start_new_conversation(cx),
                    )
                    .disabled(disabled),
                );
            }
            buttons
        }
    };
    h_flex()
        .w_full()
        .gap_2()
        .items_center()
        .px_3()
        .py_2()
        .rounded(theme.radius)
        .border_1()
        .border_color(color.opacity(0.5))
        .bg(color.opacity(0.08))
        .text_xs()
        .text_color(theme.foreground)
        .child(div().flex_1().min_w_0().child(SelectableText::new(
            SharedString::from(format!("notice-{sid}-{ix}")),
            clip(text.trim(), MAX_BLOCK_CHARS),
        )))
        .children(actions)
        .into_any_element()
}
