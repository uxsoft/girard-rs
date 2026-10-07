//! The composer's round send / stop button.

use std::rc::Rc;
use std::time::Duration;

use gpui_kit::component::{
    ActiveTheme as _, IconName,
    button::{Button, ButtonCustomVariant, ButtonVariants as _},
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

/// Diameter of the button.
const BUTTON: f32 = 32.;
/// How far the ring ripples out while busy; the element always takes this
/// much room so swapping send for stop doesn't shift the toolbar.
const RING: f32 = 40.;

type Handler = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

/// Sends the message, or, while the agent is working, stops it. A ring
/// ripples out of the stop button for as long as it's busy.
#[derive(IntoElement)]
pub struct SendButton {
    id: ElementId,
    busy: bool,
    on_send: Option<Handler>,
    on_stop: Option<Handler>,
}

impl SendButton {
    pub fn new(id: impl Into<ElementId>, busy: bool) -> Self {
        Self {
            id: id.into(),
            busy,
            on_send: None,
            on_stop: None,
        }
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
        let danger = theme.danger;
        let (color, foreground) = if self.busy {
            (theme.danger, theme.danger_foreground)
        } else {
            (theme.primary, theme.primary_foreground)
        };
        // The theme's hover shades are barely different from the base color;
        // shift lightness noticeably, toward the background's opposite.
        let toward = if theme.is_dark() { 1. } else { -1. };
        let shade = |amount: f32| Hsla {
            l: (color.l + toward * amount).clamp(0., 1.),
            ..color
        };
        let variant = ButtonCustomVariant::new(cx)
            .color(color)
            .foreground(foreground)
            .hover(shade(0.12))
            .active(shade(0.2));
        let handler = if self.busy {
            self.on_stop
        } else {
            self.on_send
        };
        let button = Button::new(self.id.clone())
            .rounded(px(BUTTON / 2.))
            .custom(variant)
            .map(|b| {
                if self.busy {
                    b.icon(IconName::Square).tooltip("Stop")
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
                        .rounded_full()
                        .border_2()
                        .border_color(danger)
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
