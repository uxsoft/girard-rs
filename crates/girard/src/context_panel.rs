//! What fills a session's context window, shown in a popover from the
//! conversation header as a grid of squares like Claude Code's `/context`.

use agent_core::{ContextKind, ContextUsage, HarnessKind};
use gpui_kit::component::StyledExt as _;
use gpui_kit::component::{
    ActiveTheme as _, Sizable as _, Theme, h_flex, spinner::Spinner, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::{
    chat::human_tokens,
    design,
    session::{ContextState, Session},
};

const CELLS: usize = 100;
const COLUMNS: usize = 10;
const SECTION_ROWS: usize = 8;

/// How a grid square or legend swatch is filled.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fill {
    /// The `n`th category that takes up space.
    Category(usize),
    Buffer,
    Free,
    /// Listed but not in the window.
    Deferred,
}

struct Slice {
    name: String,
    tokens: u64,
    fill: Fill,
}

/// The legend: categories in the harness's order, or used and free when it
/// reports only a total.
fn slices(usage: &ContextUsage) -> Vec<Slice> {
    if usage.categories.is_empty() {
        let mut slices = vec![Slice {
            name: "Used".into(),
            tokens: usage.used,
            fill: Fill::Category(0),
        }];
        if let Some(limit) = usage.limit {
            slices.push(Slice {
                name: "Free".into(),
                tokens: limit.saturating_sub(usage.used),
                fill: Fill::Free,
            });
        }
        return slices;
    }
    let mut used = 0;
    usage
        .categories
        .iter()
        .map(|c| Slice {
            name: c.name.clone(),
            tokens: c.tokens,
            fill: match c.kind {
                ContextKind::Used => {
                    used += 1;
                    Fill::Category(used - 1)
                }
                ContextKind::Buffer => Fill::Buffer,
                ContextKind::Free => Fill::Free,
                ContextKind::Deferred => Fill::Deferred,
            },
        })
        .collect()
}

/// One square per percent of the window: categories in order, then the
/// buffer, then free space. Every category with tokens keeps at least one
/// square. Empty without a known limit.
fn grid_cells(usage: &ContextUsage) -> Vec<Fill> {
    let Some(limit) = usage.limit.filter(|&l| l > 0) else {
        return Vec::new();
    };
    let mut filled: Vec<(Fill, f64)> = slices(usage)
        .into_iter()
        .filter(|s| matches!(s.fill, Fill::Category(_) | Fill::Buffer) && s.tokens > 0)
        .map(|s| (s.fill, s.tokens as f64 * CELLS as f64 / limit as f64))
        .collect();
    filled.sort_by_key(|(fill, _)| *fill == Fill::Buffer);
    filled.truncate(CELLS);
    let exact: f64 = filled.iter().map(|(_, e)| e).sum();
    let target = (exact.round() as usize).min(CELLS);
    let mut counts: Vec<usize> = filled.iter().map(|(_, e)| (*e as usize).max(1)).collect();
    // Largest remainder first when adding, largest share first when trimming.
    let mut order: Vec<usize> = (0..filled.len()).collect();
    order.sort_by(|&a, &b| {
        let frac = |i: usize| filled[i].1 - filled[i].1.floor();
        frac(b).total_cmp(&frac(a))
    });
    let mut total: usize = counts.iter().sum();
    let mut next = order.iter().cycle();
    while total < target {
        counts[*next.next().unwrap()] += 1;
        total += 1;
    }
    // Minimum squares come out of free space; trim only an overfull window.
    while total > CELLS {
        let Some(i) = (0..counts.len())
            .filter(|&i| counts[i] > 1)
            .max_by_key(|&i| counts[i])
        else {
            break;
        };
        counts[i] -= 1;
        total -= 1;
    }
    let mut cells: Vec<Fill> = filled
        .iter()
        .zip(&counts)
        .flat_map(|((fill, _), &n)| std::iter::repeat_n(*fill, n))
        .collect();
    cells.resize(CELLS, Fill::Free);
    cells
}

fn swatch(fill: Fill, size: f32, theme: &Theme, cx: &App) -> Div {
    let square = div().size(px(size)).flex_none().rounded(px(2.));
    match fill {
        Fill::Category(ix) => square.bg(design::category_color(ix, cx)),
        Fill::Buffer => square.bg(theme.muted_foreground.opacity(0.35)),
        Fill::Free => square.border_1().border_color(theme.border).bg(theme.muted),
        Fill::Deferred => square
            .border_1()
            .border_color(theme.muted_foreground.opacity(0.5)),
    }
}

fn percent(tokens: u64, limit: Option<u64>) -> Option<String> {
    let limit = limit.filter(|&l| l > 0)?;
    let pct = tokens as f64 * 100. / limit as f64;
    Some(if pct > 0. && pct < 1. {
        "<1%".into()
    } else {
        format!("{pct:.0}%")
    })
}

pub struct ContextPanel {
    session: Entity<Session>,
    _subscription: Subscription,
}

impl ContextPanel {
    pub fn new(session: Entity<Session>, cx: &mut Context<Self>) -> Self {
        let subscription = cx.observe(&session, |_, _, cx| cx.notify());
        Self {
            session,
            _subscription: subscription,
        }
    }

    pub fn session(&self) -> &Entity<Session> {
        &self.session
    }

    fn render_usage(&self, usage: &ContextUsage, theme: &Theme, cx: &App) -> AnyElement {
        let summary = match usage.limit {
            Some(limit) => format!(
                "{} / {} tokens · {}",
                human_tokens(usage.used),
                human_tokens(limit),
                percent(usage.used, usage.limit).unwrap_or_default()
            ),
            None => format!("{} tokens used", human_tokens(usage.used)),
        };
        let cells = grid_cells(usage);
        let grid = (!cells.is_empty()).then(|| {
            v_flex()
                .flex_none()
                .gap(px(3.))
                .children(cells.chunks(COLUMNS).map(|row| {
                    h_flex()
                        .gap(px(3.))
                        .children(row.iter().map(|&fill| swatch(fill, 10., theme, cx)))
                }))
        });
        let legend =
            v_flex()
                .flex_1()
                .min_w(px(150.))
                .gap_1()
                .children(slices(usage).into_iter().map(|s| {
                    let deferred = s.fill == Fill::Deferred;
                    h_flex()
                        .gap_2()
                        .text_xs()
                        .child(swatch(s.fill, 8., theme, cx))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .when(deferred, |d| d.text_color(theme.muted_foreground))
                                .child(if deferred {
                                    format!("{} (deferred)", s.name)
                                } else {
                                    s.name
                                }),
                        )
                        .child(
                            div()
                                .text_color(theme.muted_foreground)
                                .child(human_tokens(s.tokens)),
                        )
                        .when_some(
                            percent(s.tokens, usage.limit).filter(|_| !deferred),
                            |d, pct| {
                                d.child(
                                    div()
                                        .w(px(32.))
                                        .text_right()
                                        .text_color(theme.muted_foreground)
                                        .child(pct),
                                )
                            },
                        )
                }));
        let sections = usage.sections.iter().map(|section| {
            let more = section.rows.len().saturating_sub(SECTION_ROWS);
            v_flex()
                .gap_0p5()
                .child(
                    div()
                        .text_xs()
                        .font_medium()
                        .text_color(theme.muted_foreground)
                        .child(section.title.clone()),
                )
                .children(
                    section
                        .rows
                        .iter()
                        .take(SECTION_ROWS)
                        .map(|(label, tokens)| {
                            h_flex()
                                .gap_2()
                                .text_xs()
                                .child(div().flex_1().min_w_0().truncate().child(label.clone()))
                                .child(
                                    div()
                                        .text_color(theme.muted_foreground)
                                        .child(human_tokens(*tokens)),
                                )
                        }),
                )
                .when(more > 0, |d| {
                    d.child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(format!("+{more} more")),
                    )
                })
        });
        v_flex()
            .gap_3()
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(match &usage.model {
                        Some(model) => format!("{summary} · {model}"),
                        None => summary,
                    }),
            )
            .child(
                h_flex()
                    .items_start()
                    .flex_wrap()
                    .gap_4()
                    .children(grid)
                    .child(legend),
            )
            .when(!usage.sections.is_empty(), |d| {
                d.child(
                    div()
                        .id("context-sections")
                        .max_h(px(240.))
                        .overflow_y_scroll()
                        .border_t_1()
                        .border_color(theme.border)
                        .pt_2()
                        .child(v_flex().gap_3().children(sections)),
                )
            })
            .into_any_element()
    }
}

impl Render for ContextPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let session = self.session.read(cx);
        let note = |text: String, color: Hsla| div().text_xs().text_color(color).child(text);
        let body = match &session.context {
            ContextState::Loading => h_flex()
                .gap_2()
                .child(Spinner::new().small())
                .child(note("Reading context…".into(), theme.muted_foreground))
                .into_any_element(),
            ContextState::Unavailable => note(
                match session.record.setup.harness {
                    HarnessKind::ClaudeCode => "Start the conversation to see its context window.",
                    _ => "Context usage appears after the first turn.",
                }
                .into(),
                theme.muted_foreground,
            )
            .into_any_element(),
            ContextState::Failed(error) => note(error.clone(), theme.danger).into_any_element(),
            ContextState::Ready(usage) => self.render_usage(usage, &theme, cx),
        };
        v_flex()
            .gap_2()
            .child(div().text_sm().font_semibold().child("Context window"))
            .child(body)
    }
}

#[cfg(test)]
mod tests {
    use agent_core::{ContextCategory, ContextKind, ContextUsage};

    use super::{Fill, grid_cells, slices};

    fn category(name: &str, tokens: u64, kind: ContextKind) -> ContextCategory {
        ContextCategory {
            name: name.into(),
            tokens,
            kind,
        }
    }

    #[test]
    fn grid_fills_exactly_one_hundred_squares() {
        let usage = ContextUsage {
            used: 60_000,
            limit: Some(200_000),
            categories: vec![
                category("System prompt", 3_100, ContextKind::Used),
                category("Tools", 100, ContextKind::Used),
                category("MCP tools", 9_000, ContextKind::Deferred),
                category("Messages", 56_800, ContextKind::Used),
                category("Autocompact buffer", 33_000, ContextKind::Buffer),
                category("Free space", 107_000, ContextKind::Free),
            ],
            ..Default::default()
        };
        let cells = grid_cells(&usage);
        assert_eq!(cells.len(), 100);
        let count = |f: Fill| cells.iter().filter(|&&c| c == f).count();
        assert_eq!(count(Fill::Category(0)), 2);
        // Under half a percent, still visible.
        assert_eq!(count(Fill::Category(1)), 1);
        assert_eq!(count(Fill::Category(2)), 28);
        assert_eq!(count(Fill::Buffer), 16);
        assert_eq!(count(Fill::Deferred), 0);
        assert_eq!(count(Fill::Free), 53);
        // Categories come first, free space last.
        assert_eq!(cells[0], Fill::Category(0));
        assert_eq!(cells[99], Fill::Free);
    }

    #[test]
    fn totals_only_show_used_and_free() {
        let usage = ContextUsage {
            used: 42_000,
            limit: Some(272_000),
            ..Default::default()
        };
        let cells = grid_cells(&usage);
        assert_eq!(
            cells.iter().filter(|&&c| c == Fill::Category(0)).count(),
            15
        );
        assert_eq!(cells.len(), 100);
        let legend = slices(&usage);
        assert_eq!(legend.len(), 2);
        assert_eq!(legend[1].tokens, 230_000);
    }

    #[test]
    fn no_grid_without_a_limit() {
        let usage = ContextUsage {
            used: 1_000,
            ..Default::default()
        };
        assert!(grid_cells(&usage).is_empty());
        assert_eq!(slices(&usage).len(), 1);
    }

    #[test]
    fn tiny_categories_take_from_free_space() {
        // Claude Code on a 1M window: everything but the buffer is under 2%.
        let usage = ContextUsage {
            used: 21_265,
            limit: Some(1_000_000),
            categories: vec![
                category("System prompt", 2_390, ContextKind::Used),
                category("System tools", 11_666, ContextKind::Used),
                category("Memory files", 385, ContextKind::Used),
                category("Skills", 6_814, ContextKind::Used),
                category("Messages", 10, ContextKind::Used),
                category("Autocompact buffer", 33_000, ContextKind::Buffer),
                category("Free space", 945_735, ContextKind::Free),
            ],
            ..Default::default()
        };
        let cells = grid_cells(&usage);
        assert_eq!(cells.len(), 100);
        assert_eq!(cells.iter().filter(|&&c| c == Fill::Buffer).count(), 3);
        for ix in 0..5 {
            assert_eq!(
                cells.iter().filter(|&&c| c == Fill::Category(ix)).count(),
                1
            );
        }
        assert_eq!(cells.iter().filter(|&&c| c == Fill::Free).count(), 92);
    }

    #[test]
    fn overfull_windows_stay_at_one_hundred() {
        let usage = ContextUsage {
            used: 300_000,
            limit: Some(200_000),
            categories: (0..5)
                .map(|i| category(&format!("c{i}"), 60_000, ContextKind::Used))
                .collect(),
            ..Default::default()
        };
        let cells = grid_cells(&usage);
        assert_eq!(cells.len(), 100);
        assert!(!cells.contains(&Fill::Free));
    }
}
