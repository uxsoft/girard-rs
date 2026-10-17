//! Dialogs that move when their title is dragged, and resize when their
//! right or bottom edge is, like windows.

use std::{cell::RefCell, rc::Rc};

use gpui_kit::component::dialog::{AlertDialog, Dialog, DialogButtonProps};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::{ActiveTheme as _, TITLE_BAR_HEIGHT, WindowExt as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

const HANDLE_ID: &str = "dialog-drag-handle";

/// How much of the title stays on screen when it is dragged sideways.
const KEEP: Pixels = px(64.);

/// The dialog's padding (the component's default; no caller changes it) and
/// border, between its edges and the title and the grips.
const INSET: Pixels = px(17.);
/// How far an edge grip reaches to each side of the edge.
const GRIP: Pixels = px(4.);
/// The smallest a dialog is dragged to.
const MIN_SIZE: Size<Pixels> = Size {
    width: px(320.),
    height: px(160.),
};

pub trait MovableDialogExt {
    /// Opens a dialog titled `title` that can be dragged by its title and
    /// resized by its right and bottom edges.
    fn open_movable_dialog(
        &mut self,
        cx: &mut App,
        title: impl Into<SharedString>,
        build: impl Fn(Dialog, &mut Window, &mut App) -> Dialog + 'static,
    );

    /// Opens an alert titled `title` that can be dragged by its title.
    fn open_movable_alert_dialog(
        &mut self,
        cx: &mut App,
        title: impl Into<SharedString>,
        build: impl Fn(AlertDialog, &mut Window, &mut App) -> AlertDialog + 'static,
    );
}

impl MovableDialogExt for Window {
    fn open_movable_dialog(
        &mut self,
        cx: &mut App,
        title: impl Into<SharedString>,
        build: impl Fn(Dialog, &mut Window, &mut App) -> Dialog + 'static,
    ) {
        let title = title.into();
        let drag = Drag::default();
        self.open_dialog(cx, move |dialog, window, cx| {
            let dialog = build(dialog, window, cx).title(drag.handle(title.clone()));
            drag.apply(drag.apply_size(dialog), window)
        });
    }

    fn open_movable_alert_dialog(
        &mut self,
        cx: &mut App,
        title: impl Into<SharedString>,
        build: impl Fn(AlertDialog, &mut Window, &mut App) -> AlertDialog + 'static,
    ) {
        let title = title.into();
        let drag = Drag::default();
        self.open_alert_dialog(cx, move |alert, window, cx| {
            let alert = build(alert, window, cx).title(drag.handle(title.clone()));
            drag.apply(alert, window)
        });
    }
}

/// Opens a dialog that edits the name `current`, whose OK button says
/// `ok_text`; Enter or OK calls `on_ok` with the trimmed, non-empty name, and
/// closes it when that returns true.
///
/// Enter in the input propagates to the dialog's Confirm binding, so `on_ok`
/// handles it; no input subscription is needed. Subscribing the opener would
/// run the callback while the opener is being updated, and `on_ok` updating
/// it again panics with a double lease.
pub(crate) fn open_name_dialog(
    window: &mut Window,
    cx: &mut App,
    title: impl Into<SharedString>,
    current: String,
    ok_text: &'static str,
    on_ok: impl Fn(String, &mut Window, &mut App) -> bool + 'static,
) {
    let input = cx.new(|cx| InputState::new(window, cx).default_value(current));
    let on_ok = Rc::new(on_ok);
    window.open_movable_dialog(cx, title, {
        let input = input.clone();
        move |dialog, _, _| {
            let input = input.clone();
            let on_ok = on_ok.clone();
            dialog
                .w(crate::design::layout_px(420.))
                .child(Input::new(&input))
                .button_props(DialogButtonProps::default().ok_text(ok_text))
                .on_ok(move |_, window, cx| {
                    let name = input.read(cx).value().trim().to_string();
                    if name.is_empty() {
                        window.push_notification("Enter a name.", cx);
                        return false;
                    }
                    on_ok(name, window, cx)
                })
        }
    });
    // Opening the dialog focuses the dialog itself; type into the name instead.
    input.update(cx, |i, cx| i.focus(window, cx));
}

#[derive(Default)]
struct DragState {
    /// Displacement from where the dialog places itself.
    offset: Point<Pixels>,
    /// Pointer position and offset when the title was pressed.
    grab: Option<(Point<Pixels>, Point<Pixels>)>,
    /// Where the title was last painted, minus `offset`.
    rest: Option<Bounds<Pixels>>,
    /// The width and height the edges were dragged to; each stays as the
    /// dialog's builder asks until its edge is dragged.
    width: Option<Pixels>,
    height: Option<Pixels>,
    /// Where the grips' strip along the bottom was last painted.
    grips: Option<Bounds<Pixels>>,
    /// An edge drag in progress.
    resize: Option<Resize>,
}

impl DragState {
    /// The dialog's bounds as last painted, from its title and its grips.
    fn surface(&self) -> Option<Bounds<Pixels>> {
        let (rest, grips) = (self.rest?, self.grips?);
        let top = rest.top() + self.offset.y - INSET;
        Some(Bounds::from_corners(
            point(grips.left() - INSET, top),
            point(grips.right() + INSET, grips.bottom() + px(1.)),
        ))
    }
}

/// Which edges a grip drags, and the dialog when the drag began.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Resize {
    right: bool,
    bottom: bool,
    start: Point<Pixels>,
    size: Size<Pixels>,
    offset: Point<Pixels>,
}

impl Resize {
    /// The width and height for the pointer at `pointer`, each `None` when
    /// its edge isn't dragged, and the offset that keeps the left edge still
    /// (the dialog centers itself on its width). The dialog stays at least
    /// [`MIN_SIZE`] and inside `viewport` less `margin` around it.
    fn to(
        &self,
        pointer: Point<Pixels>,
        viewport: Size<Pixels>,
        margin: Pixels,
    ) -> (Option<Pixels>, Option<Pixels>, Point<Pixels>) {
        let fit = |value: Pixels, min: Pixels, room: Pixels| {
            value.min((room - margin * 2.).max(min)).max(min)
        };
        let delta = pointer - self.start;
        let width = self
            .right
            .then(|| fit(self.size.width + delta.x, MIN_SIZE.width, viewport.width));
        let height = self
            .bottom
            .then(|| fit(self.size.height + delta.y, MIN_SIZE.height, viewport.height));
        let grown = width.map_or(px(0.), |width| width - self.size.width);
        (
            width,
            height,
            point(self.offset.x + grown / 2., self.offset.y),
        )
    }
}

/// One dialog's position. The dialog is rebuilt every frame, so the state
/// lives outside it, shared by the builder and the title's listeners.
#[derive(Clone, Default)]
struct Drag(Rc<RefCell<DragState>>);

impl Drag {
    /// The dialog positions itself and keeps no position we could set, but
    /// its style lands on the surface after that, so a relative inset shifts
    /// the painted surface (and its hitboxes) by `offset`.
    fn apply<S: Styled>(&self, dialog: S, window: &Window) -> S {
        let mut state = self.0.borrow_mut();
        state.offset = clamp(state.offset, state.rest, window.viewport_size());
        dialog.relative().left(state.offset.x).top(state.offset.y)
    }

    /// Gives the dialog the size its edges were dragged to, and the grips
    /// to drag them. The grips ride in the footer, which no caller uses;
    /// the footer's gap takes the place of the bottom padding.
    fn apply_size(&self, dialog: Dialog) -> Dialog {
        let (width, height) = {
            let state = self.0.borrow();
            (state.width, state.height)
        };
        dialog
            .pb_0()
            .footer(self.grips())
            .when_some(width, |dialog, width| dialog.w(width))
            .when_some(height, |dialog, height| dialog.h(height))
    }

    /// A strip along the bottom, inside the padding, holding the grips for
    /// the right edge, the bottom edge and their corner.
    fn grips(&self) -> impl IntoElement + use<> {
        let state = self.0.clone();
        let height = state.borrow().surface().map(|s| s.size.height);
        let grip = |id: &'static str, right: bool, bottom: bool| {
            let press = state.clone();
            div()
                .id(id)
                .absolute()
                .occlude()
                .cursor(match (right, bottom) {
                    (true, true) => CursorStyle::ResizeUpLeftDownRight,
                    (true, false) => CursorStyle::ResizeLeftRight,
                    _ => CursorStyle::ResizeUpDown,
                })
                .on_mouse_down(MouseButton::Left, move |event, _, cx| {
                    let mut state = press.borrow_mut();
                    if let Some(surface) = state.surface() {
                        state.resize = Some(Resize {
                            right,
                            bottom,
                            start: event.position,
                            size: surface.size,
                            offset: state.offset,
                        });
                    }
                    base::GlobalState::suppress_text_selection(cx);
                    cx.stop_propagation();
                })
        };
        div()
            .relative()
            .w_full()
            .h(px(0.))
            .child(
                grip("dialog-resize-bottom", false, true)
                    .left(-INSET)
                    .right(-INSET)
                    .top(-GRIP)
                    .h(GRIP * 2.),
            )
            // Spans the dialog's height as last painted.
            .when_some(height, |d, height| {
                d.child(
                    grip("dialog-resize-right", true, false)
                        .right(-INSET - GRIP)
                        .bottom(-GRIP)
                        .w(GRIP * 2.)
                        .h(height),
                )
            })
            .child(
                grip("dialog-resize-corner", true, true)
                    .right(-INSET - GRIP)
                    .top(-GRIP * 3.)
                    .size(GRIP * 4.),
            )
            .child(
                canvas(
                    {
                        let state = state.clone();
                        move |bounds, _, _| state.borrow_mut().grips = Some(bounds)
                    },
                    // Follow the pointer at the window, as the title does.
                    move |_, _, window, _| {
                        let moved = state.clone();
                        window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                            if !phase.capture() {
                                return;
                            }
                            let mut state = moved.borrow_mut();
                            let Some(resize) = state.resize else {
                                return;
                            };
                            if event.pressed_button != Some(MouseButton::Left) {
                                state.resize = None;
                                return;
                            }
                            let margin = cx.theme().spacing_tokens().lg;
                            let (width, height, offset) =
                                resize.to(event.position, window.viewport_size(), margin);
                            state.width = width.or(state.width);
                            state.height = height.or(state.height);
                            state.offset = offset;
                            window.refresh();
                        });
                        let released = state.clone();
                        window.on_mouse_event(move |_: &MouseUpEvent, phase, _, _| {
                            if phase.capture() {
                                released.borrow_mut().resize = None;
                            }
                        });
                    },
                )
                .absolute()
                .top_0()
                .left_0()
                .size_full(),
            )
    }

    fn handle(&self, title: SharedString) -> impl IntoElement + use<> {
        let press = self.0.clone();
        let state = self.0.clone();
        let handle = div().id(HANDLE_ID);
        #[cfg(test)]
        let handle = handle.test_support();
        handle
            .relative()
            .w_full()
            .on_mouse_down(MouseButton::Left, move |event, _, cx| {
                let mut state = press.borrow_mut();
                state.grab = Some((event.position, state.offset));
                // Keep the press from selecting the title or moving focus.
                base::GlobalState::suppress_text_selection(cx);
                cx.stop_propagation();
            })
            .child(title)
            .child(
                canvas(
                    {
                        let state = state.clone();
                        move |bounds, _, _| {
                            let mut state = state.borrow_mut();
                            state.rest =
                                Some(Bounds::new(bounds.origin - state.offset, bounds.size));
                        }
                    },
                    // The pointer soon leaves the title, so follow it at the
                    // window, in the capture phase so no element can swallow
                    // the release and leave the drag stuck.
                    move |_, _, window, _| {
                        let moved = state.clone();
                        window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, _| {
                            if !phase.capture() {
                                return;
                            }
                            let mut state = moved.borrow_mut();
                            let Some((start, from)) = state.grab else {
                                return;
                            };
                            if event.pressed_button != Some(MouseButton::Left) {
                                state.grab = None;
                                return;
                            }
                            let offset = from + (event.position - start);
                            state.offset = clamp(offset, state.rest, window.viewport_size());
                            window.refresh();
                        });
                        let released = state.clone();
                        window.on_mouse_event(move |_: &MouseUpEvent, phase, _, _| {
                            if phase.capture() {
                                released.borrow_mut().grab = None;
                            }
                        });
                    },
                )
                // Without insets an absolute child sits below the title text.
                .absolute()
                .top_0()
                .left_0()
                .size_full(),
            )
    }
}

/// Keeps the title reachable: fully visible vertically, below the window's
/// title bar, and at least `KEEP` of it on screen horizontally. The dialog's
/// own position is always allowed, even where it breaks these limits (a tiny
/// window, or mid-entrance animation), so the limits only stop a drag.
fn clamp(
    offset: Point<Pixels>,
    rest: Option<Bounds<Pixels>>,
    viewport: Size<Pixels>,
) -> Point<Pixels> {
    let Some(rest) = rest else {
        return offset;
    };
    let keep = KEEP.min(rest.size.width);
    let within =
        |value: Pixels, low: Pixels, high: Pixels| value.min(high.max(px(0.))).max(low.min(px(0.)));
    point(
        within(
            offset.x,
            keep - rest.right(),
            viewport.width - keep - rest.left(),
        ),
        within(
            offset.y,
            TITLE_BAR_HEIGHT - rest.top(),
            viewport.height - rest.bottom(),
        ),
    )
}

#[cfg(test)]
mod tests {
    use gpui_kit::component::WindowExt as _;
    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{
        AppContext as _, Bounds, Context, IntoElement, Modifiers, MouseButton, ParentElement as _,
        Pixels, Render, Styled as _, TestAppContext, VisualTestContext, Window, div, point, px,
        size,
    };

    use super::{HANDLE_ID, KEEP, MovableDialogExt as _};
    use gpui_kit::component::TITLE_BAR_HEIGHT;

    struct Host;

    impl Render for Host {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full()
        }
    }

    fn window(cx: &mut TestAppContext) -> &mut VisualTestContext {
        cx.update(|cx| {
            gpui_kit::init(cx);
            cx.set_reduce_motion(true);
        });
        let (_, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|_| Host);
            gpui_kit::base::Root::new(view, window, cx)
        });
        cx.simulate_resize(size(px(1000.), px(800.)));
        cx
    }

    fn open(cx: &mut VisualTestContext, alert: bool) {
        cx.update(|window, cx| {
            if alert {
                window.open_movable_alert_dialog(cx, "Delete?", |alert, _, _| {
                    alert.description("Gone for good.").show_cancel(true)
                });
            } else {
                window.open_movable_dialog(cx, "Settings", |dialog, _, _| {
                    dialog.w(px(448.)).child(div().h(px(120.)))
                });
            }
        });
        cx.run_until_parked();
    }

    fn title(cx: &mut VisualTestContext) -> Bounds<Pixels> {
        cx.update(|window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);
            window.find(HANDLE_ID).bounds()
        })
    }

    fn drag(cx: &mut VisualTestContext, from: Bounds<Pixels>, by: (f32, f32)) {
        let start = from.center();
        cx.update(|window, cx| {
            window.drag(start, point(start.x + px(by.0), start.y + px(by.1)), cx)
        });
    }

    fn press(cx: &mut VisualTestContext, at: gpui_kit::Point<Pixels>) {
        cx.simulate_mouse_move(at, None, Modifiers::default());
        cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::default());
        cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::default());
        cx.update(|window, cx| window.render_frame(cx));
    }

    #[gpui_kit::test]
    fn dragging_the_title_moves_the_dialog_within_the_window(cx: &mut TestAppContext) {
        let cx = window(cx);
        open(cx, false);
        let rest = title(cx);

        drag(cx, rest, (120., 80.));
        let moved = title(cx);
        assert_eq!(moved.origin, rest.origin + point(px(120.), px(80.)));
        assert_eq!(moved.size, rest.size);

        drag(cx, moved, (-2000., -2000.));
        let pinned = title(cx);
        assert_eq!(
            pinned.top(),
            TITLE_BAR_HEIGHT,
            "the title stays below the title bar"
        );
        assert_eq!(pinned.right(), KEEP, "part of the title stays on screen");
        assert!(cx.update(|window, cx| window.has_active_dialog(cx)));

        // The spot the dialog left is backdrop again: a press there dismisses.
        press(cx, rest.center());
        assert!(!cx.update(|window, cx| window.has_active_dialog(cx)));

        open(cx, false);
        assert_eq!(
            title(cx),
            rest,
            "a reopened dialog starts where dialogs open"
        );
    }

    #[::core::prelude::v1::test]
    fn resizing_keeps_the_left_edge_and_the_limits() {
        use super::{MIN_SIZE, Resize};
        let resize = |right, bottom| Resize {
            right,
            bottom,
            start: point(px(500.), px(500.)),
            size: size(px(600.), px(400.)),
            offset: point(px(10.), px(20.)),
        };
        let viewport = size(px(1000.), px(800.));
        let margin = px(16.);
        // The right edge follows the pointer; half the growth moves the
        // centered dialog back so its left edge stays.
        assert_eq!(
            resize(true, false).to(point(px(600.), px(900.)), viewport, margin),
            (Some(px(700.)), None, point(px(60.), px(20.)))
        );
        // The bottom edge alone leaves the width and offset.
        assert_eq!(
            resize(false, true).to(point(px(0.), px(600.)), viewport, margin),
            (None, Some(px(500.)), point(px(10.), px(20.)))
        );
        // The corner stops at the minimum and at the window less its margin.
        assert_eq!(
            resize(true, true)
                .to(point(px(0.), px(0.)), viewport, margin)
                .0,
            Some(MIN_SIZE.width)
        );
        assert_eq!(
            resize(true, true).to(point(px(5000.), px(5000.)), viewport, margin),
            (Some(px(968.)), Some(px(768.)), point(px(194.), px(20.)))
        );
    }

    #[gpui_kit::test]
    fn alerts_move_too(cx: &mut TestAppContext) {
        let cx = window(cx);
        open(cx, true);
        let rest = title(cx);
        drag(cx, rest, (-90., 60.));
        assert_eq!(title(cx).origin, rest.origin + point(px(-90.), px(60.)));
        assert!(cx.update(|window, cx| window.has_active_dialog(cx)));
    }
}
