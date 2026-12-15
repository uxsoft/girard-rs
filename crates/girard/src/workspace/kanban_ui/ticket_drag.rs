//! Dragging a ticket over a board or All Boards. Both views hold the ticket,
//! show where it would land in the cursor, scroll near their edges and put
//! it back on Escape the same way. Each view finds its own target, scrolls
//! its own way and drops in its own way.
use super::board::DragTicket;
use super::*;
use crate::design::px;

/// Where a held ticket would land.
pub(super) trait Spot: PartialEq + 'static {
    /// Why the ticket can't land here, if it can't.
    fn blocked(&self) -> Option<&String>;
    /// The ticket it would land in front of.
    fn before(&self) -> Option<&str>;
}

/// The ticket held over a view, and where it would land.
pub(super) struct Dragging<T> {
    pub(super) ticket: Option<DragTicket>,
    pub(super) target: Option<T>,
    scrolling: bool,
    /// Counts the drags, so an old drag's release or scrolling leaves a
    /// newer one alone.
    generation: u64,
}

impl<T> Default for Dragging<T> {
    fn default() -> Self {
        Self {
            ticket: None,
            target: None,
            scrolling: false,
            generation: 0,
        }
    }
}

impl<T: Spot> Dragging<T> {
    /// Whether the held ticket would land in front of `id`.
    pub(super) fn lands_before(&self, id: &str) -> bool {
        self.target
            .as_ref()
            .is_some_and(|target| target.blocked().is_none() && target.before() == Some(id))
    }

    /// Why the held ticket can't land where the pointer is.
    pub(super) fn blocked(&self) -> Option<String> {
        self.target.as_ref()?.blocked().cloned()
    }
}

/// A view a ticket can be dragged over.
pub(super) trait TicketDrag: Render + Sized {
    type Target: Spot;

    fn dragging(&self) -> &Dragging<Self::Target>;
    fn dragging_mut(&mut self) -> &mut Dragging<Self::Target>;
    /// Where `drag` would land with the pointer at `position`.
    fn target_at(&self, drag: &DragTicket, position: Point<Pixels>) -> Option<Self::Target>;
    /// How fast the view scrolls with the pointer at `position`.
    fn scroll_velocity(&self, position: Point<Pixels>) -> Point<Pixels>;
    fn scroll_by(&mut self, velocity: Point<Pixels>);
    /// Moves `drag` to `target`, which isn't blocked.
    fn drop_at(
        &mut self,
        drag: &DragTicket,
        target: Self::Target,
        window: &mut Window,
        cx: &mut Context<Self>,
    );

    /// Finds the held ticket's target again, as the view may have changed
    /// under the pointer.
    fn retarget(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(drag) = self.dragging().ticket.clone() {
            self.dragging_mut().target = self.target_at(&drag, window.mouse_position());
            self.update_cursor(window, cx);
        }
    }

    fn update_cursor(&self, window: &mut Window, cx: &mut Context<Self>) {
        let cursor = if self
            .dragging()
            .target
            .as_ref()
            .is_some_and(|target| target.blocked().is_none())
        {
            CursorStyle::ClosedHand
        } else {
            CursorStyle::OperationNotAllowed
        };
        if cx.active_drag_cursor_style() != Some(cursor) {
            cx.set_active_drag_cursor_style(cursor, window);
        }
    }

    fn drag_moved(&mut self, drag: DragTicket, window: &mut Window, cx: &mut Context<Self>) {
        let target = self.target_at(&drag, window.mouse_position());
        let dragging = self.dragging_mut();
        dragging.ticket = Some(drag);
        if target != dragging.target {
            dragging.target = target;
            cx.notify();
        }
        self.update_cursor(window, cx);
        if !self.dragging().scrolling
            && self.scroll_velocity(window.mouse_position()) != point(px(0.), px(0.))
        {
            self.dragging_mut().scrolling = true;
            self.scroll_frame(window, cx);
        }
    }

    fn clear_drag(&mut self, cx: &mut Context<Self>) {
        let dragging = self.dragging_mut();
        dragging.ticket = None;
        dragging.target = None;
        dragging.scrolling = false;
        cx.notify();
    }

    fn scroll_frame(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let generation = self.dragging().generation;
        cx.on_next_frame(window, move |this, window, cx| {
            if this.dragging().generation == generation && this.scroll_step(window, cx) {
                this.scroll_frame(window, cx);
            }
        });
        cx.notify();
    }

    /// Scrolls one frame's worth, while the pointer stays near an edge.
    fn scroll_step(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(drag) = self
            .dragging()
            .ticket
            .clone()
            .filter(|_| cx.has_active_drag())
        else {
            self.clear_drag(cx);
            return false;
        };
        let velocity = self.scroll_velocity(window.mouse_position());
        if velocity == point(px(0.), px(0.)) {
            self.dragging_mut().scrolling = false;
            return false;
        }
        self.scroll_by(velocity);
        self.dragging_mut().target = self.target_at(&drag, window.mouse_position());
        cx.notify();
        true
    }
}

/// Lets `surface` pick up `drag`, with what `preview` draws following the
/// pointer.
pub(super) fn draggable<V: TicketDrag, E: StatefulInteractiveElement, P: Render>(
    surface: E,
    drag: DragTicket,
    cx: &Context<V>,
    preview: impl Fn(&DragTicket, &mut Window) -> P + 'static,
) -> E {
    let view = cx.weak_entity();
    surface.on_drag(drag, move |drag, _, window, cx| {
        let preview = preview(drag, window);
        let release = view.clone();
        let generation = view
            .update(cx, |view, _| {
                let dragging = view.dragging_mut();
                dragging.generation += 1;
                dragging.generation
            })
            .unwrap_or_default();
        cx.new(|cx| {
            cx.on_release(move |_, cx| {
                cx.defer(move |cx| {
                    release
                        .update(cx, |view, cx| {
                            if view.dragging().generation == generation {
                                view.clear_drag(cx);
                            }
                        })
                        .ok();
                });
            })
            .detach();
            preview
        })
    })
}

/// Lets a ticket dragged over `zone` follow the pointer and drop.
pub(super) fn drop_zone<V: TicketDrag, E: InteractiveElement>(zone: E, cx: &Context<V>) -> E {
    let can_drop = cx.weak_entity();
    zone.on_drag_move(
        cx.listener(|this, event: &DragMoveEvent<DragTicket>, window, cx| {
            this.drag_moved(event.drag(cx).clone(), window, cx);
        }),
    )
    .can_drop(move |value, window, cx| {
        let Some(drag) = value.downcast_ref::<DragTicket>() else {
            return false;
        };
        can_drop
            .read_with(cx, |view, _| {
                view.target_at(drag, window.mouse_position())
                    .is_some_and(|target| target.blocked().is_none())
            })
            .unwrap_or(false)
    })
    .on_drop(cx.listener(|this, drag: &DragTicket, window, cx| {
        let target = this.target_at(drag, window.mouse_position());
        this.clear_drag(cx);
        if let Some(target) = target.filter(|target| target.blocked().is_none()) {
            this.drop_at(drag, target, window, cx);
        }
    }))
}

/// Escape puts the held ticket back.
pub(super) fn escape_cancels<V: TicketDrag>(
    cx: &Context<V>,
) -> impl Fn(&KeyDownEvent, &mut Window, &mut App) + 'static {
    cx.listener(|this, event: &KeyDownEvent, window, cx| {
        if event.keystroke.key == "escape" && cx.has_active_drag() {
            cx.stop_active_drag(window);
            this.clear_drag(cx);
            cx.stop_propagation();
        }
    })
}

/// How fast a drag scrolls near an edge: towards it within 32px of `min` or
/// `max`, else not at all.
pub(super) fn edge_velocity(p: Pixels, min: Pixels, max: Pixels) -> Pixels {
    if p < min + px(32.) {
        -px(10.)
    } else if p > max - px(32.) {
        px(10.)
    } else {
        px(0.)
    }
}

/// Why the dragged ticket can't drop where the pointer is, at the bottom left
/// of the view it drags over.
pub(super) fn blocked_toast(reason: String, theme: &Theme) -> Div {
    h_flex()
        .absolute()
        .bottom_3()
        .left_4()
        .gap_2()
        .px_3()
        .py_2()
        .rounded(theme.radius_lg)
        .border_1()
        .border_color(theme.border)
        .bg(theme.popover)
        .shadow_md()
        .text_xs()
        .text_color(theme.popover_foreground)
        .child(
            Icon::new(IconName::CircleAlert)
                .xsmall()
                .text_color(theme.muted_foreground),
        )
        .child(reason)
}
