use super::*;

/// The Markdown a plan card shows for row `ix`.
pub(super) fn plan_markdown(s: &Session, ix: usize, input: &Value) -> String {
    crate::plan_text::parse(s.plan_card_text(ix, input), false).display
}

pub(super) fn render(
    session: &Entity<Session>,
    ix: usize,
    input: Value,
    decision: Decision,
    cx: &mut App,
) -> AnyElement {
    let s = session.read(cx);
    let sid = s.record.id.clone();
    let theme = cx.theme().clone();
    let brand = design::brand(cx);
    let harness = s.record.setup.harness;
    let cwd = s.record.cwd.clone();
    let pending = decision == Decision::Pending;
    let plan = plan_markdown(s, ix, &input);
    let keys = s.shows_keys(ix);
    let respond = |mode: String| {
        let session = session.clone();
        move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
            session.update(cx, |s, cx| s.respond_plan(ix, Some(mode.clone()), cx));
        }
    };
    card(&theme, pending, cx)
        .child(
            h_flex()
                .gap_2()
                .child(icon_tile(IconName::Map, &brand))
                .child(
                    div()
                        .font_semibold()
                        .child(if session.read(cx).record.ticket.is_some() {
                            "Plan"
                        } else {
                            "Plan ready for review"
                        }),
                ),
        )
        .child(div().text_sm().child(conversation_markdown(
            SharedString::from(format!("plan-{sid}-{ix}")),
            plan,
            &cwd,
            &s.markdown_extensions,
        )))
        .child(if let Some(field) = refuse::render(session, ix, cx) {
            field
        } else if pending {
            // Most autonomous first; the plan mode itself is what
            // "Keep planning" stays in.
            let plan_mode = harnesses::get(harness).plan_mode();
            let modes: Vec<_> = harnesses::modes_for(harness, &session.read(cx).unsupported_modes)
                .into_iter()
                .rev()
                .filter(|m| Some(&m.id) != plan_mode.as_ref())
                .filter(|_| {
                    session.read(cx).record.ticket != Some(crate::session::TicketPhase::Planning)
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
                        .on_click(respond(m.id))
                }))
                .child(
                    crate::design::button(("plan-no", ix))
                        .label("Keep planning")
                        .small()
                        .ghost()
                        .when(keys, |b| b.child(design::key_hint("Esc", KeyOn::Plain, cx)))
                        .on_click(refuse::start(session, ix)),
                )
                .into_any_element()
        } else {
            ticket_plan_action(session, ix, cx)
                .map(|action| h_flex().child(action).into_any_element())
                .unwrap_or_else(|| {
                    decided(
                        &theme,
                        decision,
                        crate::chat::remote_mark(session.read(cx), ix),
                    )
                })
        })
        .into_any_element()
}
