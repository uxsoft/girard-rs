//! The field that takes the place of a card's choices to turn it down with a
//! reason.

use super::*;
use crate::design::px;
use gpui_kit::component::input::Input;

/// Deny and Keep planning: opens the field.
pub(super) fn start(
    session: &Entity<Session>,
    ix: usize,
) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
    let session = session.clone();
    move |_, window, cx| session.update(cx, |s, cx| s.start_refusal(ix, window, cx))
}

/// The field on card `ix`, while it asks for a reason.
pub(super) fn render(session: &Entity<Session>, ix: usize, cx: &mut App) -> Option<AnyElement> {
    let s = session.read(cx);
    let input = s.refusal_input(ix)?.clone();
    let plan = matches!(s.record.items.get(ix), Some(ChatItem::Plan { .. }));
    let agent = agent_name(s.record.setup.harness);
    let (label, hint) = match plan {
        true => (
            format!("Tell {agent}"),
            "Leave it empty to just keep planning.",
        ),
        false => (
            format!("Deny and tell {agent}"),
            "Leave it empty to just deny.",
        ),
    };
    let on = |act: fn(&mut Session, &mut Context<Session>)| {
        let session = session.clone();
        move |_: &ClickEvent, _: &mut Window, cx: &mut App| session.update(cx, act)
    };
    let escaped = session.clone();
    Some(
        v_flex()
            .w_full()
            .gap_1p5()
            .on_key_down(move |event, _, cx| {
                if event.keystroke.key == "escape" && !event.is_held {
                    cx.stop_propagation();
                    escaped.update(cx, |s, cx| s.escape_refusal(cx));
                }
            })
            .child(
                // In a narrow pane the buttons go below, so the reason stays
                // readable while it is typed.
                h_flex()
                    .flex_wrap()
                    .gap_1p5()
                    .child(
                        div()
                            .flex_grow(1.)
                            .flex_basis(px(200.))
                            .min_w_0()
                            .child(Input::new(&input).h(px(design::CONTROL))),
                    )
                    .child(
                        h_flex()
                            .flex_none()
                            .ml_auto()
                            .gap_1p5()
                            .child(
                                design::button(("refuse", ix))
                                    .label(label)
                                    .primary()
                                    .child(design::key_hint("↵", KeyOn::Accent, cx))
                                    .on_click(on(Session::refuse)),
                            )
                            .child(
                                design::button(("refuse-back", ix))
                                    .icon(IconName::Close)
                                    .ghost()
                                    .accessibility_label("Back to the choices")
                                    .tooltip("Back to the choices")
                                    .on_click(on(Session::cancel_refusal)),
                            ),
                    ),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(hint),
            )
            .into_any_element(),
    )
}

/// What to call the agent in a sentence.
fn agent_name(harness: agent_core::HarnessKind) -> &'static str {
    match harness {
        agent_core::HarnessKind::ClaudeCode => "Claude",
        agent_core::HarnessKind::CopilotCli => "Copilot",
        other => other.label(),
    }
}
