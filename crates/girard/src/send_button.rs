//! The composer's aligned send / queue / stop button.

use crate::design::px;
use std::rc::Rc;
use std::time::Duration;

use gpui_kit::component::{
    ActiveTheme as _, IconName, Sizable as _,
    button::{Button, ButtonCustomVariant, ButtonVariants as _},
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::design;

/// Side of the (square) button.
const BUTTON: f32 = design::CONTROL;
/// Maximum visual extent of the overlay. It never participates in layout.
const RING: f32 = design::BUSY_RING;

type Handler = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

/// The ring that ripples out of the send button while the agent works. It
/// is a view of its own: an animation redraws the view it is in every frame,
/// and notifies it, which would otherwise be the whole workspace.
pub struct BusyRing;

impl Render for BusyRing {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let brand = design::brand(cx);
        let radius = cx.theme().radius;
        div().size(px(BUTTON)).child(
            div()
                .absolute()
                .rounded(radius + px(2.))
                .border_2()
                .border_color(brand.accent)
                .with_animation(
                    "busy-ring",
                    Animation::new(Duration::from_millis(1400))
                        .repeat()
                        .with_easing(ease_out_quint()),
                    |ring, t| {
                        let d = BUTTON + (RING - BUTTON) * t;
                        let inset = px((BUTTON - d) / 2.);
                        ring.size(px(d))
                            .top(inset)
                            .left(inset)
                            .opacity(0.7 * (1. - t))
                    },
                ),
        )
    }
}

/// Sends the message, or, while the agent is working, stops it (or queues
/// the message once one is written). A [`BusyRing`] ripples out of the button
/// for as long as it's busy.
#[derive(IntoElement)]
pub struct SendButton {
    id: ElementId,
    busy: bool,
    queue: bool,
    ring: Option<AnyView>,
    on_send: Option<Handler>,
    on_stop: Option<Handler>,
}

impl SendButton {
    pub fn new(id: impl Into<ElementId>, busy: bool) -> Self {
        Self {
            id: id.into(),
            busy,
            queue: false,
            ring: None,
            on_send: None,
            on_stop: None,
        }
    }

    /// While busy, offer to queue the message instead of stopping.
    pub fn queue(mut self, queue: bool) -> Self {
        self.queue = queue;
        self
    }

    /// The ring shown while busy.
    pub fn ring(mut self, ring: impl Into<AnyView>) -> Self {
        self.ring = Some(ring.into());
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
        // Flat: send is the solid accent, stop a quiet gray fill.
        let variant = if stop {
            // One step lighter in dark mode: plain `secondary` barely shows on the composer.
            let (color, hover, active) = if theme.is_dark() {
                let active = theme.secondary_active;
                (
                    theme.secondary_hover,
                    active,
                    Hsla {
                        l: (active.l + 0.03).clamp(0., 1.),
                        ..active
                    },
                )
            } else {
                (
                    theme.secondary,
                    theme.secondary_hover,
                    theme.secondary_active,
                )
            };
            ButtonCustomVariant::new(cx)
                .color(color)
                .foreground(theme.secondary_foreground)
                .hover(hover)
                .active(active)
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
            .small()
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
            .size(px(BUTTON))
            .flex()
            .items_center()
            .justify_center()
            .when_some(self.ring.filter(|_| self.busy), |this, ring| {
                this.child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .child(ring.cached(StyleRefinement::default().size(px(BUTTON)))),
                )
            })
            .child(button)
    }
}

#[cfg(test)]
mod tests {
    use super::{BusyRing, SendButton, design};
    use gpui_kit::component::{button::ButtonVariants as _, h_flex};
    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{
        AppContext as _, Context, Entity, IntoElement, Modifiers, ParentElement as _, Render,
        Styled as _, TestAppContext, Window, px, size,
    };
    use std::cell::Cell;
    use std::rc::Rc;

    struct Toolbar {
        busy: bool,
        queue: bool,
        ring: Option<Entity<BusyRing>>,
        sends: Rc<Cell<usize>>,
        stops: Rc<Cell<usize>>,
    }

    impl Render for Toolbar {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let sends = self.sends.clone();
            let stops = self.stops.clone();
            let button = SendButton::new("send", self.busy);
            let button = match self.ring.clone() {
                Some(ring) => button.ring(ring),
                None => button,
            };
            h_flex()
                .p_4()
                .gap_1()
                .child(design::button("picker").ghost().label("Model"))
                .child(
                    button
                        .queue(self.queue)
                        .on_send(move |_, _, _| sends.set(sends.get() + 1))
                        .on_stop(move |_, _, _| stops.set(stops.get() + 1)),
                )
        }
    }

    #[gpui_kit::test]
    fn state_changes_preserve_alignment_and_click_target(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            design::init(cx);
        });
        let sends = Rc::new(Cell::new(0));
        let stops = Rc::new(Cell::new(0));
        let mut toolbar = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|_| Toolbar {
                busy: false,
                queue: false,
                ring: None,
                sends: sends.clone(),
                stops: stops.clone(),
            });
            toolbar = Some(view.clone());
            gpui_kit::base::Root::new(view, window, cx)
        });
        let toolbar = toolbar.unwrap();
        let mut original = None;
        for (busy, queue) in [(false, false), (true, false), (true, true)] {
            cx.update(|window, cx| {
                toolbar.update(cx, |t, cx| {
                    t.busy = busy;
                    t.queue = queue;
                    cx.notify();
                });
                window.render_frame(cx);
            });
            cx.update(|window, cx| window.render_frame(cx));
            let bounds = cx.update(|window, _| window.find("send").bounds());
            let picker = cx.update(|window, _| window.find("picker").bounds());
            assert_eq!(bounds.size, size(px(32.), px(32.)));
            assert_eq!(bounds.top(), picker.top());
            assert_eq!(bounds.bottom(), picker.bottom());
            if let Some(original) = original {
                assert_eq!(bounds, original);
            }
            original = Some(bounds);
            cx.simulate_click(bounds.center(), Modifiers::default());
        }
        assert_eq!(sends.get(), 2, "Send and Queue dispatch the send handler");
        assert_eq!(stops.get(), 1, "Stop dispatches only the interrupt handler");
    }

    #[gpui_kit::test]
    fn busy_ring_animates_without_notifying_its_parent(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            design::init(cx);
            cx.set_reduce_motion(false);
        });
        let mut toolbar = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let ring = cx.new(|_| BusyRing);
            let view = cx.new(|_| Toolbar {
                busy: true,
                queue: false,
                ring: Some(ring),
                sends: Rc::new(Cell::new(0)),
                stops: Rc::new(Cell::new(0)),
            });
            toolbar = Some(view.clone());
            gpui_kit::base::Root::new(view, window, cx)
        });
        let toolbar = toolbar.unwrap();
        let ring = cx.update(|_, cx| toolbar.read(cx).ring.clone().unwrap());
        let counts = Rc::new((Cell::new(0), Cell::new(0)));
        let _subscriptions = cx.update(|_, cx| {
            let (toolbar_counts, ring_counts) = (counts.clone(), counts.clone());
            [
                cx.observe(&toolbar, move |_, _| {
                    toolbar_counts.0.set(toolbar_counts.0.get() + 1)
                }),
                cx.observe(&ring, move |_, _| {
                    ring_counts.1.set(ring_counts.1.get() + 1)
                }),
            ]
        });
        cx.update(|window, cx| window.render_frame(cx));
        for _ in 0..10 {
            cx.update(|window, cx| {
                window.simulate_next_frame(cx);
                window.draw(cx).clear(cx);
            });
        }
        assert!(counts.1.get() >= 9, "the ring animates every frame");
        assert_eq!(counts.0.get(), 0, "its parent isn't notified");
    }
}
