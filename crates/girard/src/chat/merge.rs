use super::*;

/// Only hide the terminal protocol marker, never the response's prose.
pub(super) fn merge_message_body(text: &str, presentation: ChatPresentation) -> &str {
    if presentation == ChatPresentation::MergeReady {
        crate::kanban::strip_merge_ready(text)
            .unwrap_or(text)
            .trim_end()
    } else {
        text
    }
}

pub(super) fn merge_message(
    session: &Entity<Session>,
    ix: usize,
    text: String,
    presentation: ChatPresentation,
    cx: &App,
) -> AnyElement {
    let s = session.read(cx);
    let sid = &s.record.id;
    let cwd = &s.record.cwd;
    let extensions = s.markdown_extensions.clone();
    let expanded = s.expanded.contains(&ix);
    let label = match presentation {
        ChatPresentation::MergeInstructions => "Merge instructions",
        ChatPresentation::MergeReady => "Ready to Merge",
        ChatPresentation::SessionMessage { .. } => "Message",
        ChatPresentation::WakeupCall => "Wake-up call",
        ChatPresentation::AutomationRun { .. } => "Scheduled run",
        ChatPresentation::RemoteDevice { .. } => "Message",
        ChatPresentation::ReviewFindings => "Code review findings",
        ChatPresentation::ProjectIdea => "Project idea",
    };
    let session = session.clone();
    let instructions = matches!(
        presentation,
        ChatPresentation::MergeInstructions
            | ChatPresentation::ReviewFindings
            | ChatPresentation::ProjectIdea
    );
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
                        details.child(if instructions {
                            TextView::markdown(
                                SharedString::from(format!("merge-text-{sid}-{ix}")),
                                plain_text_markdown(body),
                            )
                            .selectable(true)
                            .into_any_element()
                        } else {
                            conversation_markdown(
                                SharedString::from(format!("merge-text-{sid}-{ix}")),
                                body.to_owned(),
                                cwd,
                                &extensions,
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
