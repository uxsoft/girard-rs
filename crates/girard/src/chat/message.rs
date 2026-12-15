//! The conversation's messages: the user's, the agent's replies and
//! thinking, and a request to implement a plan.

use super::*;

/// A copy button that shows while the pointer is over `group`.
fn hover_copy(group: SharedString, clipboard: Clipboard) -> Div {
    div()
        .opacity(0.)
        .group_hover(group, |s| s.opacity(1.))
        .child(clipboard)
}

/// A message from the user, or one another session, a wake-up call, an
/// automation or a paired device sent.
pub(super) fn user(
    session: &Entity<Session>,
    ix: usize,
    text: String,
    presentation: Option<ChatPresentation>,
    attachments: Vec<SavedAttachment>,
    cx: &mut App,
) -> AnyElement {
    let sid = session.read(cx).record.id.clone();
    let theme = cx.theme().clone();
    let group = SharedString::from(format!("user-{sid}-{ix}"));
    // A message from a paired device says so under it, as the
    // user's own message.
    let device = match &presentation {
        Some(ChatPresentation::RemoteDevice { device }) => Some(device.clone()),
        _ => None,
    };
    let from = match presentation {
        Some(ChatPresentation::SessionMessage { from }) => Some((
            gpui_kit::assets::IconName::Inbox,
            format!("Message from {from}"),
        )),
        Some(ChatPresentation::WakeupCall) => Some((
            gpui_kit::assets::IconName::AlarmClock,
            "Wake-up call".to_string(),
        )),
        Some(ChatPresentation::AutomationRun { name }) => Some((
            gpui_kit::assets::IconName::CalendarClock,
            format!("Scheduled run · {name}"),
        )),
        _ => None,
    };
    let body = if from.is_some() || device.is_some() {
        crate::local_server::message_body(&text)
    } else {
        &text
    };
    let body_view = (!body.trim().is_empty())
        .then(|| part_view(session, ix, TextPart::Body, cx))
        .flatten();
    v_flex()
        .group(group.clone())
        .w_full()
        .items_end()
        .gap_1()
        .when_some(from, |row, (icon, label)| {
            row.child(
                h_flex()
                    .gap_1()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(Icon::new(icon).xsmall())
                    .child(label),
            )
        })
        .when_some(body_view, |row, view| {
            row.child(
                div()
                    .max_w(relative(0.85))
                    .px_3()
                    .py_2()
                    .rounded(theme.radius_lg)
                    .bg(theme.muted)
                    .text_color(theme.foreground)
                    .text_sm()
                    .child(crate::markdown::plain_view(TextView::new(&view))),
            )
        })
        .when(!attachments.is_empty(), |row| {
            row.child(
                h_flex()
                    .max_w(relative(0.85))
                    .flex_wrap()
                    .justify_end()
                    .gap_2()
                    .children(attachments.iter().enumerate().map(|(n, attachment)| {
                        let id = SharedString::from(format!("user-attachment-{sid}-{ix}-{n}"));
                        let card = attachment_card(id.into(), attachment, true);
                        if matches!(attachment, SavedAttachment::Image(_)) {
                            let session = session.clone();
                            card.on_click(move |_, window, cx| {
                                let key = ImageKey::Item { row: ix, n };
                                open_image(&session, key, window, cx);
                            })
                        } else {
                            card
                        }
                    })),
            )
        })
        .when_some(device, |row, device| {
            row.child(
                h_flex()
                    .id(SharedString::from(format!("user-from-{sid}-{ix}")))
                    .gap_1()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(Icon::new(gpui_kit::assets::IconName::Smartphone).xsmall())
                    .child(format!("From {device}")),
            )
        })
        // Shown while the pointer is over the message.
        .child(hover_copy(
            group,
            Clipboard::new(SharedString::from(format!("user-copy-{sid}-{ix}")))
                .tooltip("Copy message")
                .value(text),
        ))
        .into_any_element()
}

/// The agent's reply, with Copy while the pointer is over it.
pub(super) fn assistant(session: &Entity<Session>, ix: usize, cx: &mut App) -> AnyElement {
    let sid = session.read(cx).record.id.clone();
    let cwd = session.read(cx).record.cwd.clone();
    let group = SharedString::from(format!("assistant-{sid}-{ix}"));
    // Read when copied: rows draw every frame and `row_copy` leaves
    // the text out.
    let reply =
        move |session: &Entity<Session>, cx: &App| match session.read(cx).record.items.get(ix) {
            Some(ChatItem::Assistant { text, .. }) => text.clone(),
            _ => String::new(),
        };
    // Prepared once for the row: the view and whether it has text.
    let markdown = session.update(cx, |s, _| s.part_markdown(ix, TextPart::Body));
    // A reply that only proposed the plan a plan card shows is empty.
    let has_text = markdown
        .as_ref()
        .is_some_and(|markdown| !markdown.trim().is_empty());
    let body = markdown.map(|markdown| {
        session.update(cx, |s, cx| s.text_view((ix, TextPart::Body), &markdown, cx))
    });
    let action = ticket_plan_action(session, ix, cx);
    if !has_text && action.is_none() {
        return div().into_any_element();
    }
    v_flex()
        .group(group.clone())
        .gap_2()
        .w_full()
        .text_sm()
        .children(
            body.map(|view| markdown_view(&view, &cwd, &session.read(cx).markdown_extensions)),
        )
        .when_some(action, |row, action| row.child(h_flex().child(action)))
        // Shown while the pointer is over the reply, as for the user's messages.
        .when(has_text, |row| {
            let session = session.clone();
            row.child(hover_copy(
                group,
                Clipboard::new(SharedString::from(format!("assistant-copy-{sid}-{ix}")))
                    .tooltip("Copy reply")
                    .value_fn(move |_, cx| reply(&session, cx).into()),
            ))
        })
        .into_any_element()
}

/// A request to implement the plan, folded to its heading.
pub(super) fn implementation_request(
    session: &Entity<Session>,
    ix: usize,
    text: String,
    expanded: bool,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let sid = session.read(cx).record.id.clone();
    let theme = cx.theme().clone();
    let toggle = toggle(session, ix);
    let body = crate::motion::reveal(
        ("implementation-body", ix),
        expanded,
        window,
        cx,
        |_, cx| {
            // Nothing to show without text, as before it unfolded.
            let Some(body) = part_view(session, ix, TextPart::Body, cx) else {
                return Empty.into_any_element();
            };
            v_flex()
                .w_full()
                .p_3()
                .gap_2()
                .rounded(theme.radius)
                .bg(theme.muted)
                .text_sm()
                .child(crate::markdown::plain_view(TextView::new(&body)))
                .child(
                    h_flex().child(
                        Clipboard::new(SharedString::from(format!(
                            "implementation-copy-{sid}-{ix}"
                        )))
                        .tooltip("Copy message")
                        .value(text),
                    ),
                )
                .into_any_element()
        },
    );
    v_flex()
        .w_full()
        .gap_2()
        .child(
            h_flex().child(
                crate::design::button(("implementation-request", ix))
                    .ghost()
                    .small()
                    .icon(crate::motion::chevron(
                        ("implementation-request", ix),
                        expanded,
                        window,
                        cx,
                    ))
                    .label("Implementation requested")
                    .on_click(toggle),
            ),
        )
        .children(body)
        .into_any_element()
}

/// The agent's thinking: a line that unfolds into the whole text.
pub(super) fn thinking(
    session: &Entity<Session>,
    ix: usize,
    text: String,
    expanded: bool,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let theme = cx.theme().clone();
    let toggle = toggle(session, ix);
    let body = crate::motion::reveal(("think-body", ix), expanded, window, cx, |_, cx| {
        let Some(body) = part_view(session, ix, TextPart::Body, cx) else {
            return Empty.into_any_element();
        };
        div()
            .pl_4()
            .text_xs()
            .italic()
            .text_color(theme.muted_foreground)
            .child(crate::markdown::plain_view(TextView::new(&body)))
            .into_any_element()
    });
    // The one-line preview comes back once the body has folded away,
    // so the text never shows twice.
    let folded = body.is_none();
    v_flex()
        .w_full()
        .gap_1()
        .child(
            h_flex()
                .id(("think", ix))
                .gap_1()
                .cursor_pointer()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(crate::motion::chevron(("think", ix), expanded, window, cx).xsmall())
                .child("Thinking")
                // `row_copy` keeps only this line.
                .when(folded, |d| d.child(div().italic().child(text)))
                .on_click(toggle),
        )
        .children(body)
        .into_any_element()
}
