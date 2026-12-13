//! A tick at the transcript's edge for each of your messages: hover to read
//! one, click to go to it.

use super::*;
use crate::design::px;
use chrono::{DateTime, Utc};
use std::{cell::Cell, rc::Rc};

/// From one tick to the next. They move closer in a short window.
const PITCH: f32 = 14.;
/// More would leave none room enough to click; the ones around the current
/// message show.
const MOST: usize = 60;

/// A message of yours: its row and when it was sent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Mine {
    ix: usize,
    at: Option<DateTime<Utc>>,
}

/// The rows of your own messages, sent here or from a paired device.
fn mine(s: &Session) -> Vec<Mine> {
    s.record
        .items
        .iter()
        .enumerate()
        .filter_map(|(ix, item)| match item {
            ChatItem::User {
                presentation: None | Some(ChatPresentation::RemoteDevice { .. }),
                at,
                ..
            } => Some(Mine { ix, at: *at }),
            _ => None,
        })
        .collect()
}

/// Which of `mine` the row at the top of the view belongs to; the last one at
/// the end of the conversation.
fn current(mine: &[Mine], top: usize, at_end: bool) -> usize {
    match at_end {
        true => mine.len() - 1,
        false => mine.iter().rposition(|m| m.ix <= top).unwrap_or_default(),
    }
}

/// The ones of `count` to show, `current` among them.
fn shown(count: usize, current: usize) -> std::ops::Range<usize> {
    let start = current
        .saturating_sub(MOST / 2)
        .min(count.saturating_sub(MOST));
    start..(start + MOST).min(count)
}

/// What the card says of a message: its first words, without the
/// instructions Girard put before them.
fn words(text: &str) -> String {
    let text = text
        .starts_with(crate::kanban::PLANNING_SESSION)
        .then(|| text.split_once("User request:"))
        .flatten()
        .map_or(text, |(_, request)| request);
    let words: Vec<_> = crate::local_server::message_body(text)
        .split_whitespace()
        .take(60)
        .collect();
    crate::text::excerpt(&words.join(" "), 160)
}

impl Session {
    /// Goes to your message before the top of the view (`by` -1) or after it
    /// (1), or to the end after the last.
    pub fn jump_message(&mut self, by: isize, cx: &mut Context<Self>) {
        let top = self.scroller.read(cx).logical_scroll_top();
        let mine = mine(self);
        let to = if by < 0 {
            // A message scrolled into is gone back to first.
            let into = top.offset_in_item > px(8.);
            mine.iter()
                .rfind(|m| m.ix < top.item_ix || into && m.ix == top.item_ix)
        } else {
            mine.iter().find(|m| m.ix > top.item_ix)
        };
        self.scroller.update(cx, |s, cx| match to {
            Some(to) => {
                s.scroll_to_item(to.ix, cx);
            }
            None if by > 0 => s.scroll_to_end(cx),
            None => {}
        });
    }

    /// The ticks, once there are two messages to go between.
    pub(super) fn render_ticks(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let mine = mine(self);
        if mine.len() < 2 {
            return None;
        }
        let theme = cx.theme().clone();
        let accent = design::brand(cx).accent;
        let scroller = self.scroller.read(cx);
        let current = current(
            &mine,
            scroller.logical_scroll_top().item_ix,
            !scroller.is_scrolled_up(),
        );
        let shown = shown(mine.len(), current);
        let count = shown.len();
        let current = current - shown.start;
        let mine: Rc<[Mine]> = mine[shown].into();
        let hovered = mine.iter().position(|m| Some(m.ix) == self.tick_hovered);
        let (rest, over) = (theme.muted_foreground.opacity(0.5), theme.muted_foreground);
        // One element for all: each frame of a scroll draws them again.
        let bounds = Rc::new(Cell::new(Bounds::default()));
        let drawn = canvas(
            {
                let bounds = bounds.clone();
                move |at, _, _| bounds.set(at)
            },
            move |at, _, window, _| {
                let pitch = at.size.height / count as f32;
                for n in 0..count {
                    let (width, color) = match (n == current, hovered == Some(n)) {
                        (true, _) => (14., accent),
                        (false, true) => (14., over),
                        (false, false) => (8., rest),
                    };
                    let size = size(px(width), px(2.));
                    let origin = point(
                        at.right() - size.width,
                        at.top() + pitch * (n as f32 + 0.5) - size.height / 2.,
                    );
                    window.paint_quad(fill(Bounds::new(origin, size), color).corner_radii(px(1.)));
                }
            },
        )
        .size_full();
        let card = hovered.map(|n| {
            self.tick_card(mine[n].ix, mine[n].at, &theme)
                .top(relative((n as f32 + 0.5) / count as f32))
        });
        // The message of the tick at a point.
        let mine_at = move |at: Point<Pixels>| {
            let bounds = bounds.get();
            let n = (at.y - bounds.top()) / bounds.size.height * count as f32;
            mine.get(n.max(0.) as usize).copied()
        };
        let ticks = div()
            .id("ticks")
            .relative()
            .h(px(PITCH * count as f32))
            .min_h(px(2. * count as f32))
            .w(px(18.))
            .cursor_pointer()
            .child(drawn)
            .children(card)
            .on_mouse_move(cx.listener({
                let mine_at = mine_at.clone();
                move |this, event: &MouseMoveEvent, _, cx| {
                    let over = mine_at(event.position).map(|m| m.ix);
                    if this.tick_hovered != over {
                        this.tick_hovered = over;
                        cx.notify();
                    }
                }
            }))
            .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                if !hovered && this.tick_hovered.take().is_some() {
                    cx.notify();
                }
            }))
            .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                if let Some(Mine { ix, .. }) = mine_at(event.position()) {
                    this.scroller.update(cx, |s, cx| s.scroll_to_item(ix, cx));
                }
            }));
        #[cfg(test)]
        let ticks = ticks.test_support();
        Some(
            v_flex()
                .absolute()
                .top_0()
                .bottom_0()
                // Clear of the scrollbar, in the rows' margin.
                .right(px(14.))
                .py_12()
                .justify_center()
                .child(ticks)
                .into_any_element(),
        )
    }

    /// The message a tick stands for, beside it.
    fn tick_card(
        &self,
        ix: usize,
        at: Option<DateTime<Utc>>,
        theme: &gpui_kit::component::Theme,
    ) -> Div {
        let text = match self.record.items.get(ix) {
            Some(ChatItem::User {
                text, attachments, ..
            }) => match words(text) {
                words if words.is_empty() => {
                    crate::text::count(attachments.len(), "attachment", "attachments")
                }
                words => words,
            },
            _ => String::new(),
        };
        v_flex()
            .absolute()
            .right(px(24.))
            .mt(px(-17.))
            .w(px(230.))
            .px_2p5()
            .py_1p5()
            .rounded(theme.radius)
            .border_1()
            .border_color(theme.border)
            .bg(theme.popover)
            .text_color(theme.popover_foreground)
            .shadow_md()
            .text_xs()
            .child(div().line_clamp(3).child(text))
            .when_some(at, |d, at| {
                d.child(
                    div()
                        .text_color(theme.muted_foreground)
                        .child(turn_files::finished(at, chrono::Local::now())),
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;

    #[test]
    fn the_message_above_is_current() {
        let mine: Vec<_> = [0, 4, 9].map(|ix| Mine { ix, at: None }).into();
        assert_eq!(current(&mine, 0, false), 0);
        assert_eq!(current(&mine, 3, false), 0);
        assert_eq!(current(&mine, 4, false), 1);
        assert_eq!(current(&mine, 20, false), 2);
        assert_eq!(current(&mine, 3, true), 2, "the end is the last one's");
    }

    #[test]
    fn a_long_conversation_shows_the_ticks_around() {
        assert_eq!(shown(9, 3), 0..9);
        assert_eq!(shown(200, 0), 0..MOST);
        assert_eq!(shown(200, 100), 70..130);
        assert_eq!(shown(200, 199), 140..200);
    }

    #[test]
    fn a_tickets_first_message_shows_its_request() {
        let text = format!(
            "{}\n\nUser request: Fix the\nlogin",
            crate::kanban::PLAN_INSTRUCTIONS
        );
        assert_eq!(words(&text), "Fix the login");
        assert_eq!(
            words("What does User request: mean?"),
            "What does User request: mean?"
        );
    }
}
