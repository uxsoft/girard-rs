//! The main pane's header, the same in every view: a band saying where you
//! are, with the resource meter and the canvas toggle at its end, and under
//! it a toolbar with what the view can do.

use super::kanban_ui::resource_meter::{AgentSource, ResourceMeter};
use super::*;
use crate::design::px;
use gpui_kit::component::button::Button;

/// How much the header has room for, by the main pane's width.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Room {
    /// The canvas takes most of the window: counts and icons only.
    Narrow,
    /// Tools are icons, and the meter has its numbers without the bars.
    Compact,
    /// Tools have their labels.
    Regular,
    /// Labels fit beside a ticket's details.
    #[default]
    Wide,
}

impl Room {
    fn for_width(width: Pixels) -> Self {
        if width >= px(1240.) {
            Self::Wide
        } else if width >= px(920.) {
            Self::Regular
        } else if width >= px(640.) {
            Self::Compact
        } else {
            Self::Narrow
        }
    }

    /// Whether tools show their labels.
    pub fn labels(self) -> bool {
        self >= Self::Regular
    }
}

/// The band's room as last laid out. Views notify when it changes, not at
/// every pixel of a drag.
#[derive(Default)]
pub(crate) struct HeaderRoom(Room);

impl HeaderRoom {
    /// Only updates `this` for a change: an update alone has the views that
    /// read it drawn again.
    fn fit(this: &Entity<Self>, width: Pixels, cx: &mut App) {
        let room = Room::for_width(width);
        if this.read(cx).0 != room {
            this.update(cx, |this, cx| {
                this.0 = room;
                cx.notify();
            });
        }
    }

    pub fn get(&self) -> Room {
        self.0
    }
}

/// What every view's header shares.
#[derive(Clone)]
pub(crate) struct MainHeader {
    meter: Entity<ResourceMeter>,
    room: Entity<HeaderRoom>,
    workspace: WeakEntity<Workspace>,
}

impl MainHeader {
    pub(super) fn new(agents: AgentSource, workspace: WeakEntity<Workspace>, cx: &mut App) -> Self {
        let room = cx.new(|_| HeaderRoom::default());
        let meter = cx.new(|_| ResourceMeter::new(agents, room.clone(), workspace.clone()));
        Self {
            meter,
            room,
            workspace,
        }
    }

    /// A header whose meter always shows `reading`: for tests.
    #[cfg(test)]
    pub(super) fn fixed(reading: super::kanban_ui::resource_meter::Reading, cx: &mut App) -> Self {
        let room = cx.new(|_| HeaderRoom::default());
        let meter = cx.new(|_| ResourceMeter::fixed(reading, room.clone()));
        Self {
            meter,
            room,
            workspace: WeakEntity::new_invalid(),
        }
    }

    pub(super) fn meter(&self) -> &Entity<ResourceMeter> {
        &self.meter
    }

    /// For cached views to observe: they don't redraw by themselves when the
    /// pane's width changes what fits.
    pub fn room_entity(&self) -> &Entity<HeaderRoom> {
        &self.room
    }

    pub fn room(&self, cx: &App) -> Room {
        self.room.read(cx).get()
    }

    /// The header band: `crumbs`, then the meter, and the canvas toggle
    /// unless the canvas is open, which has its own.
    pub fn band(&self, crumbs: impl IntoElement, canvas_open: bool, cx: &App) -> Div {
        let room = self.room.clone();
        design::header_bar(cx)
            .px_2()
            .relative()
            .child(
                canvas(
                    move |bounds, _, cx| {
                        HeaderRoom::fit(&room, bounds.size.width, cx);
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full(),
            )
            .child(crumbs)
            .child(self.meter.clone())
            .when(!canvas_open, |band| {
                let workspace = self.workspace.clone();
                band.child(
                    canvas_panel::canvas_toggle_button(false).on_click(move |_, _, cx| {
                        workspace.update(cx, |w, cx| w.toggle_canvas(cx)).ok();
                    }),
                )
            })
    }
}

/// The widest a crumb's name gets, so a long one leaves room for the view's.
pub(crate) const CRUMB_WIDTH: f32 = 180.;

/// Where the view is: the start of the band, taking the room that's left.
pub(crate) fn crumbs() -> Div {
    h_flex()
        .flex_1()
        .min_w_0()
        .overflow_hidden()
        .gap_1()
        .text_sm()
}

/// What a crumb shows: its picture and its name, muted and at most `width` px
/// wide. An empty name takes no room beside the picture.
pub(crate) fn crumb_label(
    picture: Option<AnyElement>,
    name: impl Into<SharedString>,
    width: f32,
    cx: &App,
) -> Div {
    let name = Some(name.into()).filter(|name| !name.is_empty());
    h_flex()
        .gap_1p5()
        .font_medium()
        .text_color(cx.theme().muted_foreground)
        .children(picture)
        .children(name.map(|name| div().max_w(px(width)).truncate().child(name)))
}

/// A crumb that only says where this is.
pub(crate) fn crumb(picture: Option<AnyElement>, name: impl Into<SharedString>, cx: &App) -> Div {
    crumb_label(picture, name, CRUMB_WIDTH, cx)
        .flex_shrink_0()
        .h(px(design::COMPACT_CONTROL))
        .px_1p5()
}

/// A crumb that opens what its [`crumb_label`] names.
pub(crate) fn crumb_button(id: &'static str, label: Div) -> Button {
    design::compact_button(id)
        .ghost()
        .small()
        .flex_shrink_0()
        .px_1p5()
        .child(label)
}

pub(crate) fn crumb_icon(icon: Lucide) -> AnyElement {
    Icon::new(icon)
        .size(px(design::ROW_ICON))
        .into_any_element()
}

pub(crate) fn crumb_separator(cx: &App) -> Icon {
    Icon::new(Lucide::ChevronRight)
        .xsmall()
        .text_color(cx.theme().muted_foreground)
}

/// The last crumb, the view's own name, which gives way first.
pub(crate) fn crumb_title(title: impl Into<SharedString>) -> Div {
    div()
        .min_w_0()
        .px_1p5()
        .font_semibold()
        .truncate()
        .child(title.into())
}

/// A conversation's state after its title: a mark and a word.
pub(crate) fn status(label: impl Into<SharedString>, mark: Div, cx: &App) -> Div {
    h_flex()
        .flex_shrink_0()
        .gap_1p5()
        .text_xs()
        .text_color(cx.theme().muted_foreground)
        .child(mark.size(px(7.)).rounded_full())
        .child(label.into())
}

/// The row under the band with what the view can do.
pub(crate) fn toolbar(cx: &App) -> Div {
    let theme = cx.theme();
    h_flex()
        .h(px(design::TOOLBAR_HEIGHT))
        .flex_shrink_0()
        .px_2()
        .gap_1()
        .overflow_hidden()
        .bg(theme.background)
        .border_b_1()
        .border_color(theme.border)
}

/// One of the toolbar's tools. Without `labelled` it is only its icon, so
/// callers always give it a tooltip.
pub(crate) fn tool(
    id: &'static str,
    icon: impl Into<Icon>,
    label: impl Into<SharedString>,
    labelled: bool,
) -> Button {
    let label = label.into();
    design::compact_button(id)
        .small()
        .ghost()
        .flex_shrink_0()
        .icon(icon.into())
        .accessibility_label(label.clone())
        .when(labelled, |button| button.label(label))
}

/// Between groups of tools.
pub(crate) fn tool_divider(cx: &App) -> Div {
    div()
        .w(px(1.))
        .h(px(18.))
        .mx_1()
        .flex_shrink_0()
        .bg(cx.theme().border)
}

/// Pushes what follows to the toolbar's end.
pub(crate) fn toolbar_gap() -> Div {
    div().flex_1()
}

/// Quiet text at the toolbar's end.
pub(crate) fn toolbar_note(text: impl Into<SharedString>, cx: &App) -> Div {
    div()
        .min_w_0()
        .px_1()
        .truncate()
        .text_xs()
        .text_color(cx.theme().muted_foreground)
        .child(text.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn room_follows_the_panes_width() {
        for (width, room, labels) in [
            (design::MAIN_MIN_WIDTH, Room::Narrow, false),
            (640., Room::Compact, false),
            (920., Room::Regular, true),
            (1240., Room::Wide, true),
        ] {
            assert_eq!(Room::for_width(px(width)), room, "{width}");
            assert_eq!(room.labels(), labels, "{width}");
        }
    }
}
