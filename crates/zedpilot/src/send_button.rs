//! The composer's round send / stop button.

use std::rc::Rc;
use std::time::Duration;

use gpui_kit::component::{
    ActiveTheme as _, IconName,
    button::{Button, ButtonCustomVariant, ButtonVariants as _},
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::design;

/// Side of the (square) button.
const BUTTON: f32 = 28.;
/// How far the ring ripples out while busy; the element always takes this
/// much room so swapping send for stop doesn't shift the toolbar.
const RING: f32 = 36.;

type Handler = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

/// Sends the message, or, while the agent is working, stops it (or queues
/// the message once one is written). A ring ripples out of the button for as
/// long as it's busy.
#[derive(IntoElement)]
pub struct SendButton {
    id: ElementId,
    busy: bool,
    queue: bool,
    on_send: Option<Handler>,
    on_stop: Option<Handler>,
}

impl SendButton {
    pub fn new(id: impl Into<ElementId>, busy: bool) -> Self {
        Self {
            id: id.into(),
            busy,
            queue: false,
            on_send: None,
            on_stop: None,
        }
    }

    /// While busy, offer to queue the message instead of stopping.
    pub fn queue(mut self, queue: bool) -> Self {
        self.queue = queue;
        self
    }

    pub fn on_send(mut self, f: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Self {
        self.on_send = Some(Rc::new(f));
        self
    }

    pub fn on_stop(mut self, f: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Self {
        self.on_stop = Some(Rc::new(f));
        self
    }
}

impl RenderOnce for SendButton {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let brand = design::brand(cx);
        let radius = theme.radius;
        let stop = self.busy && !self.queue;
        // Flat: send is the solid brand orange, stop a quiet gray fill.
        let variant = if stop {
            ButtonCustomVariant::new(cx)
                .color(theme.secondary)
                .foreground(theme.secondary_foreground)
                .hover(theme.secondary_hover)
                .active(theme.secondary_active)
        } else {
            let darker = |amount: f32| Hsla {
                l: (brand.accent.l - amount).clamp(0., 1.),
                ..brand.accent
            };
            ButtonCustomVariant::new(cx)
                .color(brand.accent)
                .foreground(brand.on_accent)
                .hover(darker(0.04))
                .active(darker(0.08))
        };
        let handler = if stop { self.on_stop } else { self.on_send };
        let button = Button::new(self.id.clone())
            .size(px(BUTTON))
            .rounded(radius)
            .custom(variant)
            .map(|b| {
                if stop {
                    b.icon(IconName::Square).tooltip("Stop")
                } else if self.busy {
                    b.icon(IconName::ArrowUp).tooltip("Queue")
                } else {
                    b.icon(IconName::ArrowUp).tooltip("Send")
                }
            })
            .when_some(handler, |b, f| b.on_click(move |e, w, cx| f(e, w, cx)));

        div()
            .relative()
            .flex_shrink_0()
            .size(px(RING))
            .flex()
            .items_center()
            .justify_center()
            .when(self.busy, |this| {
                this.child(
                    div()
                        .absolute()
                        .rounded(radius + px(2.))
                        .border_2()
                        .border_color(brand.accent)
                        .with_animation(
                            (self.id, "ring"),
                            Animation::new(Duration::from_millis(1400))
                                .repeat()
                                .with_easing(ease_out_quint()),
                            |ring, t| {
                                let d = BUTTON + (RING - BUTTON) * t;
                                let inset = px((RING - d) / 2.);
                                ring.size(px(d))
                                    .top(inset)
                                    .left(inset)
                                    .opacity(0.7 * (1. - t))
                            },
                        ),
                )
            })
            .child(button)
    }
}
