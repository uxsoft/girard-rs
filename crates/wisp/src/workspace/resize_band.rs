//! The grab band along a side panel's inner edge.

use super::*;

/// Width of the grab band: the handle's 1px line plus its 4px inner padding.
const RESIZE_BAND: f32 = 5.;

/// A drag handle hugging `edge` of its panel that carries `payload`; a
/// double-click calls `on_reset`. The panel has to be `relative()`.
///
/// The handle hands GPUI its payload as an `Rc<T>`, so drag listeners have
/// to name `DragMoveEvent<Rc<T>>`; one naming `T` never fires.
pub(super) fn resize_band<T: Render + Clone>(
    id: &'static str,
    edge: base::HandleEdge,
    payload: T,
    on_reset: impl Fn(&mut App) + 'static,
) -> impl IntoElement {
    // The handle occludes, so its ancestors never see the double-click;
    // listen at the window instead, within the band.
    let reset = canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            window.on_mouse_event(move |event: &MouseDownEvent, phase, _, cx| {
                if phase.bubble()
                    && event.button == MouseButton::Left
                    && event.click_count == 2
                    && bounds.contains(&event.position)
                {
                    on_reset(cx);
                }
            });
        },
    )
    .absolute()
    .size_full();
    // Absolute children are laid out against their direct parent, so the
    // band itself has to span the panel's edge: an in-flow wrapper collapses
    // to zero height and takes the handle with it.
    let band = div().id(id);
    #[cfg(test)]
    let band = band.test_support();
    band.absolute()
        .top_0()
        .h_full()
        .w(px(RESIZE_BAND))
        .map(|band| match edge {
            base::HandleEdge::Leading => band.left_0(),
            base::HandleEdge::Trailing => band.right_0(),
        })
        .child(reset)
        .child(
            base::resize_handle("handle", Axis::Horizontal)
                .with_appearance(gpui_kit::component::resize_handle_appearance())
                .inside(edge)
                .on_drag(payload, |payload, _, _, cx| {
                    cx.stop_propagation();
                    cx.new(|_| (*payload).clone())
                }),
        )
}

#[cfg(test)]
mod tests {
    use std::{cell::Cell, rc::Rc};

    use gpui_kit::component::{h_flex, v_flex};
    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{
        AppContext as _, Context, DragMoveEvent, Empty, InteractiveElement as _, IntoElement,
        Modifiers, MouseButton, ParentElement as _, Render, Styled as _, TestAppContext, Window,
        base, div, point, px,
    };

    use super::resize_band;

    #[derive(Clone)]
    struct Drag;

    impl Render for Drag {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            Empty
        }
    }

    /// A 600x400 row with a 200px side panel whose inner edge is `edge`,
    /// shaped like the workspace's: a header, a growing body, then the band.
    struct Harness {
        edge: base::HandleEdge,
        width: f32,
        resets: Rc<Cell<usize>>,
    }

    impl Render for Harness {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let resets = self.resets.clone();
            let panel = v_flex()
                .relative()
                .w(px(self.width))
                .h_full()
                .flex_shrink_0()
                .child(div().h(px(40.)))
                .child(div().flex_1())
                .child(resize_band("band", self.edge, Drag, move |_| {
                    resets.set(resets.get() + 1)
                }));
            let row = h_flex().w(px(600.)).h(px(400.)).on_drag_move(cx.listener(
                |this, event: &DragMoveEvent<Rc<Drag>>, _, cx| {
                    let x = f32::from(event.event.position.x - event.bounds.left());
                    this.width = match this.edge {
                        base::HandleEdge::Trailing => x,
                        base::HandleEdge::Leading => 600. - x,
                    };
                    cx.notify();
                },
            ));
            match self.edge {
                base::HandleEdge::Trailing => row.child(panel).child(div().flex_1()),
                base::HandleEdge::Leading => row.child(div().flex_1()).child(panel),
            }
        }
    }

    /// The regression: the band sat in an in-flow wrapper at the bottom of
    /// the panel, zero pixels tall, so nothing could grab it.
    #[gpui_kit::test]
    fn the_band_spans_the_inner_edge_drags_and_resets(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        for (edge, seam, delta) in [
            (base::HandleEdge::Trailing, px(200.), px(50.)),
            (base::HandleEdge::Leading, px(400.), px(-50.)),
        ] {
            let resets = Rc::new(Cell::new(0));
            let mut harness = None;
            let (_, cx) = cx.add_window_view(|window, cx| {
                let view = cx.new(|_| Harness {
                    edge,
                    width: 200.,
                    resets: resets.clone(),
                });
                harness = Some(view.clone());
                base::Root::new(view, window, cx)
            });
            let view = harness.unwrap();
            cx.update(|window, cx| window.render_frame(cx));
            let band = cx.update(|window, _| window.find("band").bounds());
            assert_eq!(
                band.size.height,
                px(400.),
                "{edge:?}: the band spans the edge"
            );
            assert_eq!(band.size.width, px(5.), "{edge:?}");
            let inner = match edge {
                base::HandleEdge::Trailing => band.right(),
                base::HandleEdge::Leading => band.left(),
            };
            assert_eq!(
                inner, seam,
                "{edge:?}: the band hugs the panel's inner edge"
            );

            let from = band.center();
            let to = point(seam + delta, from.y);
            cx.simulate_mouse_move(from, None, Modifiers::default());
            cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::default());
            for x in [from.x + delta / 2., to.x] {
                cx.simulate_mouse_move(point(x, from.y), MouseButton::Left, Modifiers::default());
            }
            cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::default());
            let width = view.read_with(cx, |harness, _| harness.width);
            assert_eq!(width, 250., "{edge:?}: dragging the edge resizes the panel");

            cx.update(|window, cx| window.double_click("band", cx));
            assert_eq!(resets.get(), 1, "{edge:?}: a double-click resets");
        }
    }
}
