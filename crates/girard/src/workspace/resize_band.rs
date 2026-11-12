//! The grab band along a side panel's inner edge, and how its drags land.

use super::*;

/// How far the grab band reaches either side of its line, as the handle lays
/// itself out when it straddles a boundary.
const RESIZE_REACH: f32 = 4.;
/// How see-through a panel gets while letting go would collapse it.
pub(super) const PENDING_OPACITY: f32 = 0.35;

/// Where a panel edge dragged to `size` px lands, for a panel between `min`
/// and `max` that collapses below `snap`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Landing {
    Width(f32),
    AtMin(f32),
    AtMax(f32),
    Collapse,
}

impl Landing {
    pub(super) fn of(size: f32, snap: f32, min: f32, max: f32) -> Self {
        if size < snap {
            Self::Collapse
        } else if size <= min {
            Self::AtMin(min)
        } else if size >= max {
            Self::AtMax(max)
        } else {
            Self::Width(size)
        }
    }

    /// The panel's width, unless letting go collapses it.
    pub(super) fn width(self) -> Option<f32> {
        match self {
            Self::Width(width) | Self::AtMin(width) | Self::AtMax(width) => Some(width),
            Self::Collapse => None,
        }
    }

    /// What the readout beside the line says; `collapse` names what letting
    /// go past the snap point does.
    pub(super) fn readout(self, collapse: &'static str) -> SharedString {
        match self {
            Self::Width(width) => format!("{}px", width.round()).into(),
            Self::AtMin(width) => format!("{}px, minimum", width.round()).into(),
            Self::AtMax(width) => format!("{}px, maximum", width.round()).into(),
            Self::Collapse => collapse.into(),
        }
    }
}

/// The side panel edge being dragged, for the readout beside its line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum DraggedEdge {
    Sidebar,
    Canvas,
}

/// The drag under way on a panel edge.
#[derive(Clone, Debug)]
pub(super) struct PanelDrag {
    pub(super) edge: DraggedEdge,
    /// How far the pointer is from the panel's outer edge.
    pub(super) size: f32,
    /// How far the pointer is from the top of the row.
    pub(super) y: f32,
    pub(super) readout: Option<SharedString>,
    /// Letting go now collapses the panel.
    pub(super) pending: bool,
    /// The panel's saved width when the drag began, restored if it collapses.
    pub(super) width_before: Option<f32>,
}

impl PanelDrag {
    /// The line and label beside the pointer, in the workspace's row.
    pub(super) fn overlay(&self, cx: &App) -> AnyElement {
        let theme = cx.theme();
        let offset = px(self.size + 8.);
        let readout = self.readout.clone().map(|text| {
            let label = div()
                .absolute()
                .top(px((self.y - 28.).max(8.)))
                .px_2()
                .py_1()
                .rounded(theme.radius)
                .bg(theme.foreground)
                .text_color(theme.background)
                .text_xs()
                .font_medium()
                .whitespace_nowrap()
                .child(text);
            match self.edge {
                DraggedEdge::Sidebar => label.left(offset),
                DraggedEdge::Canvas => label.right(offset),
            }
        });
        // While the panel holds its minimum the handle stays with it, so the
        // pointer's own line shows where the edge has got to.
        let line = self.pending.then(|| {
            let line = div()
                .absolute()
                .top_0()
                .h_full()
                .w(px(2.))
                .bg(design::brand(cx).accent);
            match self.edge {
                DraggedEdge::Sidebar => line.left(px(self.size)),
                DraggedEdge::Canvas => line.right(px(self.size)),
            }
        });
        div()
            .absolute()
            .size_full()
            .children(line)
            .children(readout)
            .into_any_element()
    }
}

/// Lays `el` along a band line across `axis`: `offset` from its parent's
/// start and `thickness` thick, spanning the parent the other way.
fn across<E: Styled>(el: E, axis: Axis, offset: Pixels, thickness: Pixels) -> E {
    match axis {
        Axis::Horizontal => el.top_0().h_full().left(offset).w(thickness),
        Axis::Vertical => el.left_0().w_full().top(offset).h(thickness),
    }
}

/// The handle's look: a hairline at rest, then a line through the band that
/// names it while hovered and turns the accent color in the pointer's hand. `quiet`
/// keeps it a hairline, while the drag's own line has left it behind.
fn band_appearance(axis: Axis, tooltip: &'static str, quiet: bool) -> base::ResizeHandleRenderer {
    Rc::new(move |handle, _, cx| {
        let theme = cx.theme();
        let line = match handle.state() {
            base::ResizeHandleState::Idle => None,
            base::ResizeHandleState::Hovered => Some(theme.foreground.opacity(0.4)),
            base::ResizeHandleState::Pressed | base::ResizeHandleState::Dragging => {
                Some(design::brand(cx).accent)
            }
        };
        let hairline = div().flex_none().relative().bg(theme.border);
        let hairline = match axis {
            Axis::Horizontal => hairline.w(px(1.)).h_full(),
            Axis::Vertical => hairline.h(px(1.)).w_full(),
        };
        Some(
            hairline
                .children(
                    line.filter(|_| !quiet)
                        .map(|color| across(div().absolute(), axis, px(0.), px(2.)).bg(color)),
                )
                // The handle takes no tooltip of its own; this covers its band.
                .child(
                    across(
                        div().id("resize-band-tooltip").absolute(),
                        axis,
                        px(-RESIZE_REACH),
                        px(RESIZE_REACH * 2. + 1.),
                    )
                    .tooltip(move |window, cx| {
                        gpui_kit::component::tooltip::Tooltip::new(tooltip).build(window, cx)
                    }),
                )
                .into_any_element(),
        )
    })
}

/// A drag handle whose line sits at `left` in its `relative()` parent and which
/// carries `payload`; a double-click calls `on_reset`. It reaches
/// [`RESIZE_REACH`] past the line on both sides, so it has to come after what
/// it overlaps: whatever paints later takes the clicks.
///
/// The handle hands GPUI its payload as an `Rc<T>`, so drag listeners have
/// to name `DragMoveEvent<Rc<T>>`; one naming `T` never fires.
pub(super) fn resize_band<T: Render + Clone>(
    id: &'static str,
    left: Pixels,
    payload: T,
    tooltip: &'static str,
    quiet: bool,
    on_reset: impl Fn(&mut App) + 'static,
) -> impl IntoElement {
    band(
        Axis::Horizontal,
        id,
        left,
        payload,
        tooltip,
        quiet,
        on_reset,
    )
}

/// [`resize_band`] for an edge between stacked panes: its line sits at
/// `top` in its `relative()` parent, and it drags up and down.
pub(crate) fn row_resize_band<T: Render + Clone>(
    id: &'static str,
    top: Pixels,
    payload: T,
    tooltip: &'static str,
    on_reset: impl Fn(&mut App) + 'static,
) -> impl IntoElement {
    band(Axis::Vertical, id, top, payload, tooltip, false, on_reset)
}

fn band<T: Render + Clone>(
    axis: Axis,
    id: &'static str,
    offset: Pixels,
    payload: T,
    tooltip: &'static str,
    quiet: bool,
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
    .absolute();
    let reset = across(reset, axis, px(-RESIZE_REACH), px(RESIZE_REACH * 2. + 1.));
    // Absolute children are laid out against their direct parent, so the
    // band itself has to span the panel's edge: an in-flow wrapper collapses
    // to zero height and takes the handle with it.
    let band = across(div().id(id).absolute(), axis, offset, px(1.))
        .child(reset)
        .child(
            base::resize_handle("handle", axis)
                .with_appearance(band_appearance(axis, tooltip, quiet))
                .on_drag(payload, |payload, _, _, cx| {
                    cx.stop_propagation();
                    cx.new(|_| (*payload).clone())
                }),
        );
    #[cfg(test)]
    let band = band.test_support();
    band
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

    use super::{Landing, resize_band};

    #[derive(Clone)]
    struct Drag;

    impl Render for Drag {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            Empty
        }
    }

    /// A 600x400 row with a 200px side panel whose inner edge is `edge`, the
    /// neighbour beside it, then the band over both.
    struct Harness {
        edge: base::HandleEdge,
        width: f32,
        resets: Rc<Cell<usize>>,
    }

    impl Render for Harness {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let resets = self.resets.clone();
            let panel = v_flex().w(px(self.width)).h_full().flex_shrink_0();
            let neighbour = div().flex_1().h_full().id("neighbour");
            let line = match self.edge {
                base::HandleEdge::Trailing => self.width - 1.,
                base::HandleEdge::Leading => 600. - self.width,
            };
            let row = h_flex()
                .relative()
                .w(px(600.))
                .h(px(400.))
                .on_drag_move(cx.listener(|this, event: &DragMoveEvent<Rc<Drag>>, _, cx| {
                    let x = f32::from(event.event.position.x - event.bounds.left());
                    this.width = match this.edge {
                        base::HandleEdge::Trailing => x,
                        base::HandleEdge::Leading => 600. - x,
                    };
                    cx.notify();
                }));
            let row = match self.edge {
                base::HandleEdge::Trailing => row.child(panel).child(neighbour),
                base::HandleEdge::Leading => row.child(neighbour).child(panel),
            };
            row.child(resize_band(
                "band",
                px(line),
                Drag,
                "Resize",
                false,
                move |_| resets.set(resets.get() + 1),
            ))
        }
    }

    #[::core::prelude::v1::test]
    fn landings_clamp_and_snap() {
        let of = |size| Landing::of(size, 166., 276., 536.);
        assert_eq!(of(100.), Landing::Collapse);
        assert_eq!(of(170.), Landing::AtMin(276.));
        assert_eq!(of(276.), Landing::AtMin(276.));
        assert_eq!(of(320.), Landing::Width(320.));
        assert_eq!(of(536.), Landing::AtMax(536.));
        assert_eq!(of(900.), Landing::AtMax(536.));
        assert_eq!(of(100.).width(), None);
        assert_eq!(of(320.).readout("Release").as_ref(), "320px");
        assert_eq!(of(900.).readout("Release").as_ref(), "536px, maximum");
        assert_eq!(of(100.).readout("Release").as_ref(), "Release");
    }

    /// The regression: the band sat in an in-flow wrapper at the bottom of
    /// the panel, zero pixels tall, so nothing could grab it. Its reach also
    /// has to work both sides of the line, over the panel and the neighbour.
    #[gpui_kit::test]
    fn the_band_spans_the_inner_edge_drags_and_resets(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        for (edge, seam, delta) in [
            (base::HandleEdge::Trailing, px(199.), px(50.)),
            (base::HandleEdge::Leading, px(400.), px(-50.)),
        ] {
            for reach in [px(-3.), px(3.)] {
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
                assert_eq!(band.left(), seam, "{edge:?}: the band sits on the seam");

                let from = point(seam + reach, band.center().y);
                let to = point(from.x + delta, from.y);
                cx.simulate_mouse_move(from, None, Modifiers::default());
                cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::default());
                for x in [from.x + delta / 2., to.x] {
                    cx.simulate_mouse_move(
                        point(x, from.y),
                        MouseButton::Left,
                        Modifiers::default(),
                    );
                }
                cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::default());
                let width = view.read_with(cx, |harness, _| harness.width);
                let expected = match edge {
                    base::HandleEdge::Trailing => f32::from(to.x),
                    base::HandleEdge::Leading => 600. - f32::from(to.x),
                };
                assert_eq!(
                    width, expected,
                    "{edge:?} at {reach:?}: dragging the edge resizes the panel"
                );

                cx.update(|window, cx| window.render_frame(cx));
                cx.update(|window, cx| window.double_click("band", cx));
                assert_eq!(resets.get(), 1, "{edge:?}: a double-click resets");
            }
        }
    }
}
