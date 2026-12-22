//! A project's analytics in one dialog: what its tickets, chats and
//! automation runs cost at public API prices, where the agents' time went,
//! the last 30 days, and how long tickets sat in each Kanban stage.

use crate::design::px;
use std::collections::HashSet;
use std::time::Duration;

use gpui_kit::component::Selectable as _;
use gpui_kit::component::chart::{BarChart, PieChart};
use providers::api_cost::Prices;

use super::*;
use crate::project_analytics::{
    self as analytics, AnalyticsInput, DAYS, ProjectAnalytics, SessionInput, Source, TicketInput,
};
use crate::text::{duration_ms, human_tokens};
use crate::token_usage::{self, UsageTotal};

/// The dialog's width; a smaller window narrows it.
pub(super) const WIDTH: f32 = 760.;

/// How long the dialog waits after the workspace changes before counting
/// again, so a streaming session doesn't recount every frame.
const RECOUNT: Duration = Duration::from_secs(1);

/// How many tickets the top list shows.
const TOP_TICKETS: usize = 8;

/// What the daily chart shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum Metric {
    Cost,
    Time,
    Tokens,
}

pub(super) struct ProjectAnalyticsView {
    workspace: WeakEntity<Workspace>,
    project: String,
    /// `None` until first counted.
    analytics: Option<ProjectAnalytics>,
    metric: Metric,
    scroll: ScrollHandle,
    counting: Option<Task<()>>,
    /// The workspace changed after the running count read it.
    stale: bool,
    _workspace_changed: Subscription,
}

impl ProjectAnalyticsView {
    pub(super) fn new(
        workspace: &Entity<Workspace>,
        project: String,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut view = Self {
            workspace: workspace.downgrade(),
            project,
            analytics: None,
            metric: Metric::Cost,
            scroll: ScrollHandle::new(),
            counting: None,
            stale: false,
            _workspace_changed: cx.observe(workspace, |this: &mut Self, _, cx| {
                this.stale = true;
                this.count(RECOUNT, cx);
            }),
        };
        view.count(Duration::ZERO, cx);
        view
    }

    /// Scrolls the content `y` pixels down.
    #[cfg(test)]
    pub(super) fn preview_scroll(&self, y: f32) {
        self.scroll.set_offset(point(px(0.), px(-y)));
    }

    /// Counts again after `delay`, unless a count is already due.
    fn count(&mut self, delay: Duration, cx: &mut Context<Self>) {
        if self.counting.is_some() {
            return;
        }
        self.counting = Some(cx.spawn(async move |this, cx| {
            if !delay.is_zero() {
                cx.background_executor().timer(delay).await;
            }
            let Ok(Some((project, mut input))) = this.update(cx, |this, cx| {
                this.stale = false;
                let project = this.project.clone();
                let input = this
                    .workspace
                    .upgrade()?
                    .read(cx)
                    .project_analytics_input(&project, cx)?;
                Some((project, input))
            }) else {
                this.update(cx, |this, _| this.counting = None).ok();
                return;
            };
            let counted = cx
                .background_executor()
                .spawn(async move {
                    // Deleted tickets and chats count from the archive.
                    match crate::archive::load() {
                        Ok(archived) => input.add_archived(
                            archived
                                .iter()
                                .filter(|e| e.project_id.as_deref() == Some(project.as_str())),
                        ),
                        Err(e) => tracing::warn!("Cannot read the usage archive: {e:#}"),
                    }
                    analytics::compute(&input)
                })
                .await;
            this.update(cx, |this, cx| {
                this.analytics = Some(counted);
                this.counting = None;
                if this.stale {
                    this.count(RECOUNT, cx);
                }
                cx.notify();
            })
            .ok();
        }));
    }
}

impl Render for ProjectAnalyticsView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let header = self.workspace.upgrade().and_then(|workspace| {
            let w = workspace.read(cx);
            let name = w.project(&self.project)?.name.clone();
            Some((name, w.project_icon(&self.project)))
        });
        let Some((name, icon)) = header else {
            return div()
                .text_sm()
                .text_color(theme.muted_foreground)
                .child("This project was removed.")
                .into_any_element();
        };
        let prices = providers::api_cost::loaded_prices();
        let prices = prices.as_deref();
        let header = h_flex()
            .gap_3()
            .pb_1()
            .child(project_settings::project_icon(icon, px(40.), &theme))
            .child(
                v_flex()
                    .min_w_0()
                    .child(div().text_lg().font_semibold().truncate().child(name))
                    .child(crate::form::muted(
                        "Estimated at public API prices; subscriptions bill differently.",
                        &theme,
                    )),
            );
        let body = match &self.analytics {
            None => muted("Counting…", &theme).into_any_element(),
            Some(a) if a.is_empty() => {
                muted("No usage recorded in this project yet.", &theme).into_any_element()
            }
            Some(a) => {
                let section = |title: &'static str, body: AnyElement| {
                    v_flex()
                        .gap_3()
                        .pt_4()
                        .border_t_1()
                        .border_color(theme.border)
                        .child(div().text_sm().font_semibold().child(title))
                        .child(body)
                };
                v_flex()
                    .gap_4()
                    .child(tiles(a, prices, &theme))
                    .child(section("Cost by model", models(a, prices, &theme, cx)))
                    .child(section("Agent time", agent_time(&a.total, &theme, cx)))
                    .child(section("By source", sources(a, prices, &theme, cx)))
                    .child(section("Last 30 days", self.daily(a, prices, &theme, cx)))
                    .child(section("Kanban stages", stages(a, &theme, cx)))
                    .when(!a.tickets.is_empty(), |d| {
                        d.child(section("Top tickets", top_tickets(a, prices, &theme, cx)))
                    })
                    .into_any_element()
            }
        };
        v_flex()
            // Fills the dialog by flexing (see `fit_child`).
            .w_full()
            .flex_1()
            .min_h_0()
            .gap_3()
            .child(header)
            .child(
                div()
                    .id("project-analytics-content")
                    // As tall as this when the window has room; a dialog
                    // filling the window squeezes it (see `movable_dialog`).
                    .h(crate::design::layout_px(640.))
                    .flex_grow(1.)
                    .flex_shrink(1.)
                    .min_h(px(120.))
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .pr_1()
                    .child(body),
            )
            .into_any_element()
    }
}

impl ProjectAnalyticsView {
    /// The last 30 days as bars, by the metric picked above them.
    fn daily(
        &self,
        a: &ProjectAnalytics,
        prices: Option<&Prices>,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let metric = self.metric;
        let toggle = |id: &'static str, label: &'static str, value: Metric| {
            crate::design::compact_button(id)
                .label(label)
                .xsmall()
                .ghost()
                .selected(metric == value)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.metric = value;
                    cx.notify();
                }))
        };
        let points: Vec<(SharedString, SharedString, f64)> = a
            .days
            .iter()
            .map(|d| {
                let value = match metric {
                    Metric::Cost => analytics::usd(&d.tokens, prices).unwrap_or(0.),
                    Metric::Time => d.time.agent_ms() as f64 / 60_000.,
                    Metric::Tokens => d.tokens.tokens().total() as f64,
                };
                (
                    d.date.format("%b %-d").to_string().into(),
                    d.date.format("%a, %b %-d").to_string().into(),
                    value,
                )
            })
            .collect();
        let empty = points.iter().all(|(_, _, v)| *v == 0.);
        let accent = design::brand(cx).accent;
        let chart = BarChart::new(points)
            .id("project-analytics-days")
            .band(|p: &(SharedString, SharedString, f64)| p.0.clone())
            .value(|p| p.2)
            .fill(move |_, _, _, _| accent)
            .corner_radii(Corners::all(px(2.)))
            .value_axis(true)
            .band_tick_count(6)
            .value_tick_format(move |v| tick(metric, v))
            .tooltip_title(|p| p.1.clone())
            .tooltip_value(move |_, v| value_text(metric, v).into())
            .appear_key(metric);
        let what = match metric {
            Metric::Cost => "Estimated cost",
            Metric::Time => "Agent time",
            Metric::Tokens => "Tokens",
        };
        v_flex()
            .gap_2()
            .child(
                h_flex()
                    .gap_1()
                    .child(
                        div()
                            .flex_1()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(format!("{what} per day")),
                    )
                    .child(toggle("analytics-metric-cost", "Cost", Metric::Cost))
                    .child(toggle("analytics-metric-time", "Agent time", Metric::Time))
                    .child(toggle("analytics-metric-tokens", "Tokens", Metric::Tokens)),
            )
            .child(if empty {
                div()
                    .h(px(160.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(muted(&format!("Nothing in the last {DAYS} days."), theme))
                    .into_any_element()
            } else {
                div().h(px(180.)).w_full().child(chart).into_any_element()
            })
            .child(caption(
                "From Girard's turn records, which leave out subagents and deleted chats, so \
                 days can add up to less than the totals above.",
                theme,
            ))
            .into_any_element()
    }
}

/// The headline numbers.
fn tiles(a: &ProjectAnalytics, prices: Option<&Prices>, theme: &Theme) -> AnyElement {
    let (_, notes) = token_usage::cost(&a.total, prices);
    let cost = analytics::usd(&a.total.models, prices).map_or("Unknown".into(), money);
    let time = &a.total.time;
    let waiting = match time.waiting_ms {
        0 => format!("{} turns", a.total.turns),
        ms => format!("+ {} waiting on you", duration_ms(ms)),
    };
    let ticket_usd: Option<f64> = a
        .tickets
        .iter()
        .map(|t| analytics::usd(&t.usage.models, prices))
        .sum();
    let per_ticket = match (ticket_usd, a.tickets.len()) {
        (Some(usd), n) if n > 0 => money(usd / n as f64),
        _ => "—".into(),
    };
    let lead = a
        .lead_time_ms
        .map_or_else(String::new, |ms| format!("avg {} to Done", duration_ms(ms)));
    h_flex()
        .flex_wrap()
        .gap_3()
        .child(tile(
            "analytics-tile-cost",
            "Est. cost",
            cost,
            token_usage::tokens_text(&a.total),
            Some(notes.join("\n")),
            theme,
        ))
        .child(tile(
            "analytics-tile-time",
            "Agent time",
            duration_ms(time.agent_ms()),
            waiting,
            None,
            theme,
        ))
        .child(tile(
            "analytics-tile-done",
            "Tickets done",
            format!("{} of {}", a.done, a.ticket_count),
            lead,
            None,
            theme,
        ))
        .child(tile(
            "analytics-tile-per-ticket",
            "Per ticket",
            per_ticket,
            format!(
                "over {}",
                crate::text::count(a.tickets.len(), "ticket", "tickets")
            ),
            None,
            theme,
        ))
        .into_any_element()
}

fn tile(
    id: &'static str,
    label: &'static str,
    value: String,
    detail: String,
    tooltip: Option<String>,
    theme: &Theme,
) -> impl IntoElement {
    v_flex()
        .id(id)
        .flex_1()
        .min_w(px(140.))
        .gap_0p5()
        .p_3()
        .rounded(theme.radius)
        .border_1()
        .border_color(theme.border)
        .child(
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(label),
        )
        .child(div().text_xl().font_semibold().truncate().child(value))
        .child(
            div()
                .min_h(px(16.))
                .text_xs()
                .text_color(theme.muted_foreground)
                .truncate()
                .child(detail),
        )
        .when_some(tooltip.filter(|t| !t.is_empty()), |d, tooltip| {
            d.tooltip(move |window, cx| {
                gpui_kit::component::tooltip::Tooltip::new(tooltip.clone()).build(window, cx)
            })
        })
}

/// Each model's tokens and cost, its share of the cost as a bar.
fn models(a: &ProjectAnalytics, prices: Option<&Prices>, theme: &Theme, cx: &App) -> AnyElement {
    let costs = analytics::model_costs(&a.total.models, prices);
    let total_usd: f64 = costs.iter().filter_map(|c| c.usd).sum();
    let max_tokens = costs.iter().map(|c| c.tokens.total()).max().unwrap_or(0);
    let accent = design::brand(cx).accent;
    let mut list = v_flex().gap_2();
    for (ix, c) in costs.iter().enumerate() {
        let share = share(c.usd, total_usd, c.tokens.total(), max_tokens);
        let breakdown = token_usage::breakdown(c.tokens);
        list = list.child(
            bar_row(
                SharedString::from(format!("analytics-model-{ix}")),
                c.model.clone(),
                share,
                accent,
                human_tokens(c.tokens.total()),
                c.usd.map_or("no price".into(), money),
                theme,
            )
            .tooltip(move |window, cx| {
                gpui_kit::component::tooltip::Tooltip::new(breakdown.clone()).build(window, cx)
            }),
        );
    }
    list.into_any_element()
}

/// Where the agents' time went, as a ring with its legend.
fn agent_time(total: &UsageTotal, theme: &Theme, cx: &App) -> AnyElement {
    let t = &total.time;
    // Earlier turns are gray: their split is unknown.
    let color = |ix| design::category_color(ix, cx);
    let parts: Vec<(&'static str, u64, Hsla)> = [
        ("Model", t.llm_ms, color(0)),
        ("Tools", t.tool_ms, color(1)),
        ("Waiting on you", t.waiting_ms, color(2)),
        (
            "Earlier turns, not split",
            t.unsplit_ms,
            theme.muted_foreground,
        ),
    ]
    .into_iter()
    .filter(|(_, ms, _)| *ms > 0)
    .collect();
    let all: u64 = parts.iter().map(|(_, ms, _)| ms).sum();
    if all == 0 {
        return muted("No turn time recorded yet.", theme).into_any_element();
    }
    let surface = theme.background;
    let ring = PieChart::new(parts.clone())
        .id("project-analytics-time")
        .value(|p: &(&'static str, u64, Hsla)| p.1 as f32)
        .color(|p| p.2)
        .outer_radius(64.)
        .inner_radius(40.)
        .pad_angle(0.02)
        .tooltip_name(|p| p.0.into())
        .tooltip_value(|p, _, share| format!("{} ({share:.0}%)", duration_ms(p.1)).into());
    let mut legend = v_flex().flex_1().min_w_0().gap_1p5();
    for (label, ms, color) in &parts {
        legend = legend.child(
            h_flex()
                .gap_2()
                .text_sm()
                .child(
                    div()
                        .size(px(10.))
                        .flex_shrink_0()
                        .rounded(px(2.))
                        .bg(*color)
                        .border_1()
                        .border_color(surface),
                )
                .child(div().flex_1().min_w_0().truncate().child(*label))
                .child(div().child(duration_ms(*ms)))
                .child(
                    div()
                        .w(px(44.))
                        .text_right()
                        .text_color(theme.muted_foreground)
                        .child(format!("{:.0}%", *ms as f64 / all as f64 * 100.)),
                ),
        );
    }
    legend = legend.child(
        h_flex()
            .gap_2()
            .pt_1p5()
            .border_t_1()
            .border_color(theme.border)
            .text_sm()
            .font_medium()
            .child(div().w(px(10.)))
            .child(div().flex_1().child("Total"))
            .child(div().child(duration_ms(all)))
            .child(div().w(px(44.))),
    );
    h_flex()
        .gap_6()
        .items_center()
        .child(div().size(px(150.)).flex_shrink_0().child(ring))
        .child(legend)
        .into_any_element()
}

/// Ticket work, code review, chats and automations side by side.
fn sources(a: &ProjectAnalytics, prices: Option<&Prices>, theme: &Theme, cx: &App) -> AnyElement {
    let costs: Vec<(Source, Option<f64>, &UsageTotal)> = a
        .by_source
        .iter()
        .map(|(s, u)| (*s, analytics::usd(&u.models, prices), u))
        .collect();
    let total_usd: f64 = costs.iter().filter_map(|c| c.1).sum();
    let total_tokens = a.total.models.tokens().total();
    let accent = design::brand(cx).accent;
    let mut list = v_flex().gap_2();
    for (source, usd, usage) in costs {
        let share = share(usd, total_usd, usage.models.tokens().total(), total_tokens);
        list = list.child(bar_row(
            SharedString::from(format!("analytics-source-{source:?}")),
            source.label().to_string(),
            share,
            accent,
            duration_ms(usage.time.agent_ms()),
            usd.map_or("—".into(), money),
            theme,
        ));
    }
    list.into_any_element()
}

/// The time tickets spent in each stage, from their stage logs.
fn stages(a: &ProjectAnalytics, theme: &Theme, cx: &App) -> AnyElement {
    let all: u64 = a.stages.iter().map(|s| s.total_ms).sum();
    if all == 0 {
        return muted(
            "No stage history yet. Girard logs when tickets enter each stage from now on.",
            theme,
        )
        .into_any_element();
    }
    let color = design::progress(cx).text;
    let mut list = v_flex().gap_2();
    for s in &a.stages {
        let average = match s.tickets {
            0 => "—".to_string(),
            n => format!("avg {}", duration_ms(s.total_ms / n as u64)),
        };
        list = list.child(bar_row(
            SharedString::from(format!("analytics-stage-{:?}", s.stage)),
            s.stage.label().to_string(),
            s.total_ms as f32 / all as f32,
            color,
            average,
            duration_ms(s.total_ms),
            theme,
        ));
    }
    list.when_some(a.lead_time_ms, |d, ms| {
        d.child(caption(
            &format!(
                "Tickets take {} on average from To Do to Done.",
                duration_ms(ms)
            ),
            theme,
        ))
    })
    .child(caption(
        "Logged for tickets that moved since Girard started tracking stages.",
        theme,
    ))
    .into_any_element()
}

/// The most expensive tickets.
fn top_tickets(
    a: &ProjectAnalytics,
    prices: Option<&Prices>,
    theme: &Theme,
    cx: &App,
) -> AnyElement {
    let mut tickets: Vec<(&str, Option<f64>, &UsageTotal)> = a
        .tickets
        .iter()
        .map(|t| {
            (
                t.title.as_str(),
                analytics::usd(&t.usage.models, prices),
                &t.usage,
            )
        })
        .collect();
    // Already most tokens first, which breaks ties and orders unpriced ones.
    tickets.sort_by(|a, b| b.1.unwrap_or(-1.).total_cmp(&a.1.unwrap_or(-1.)));
    let max = tickets.iter().filter_map(|t| t.1).fold(0., f64::max);
    let max_tokens = tickets
        .iter()
        .map(|t| t.2.models.tokens().total())
        .max()
        .unwrap_or(0);
    let accent = design::brand(cx).accent;
    let mut list = v_flex().gap_2();
    for (ix, (title, usd, usage)) in tickets.into_iter().take(TOP_TICKETS).enumerate() {
        let share = share(usd, max, usage.models.tokens().total(), max_tokens);
        list = list.child(bar_row(
            SharedString::from(format!("analytics-ticket-{ix}")),
            title.to_string(),
            share,
            accent,
            duration_ms(usage.time.agent_ms()),
            usd.map_or_else(|| token_usage::tokens_text(usage), money),
            theme,
        ));
    }
    list.into_any_element()
}

/// A labelled row: `label`, a bar filled to `share`, then `detail` and
/// `value`.
pub(super) fn bar_row(
    id: SharedString,
    label: String,
    share: f32,
    color: Hsla,
    detail: String,
    value: String,
    theme: &Theme,
) -> Stateful<Div> {
    h_flex()
        .id(id)
        .gap_3()
        .text_sm()
        .child(div().w(px(200.)).flex_shrink_0().truncate().child(label))
        .child(
            div()
                .flex_1()
                .min_w(px(40.))
                .h(px(8.))
                .rounded(px(4.))
                .bg(theme.muted)
                .child(
                    div()
                        .h_full()
                        .w(relative(share.clamp(0., 1.)))
                        .rounded(px(4.))
                        .bg(color),
                ),
        )
        .child(
            div()
                .w(px(112.))
                .flex_shrink_0()
                .text_right()
                .text_color(theme.muted_foreground)
                .truncate()
                .child(detail),
        )
        .child(
            div()
                .w(px(84.))
                .flex_shrink_0()
                .text_right()
                .truncate()
                .child(value),
        )
}

/// A bar's fill: `usd` of `of_usd`, or `tokens` of `of_tokens` when
/// nothing has a price.
pub(super) fn share(usd: Option<f64>, of_usd: f64, tokens: u64, of_tokens: u64) -> f32 {
    if of_usd > 0. {
        (usd.unwrap_or(0.) / of_usd) as f32
    } else if of_tokens > 0 {
        tokens as f32 / of_tokens as f32
    } else {
        0.
    }
}

pub(super) fn muted(text: &str, theme: &Theme) -> Div {
    div()
        .text_sm()
        .text_color(theme.muted_foreground)
        .child(text.to_string())
}

pub(super) fn caption(text: &str, theme: &Theme) -> Div {
    div()
        .text_xs()
        .text_color(theme.muted_foreground)
        .child(text.to_string())
}

/// `$3.18`, or `<$0.01` for a cost that rounds to nothing.
pub(super) fn money(usd: f64) -> String {
    if usd > 0. && usd < 0.01 {
        "<$0.01".into()
    } else {
        providers::money(usd, "USD")
    }
}

/// A value axis label of the daily chart.
pub(super) fn tick(metric: Metric, v: f64) -> String {
    match metric {
        // Small steps such as $0.50 keep their fraction.
        Metric::Cost if v.fract() == 0. => format!("${v:.0}"),
        Metric::Cost => format!("${v:.2}"),
        // Minutes, in hours from an hour on.
        Metric::Time if v >= 60. && (v / 60.).fract() == 0. => format!("{:.0}h", v / 60.),
        Metric::Time if v >= 60. => format!("{:.1}h", v / 60.),
        Metric::Time if v.fract() == 0. => format!("{v:.0}m"),
        Metric::Time => format!("{v:.1}m"),
        Metric::Tokens => human_tokens(v as u64),
    }
}

/// A day's exact value, for its tooltip.
pub(super) fn value_text(metric: Metric, v: f64) -> String {
    match metric {
        Metric::Cost => money(v),
        Metric::Time => duration_ms((v * 60_000.) as u64),
        Metric::Tokens => format!("{} tokens", human_tokens(v as u64)),
    }
}

impl Workspace {
    /// Opens `project_id`'s analytics.
    pub(super) fn open_project_analytics(
        &mut self,
        project_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.project(&project_id).is_none() {
            return;
        }
        let workspace = cx.entity();
        let view = cx.new(|cx| ProjectAnalyticsView::new(&workspace, project_id, cx));
        window.open_movable_dialog(cx, "Project analytics", move |dialog, _, _| {
            dialog
                .w(crate::design::layout_px(WIDTH))
                .fit_child(view.clone())
        });
    }

    /// What the analytics count of `project_id`: its own tickets, the chats
    /// and automation runs that aren't a ticket's, and every session's turns.
    pub(super) fn project_analytics_input(
        &self,
        project_id: &str,
        cx: &App,
    ) -> Option<AnalyticsInput> {
        self.project(project_id)?;
        let today = chrono::Local::now().date_naive();
        let since = today - chrono::Days::new(DAYS as u64 - 1);
        Some(self.analytics_input_since(project_id, since, cx))
    }

    /// What the analytics count of `project_id`, with the turns that ended
    /// on `since` or later; the archive isn't read here.
    pub(super) fn analytics_input_since(
        &self,
        project_id: &str,
        since: chrono::NaiveDate,
        cx: &App,
    ) -> AnalyticsInput {
        let today = chrono::Local::now().date_naive();
        let project_tickets: Vec<&crate::kanban::Ticket> = self
            .workflow
            .tickets
            .iter()
            .filter(|t| t.project_id == project_id)
            .collect();
        let ticket_session = |id: &str| {
            project_tickets.iter().any(|t| {
                t.session_id == id || t.review.as_ref().is_some_and(|r| r.session_id == id)
            })
        };
        let automations: HashSet<String> = self
            .project_automations(project_id, cx)
            .into_iter()
            .collect();
        let mut sessions: Vec<SessionInput> = self
            .sessions
            .iter()
            .filter_map(|s| {
                let r = &s.read(cx).record;
                let source = match r.automation_id() {
                    Some(a) if automations.contains(a) => Some(Source::Automations),
                    Some(_) => return None,
                    None if r.project_id.as_deref() != Some(project_id) => return None,
                    None if r.review_of().is_some() || ticket_session(&r.id) => None,
                    None => Some(Source::Chats),
                };
                Some(SessionInput {
                    source,
                    usage: r.usage.clone(),
                    turns: analytics::turns_of(r, since),
                    active_at: r.updated_at,
                })
            })
            .collect();
        // A Done ticket keeps its deleted reviewer's turns.
        sessions.extend(
            project_tickets
                .iter()
                .filter(|t| !t.remote)
                .filter_map(|t| {
                    let here = self.reviewer_session(t, cx).is_some();
                    let turns: Vec<_> = crate::archive::kept_review_days(t, here)
                        .iter()
                        .filter(|d| d.day >= since)
                        .map(crate::archive::Day::turn)
                        .collect();
                    (!turns.is_empty()).then(|| SessionInput {
                        source: None,
                        usage: None,
                        turns,
                        active_at: self.ticket_active_at(t, cx),
                    })
                }),
        );
        // A ticket another computer runs has no usage here.
        let tickets = project_tickets
            .iter()
            .filter(|t| !t.remote)
            .map(|t| TicketInput {
                title: t.title.clone(),
                stage: t.stage,
                usage: t.usage.clone(),
                stages: t.stages.clone(),
                active_at: self.ticket_active_at(t, cx),
                ended_at: None,
            })
            .collect();
        let live = self
            .workflow
            .tickets
            .iter()
            .map(|t| t.id.clone())
            .chain(self.sessions.iter().map(|s| s.read(cx).id().to_string()))
            .collect();
        AnalyticsInput {
            tickets,
            sessions,
            now: chrono::Utc::now(),
            today,
            live,
        }
    }

    /// When `ticket` reached Done, or its session was last active.
    pub(super) fn ticket_active_at(
        &self,
        ticket: &crate::kanban::Ticket,
        cx: &App,
    ) -> chrono::DateTime<chrono::Utc> {
        let done = ticket
            .stages
            .iter()
            .rev()
            .find(|e| e.stage == crate::kanban::Stage::Done)
            .filter(|_| ticket.stage == crate::kanban::Stage::Done);
        done.map(|e| e.at)
            .or_else(|| {
                self.ticket_session(ticket, cx)
                    .map(|s| s.read(cx).record.updated_at)
            })
            .or_else(|| ticket.stages.last().map(|e| e.at))
            .unwrap_or_else(chrono::Utc::now)
    }
}
