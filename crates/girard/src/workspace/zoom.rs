//! Zooming the interface from the keyboard: what has to be measured again,
//! and the pill that says how large it is now.

use std::time::Duration;

use gpui_kit::assets::IconName as Lucide;
use gpui_kit::component::kbd::Kbd;

use super::*;
use crate::design::{KeyOn, ZoomStep, key_hint, px};

/// How long the pill stays after the last zoom.
const PILL_STAYS: Duration = Duration::from_millis(1500);

/// The pill while it shows.
pub(super) struct ZoomPill {
    /// Whether the pointer is on it, which keeps it.
    hovered: bool,
    /// Takes it away.
    _hide: Task<()>,
}

impl Workspace {
    /// Zooms the interface by one `step` and shows its size for a moment.
    pub(crate) fn zoom(&mut self, step: ZoomStep, window: &mut Window, cx: &mut Context<Self>) {
        design::zoom_by(step, window, cx);
        let hovered = self.zoom_pill.as_ref().is_some_and(|pill| pill.hovered);
        self.show_zoom_pill(hovered, cx);
    }

    /// Shows the pill for as long as it is `hovered`, or for a moment.
    fn show_zoom_pill(&mut self, hovered: bool, cx: &mut Context<Self>) {
        let hide = if hovered {
            Task::ready(())
        } else {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(PILL_STAYS).await;
                this.update(cx, |this, cx| {
                    this.zoom_pill = None;
                    cx.notify();
                })
                .ok();
            })
        };
        self.zoom_pill = Some(ZoomPill {
            hovered,
            _hide: hide,
        });
        cx.notify();
    }

    /// Forgets the heights of what lists keep off screen, which zooming
    /// changed.
    pub(super) fn remeasure(&mut self, cx: &mut Context<Self>) {
        for session in &self.sessions {
            let scroller = session.read(cx).scroller.clone();
            scroller.update(cx, |scroller, cx| scroller.remeasure(cx));
        }
        if let Some(view) = &self.remote_view {
            view.update(cx, |view, cx| view.remeasure(cx));
        }
        for board in self.workflow.board_views.values() {
            board.read(cx).remeasure();
        }
        cx.notify();
    }

    /// The interface's size with buttons to change it, shown for a moment
    /// after it changed and for as long as the pointer is on it.
    pub(super) fn zoom_pill(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        self.zoom_pill.as_ref()?;
        let theme = cx.theme();
        let percent = design::zoom(cx).percent();
        let os = cx.platform_info().os;
        let reset = Kbd::format(&crate::keystroke(crate::RESET_ZOOM_KEY, os).unwrap());
        let step = |id: &'static str, icon, label: &'static str, step, at_end: bool| {
            design::button(id)
                .icon(icon)
                .small()
                .ghost()
                .disabled(at_end)
                .tooltip(label)
                .accessibility_label(label)
                .on_click(cx.listener(move |this, _, window, cx| this.zoom(step, window, cx)))
        };
        let pill = h_flex()
            .id("zoom-pill")
            .occlude()
            .h(px(40.))
            .px(px(5.))
            .gap_1()
            .rounded(theme.radius_lg)
            .border_1()
            .border_color(theme.border)
            .bg(theme.background)
            .shadow_md()
            .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                this.show_zoom_pill(*hovered, cx);
            }))
            .child(step(
                "zoom-pill-out",
                Lucide::Minus,
                "Smaller",
                ZoomStep::Out,
                percent <= design::MIN_ZOOM,
            ))
            .child(
                div()
                    .w(px(52.))
                    .text_center()
                    .text_sm()
                    .font_semibold()
                    .child(format!("{percent}%")),
            )
            .child(step(
                "zoom-pill-in",
                Lucide::Plus,
                "Larger",
                ZoomStep::In,
                percent >= design::MAX_ZOOM,
            ))
            .child(div().w(px(1.)).h(px(18.)).bg(theme.border))
            .child(
                design::button("zoom-pill-reset")
                    .small()
                    .ghost()
                    .child(
                        h_flex()
                            .gap_2()
                            .child("Reset")
                            .child(key_hint(reset, KeyOn::Plain, cx)),
                    )
                    .on_click(
                        cx.listener(|this, _, window, cx| this.zoom(ZoomStep::Reset, window, cx)),
                    ),
            );
        Some(
            div()
                .absolute()
                .top(px(96.))
                .left_0()
                .w_full()
                .flex()
                .justify_center()
                .child(pill)
                .into_any_element(),
        )
    }
}
