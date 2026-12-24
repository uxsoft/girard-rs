//! This run's side chats: opened by `/btw` and the command palette, one at
//! a time in a floating panel over the main pane, the rest minimised to
//! chips in its bottom right, and forgotten when Girard quits. Only where
//! the panel was dragged to is saved.

use super::side_chat_chip::SideChatChip;
use super::side_chat_sheet::{Anchor, SideChatSheet};
use super::*;
use crate::side_chat::{self, Scope, SideChat, digest};
use crate::store::SideChatFrame;
use gpui_kit::component::tooltip::Tooltip;
use std::cell::Cell;

/// The widest the sheet gets in its default place.
const SHEET_WIDTH: f32 = 760.;
/// Room left for the composer under a sheet that sits over it, until the
/// composer has been measured.
const COMPOSER_ROOM: f32 = 124.;
/// The gap between a sheet and the composer under it.
const COMPOSER_GAP: f32 = 8.;
/// The least a sheet over the composer keeps of its height.
const SHEET_MIN_HEIGHT: f32 = 160.;
/// The smallest a dragged panel gets.
pub(super) const FRAME_MIN_WIDTH: f32 = 360.;
pub(super) const FRAME_MIN_HEIGHT: f32 = 220.;
/// How much of a panel's width stays in the pane however far it is dragged.
const FRAME_KEEP: f32 = 120.;
/// The panel's header, which stays in the pane so it can be dragged back.
const FRAME_HEADER: f32 = 44.;
/// The grab zones along the panel's edges and at its corners.
const EDGE_GRAB: f32 = 6.;
const CORNER_GRAB: f32 = 12.;
/// The most chips shown before the rest fold into "+N".
const MAX_CHIPS: usize = 3;
/// Chips' distance from the pane's edges.
const CHIP_MARGIN: f32 = 16.;
/// A chip's height.
pub(super) const CHIP_HEIGHT: f32 = 28.;

/// A chat and its sheet, with what the workspace needs of the sheet kept
/// beside it: the workspace never reads a sheet, which may be the one
/// calling it (gpui panics on reading an entity that is being updated).
#[derive(Clone)]
struct Slot {
    id: u64,
    chat: Entity<SideChat>,
    input: Entity<TextareaState>,
    sheet: Entity<SideChatSheet>,
    chip: Entity<SideChatChip>,
}

/// An edge or corner of the panel being dragged.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Edge {
    Top,
    Bottom,
    Left,
    Right,
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

impl Edge {
    const ALL: [Edge; 8] = [
        Edge::Top,
        Edge::Bottom,
        Edge::Left,
        Edge::Right,
        Edge::TopLeft,
        Edge::TopRight,
        Edge::BottomLeft,
        Edge::BottomRight,
    ];

    fn left(self) -> bool {
        matches!(self, Edge::Left | Edge::TopLeft | Edge::BottomLeft)
    }
    fn right(self) -> bool {
        matches!(self, Edge::Right | Edge::TopRight | Edge::BottomRight)
    }
    fn top(self) -> bool {
        matches!(self, Edge::Top | Edge::TopLeft | Edge::TopRight)
    }
    fn bottom(self) -> bool {
        matches!(self, Edge::Bottom | Edge::BottomLeft | Edge::BottomRight)
    }

    fn name(self) -> &'static str {
        match self {
            Edge::Top => "top",
            Edge::Bottom => "bottom",
            Edge::Left => "left",
            Edge::Right => "right",
            Edge::TopLeft => "top-left",
            Edge::TopRight => "top-right",
            Edge::BottomLeft => "bottom-left",
            Edge::BottomRight => "bottom-right",
        }
    }

    fn cursor(self) -> CursorStyle {
        match self {
            Edge::Top | Edge::Bottom => CursorStyle::ResizeUpDown,
            Edge::Left | Edge::Right => CursorStyle::ResizeLeftRight,
            Edge::TopLeft | Edge::BottomRight => CursorStyle::ResizeUpLeftDownRight,
            Edge::TopRight | Edge::BottomLeft => CursorStyle::ResizeUpRightDownLeft,
        }
    }
}

/// Dragging the panel by its header. Where in the header it was grabbed is
/// written when the drag starts, so the panel keeps that spot under the
/// pointer.
#[derive(Clone)]
pub(crate) struct SideChatMove(pub(super) Rc<Cell<Point<Pixels>>>);

impl Render for SideChatMove {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        Empty
    }
}

/// Dragging one of the panel's edges or corners.
#[derive(Clone)]
pub(crate) struct SideChatResize(Edge);

impl Render for SideChatResize {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        Empty
    }
}

/// What a drag under way does, and the panel as it began.
#[derive(Clone, Copy, Debug)]
enum FrameDragKind {
    Move,
    Resize(Edge),
}

#[derive(Clone, Copy, Debug)]
struct FrameDrag {
    start: SideChatFrame,
}

pub(crate) struct SideChats {
    /// Each chat's slot; its sheet keeps its draft while minimised. Newest
    /// last. Every chat but the shown one is a chip.
    sheets: Vec<Slot>,
    shown: Option<(Slot, Anchor)>,
    next_id: u64,
    /// The session composer's height as last drawn, in pixels.
    composer_room: Rc<Cell<f32>>,
    /// The main pane and the shown sheet, as last drawn.
    pane_bounds: Rc<Cell<Bounds<Pixels>>>,
    sheet_bounds: Rc<Cell<Bounds<Pixels>>>,
    /// The chips' row, as last drawn.
    chips_bounds: Rc<Cell<Bounds<Pixels>>>,
    /// Where the header was grabbed, for the drag under way.
    grab: Rc<Cell<Point<Pixels>>>,
    /// The panel has been dragged from its default place; the sheets read it
    /// to offer putting it back.
    floating: Rc<Cell<bool>>,
    drag: Option<FrameDrag>,
}

impl Default for SideChats {
    fn default() -> Self {
        Self {
            sheets: Vec::new(),
            shown: None,
            next_id: 0,
            composer_room: Rc::new(Cell::new(COMPOSER_ROOM)),
            pane_bounds: Rc::default(),
            sheet_bounds: Rc::default(),
            chips_bounds: Rc::default(),
            grab: Rc::default(),
            floating: Rc::default(),
            drag: None,
        }
    }
}

impl SideChats {
    pub(super) fn composer_room(&self) -> Rc<Cell<f32>> {
        self.composer_room.clone()
    }
}

/// Measures the session composer, so a sheet over it ends above it; a
/// change draws the window again.
pub(super) fn composer_height_probe(room: Rc<Cell<f32>>) -> impl IntoElement {
    canvas(
        move |bounds, window, _| {
            let now = f32::from(bounds.size.height);
            if (room.replace(now) - now).abs() > 0.5 {
                window.refresh();
            }
        },
        |_, _, _, _| {},
    )
    .absolute()
    .size_full()
}

/// Keeps the bounds of what it fills in `into`, drawing again when they
/// change. Pinned to the top left: an absolute child left where it would
/// flow sits after its siblings.
fn bounds_probe(into: Rc<Cell<Bounds<Pixels>>>) -> impl IntoElement {
    canvas(
        move |bounds, window, _| {
            if into.replace(bounds) != bounds {
                window.refresh();
            }
        },
        |_, _, _, _| {},
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

/// `frame` kept usable in a pane `pane` big (in units): no smaller than the
/// minimum (or the pane, if that is smaller), its header in the pane and
/// at least [`FRAME_KEEP`] of its width on screen.
pub(super) fn clamp_frame(frame: SideChatFrame, pane: (f32, f32)) -> SideChatFrame {
    let (pw, ph) = (pane.0.max(1.), pane.1.max(1.));
    let w = frame.w.max(FRAME_MIN_WIDTH.min(pw)).min(pw);
    let h = frame.h.max(FRAME_MIN_HEIGHT.min(ph)).min(ph);
    let keep = FRAME_KEEP.min(w);
    let x = frame.x.clamp(keep - w, pw - keep);
    let y = frame.y.clamp(0., (ph - FRAME_HEADER).max(0.));
    SideChatFrame { x, y, w, h }
}

/// `start` with its `edge` dragged to `pointer` (units, from the pane's
/// top left), the opposite edges staying put.
pub(super) fn resize_frame(start: SideChatFrame, edge: Edge, pointer: (f32, f32)) -> SideChatFrame {
    let mut f = start;
    let (right, bottom) = (start.x + start.w, start.y + start.h);
    if edge.left() {
        f.x = pointer.0.min(right - FRAME_MIN_WIDTH);
        f.w = right - f.x;
    }
    if edge.right() {
        f.w = (pointer.0 - start.x).max(FRAME_MIN_WIDTH);
    }
    if edge.top() {
        f.y = pointer.1.max(0.).min(bottom - FRAME_MIN_HEIGHT);
        f.h = bottom - f.y;
    }
    if edge.bottom() {
        f.h = (pointer.1 - start.y).max(FRAME_MIN_HEIGHT);
    }
    f
}

/// `units` on screen, small ones too: [`design::px`] leaves lengths of a
/// unit or less alone, as hairlines, which a frame's place isn't.
fn zoomed(units: f32) -> Pixels {
    gpui_kit::px(units * design::percent() as f32 / 100.)
}

/// `bounds` in units, from `pane`'s top left.
fn frame_of(bounds: Bounds<Pixels>, pane: Bounds<Pixels>) -> SideChatFrame {
    SideChatFrame {
        x: design::units(bounds.left() - pane.left()),
        y: design::units(bounds.top() - pane.top()),
        w: design::units(bounds.size.width),
        h: design::units(bounds.size.height),
    }
}

/// A chat as the command palette lists it.
pub(crate) struct SideChatEntry {
    pub id: u64,
    pub title: String,
    /// The session's title, for a `/btw` chat.
    pub about: Option<String>,
    pub opened: std::time::Instant,
}

impl Workspace {
    /// Opens a chat about `session` (or about nothing), asking `first` when
    /// it isn't empty. `/btw` with nothing to ask reopens the session's
    /// latest chat.
    pub(crate) fn open_side_chat(
        &mut self,
        session: Option<Entity<Session>>,
        first: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let first = first.trim().to_string();
        if first.is_empty()
            && let Some(session) = &session
        {
            let id = session.read(cx).id().to_string();
            let latest = self
                .side_chats
                .sheets
                .iter()
                .rev()
                .find(|s| s.chat.read(cx).session_id() == Some(id.as_str()))
                .cloned();
            if let Some(slot) = latest {
                self.show_sheet(slot, window, cx);
                return;
            }
        }
        let (scope, digest, prefer) = match &session {
            Some(session) => {
                let r = &session.read(cx).record;
                (
                    Scope::Session {
                        session_id: r.id.clone(),
                        title: r.title.clone(),
                    },
                    Some(digest::digest(r.items.peek().iter(), digest::BUDGET_CHARS)),
                    Some(r.setup.provider.clone()),
                )
            }
            None => (Scope::Free, None, None),
        };
        let model =
            side_chat::default_choice(&self.hub.read(cx).side_chat_choices(), prefer.as_deref());
        self.side_chats.next_id += 1;
        let id = self.side_chats.next_id;
        let chat = cx.new(|_| SideChat::new(id, scope, digest, model));
        let (hub, workspace) = (self.hub.clone(), cx.weak_entity());
        let (grab, floating) = (
            self.side_chats.grab.clone(),
            self.side_chats.floating.clone(),
        );
        let sheet = cx.new(|cx| {
            SideChatSheet::new(
                chat.clone(),
                hub,
                workspace.clone(),
                grab,
                floating,
                window,
                cx,
            )
        });
        let chip = cx.new(|cx| SideChatChip::new(chat.clone(), workspace, cx));
        // Just made, so nothing is updating it.
        let input = sheet.read(cx).input();
        let slot = Slot {
            id,
            chat: chat.clone(),
            input,
            sheet,
            chip,
        };
        self.side_chats.sheets.push(slot.clone());
        self.show_sheet(slot, window, cx);
        if !first.is_empty() {
            chat.update(cx, |c, cx| c.send(first, cx));
        }
    }

    /// Shows the chat with `id` again, minimising the one shown. One already
    /// shown takes the focus back and moves over its session's composer if
    /// that is in view again. Nothing happens for a chat that is gone.
    pub(crate) fn show_side_chat(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let slot = self.side_chats.sheets.iter().find(|s| s.id == id).cloned();
        if let Some(slot) = slot {
            self.show_sheet(slot, window, cx);
        }
    }

    /// Shrinks the chat with `id` to its chip, if it is the one shown; it
    /// keeps going.
    pub(crate) fn minimize_side_chat(
        &mut self,
        id: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self
            .side_chats
            .shown
            .as_ref()
            .is_some_and(|(s, _)| s.id == id)
        {
            self.side_chats.shown = None;
            self.focus_composer(window, cx);
            cx.notify();
        }
    }

    /// Forgets the chat with `id`, stopping whatever it was doing. Nothing
    /// happens for one already gone, as a second click on ✕ finds it.
    pub(crate) fn discard_side_chat(
        &mut self,
        id: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let chats = &mut self.side_chats;
        let Some(ix) = chats.sheets.iter().position(|s| s.id == id) else {
            return;
        };
        let slot = chats.sheets.remove(ix);
        if chats.shown.as_ref().is_some_and(|(s, _)| s.id == id) {
            chats.shown = None;
            self.focus_composer(window, cx);
        }
        // Stop it now, rather than whenever the last handle to it goes.
        slot.chat.update(cx, |c, cx| c.cancel(cx));
        cx.notify();
    }

    /// Puts the panel back in its default place, for every chat.
    pub(crate) fn reset_side_chat_frame(&mut self, cx: &mut Context<Self>) {
        self.side_chats.drag = None;
        if self.settings.ui.side_chat_frame.take().is_some() {
            self.save_settings();
        }
        self.sync_side_chat_floating(cx);
        cx.notify();
    }

    /// Tells the sheets whether the panel has been dragged, so the shown one
    /// offers putting it back. Never called from inside a sheet.
    fn sync_side_chat_floating(&mut self, cx: &mut Context<Self>) {
        let floating = self.settings.ui.side_chat_frame.is_some();
        if self.side_chats.floating.replace(floating) != floating
            && let Some((slot, _)) = &self.side_chats.shown
        {
            slot.sheet.update(cx, |_, cx| cx.notify());
        }
    }

    /// Follows a drag of the panel's header or an edge to `pointer`, in the
    /// pane `pane`.
    fn drag_side_chat(
        &mut self,
        kind: FrameDragKind,
        pointer: Point<Pixels>,
        pane: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let cursor = match kind {
            FrameDragKind::Move => CursorStyle::ClosedHand,
            FrameDragKind::Resize(edge) => edge.cursor(),
        };
        if cx.active_drag_cursor_style() != Some(cursor) {
            cx.set_active_drag_cursor_style(cursor, window);
        }
        let pane_units = (
            design::units(pane.size.width),
            design::units(pane.size.height),
        );
        let start = match self.side_chats.drag {
            Some(drag) => drag.start,
            None => {
                // From the panel as drawn: a saved frame is clamped to a
                // pane that may have shrunk since.
                let start = match self.settings.ui.side_chat_frame {
                    Some(saved) => clamp_frame(saved, pane_units),
                    None => frame_of(self.side_chats.sheet_bounds.get(), pane),
                };
                self.side_chats.drag = Some(FrameDrag { start });
                start
            }
        };
        let at = (
            design::units(pointer.x - pane.left()),
            design::units(pointer.y - pane.top()),
        );
        let frame = match kind {
            FrameDragKind::Move => {
                // The header sits inside the sheet's 1px border, a
                // hairline that zoom doesn't scale.
                let grab = self.side_chats.grab.get()
                    + gpui_kit::point(gpui_kit::px(1.), gpui_kit::px(1.));
                SideChatFrame {
                    x: at.0 - design::units(grab.x),
                    y: at.1 - design::units(grab.y),
                    ..start
                }
            }
            FrameDragKind::Resize(edge) => {
                let slip = self.side_chats.grab.get();
                let at = (at.0 - design::units(slip.x), at.1 - design::units(slip.y));
                resize_frame(start, edge, at)
            }
        };
        self.settings.ui.side_chat_frame = Some(clamp_frame(frame, pane_units));
        self.sync_side_chat_floating(cx);
        cx.notify();
    }

    /// Ends a drag of the panel, saving where it landed.
    fn finish_side_chat_drag(&mut self, cx: &mut Context<Self>) {
        if self.side_chats.drag.take().is_some() {
            self.save_settings();
            cx.notify();
        }
    }

    /// Ends a drag of the panel let go outside the pane.
    pub(super) fn drop_abandoned_side_chat_drag(&mut self, cx: &mut Context<Self>) {
        if !cx.has_active_drag() {
            self.finish_side_chat_drag(cx);
        }
    }

    /// Puts `answer` in the composer of the session it came from, as a quote
    /// to send on, and minimises the chat.
    pub(crate) fn steer_with_side_answer(
        &mut self,
        session_id: &str,
        answer: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(session) = self.session_by_id(session_id, cx) else {
            window.push_notification("That session is closed.", cx);
            return;
        };
        if session.read(cx).read_only() {
            window.push_notification("That session can't take messages.", cx);
            return;
        }
        if self.active.as_ref() != Some(&session) {
            self.activate(session, window, cx);
        }
        let quoted: String = answer.trim().lines().map(|l| format!("> {l}\n")).collect();
        let draft = self.composer.read(cx).value().to_string();
        let text = if draft.trim().is_empty() {
            format!("{quoted}\n")
        } else {
            format!("{}\n\n{quoted}\n", draft.trim_end())
        };
        self.composer
            .update(cx, |c, cx| c.set_value(text, window, cx));
        self.side_chats.shown = None;
        self.focus_composer(window, cx);
        cx.notify();
    }

    /// This run's chats, newest first.
    pub(crate) fn side_chat_entries(&self, cx: &App) -> Vec<SideChatEntry> {
        self.side_chats
            .sheets
            .iter()
            .rev()
            .map(|s| {
                let c = s.chat.read(cx);
                SideChatEntry {
                    id: c.id,
                    title: c.label(),
                    about: match &c.scope {
                        Scope::Session { title, .. } => Some(title.clone()),
                        Scope::Free => None,
                    },
                    opened: c.opened_at,
                }
            })
            .collect()
    }

    /// Shows `slot`'s sheet: over the composer when its session is in view,
    /// else centred, unless the panel has been dragged somewhere.
    fn show_sheet(&mut self, slot: Slot, window: &mut Window, cx: &mut Context<Self>) {
        let session_id = slot.chat.read(cx).session_id().map(str::to_string);
        let in_view = matches!(
            (&session_id, self.pane()),
            (Some(id), MainPane::Session(s)) if s.read(cx).id() == id
        );
        let anchor = if in_view {
            Anchor::OverComposer
        } else {
            Anchor::Centered
        };
        slot.input.update(cx, |i, cx| i.focus(window, cx));
        self.side_chats.shown = Some((slot, anchor));
        self.sync_side_chat_floating(cx);
        cx.notify();
    }

    /// Notes on `chat` whether its session is still there, as it can be
    /// archived or deleted while the chat is shown. (The sheet notes what
    /// the user has seen of it, as it redraws for every answer.)
    fn mark_shown_chat(&self, chat: &Entity<SideChat>, cx: &mut Context<Self>) {
        let gone = chat
            .read(cx)
            .session_id()
            .map(str::to_string)
            .is_some_and(|id| self.session_by_id(&id, cx).is_none());
        if chat.read(cx).session_gone != gone {
            chat.update(cx, |c, cx| {
                c.session_gone = gone;
                cx.notify();
            });
        }
    }

    /// The main pane, with the shown chat's panel and the other chats'
    /// chips over it.
    pub(super) fn render_main_with_side_chat(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let main = self.render_main(window, cx);
        let chips = self.side_chat_chips(cx);
        let shown = self.side_chats.shown.clone();
        if shown.is_none() && chips.is_none() {
            return main;
        }
        let panel = shown.map(|(slot, anchor)| self.side_chat_panel(slot, anchor, cx));
        // No id: one would change the ids of everything in the pane, and
        // with them its scroll offsets and animations, whenever a chat
        // opens or the last goes.
        let pane = div()
            .relative()
            .flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .child(main)
            .child(bounds_probe(self.side_chats.pane_bounds.clone()))
            .on_drag_move(
                cx.listener(|this, e: &DragMoveEvent<SideChatMove>, window, cx| {
                    this.drag_side_chat(FrameDragKind::Move, e.event.position, e.bounds, window, cx)
                }),
            )
            .on_drag_move(
                cx.listener(|this, e: &DragMoveEvent<SideChatResize>, window, cx| {
                    let kind = FrameDragKind::Resize(e.drag(cx).0);
                    this.drag_side_chat(kind, e.event.position, e.bounds, window, cx)
                }),
            )
            .on_drop(cx.listener(|this, _: &SideChatMove, _, cx| this.finish_side_chat_drag(cx)))
            .on_drop(cx.listener(|this, _: &SideChatResize, _, cx| this.finish_side_chat_drag(cx)))
            .children(panel)
            .children(chips);
        pane.into_any_element()
    }

    /// The shown chat's sheet, where it was dragged to or in its default
    /// place, with its edges to resize it by.
    fn side_chat_panel(
        &mut self,
        slot: Slot,
        anchor: Anchor,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Slot { chat, sheet, .. } = slot;
        self.mark_shown_chat(&chat, cx);
        let sheet = div()
            .relative()
            .size_full()
            .child(sheet)
            .child(bounds_probe(self.side_chats.sheet_bounds.clone()))
            .children(Edge::ALL.map(|edge| grab_zone(edge, self.side_chats.grab.clone())));
        let pane = self.side_chats.pane_bounds.get();
        let pane_units = (
            design::units(pane.size.width),
            design::units(pane.size.height),
        );
        if let Some(frame) = self.settings.ui.side_chat_frame {
            let f = if pane.size.width > Pixels::ZERO {
                clamp_frame(frame, pane_units)
            } else {
                frame
            };
            let frame = div()
                .id("side-chat-frame")
                .absolute()
                .left(zoomed(f.x))
                .top(zoomed(f.y))
                .w(zoomed(f.w))
                .h(zoomed(f.h))
                .child(sheet);
            #[cfg(test)]
            let frame = frame.test_support();
            return frame.into_any_element();
        }
        // A `/btw` sheet over a session no longer in view moves to the
        // middle.
        let anchor = match anchor {
            Anchor::OverComposer => {
                let id = chat.read(cx).session_id().map(str::to_string);
                match (id, self.pane()) {
                    (Some(id), MainPane::Session(s)) if s.read(cx).id() == id => {
                        Anchor::OverComposer
                    }
                    _ => Anchor::Centered,
                }
            }
            a => a,
        };
        let composer_room = self.side_chats.composer_room.get() + COMPOSER_GAP;
        let frame = div()
            .id("side-chat-frame")
            .w_full()
            .max_w(design::layout_px(SHEET_WIDTH))
            .h_full()
            .child(sheet);
        #[cfg(test)]
        let frame = frame.test_support();
        let layer = div()
            .absolute()
            .left_0()
            .right_0()
            .flex()
            .justify_center()
            .px_8()
            .map(|d| match anchor {
                // As high as the pane allows over a tall composer, but
                // never over it.
                Anchor::OverComposer => d
                    .top(relative(0.18))
                    .bottom(px(composer_room))
                    .min_h(px(SHEET_MIN_HEIGHT)),
                Anchor::Centered => d.top(px(64.)).bottom(relative(0.16)),
            })
            .child(frame);
        crate::motion::enter(layer, "side-chat-enter").into_any_element()
    }

    /// The minimised chats' chips, newest on the right, the oldest past
    /// [`MAX_CHIPS`] folded into one that opens the palette's list.
    fn side_chat_chips(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let shown = self.side_chats.shown.as_ref().map(|(s, _)| s.id);
        let chips: Vec<_> = self
            .side_chats
            .sheets
            .iter()
            .filter(|s| Some(s.id) != shown)
            .map(|s| s.chip.clone())
            .collect();
        if chips.is_empty() {
            return None;
        }
        let folded = chips.len().saturating_sub(MAX_CHIPS);
        let theme = cx.theme().clone();
        let more = (folded > 0).then(|| {
            let more = h_flex()
                .id("side-chat-chips-more")
                .flex_shrink_0()
                .h(px(28.))
                .px_2p5()
                .rounded_full()
                .border_1()
                .border_color(theme.border)
                .bg(theme.popover)
                .shadow_sm()
                .text_xs()
                .text_color(theme.muted_foreground)
                .cursor_pointer()
                .hover(|s| s.bg(theme.muted))
                .tooltip(|window, cx| Tooltip::new("All open chats").build(window, cx))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(|this, _, window, cx| this.open_palette(false, window, cx)))
                .child(format!("+{folded}"));
            #[cfg(test)]
            let more = more.test_support();
            more
        });
        let in_session = matches!(self.pane(), MainPane::Session(_));
        let bottom = if in_session {
            self.side_chats.composer_room.get() + COMPOSER_GAP
        } else {
            CHIP_MARGIN
        };
        let bottom = self.chips_clear_of_panel(bottom);
        let row = h_flex()
            .id("side-chat-chips")
            .absolute()
            .right(px(CHIP_MARGIN))
            .bottom(px(bottom))
            .gap_1p5()
            .child(bounds_probe(self.side_chats.chips_bounds.clone()))
            .children(more)
            .children(chips.into_iter().skip(folded));
        #[cfg(test)]
        let row = row.test_support();
        Some(row.into_any_element())
    }
}

impl Workspace {
    /// How far up the pane's bottom the chips go: `bottom` (units), unless
    /// the shown panel would be under them there, as a sheet over the
    /// composer is: then just above the panel, if the pane has room.
    fn chips_clear_of_panel(&self, bottom: f32) -> f32 {
        let chats = &self.side_chats;
        if chats.shown.is_none() {
            return bottom;
        }
        let (pane, sheet, row) = (
            chats.pane_bounds.get(),
            chats.sheet_bounds.get(),
            chats.chips_bounds.get(),
        );
        if pane.size.width <= Pixels::ZERO || sheet.size.width <= Pixels::ZERO {
            return bottom;
        }
        let row_bottom = pane.bottom() - zoomed(bottom);
        let row_top = row_bottom - zoomed(CHIP_HEIGHT);
        // Until the row is measured, take it as reaching the pane's middle.
        let (left, right) = match row.size.width > Pixels::ZERO {
            true => (row.left(), row.right()),
            false => (pane.center().x, pane.right()),
        };
        let overlaps = sheet.left() < right
            && sheet.right() > left
            && sheet.top() < row_bottom
            && sheet.bottom() > row_top;
        let above = design::units(pane.bottom() - sheet.top()) + COMPOSER_GAP;
        let room = above + CHIP_HEIGHT <= design::units(pane.size.height);
        if overlaps && room { above } else { bottom }
    }
}

/// One of the invisible zones along the panel's edges that resize it. When
/// a drag starts it writes into `grab` how far from the panel's edge it was
/// grabbed, so the edge doesn't jump to the pointer.
fn grab_zone(edge: Edge, grab: Rc<Cell<Point<Pixels>>>) -> impl IntoElement {
    let id = ElementId::Name(format!("side-chat-resize-{}", edge.name()).into());
    let (edge_reach, corner) = (px(EDGE_GRAB), px(CORNER_GRAB));
    let half = px(EDGE_GRAB / 2.);
    let zone = div().id(id).absolute().cursor(edge.cursor());
    let zone = match edge {
        Edge::Top => zone.top(-half).left(corner).right(corner).h(edge_reach),
        Edge::Bottom => zone.bottom(-half).left(corner).right(corner).h(edge_reach),
        Edge::Left => zone.left(-half).top(corner).bottom(corner).w(edge_reach),
        Edge::Right => zone.right(-half).top(corner).bottom(corner).w(edge_reach),
        Edge::TopLeft => zone.top(-half).left(-half).size(corner),
        Edge::TopRight => zone.top(-half).right(-half).size(corner),
        Edge::BottomLeft => zone.bottom(-half).left(-half).size(corner),
        Edge::BottomRight => zone.bottom(-half).right(-half).size(corner),
    };
    let zone = zone
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_drag(SideChatResize(edge), move |payload, offset, _, cx| {
            cx.stop_propagation();
            // Where the panel's edge runs in the zone.
            let line = |far: bool, corner: bool| match (far, corner) {
                (true, true) => px(CORNER_GRAB - EDGE_GRAB / 2.),
                _ => px(EDGE_GRAB / 2.),
            };
            let corner =
                edge.left() as u8 + edge.right() as u8 + edge.top() as u8 + edge.bottom() as u8
                    == 2;
            let edge_at = gpui_kit::point(line(edge.right(), corner), line(edge.bottom(), corner));
            grab.set(offset - edge_at);
            cx.new(|_| payload.clone())
        });
    #[cfg(test)]
    let zone = zone.test_support();
    zone
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::side_chat::Status;
    use crate::store::ChatItem;
    use crate::workspace::qol_tests::Fixture;
    use gpui_kit::test::TestWindowExt as _;

    fn shown(f: &mut Fixture) -> Option<(Entity<SideChat>, Anchor)> {
        f.update(|w, _, _| {
            w.side_chats
                .shown
                .as_ref()
                .map(|(s, a)| (s.chat.clone(), *a))
        })
    }

    fn listed(f: &mut Fixture) -> Vec<(String, Vec<String>)> {
        f.update(|w, _, cx| {
            let palette = w.palette.as_ref().and_then(|p| p.upgrade());
            palette.map_or_else(Vec::new, |p| p.read(cx).listed())
        })
    }

    #[::core::prelude::v1::test]
    fn btw_and_the_palette_open_side_chats() {
        let mut f = Fixture::new();
        let session = f.session.clone();

        // `/btw` opens a chat about the session over its composer, and the
        // question never reaches the agent.
        f.update(|w, window, cx| {
            w.focus_composer(window, cx);
            w.composer
                .update(cx, |c, cx| c.set_value("/btw why jitter?", window, cx));
            w.send(window, cx);
        });
        let (chat, anchor) = shown(&mut f).expect("a sheet");
        assert_eq!(anchor, Anchor::OverComposer);
        f.update(|w, _, cx| {
            assert_eq!(w.composer.read(cx).value().to_string(), "");
            let c = chat.read(cx);
            assert!(
                matches!(&c.scope, Scope::Session { title, .. } if title == "Fix the login"),
                "{:?}",
                c.scope
            );
            assert_eq!(c.turns[0].text, "why jitter?");
            // No provider is connected in tests.
            assert!(matches!(c.status, Status::Failed(_)), "{:?}", c.status);
            let asked = session
                .read(cx)
                .record
                .items
                .iter()
                .any(|i| matches!(i, ChatItem::User { text, .. } if text.contains("jitter")));
            assert!(!asked);
        });

        // Esc puts it away; it stays listed.
        f.press("escape");
        assert!(shown(&mut f).is_none());
        assert_eq!(f.update(|w, _, cx| w.side_chat_entries(cx).len()), 1);

        // `/btw` with nothing to ask brings it back.
        f.update(|w, window, cx| {
            w.composer
                .update(cx, |c, cx| c.set_value("/btw", window, cx));
            w.send(window, cx);
        });
        assert_eq!(shown(&mut f).map(|(c, _)| c), Some(chat.clone()));
        f.press("escape");

        // The palette asks with what was typed, with no project or about
        // the session in view: after what matches, or first when nothing
        // does, so Enter asks.
        f.press(crate::COMMAND_PALETTE_KEY);
        f.press("l o g");
        let sections = listed(&mut f);
        assert_ne!(sections[0].0, "Chat");
        assert!(sections.iter().any(|(h, _)| h == "Chat"));
        f.press("escape escape");
        f.press(crate::COMMAND_PALETTE_KEY);
        f.press("z q");
        let first = listed(&mut f).into_iter().next().unwrap();
        assert_eq!(
            first,
            (
                "Chat".to_string(),
                vec![
                    "Ask: zq".to_string(),
                    "Ask about Fix the login: zq".to_string()
                ]
            )
        );
        f.press("enter");
        let (free, anchor) = shown(&mut f).expect("a sheet");
        assert_eq!(anchor, Anchor::Centered);
        f.update(|w, _, cx| {
            let c = free.read(cx);
            assert_eq!(c.scope, Scope::Free);
            assert_eq!(c.turns[0].text, "zq");
            assert!(
                w.settings
                    .ui
                    .recent_targets
                    .iter()
                    .all(|k| !k.contains("chat"))
            );
        });

        // With nothing typed, this run's chats are listed, newest first.
        f.press("escape");
        f.press(crate::COMMAND_PALETTE_KEY);
        let chats = listed(&mut f)
            .into_iter()
            .find(|(h, _)| h == "Open chats")
            .expect("open chats");
        assert_eq!(chats.1, ["zq", "why jitter?"]);
        f.press("escape");

        // ✕ forgets a chat.
        let id = f.update(|_, _, cx| free.read(cx).id);
        f.update(|w, window, cx| w.discard_side_chat(id, window, cx));
        assert_eq!(f.update(|w, _, cx| w.side_chat_entries(cx).len()), 1);
    }

    /// Opens a `/btw` chat, its input focused.
    fn open_btw(f: &mut Fixture) -> Entity<SideChat> {
        f.update(|w, window, cx| {
            w.focus_composer(window, cx);
            w.composer
                .update(cx, |c, cx| c.set_value("/btw why jitter?", window, cx));
            w.send(window, cx);
        });
        shown(f).expect("a sheet").0
    }

    fn composer_focused(f: &mut Fixture) -> bool {
        f.update(|w, window, cx| w.composer.read(cx).focus_handle(cx).is_focused(window))
    }

    /// Esc, the quote's key and the ✕ button run inside the sheet and call
    /// back into the workspace, which must not find the sheet still being
    /// updated. Driven as the user does, so a handler that holds the sheet
    /// again fails here.
    #[::core::prelude::v1::test]
    fn the_sheet_hides_quotes_and_discards_as_the_user_does() {
        let mut f = Fixture::new();

        // Esc hides; the chat stays listed.
        let chat = open_btw(&mut f);
        f.press("escape");
        assert!(shown(&mut f).is_none());
        assert_eq!(f.update(|w, _, cx| w.side_chat_entries(cx).len()), 1);
        assert!(composer_focused(&mut f));

        // The quote's key hands the answer to the composer and hides.
        f.update(|w, window, cx| w.show_side_chat(1, window, cx));
        converse(&chat, &mut f);
        f.press("secondary-enter");
        assert!(shown(&mut f).is_none());
        let draft = f.update(|w, _, cx| w.composer.read(cx).value().to_string());
        assert!(draft.starts_with("> Not yet"), "{draft:?}");

        // ✕ forgets the chat and stops it.
        f.update(|w, window, cx| w.show_side_chat(1, window, cx));
        f.update(|_, _, cx| chat.update(cx, |c, _| c.status = Status::Streaming));
        f.click_on("side-chat-close");
        assert!(shown(&mut f).is_none());
        assert_eq!(f.update(|w, _, cx| w.side_chat_entries(cx).len()), 0);
        assert!(composer_focused(&mut f));
        let status = f.update(|_, _, cx| chat.read(cx).status.clone());
        assert!(matches!(status, Status::Idle), "{status:?}");
    }

    /// Sends one mouse event to the window, drawn as it is now.
    fn mouse(f: &mut Fixture, event: gpui_kit::PlatformInput) {
        f.window(|window, cx| {
            window.dispatch_event(event, cx);
        });
    }

    /// Presses the left button at `from`, moves through `to` in a few steps
    /// and lets go there, as a hand drags.
    fn drag(f: &mut Fixture, from: Point<Pixels>, to: Point<Pixels>) {
        use gpui_kit::{MouseDownEvent, MouseMoveEvent, MouseUpEvent, PlatformInput};
        let button = MouseButton::Left;
        let modifiers = gpui_kit::Modifiers::default();
        mouse(
            f,
            PlatformInput::MouseMove(MouseMoveEvent {
                position: from,
                pressed_button: None,
                modifiers,
            }),
        );
        mouse(
            f,
            PlatformInput::MouseDown(MouseDownEvent {
                button,
                position: from,
                modifiers,
                click_count: 1,
                first_mouse: false,
            }),
        );
        // A first nudge past gpui's drag threshold starts the drag where the
        // button went down; the steps after it carry the panel.
        let nudge = gpui_kit::point(gpui_kit::px(3.), gpui_kit::px(0.));
        let starts = [from + nudge];
        for position in starts.into_iter().chain((1..=4).map(|step| {
            let t = step as f32 / 4.;
            from + (to - from) * t
        })) {
            mouse(
                f,
                PlatformInput::MouseMove(MouseMoveEvent {
                    position,
                    pressed_button: Some(button),
                    modifiers,
                }),
            );
        }
        mouse(
            f,
            PlatformInput::MouseUp(MouseUpEvent {
                button,
                position: to,
                modifiers,
                click_count: 1,
            }),
        );
    }

    fn bounds_of(f: &mut Fixture, id: &str) -> Bounds<Pixels> {
        let id = ElementId::Name(id.to_string().into());
        f.window(|window, _| window.find(id).bounds())
    }

    fn frame(f: &mut Fixture) -> Option<SideChatFrame> {
        f.update(|w, _, _| w.settings.ui.side_chat_frame)
    }

    fn saved_frame() -> Option<SideChatFrame> {
        let path = crate::store::data_dir().join("ui-state.json");
        let ui: crate::store::UiState =
            serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        ui.side_chat_frame
    }

    fn status(f: &mut Fixture, chat: &Entity<SideChat>) -> Status {
        f.update(|_, _, cx| chat.read(cx).status.clone())
    }

    /// – and Esc shrink the panel to a chip that brings it back; a chip's ✕
    /// forgets its chat and stops it, all while another chat is shown.
    #[::core::prelude::v1::test]
    fn the_panel_minimizes_to_chips_and_chips_bring_it_back() {
        let mut f = Fixture::new();
        let first = open_btw(&mut f);
        assert!(!f.shows("side-chat-chips"), "no chip for the shown chat");

        f.click_on("side-chat-minimize");
        assert!(shown(&mut f).is_none());
        assert!(composer_focused(&mut f));
        assert!(f.shows("side-chat-chip-1"));

        // A second chat: the first stays a chip, and clicking it swaps them.
        f.update(|w, window, cx| w.open_side_chat(None, "zq".into(), window, cx));
        let (second, _) = shown(&mut f).expect("the second");
        assert!(f.shows("side-chat-chip-1"));
        assert!(!f.shows("side-chat-chip-2"));
        f.click_on("side-chat-chip-1");
        assert_eq!(shown(&mut f).map(|(c, _)| c), Some(first.clone()));
        assert!(f.shows("side-chat-chip-2"));

        // Esc minimises too.
        f.press("escape");
        assert!(shown(&mut f).is_none());
        assert!(f.shows("side-chat-chip-1") && f.shows("side-chat-chip-2"));

        // A chip's ✕ forgets a streaming chat while another is shown.
        f.click_on("side-chat-chip-1");
        f.update(|_, _, cx| second.update(cx, |c, _| c.status = Status::Streaming));
        f.click_on("side-chat-chip-close-2");
        assert_eq!(shown(&mut f).map(|(c, _)| c), Some(first.clone()));
        assert_eq!(f.update(|w, _, cx| w.side_chat_entries(cx).len()), 1);
        assert!(matches!(status(&mut f, &second), Status::Idle));
        assert!(!f.shows("side-chat-chips"));

        // Methods called for chats gone or in that state already do nothing.
        f.update(|w, window, cx| {
            w.discard_side_chat(2, window, cx);
            w.minimize_side_chat(2, window, cx);
            w.show_side_chat(2, window, cx);
            w.show_side_chat(1, window, cx);
        });
        assert_eq!(shown(&mut f).map(|(c, _)| c), Some(first));
    }

    /// Two clicks on ✕ before the first is handled: the second finds the
    /// chat gone and does nothing.
    #[::core::prelude::v1::test]
    fn a_double_click_on_close_is_harmless() {
        use gpui_kit::{MouseDownEvent, MouseUpEvent, PlatformInput};
        let mut f = Fixture::new();
        let chat = open_btw(&mut f);
        f.update(|_, _, cx| chat.update(cx, |c, _| c.status = Status::Streaming));
        let at = bounds_of(&mut f, "side-chat-close").center();
        f.window(|window, cx| {
            for click_count in [1, 2] {
                let (button, modifiers) = (MouseButton::Left, Default::default());
                window.dispatch_event(
                    PlatformInput::MouseDown(MouseDownEvent {
                        button,
                        position: at,
                        modifiers,
                        click_count,
                        first_mouse: false,
                    }),
                    cx,
                );
                window.dispatch_event(
                    PlatformInput::MouseUp(MouseUpEvent {
                        button,
                        position: at,
                        modifiers,
                        click_count,
                    }),
                    cx,
                );
            }
        });
        assert!(shown(&mut f).is_none());
        assert_eq!(f.update(|w, _, cx| w.side_chat_entries(cx).len()), 0);
        assert!(matches!(status(&mut f, &chat), Status::Idle));
    }

    /// Dragging the header moves the panel and an edge resizes it, kept in
    /// the pane and saved; new chats open there, and putting it back clears
    /// it.
    #[::core::prelude::v1::test]
    fn the_panel_moves_resizes_and_remembers() {
        let mut f = Fixture::new();
        open_btw(&mut f);
        assert_eq!(frame(&mut f), None);
        let pane = f.update(|w, _, _| w.side_chats.pane_bounds.get());
        let before = bounds_of(&mut f, "side-chat-frame");
        assert!(!f.shows("side-chat-reset"));

        // Grab the header by its title and move it up and left.
        let header = bounds_of(&mut f, "side-chat-header");
        let from = gpui_kit::point(header.left() + gpui_kit::px(90.), header.center().y);
        let delta = gpui_kit::point(gpui_kit::px(-60.), gpui_kit::px(-40.));
        drag(&mut f, from, from + delta);
        let moved = frame(&mut f).expect("a frame");
        // The 3px nudge that starts the drag doesn't move the panel.
        let x = f32::from(before.left() - pane.left()) - 63.;
        let y = f32::from(before.top() - pane.top()) - 40.;
        assert!(
            (moved.x - x).abs() < 2. && (moved.y - y).abs() < 2.,
            "{moved:?} want {x},{y}; pane {pane:?} before {before:?} header {header:?}"
        );
        assert!(
            (moved.w - f32::from(before.size.width)).abs() < 1.,
            "{moved:?}"
        );
        assert_eq!(saved_frame(), Some(moved));
        let drawn = bounds_of(&mut f, "side-chat-frame");
        assert!((f32::from(drawn.left() - pane.left()) - moved.x).abs() < 1.);
        assert!(f.shows("side-chat-reset"));

        // Dragged far off, it keeps its header and some width in the pane.
        let header = bounds_of(&mut f, "side-chat-header");
        let from = gpui_kit::point(header.left() + gpui_kit::px(90.), header.center().y);
        drag(
            &mut f,
            from,
            gpui_kit::point(gpui_kit::px(-2000.), gpui_kit::px(-2000.)),
        );
        let off = frame(&mut f).unwrap();
        assert_eq!(off.y, 0.);
        assert!((off.x - (FRAME_KEEP - off.w)).abs() < 0.5, "{off:?}");

        // The bottom-right corner resizes; never below the minimum.
        f.update(|w, _, cx| {
            w.settings.ui.side_chat_frame = Some(SideChatFrame {
                x: 100.,
                y: 100.,
                w: 500.,
                h: 400.,
            });
            cx.notify();
        });
        let corner = bounds_of(&mut f, "side-chat-resize-bottom-right").center();
        let grow = gpui_kit::point(gpui_kit::px(80.), gpui_kit::px(60.));
        drag(&mut f, corner, corner + grow);
        let grown = frame(&mut f).unwrap();
        // Less the nudge that starts the drag.
        assert!(
            (grown.w - 577.).abs() < 1. && (grown.h - 460.).abs() < 1.,
            "{grown:?}"
        );
        assert_eq!((grown.x, grown.y), (100., 100.));
        let corner = bounds_of(&mut f, "side-chat-resize-bottom-right").center();
        drag(
            &mut f,
            corner,
            corner - gpui_kit::point(gpui_kit::px(900.), gpui_kit::px(900.)),
        );
        let small = frame(&mut f).unwrap();
        assert_eq!((small.w, small.h), (FRAME_MIN_WIDTH, FRAME_MIN_HEIGHT));
        assert_eq!(saved_frame(), Some(small));

        // A new chat opens where the panel was left.
        f.update(|w, window, cx| w.open_side_chat(None, "zq".into(), window, cx));
        let drawn = bounds_of(&mut f, "side-chat-frame");
        assert!((f32::from(drawn.size.width) - FRAME_MIN_WIDTH).abs() < 1.);

        // Putting it back forgets the frame.
        f.click_on("side-chat-reset");
        assert_eq!(frame(&mut f), None);
        assert_eq!(saved_frame(), None);
        assert!(!f.shows("side-chat-reset"));
    }

    #[::core::prelude::v1::test]
    fn frames_stay_usable() {
        let f = |x, y, w, h| SideChatFrame { x, y, w, h };
        // Too small grows to the minimum; too big shrinks to the pane.
        assert_eq!(
            clamp_frame(f(0., 0., 10., 10.), (1000., 800.)),
            f(0., 0., 360., 220.)
        );
        assert_eq!(
            clamp_frame(f(0., 0., 3000., 3000.), (1000., 800.)),
            f(0., 0., 1000., 800.)
        );
        // A pane smaller than the minimum gets all of it.
        assert_eq!(
            clamp_frame(f(50., 50., 500., 500.), (300., 200.)),
            f(50., 50., 300., 200.)
        );
        // Off the right and bottom, some width and the header stay in.
        let off = clamp_frame(f(5000., 5000., 400., 300.), (1000., 800.));
        assert_eq!(off, f(1000. - FRAME_KEEP, 800. - FRAME_HEADER, 400., 300.));
        // Resizing from the top-left keeps the bottom-right corner.
        let start = f(100., 100., 500., 400.);
        assert_eq!(
            resize_frame(start, Edge::TopLeft, (50., 80.)),
            f(50., 80., 550., 420.)
        );
        assert_eq!(
            resize_frame(start, Edge::TopLeft, (590., 490.)),
            f(
                600. - FRAME_MIN_WIDTH,
                500. - FRAME_MIN_HEIGHT,
                FRAME_MIN_WIDTH,
                FRAME_MIN_HEIGHT
            )
        );
        assert_eq!(
            resize_frame(start, Edge::Right, (700., 0.)),
            f(100., 100., 600., 400.)
        );
        assert_eq!(
            resize_frame(start, Edge::Bottom, (0., 120.)).h,
            FRAME_MIN_HEIGHT
        );
    }

    /// A minimised chat's chip shows it working, then that an answer came;
    /// opening it clears that. The panel never takes the composer away.
    #[::core::prelude::v1::test]
    fn chips_show_progress_and_the_composer_stays_usable() {
        let mut f = Fixture::new();
        let chat = open_btw(&mut f);
        f.press("escape");
        f.update(|_, _, cx| {
            chat.update(cx, |c, cx| {
                c.status = Status::Streaming;
                cx.notify();
            })
        });
        assert!(f.update(|_, _, cx| !chat.read(cx).unseen()));
        converse(&chat, &mut f);
        assert!(f.update(|_, _, cx| chat.read(cx).unseen()));
        f.click_on("side-chat-chip-1");
        assert!(f.update(|_, _, cx| !chat.read(cx).unseen()));

        // With the panel open, the session's composer still takes typing.
        f.update(|w, window, cx| w.focus_composer(window, cx));
        f.press("h i");
        assert!(shown(&mut f).is_some());
        let draft = f.update(|w, _, cx| w.composer.read(cx).value().to_string());
        assert_eq!(draft, "hi");
    }

    /// An answer minimised while it streams marks its chip once it's in;
    /// one seen to the end before minimising doesn't.
    #[::core::prelude::v1::test]
    fn an_answer_minimised_mid_stream_marks_its_chip() {
        use crate::side_chat::Turn;
        let mut f = Fixture::new();
        let chat = open_btw(&mut f);
        // Streaming has begun: the answer's empty turn is there, drawn.
        f.update(|_, _, cx| {
            chat.update(cx, |c, cx| {
                c.turns = vec![
                    Turn {
                        user: true,
                        text: "why jitter?".into(),
                    },
                    Turn {
                        user: false,
                        text: String::new(),
                    },
                ];
                c.status = Status::Streaming;
                cx.notify();
            })
        });
        f.window(|_, _| ());
        f.press("escape");
        f.update(|_, _, cx| {
            chat.update(cx, |c, cx| {
                c.turns[1].text = "To spread retries out.".into();
                c.status = Status::Idle;
                cx.notify();
            })
        });
        assert!(f.update(|_, _, cx| chat.read(cx).unseen()), "the dot shows");

        // Seen in full, then minimised: no dot.
        f.click_on("side-chat-chip-1");
        f.window(|_, _| ());
        f.press("escape");
        assert!(f.update(|_, _, cx| !chat.read(cx).unseen()));
    }

    /// Chips never sit over a sheet anchored above the composer, whose
    /// footer and send button are down there.
    #[::core::prelude::v1::test]
    fn chips_clear_a_sheet_over_the_composer() {
        let mut f = Fixture::sized((1200., 820.));
        open_btw(&mut f);
        f.update(|w, window, cx| {
            w.composer
                .update(cx, |c, cx| c.set_value("/btw and another", window, cx));
            w.send(window, cx);
        });
        assert_eq!(shown(&mut f).map(|(_, a)| a), Some(Anchor::OverComposer));
        // The probes settle over a frame or two.
        for _ in 0..3 {
            f.window(|_, _| ());
        }
        let (chip, sheet) = (
            bounds_of(&mut f, "side-chat-chip-1"),
            bounds_of(&mut f, "side-chat-frame"),
        );
        assert!(
            !chip.intersects(&sheet),
            "chip {chip:?} over sheet {sheet:?}"
        );
        assert!(chip.bottom() <= sheet.top());
        // Minimised, the chips go back down.
        f.press("escape");
        f.window(|_, _| ());
        let low = bounds_of(&mut f, "side-chat-chip-2");
        assert!(low.top() > sheet.top());
    }

    /// The first resize after the pane shrank starts from the panel as
    /// drawn, not the saved frame it was clamped from.
    #[::core::prelude::v1::test]
    fn a_resize_starts_from_the_panel_as_drawn() {
        let mut f = Fixture::new();
        open_btw(&mut f);
        f.update(|w, _, cx| {
            w.settings.ui.side_chat_frame = Some(SideChatFrame {
                x: 5000.,
                y: 100.,
                w: 500.,
                h: 400.,
            });
            cx.notify();
        });
        let drawn = bounds_of(&mut f, "side-chat-frame");
        let left = bounds_of(&mut f, "side-chat-resize-left").center();
        let to = left - gpui_kit::point(gpui_kit::px(20.), gpui_kit::px(0.));
        drag(&mut f, left, to);
        let grown = frame(&mut f).unwrap();
        // 20px, and the nudge the other way that starts the drag.
        assert!((grown.w - 523.).abs() < 1., "{grown:?} from {drawn:?}");
    }

    /// A resize from the default place starts from the sheet as drawn.
    #[::core::prelude::v1::test]
    fn a_resize_from_the_default_place_keeps_the_sheet() {
        let mut f = Fixture::new();
        open_btw(&mut f);
        let pane = f.update(|w, _, _| w.side_chats.pane_bounds.get());
        let drawn = bounds_of(&mut f, "side-chat-frame");
        let right = bounds_of(&mut f, "side-chat-resize-right").center();
        drag(
            &mut f,
            right,
            right + gpui_kit::point(gpui_kit::px(-40.), gpui_kit::px(0.)),
        );
        let after = frame(&mut f).unwrap();
        assert!(
            (after.x - f32::from(drawn.left() - pane.left())).abs() < 1.,
            "{after:?}"
        );
        assert!(
            (after.y - f32::from(drawn.top() - pane.top())).abs() < 1.,
            "{after:?}"
        );
        assert!(
            (after.h - f32::from(drawn.size.height)).abs() < 1.,
            "{after:?}"
        );
    }

    /// Picking the chat already shown takes the focus back to it and puts it
    /// over its session's composer again.
    #[::core::prelude::v1::test]
    fn picking_the_shown_chat_refocuses_and_reanchors_it() {
        let mut f = Fixture::new();
        let session = f.session.clone();
        f.update(|w, _, cx| w.show_pane(MainPane::Empty, cx));
        f.update(|w, window, cx| w.open_side_chat(Some(session.clone()), "q".into(), window, cx));
        assert_eq!(shown(&mut f).map(|(_, a)| a), Some(Anchor::Centered));
        f.update(|w, window, cx| {
            w.activate(session, window, cx);
            w.focus_composer(window, cx);
        });
        f.update(|w, window, cx| w.show_side_chat(1, window, cx));
        assert_eq!(shown(&mut f).map(|(_, a)| a), Some(Anchor::OverComposer));
        assert!(!composer_focused(&mut f));
    }

    /// A chat with a conversation in it, as a screenshot shows it.
    fn converse(chat: &Entity<SideChat>, f: &mut Fixture) {
        use crate::side_chat::Turn;
        f.update(|_, _, cx| {
            chat.update(cx, |c, cx| {
                c.turns = vec![
                    Turn {
                        user: true,
                        text: "btw, why add jitter on top of exponential backoff?".into(),
                    },
                    Turn {
                        user: false,
                        text: "Without jitter every client that failed together retries \
                               together, so the upstream sees waves. **Full jitter** picks a \
                               random delay in `[0, base·2ⁿ]` and spreads them out."
                            .into(),
                    },
                    Turn {
                        user: true,
                        text: "Does the agent's plan use it?".into(),
                    },
                    Turn {
                        user: false,
                        text: "Not yet: its edit doubles from 500 ms with no randomness.".into(),
                    },
                ];
                c.status = Status::Idle;
                cx.notify();
            })
        });
    }

    #[::core::prelude::v1::test]
    #[ignore = "requires Vulkan; writes screenshots under target/qol-ui-test"]
    fn side_chat_preview() {
        use gpui_kit::component::ThemeMode;
        for (name, mode) in [("light", ThemeMode::Light), ("dark", ThemeMode::Dark)] {
            let mut f = Fixture::drawing(mode, (1200., 760.));
            f.update(|w, window, cx| {
                w.focus_composer(window, cx);
                w.composer
                    .update(cx, |c, cx| c.set_value("/btw why jitter?", window, cx));
                w.send(window, cx);
            });
            let (chat, _) = shown(&mut f).unwrap();
            converse(&chat, &mut f);
            f.screenshot(&format!("side-chat-btw-{name}"));
            // Dragged aside, over the transcript's right.
            f.update(|w, _, cx| {
                w.settings.ui.side_chat_frame = Some(SideChatFrame {
                    x: 480.,
                    y: 40.,
                    w: 420.,
                    h: 460.,
                });
                w.sync_side_chat_floating(cx);
                cx.notify();
            });
            f.screenshot(&format!("side-chat-floating-{name}"));
            f.update(|w, _, cx| w.reset_side_chat_frame(cx));
            f.press("escape");
            f.update(|_, _, cx| chat.update(cx, |c, _| c.status = Status::Streaming));
            f.screenshot(&format!("side-chat-chip-{name}"));
            f.update(|_, _, cx| chat.update(cx, |c, _| c.status = Status::Idle));
            f.press(crate::COMMAND_PALETTE_KEY);
            f.press("e x p l a i n space b a c k p r e s s u r e");
            f.screenshot(&format!("side-chat-palette-{name}"));
            f.press("enter");
            f.update(|w, _, cx| w.show_pane(MainPane::Empty, cx));
            f.screenshot(&format!("side-chat-free-{name}"));
        }
    }
}
