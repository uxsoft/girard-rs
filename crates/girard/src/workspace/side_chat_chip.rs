//! A minimised side chat: a small pill in the main pane's bottom right that
//! shows how the chat is getting on and brings it back when clicked.
//!
//! Each chip is a view of its own that follows its chat, so a streaming
//! answer redraws the chip and not the workspace.

use super::*;
use crate::design::SpinTicker;
use crate::side_chat::{Scope, SideChat, Status};
use gpui_kit::component::tooltip::Tooltip;

/// The widest a chip's label gets.
const LABEL_WIDTH: f32 = 180.;

pub(crate) struct SideChatChip {
    chat: Entity<SideChat>,
    workspace: WeakEntity<Workspace>,
    ticker: SpinTicker,
    _observe: Subscription,
}

impl SideChatChip {
    pub(super) fn new(
        chat: Entity<SideChat>,
        workspace: WeakEntity<Workspace>,
        cx: &mut Context<Self>,
    ) -> Self {
        let observe = cx.observe(&chat, |_, _, cx| cx.notify());
        Self {
            chat,
            workspace,
            ticker: SpinTicker::default(),
            _observe: observe,
        }
    }

    /// Runs `f` on the workspace once nothing is being updated, as the
    /// sheet's calls do: the workspace may read this chip.
    fn with_workspace(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
        f: impl FnOnce(&mut Workspace, &mut Window, &mut Context<Workspace>) + 'static,
    ) {
        let workspace = self.workspace.clone();
        window.defer(cx, move |window, cx| {
            workspace.update(cx, |w, cx| f(w, window, cx)).ok();
        });
    }
}

impl Render for SideChatChip {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let brand = design::brand(cx);
        let chat = self.chat.read(cx);
        let id = chat.id;
        let busy = chat.busy();
        let dot = |color: Hsla| {
            div()
                .flex_shrink_0()
                .size(px(7.))
                .rounded_full()
                .bg(color)
                .into_any_element()
        };
        let status = if busy {
            design::stepped_spinner(brand.accent).into_any_element()
        } else if matches!(chat.status, Status::Failed(_)) {
            dot(theme.danger)
        } else if chat.unseen() {
            dot(brand.accent)
        } else {
            let icon = match chat.scope {
                Scope::Session { .. } => Lucide::MessageSquareQuote,
                Scope::Free => Lucide::MessageSquare,
            };
            Icon::new(icon)
                .xsmall()
                .text_color(theme.muted_foreground)
                .into_any_element()
        };
        let tooltip = match (&chat.scope, busy) {
            (_, true) => "Answering… · click to open",
            (_, false) if chat.unseen() => "New answer · click to open",
            _ => "Open this chat",
        };
        let label = chat.label();
        self.ticker.spin(busy, cx);
        let chip = h_flex()
            .id(ElementId::Name(format!("side-chat-chip-{id}").into()))
            .flex_shrink_0()
            .h(px(super::side_chats::CHIP_HEIGHT))
            .gap_1p5()
            .pl_2p5()
            .pr_1()
            .rounded_full()
            .border_1()
            .border_color(theme.border)
            .bg(theme.popover)
            .shadow_sm()
            .text_xs()
            .cursor_pointer()
            .hover(|s| s.bg(theme.muted))
            .tooltip(move |window, cx| Tooltip::new(tooltip).build(window, cx))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, _, window, cx| {
                this.with_workspace(window, cx, move |w, window, cx| {
                    w.show_side_chat(id, window, cx)
                });
            }))
            .child(status)
            .child(
                div()
                    .min_w_0()
                    .max_w(px(LABEL_WIDTH))
                    .truncate()
                    .child(label),
            )
            .child(
                design::compact_button(ElementId::Name(
                    format!("side-chat-chip-close-{id}").into(),
                ))
                .icon(Lucide::X)
                .ghost()
                .xsmall()
                .tooltip("Discard this chat")
                .on_click(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.with_workspace(window, cx, move |w, window, cx| {
                        w.discard_side_chat(id, window, cx)
                    });
                })),
            );
        #[cfg(test)]
        let chip = chip.test_support();
        chip
    }
}
