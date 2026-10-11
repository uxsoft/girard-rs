//! Dialogs that move when their title is dragged, like windows.

use std::{cell::RefCell, rc::Rc};

use gpui_kit::component::dialog::{AlertDialog, Dialog, DialogButtonProps};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::{TITLE_BAR_HEIGHT, WindowExt as _};
use gpui_kit::*;

const HANDLE_ID: &str = "dialog-drag-handle";

/// How much of the title stays on screen when it is dragged sideways.
const KEEP: Pixels = px(64.);

pub trait MovableDialogExt {
    /// Opens a dialog titled `title` that can be dragged by its title.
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
            drag.apply(dialog, window)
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
