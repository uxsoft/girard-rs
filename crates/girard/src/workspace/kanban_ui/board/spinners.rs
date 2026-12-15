//! The In progress spinners, turned by a view of their own over the
//! cached board so they don't redraw it.

use super::*;

/// An In progress spinner's place on screen, as the board last laid it out.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct SpinnerSlot {
    pub(super) bounds: Bounds<Pixels>,
    /// The part of it that shows, inside its column and the board.
    pub(super) clip: Bounds<Pixels>,
    pub(super) color: Hsla,
}

/// Where the board's visible cards want a spinner. The board's render empties
/// it and its cards' marks fill it as they're laid out, so it stays as is
/// while the cached board is reused.
#[derive(Clone, Default)]
pub(in crate::workspace::kanban_ui) struct SpinnerSlots(pub(super) Rc<RefCell<Vec<SpinnerSlot>>>);

impl SpinnerSlots {
    /// Forgets the places, before the view records them again.
    pub(in crate::workspace::kanban_ui) fn clear(&self) {
        self.0.borrow_mut().clear();
    }

    /// A spinner's empty place, recorded when it shows.
    pub(in crate::workspace::kanban_ui) fn slot(&self, color: Hsla) -> impl IntoElement {
        let slots = self.0.clone();
        canvas(
            move |bounds, window, _| {
                let clip = window.content_mask().bounds.intersect(&bounds);
                if !clip.is_empty() {
                    slots.borrow_mut().push(SpinnerSlot {
                        bounds,
                        clip,
                        color,
                    });
                }
            },
            |_, _, _, _| {},
        )
        .size_full()
    }
}

/// Turns the board's In progress spinners over it. A view beside the cached
/// board rather than in it, so turning them redraws only this, not the board.
pub(in crate::workspace::kanban_ui) struct BoardSpinners {
    pub(super) slots: SpinnerSlots,
    pub(super) ticker: design::SpinTicker,
}

impl BoardSpinners {
    pub(in crate::workspace::kanban_ui) fn new(slots: SpinnerSlots) -> Self {
        Self {
            slots,
            ticker: design::SpinTicker::default(),
        }
    }
}

impl Render for BoardSpinners {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let slots = self.slots.0.clone();
        let this = cx.weak_entity();
        // Read once the board is laid out, which may have moved them.
        div().absolute().inset_0().child(
            canvas(
                move |_, window, cx| {
                    let slots = slots.borrow().clone();
                    this.update(cx, |this, cx| this.ticker.spin(!slots.is_empty(), cx))
                        .ok();
                    slots
                        .into_iter()
                        .map(|slot| {
                            let mut spinner = div()
                                .size(slot.bounds.size.width)
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(design::stepped_spinner(slot.color))
                                .into_any_element();
                            window.with_content_mask(
                                Some(ContentMask { bounds: slot.clip }),
                                |window| {
                                    spinner.prepaint_as_root(
                                        slot.bounds.origin,
                                        slot.bounds.size.map(AvailableSpace::Definite),
                                        window,
                                        cx,
                                    )
                                },
                            );
                            (slot.clip, spinner)
                        })
                        .collect::<Vec<_>>()
                },
                |_, spinners, window, cx| {
                    for (clip, mut spinner) in spinners {
                        window.with_content_mask(Some(ContentMask { bounds: clip }), |window| {
                            spinner.paint(window, cx)
                        });
                    }
                },
            )
            .size_full(),
        )
    }
}
