//! The board's filter: text in the title or issue, and two toggles. Kept in
//! memory with the board.

use super::{board::Board, overview::needs_you, *};
use crate::design::px;
use gpui_kit::component::button::Button;
use gpui_kit::component::input::{Escape, Input, InputEvent, InputState};
use gpui_kit::component::popover::Popover;

/// The narrowest toolbar with room for the filter beside the board's tools;
/// narrower ones fold it.
const UNFOLDED_WIDTH: f32 = 1060.;
/// The same while autopilot shows the ticket it works on at the end.
const UNFOLDED_AUTOPILOT_WIDTH: f32 = 1640.;

#[derive(Default)]
pub(super) struct Filter {
    /// Made on the first draw, which has a window.
    input: Option<(Entity<InputState>, Subscription)>,
    /// What cards must match.
    query: Query,
    /// Every column, as the board without a filter lists it.
    pub(super) all: [Vec<Arc<CardPresentation>>; Stage::ALL.len()],
    /// The toolbar has no room for it.
    folded: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Query {
    pub(super) text: String,
    pub(super) needs_you: bool,
    pub(super) flagged: bool,
}

impl Query {
    pub(super) fn is_empty(&self) -> bool {
        self.text.trim().is_empty() && !self.needs_you && !self.flagged
    }

    /// Whether `card` has every word typed and is what the toggles ask for.
    pub(super) fn matches(&self, card: &CardPresentation) -> bool {
        let text = format!("{} {}", card.title, card.metadata).to_lowercase();
        self.text
            .to_lowercase()
            .split_whitespace()
            .all(|word| text.contains(word))
            && (!self.needs_you || needs_you(card.activity.activity))
            && (!self.flagged || card.flagged)
    }
}

impl Filter {
    pub(super) fn active(&self) -> bool {
        !self.query.is_empty()
    }

    /// The columns with only what matches.
    pub(super) fn visible(&self) -> [Vec<Arc<CardPresentation>>; Stage::ALL.len()] {
        self.all.clone().map(|mut column| {
            if self.active() {
                column.retain(|card| self.query.matches(card));
            }
            column
        })
    }

    /// Where a card dropped under the last one shown goes: right after it,
    /// before the hidden ones. `shown` are the column's visible cards.
    pub(super) fn landing(
        &self,
        stage: Stage,
        shown: &[Arc<CardPresentation>],
        dragged: &str,
    ) -> Option<String> {
        let last = shown.iter().rev().find(|card| card.id != dragged)?;
        self.all[stage.index()]
            .iter()
            .skip_while(|card| card.id != last.id)
            .skip(1)
            .find(|card| card.id != dragged)
            .map(|card| card.id.clone())
    }
}

impl Board {
    /// Shows what matches `query`.
    pub(super) fn set_query(&mut self, query: Query, cx: &mut Context<Self>) {
        if self.filter.query != query {
            self.filter.query = query;
            self.show_matches(cx);
            cx.notify();
        }
    }

    fn set_text(&mut self, text: String, cx: &mut Context<Self>) {
        let query = Query {
            text,
            ..self.filter.query.clone()
        };
        self.set_query(query, cx);
    }

    /// Folds the filter away in a toolbar too narrow for it. Only updates
    /// `this` for a change: an update alone has the board drawn again.
    pub(super) fn fit_filter(this: &Entity<Self>, width: Pixels, autopilot: bool, cx: &mut App) {
        let needed = if autopilot {
            UNFOLDED_AUTOPILOT_WIDTH
        } else {
            UNFOLDED_WIDTH
        };
        let folded = width < px(needed);
        if this.read(cx).filter.folded != folded {
            this.update(cx, |this, cx| {
                this.filter.folded = folded;
                cx.notify();
            });
        }
    }

    fn filter_input(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Entity<InputState> {
        if let Some((input, _)) = &self.filter.input {
            return input.clone();
        }
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Filter tickets"));
        let typed = cx.subscribe(&input, |this, input, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                this.set_text(input.read(cx).value().to_string(), cx);
            }
        });
        self.filter.input = Some((input.clone(), typed));
        input
    }

    fn clear_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((input, _)) = &self.filter.input {
            input.update(cx, |input, cx| input.set_value("", window, cx));
        }
        self.set_text(String::new(), cx);
    }

    /// The filter in the toolbar, or the button it folds into.
    pub(super) fn render_filter(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let input = self.filter_input(window, cx);
        if !self.filter.folded {
            return self.filter_controls(&input, cx).into_any_element();
        }
        let active = self.filter.active();
        let brand = design::brand(cx);
        let board = cx.weak_entity();
        Popover::new("board-filter")
            .trigger(
                design::compact_button("board-filter-open")
                    .small()
                    .ghost()
                    .icon(
                        Icon::new(Lucide::ListFilter)
                            .when(active, |icon| icon.text_color(brand.accent_text)),
                    )
                    .when(active, |button| button.bg(brand.accent_soft))
                    .accessibility_label("Filter tickets")
                    .tooltip("Filter tickets"),
            )
            .content(move |_, _, cx| {
                board
                    .update(cx, |board, cx| {
                        board.filter_controls(&input, cx).into_any_element()
                    })
                    .unwrap_or_else(|_| div().into_any_element())
            })
            .into_any_element()
    }

    /// The text field and the toggles, with how many cards each would show.
    fn filter_controls(&self, input: &Entity<InputState>, cx: &mut Context<Self>) -> Div {
        let theme = cx.theme();
        let query = &self.filter.query;
        let count = |matches: fn(&CardPresentation) -> bool| {
            self.filter
                .all
                .iter()
                .flatten()
                .filter(|card| matches(card))
                .count()
        };
        let field = h_flex()
            .w(px(180.))
            .h(px(design::COMPACT_CONTROL))
            .flex_shrink_0()
            .id("board-filter-text")
            .pr_0p5()
            .rounded(theme.radius)
            .bg(theme.sidebar_accent)
            .capture_action(cx.listener(|this, _: &Escape, window, cx| {
                // Empty, Esc goes on to what's around the field.
                if !this.filter.query.text.is_empty() {
                    this.clear_text(window, cx);
                    cx.stop_propagation();
                }
            }))
            .child(
                div().flex_1().min_w_0().child(
                    Input::new(input).small().appearance(false).prefix(
                        Icon::new(Lucide::Search)
                            .xsmall()
                            .text_color(theme.muted_foreground),
                    ),
                ),
            )
            .when(!query.text.is_empty(), |d| {
                d.child(
                    Button::new("board-filter-clear")
                        .icon(Lucide::X)
                        .xsmall()
                        .ghost()
                        .tooltip("Clear")
                        .on_click(cx.listener(|this, _, window, cx| this.clear_text(window, cx))),
                )
            });
        let needs_you = toggle(
            "board-filter-needs-you",
            "Needs you",
            count(|card| needs_you(card.activity.activity)),
            query.needs_you,
            cx,
        )
        .on_click(cx.listener(|this, _, _, cx| {
            let mut query = this.filter.query.clone();
            query.needs_you = !query.needs_you;
            this.set_query(query, cx);
        }));
        let flagged = toggle(
            "board-filter-flagged",
            "Flagged",
            count(|card| card.flagged),
            query.flagged,
            cx,
        )
        .on_click(cx.listener(|this, _, _, cx| {
            let mut query = this.filter.query.clone();
            query.flagged = !query.flagged;
            this.set_query(query, cx);
        }));
        #[cfg(test)]
        let field = field.test_support();
        h_flex()
            .flex_shrink_0()
            .gap_1p5()
            .child(field)
            .child(needs_you)
            .child(flagged)
    }
}

/// An outlined toggle with a count, tinted with the accent while on.
fn toggle(id: &'static str, label: &'static str, count: usize, on: bool, cx: &App) -> Button {
    let (theme, brand) = (cx.theme(), design::brand(cx));
    let (text, fill, border) = if on {
        (brand.accent_text, brand.accent_soft, brand.accent_soft)
    } else {
        (theme.muted_foreground, theme.sidebar, theme.input)
    };
    design::segment_in(id, text, fill, on, cx)
        .h(px(design::COMPACT_CONTROL))
        .rounded(theme.radius)
        .border_1()
        .border_color(border)
        .label(label)
        .child(div().font_medium().child(count.to_string()))
}

#[cfg(test)]
impl Board {
    /// The titles the board lists, column by column.
    pub(in crate::workspace) fn shown(&self) -> Vec<String> {
        let columns = &self.test_model().columns;
        columns.iter().flatten().map(|c| c.title.clone()).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;

    #[test]
    fn a_drop_under_the_last_card_shown_lands_before_the_hidden_ones() {
        let card = |id: &str| {
            let mut card = (*super::super::board::test_card(id, Stage::Todo)).clone();
            card.title = id.into();
            Arc::new(card)
        };
        let mut filter = Filter::default();
        filter.all[Stage::Todo.index()] = ["fix a", "fix b", "other", "more"].map(card).into();
        let landing = |filter: &Filter, dragged: &str| {
            let shown = &filter.visible()[Stage::Todo.index()];
            filter.landing(Stage::Todo, shown, dragged)
        };
        filter.query.text = "FIX".into();
        assert_eq!(landing(&filter, "new").as_deref(), Some("other"));
        assert_eq!(landing(&filter, "fix b").as_deref(), Some("other"));
        assert_eq!(landing(&filter, "other").as_deref(), Some("more"));
        // Without a filter, or a card to land after, it goes last.
        filter.query.text = "nothing".into();
        assert_eq!(landing(&filter, "new"), None);
        filter.query.text.clear();
        assert_eq!(landing(&filter, "new"), None);
    }
}
