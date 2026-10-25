//! The card closing a finished ticket's conversation: what the ticket cost
//! at public API prices, and where the agent's time went.

use std::collections::BTreeMap;
use std::time::Duration;

use chrono::{DateTime, Utc};
use gpui_kit::component::tooltip::Tooltip;
use providers::api_cost::Prices;

use super::*;
use crate::token_usage::{self, TicketSessionUsage, TimeTotal, UsageRole, UsageTotal};

/// What the card shows, worked out from the saved summary.
#[derive(Debug, PartialEq)]
pub(super) struct SummaryView {
    /// The cost, the token total and what qualifies them; `None` until
    /// the ticket's final token use is counted.
    pub cost: Option<(String, String, String)>,
    pub time: Option<TimeView>,
    pub waiting: Option<String>,
    pub elapsed: String,
    /// Each session's share, when there is more than one.
    pub parts: Vec<String>,
}

#[derive(Debug, PartialEq)]
pub(super) struct TimeView {
    pub agent: String,
    pub llm: String,
    pub tool: String,
    /// The LLM's share of the split time, 0 to 1.
    pub llm_share: f32,
    pub unsplit: Option<String>,
}

fn duration(ms: u64) -> String {
    format_elapsed(Duration::from_millis(ms))
}

fn cost_of(total: &UsageTotal, prices: Option<&Prices>) -> Option<(String, String, String)> {
    if total.is_empty() {
        return None;
    }
    if total.models.tokens().total() == 0 {
        return Some((
            "Not reported".into(),
            String::new(),
            "The harness or model didn't report token counts, so tokens and cost are unknown."
                .into(),
        ));
    }
    let (cost, notes) = token_usage::cost(total, prices);
    Some((cost, token_usage::tokens_text(total), notes.join("\n")))
}

fn time_of(time: &TimeTotal) -> Option<TimeView> {
    if time.agent_ms() == 0 {
        return None;
    }
    let split = time.llm_ms + time.tool_ms;
    Some(TimeView {
        agent: duration(time.agent_ms()),
        llm: duration(time.llm_ms),
        tool: duration(time.tool_ms),
        llm_share: if split == 0 {
            0.
        } else {
            time.llm_ms as f32 / split as f32
        },
        unsplit: (time.unsplit_ms > 0).then(|| duration(time.unsplit_ms)),
    })
}

pub(super) fn view(
    usage: &BTreeMap<String, TicketSessionUsage>,
    started_at: DateTime<Utc>,
    finished_at: DateTime<Utc>,
    prices: Option<&Prices>,
) -> SummaryView {
    let mut total = UsageTotal::default();
    for entry in usage.values() {
        total.add(&entry.usage);
    }
    let mut parts = Vec::new();
    if usage.len() > 1 || usage.values().any(|e| e.role == UsageRole::Review) {
        let mut entries: Vec<_> = usage.values().collect();
        entries.sort_by_key(|e| e.role == UsageRole::Review);
        parts = entries
            .into_iter()
            .map(|e| {
                let mut line = format!("{}: ", e.role.label());
                let mut bits = Vec::new();
                if let Some((cost, _, _)) = cost_of(&e.usage, prices) {
                    bits.push(cost);
                }
                if e.usage.time.agent_ms() > 0 {
                    bits.push(duration(e.usage.time.agent_ms()));
                }
                line.push_str(&if bits.is_empty() {
                    "nothing counted".to_string()
                } else {
                    bits.join(" · ")
                });
                line
            })
            .collect();
    }
    SummaryView {
        cost: cost_of(&total, prices),
        time: time_of(&total.time),
        waiting: (total.time.waiting_ms > 0).then(|| duration(total.time.waiting_ms)),
        elapsed: duration(
            (finished_at - started_at)
                .to_std()
                .unwrap_or_default()
                .as_millis() as u64,
        ),
        parts,
    }
}

pub(super) fn render(
    session_id: &str,
    ix: usize,
    usage: &BTreeMap<String, TicketSessionUsage>,
    started_at: DateTime<Utc>,
    finished_at: DateTime<Utc>,
    cx: &App,
) -> AnyElement {
    let theme = cx.theme().clone();
    let brand = design::brand(cx);
    let prices = providers::api_cost::loaded_prices();
    let view = view(usage, started_at, finished_at, prices.as_deref());
    let finished = finished_at
        .with_timezone(&chrono::Local)
        .format("%b %-d, %H:%M")
        .to_string();
    let row = |label: &'static str| {
        h_flex().w_full().gap_3().items_baseline().child(
            div()
                .w(px(150.))
                .flex_shrink_0()
                .text_color(theme.muted_foreground)
                .child(label),
        )
    };
    let muted = theme.muted_foreground;

    let cost = match view.cost {
        None => row("Cost at API prices").child(
            h_flex()
                .gap_1()
                .text_color(muted)
                .child(Spinner::new().xsmall())
                .child("Counting…"),
        ),
        Some((cost, tokens, notes)) => row("Cost at API prices").child(
            h_flex()
                .id(SharedString::from(format!("ticket-cost-{session_id}-{ix}")))
                .gap_2()
                .items_baseline()
                .child(div().font_semibold().child(cost))
                .when(!tokens.is_empty(), |d| {
                    d.child(div().text_xs().text_color(muted).child(tokens))
                })
                .when(!notes.is_empty(), |d| {
                    d.tooltip(move |window, cx| Tooltip::new(notes.clone()).build(window, cx))
                }),
        ),
    };

    let time = view.time.map(|t| {
        let bar = h_flex()
            .w_full()
            .h(px(6.))
            .rounded_full()
            .overflow_hidden()
            .bg(theme.muted)
            .child(div().h_full().w(relative(t.llm_share)).bg(brand.accent))
            .child(div().h_full().flex_1().bg(muted.opacity(0.45)));
        let swatch = |color: Hsla| div().size(px(8.)).rounded_full().bg(color);
        v_flex()
            .w_full()
            .gap_1p5()
            .child(row("Agent time").child(div().font_semibold().child(t.agent)))
            .child(
                v_flex().w_full().gap_1().pl(px(162.)).child(bar).child(
                    h_flex()
                        .gap_3()
                        .flex_wrap()
                        .text_xs()
                        .text_color(muted)
                        .child(
                            h_flex()
                                .gap_1()
                                .child(swatch(brand.accent))
                                .child(format!("LLM {}", t.llm)),
                        )
                        .child(
                            h_flex()
                                .gap_1()
                                .child(swatch(muted.opacity(0.45)))
                                .child(format!("Tool calls {}", t.tool)),
                        )
                        .when_some(t.unsplit, |d, unsplit| {
                            d.child(format!("{unsplit} not split (recorded before timing)"))
                        }),
                ),
            )
    });

    card(&theme, false)
        .text_sm()
        .child(
            h_flex()
                .gap_2()
                .child(icon_tile(IconName::CircleCheck, &brand))
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .child(div().font_semibold().child("Ticket complete"))
                        .child(
                            div()
                                .text_xs()
                                .text_color(muted)
                                .child(format!("Finished {finished}")),
                        ),
                ),
        )
        .child(cost)
        .when_some(time, |c, time| c.child(time))
        .when_some(view.waiting, |c, waiting| {
            c.child(row("Waiting for you").child(div().text_color(muted).child(waiting)))
        })
        .child(
            row("Elapsed").child(
                div()
                    .text_color(muted)
                    .child(format!("{} (planning start → Done)", view.elapsed)),
            ),
        )
        .when(!view.parts.is_empty(), |c| {
            c.child(
                v_flex()
                    .pt_1()
                    .border_t_1()
                    .border_color(theme.border)
                    .text_xs()
                    .text_color(muted)
                    .children(view.parts),
            )
        })
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use providers::api_cost::TokenCount;

    fn usage(role: UsageRole, input: u64, time: TimeTotal) -> TicketSessionUsage {
        let mut total = UsageTotal {
            turns: 1,
            time,
            ..Default::default()
        };
        total.models.add(
            "m",
            TokenCount {
                input,
                ..Default::default()
            },
        );
        TicketSessionUsage { role, usage: total }
    }

    #[::core::prelude::v1::test]
    fn summary_splits_time_and_lists_sessions() {
        let start = Utc::now();
        let end = start + chrono::Duration::hours(26);
        let mut map = BTreeMap::new();
        map.insert(
            "main".to_string(),
            usage(
                UsageRole::Implementation,
                1000,
                TimeTotal {
                    llm_ms: 90_000,
                    tool_ms: 30_000,
                    waiting_ms: 5_000,
                    unsplit_ms: 0,
                },
            ),
        );
        map.insert(
            "review".to_string(),
            usage(
                UsageRole::Review,
                500,
                TimeTotal {
                    unsplit_ms: 60_000,
                    ..Default::default()
                },
            ),
        );
        let v = view(&map, start, end, None);
        assert_eq!(v.cost.as_ref().unwrap().0, "cost unknown");
        assert_eq!(v.cost.as_ref().unwrap().1, "1.5k tokens");
        let t = v.time.unwrap();
        assert_eq!(t.agent, "3m 00s");
        assert_eq!((t.llm.as_str(), t.tool.as_str()), ("1m 30s", "30s"));
        assert_eq!(t.llm_share, 0.75);
        assert_eq!(t.unsplit.as_deref(), Some("1m 00s"));
        assert_eq!(v.waiting.as_deref(), Some("5s"));
        assert_eq!(v.elapsed, "1d 02h");
        assert_eq!(
            v.parts,
            vec![
                "Implementation: cost unknown · 2m 00s".to_string(),
                "Code review: cost unknown · 1m 00s".to_string(),
            ]
        );
    }

    #[::core::prelude::v1::test]
    fn summary_counts_while_usage_is_missing() {
        let now = Utc::now();
        let v = view(&BTreeMap::new(), now, now, None);
        assert_eq!(v.cost, None);
        assert_eq!(v.time, None);
        assert_eq!(v.waiting, None);
        assert!(v.parts.is_empty());
    }
}
