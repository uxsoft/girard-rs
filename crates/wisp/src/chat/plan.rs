use super::*;

/// The Markdown a plan card shows for row `ix`.
pub(super) fn plan_markdown(s: &Session, ix: usize, input: &Value) -> String {
    let plan = input
        .get("plan")
        .and_then(Value::as_str)
        .filter(|text| !text.trim().is_empty())
        .or_else(|| {
            (s.plan_approval_item() == Some(ix))
                .then_some(s.record.final_plan.as_deref())
                .flatten()
        })
        .unwrap_or("");
    crate::plan_text::parse(plan, false).display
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
