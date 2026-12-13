//! Settings › Analytics: what every project's tickets, chats and automation
//! runs cost at public API prices, deleted ones included, as a daily chart
//! stacked by project above the projects and tickets that cost most.

use crate::design::px;
use std::collections::HashSet;
use std::time::Duration;

use gpui_kit::component::Selectable as _;
use gpui_kit::component::tooltip::Tooltip;
use providers::api_cost::{Prices, Tally};

use super::analytics_dialog::{Metric, caption, money, muted, share, tick, value_text};
use super::analytics_speed;
use super::*;
use crate::app_analytics::{self, AppAnalytics, ProjectKey, Range};
use crate::project_analytics::{self as analytics, AnalyticsInput, SessionInput};
use crate::speed::SpeedAnalytics;
use crate::text::{duration_ms, human_tokens};

/// How long the tab waits after the workspace changes before counting
/// again, so a streaming session doesn't recount every frame.
const RECOUNT: Duration = Duration::from_secs(1);

/// How many tickets the ranking shows.
const TOP_TICKETS: usize = 8;

/// The chart's height.
const CHART_HEIGHT: f32 = 160.;

pub(crate) struct AnalyticsTab {
    workspace: WeakEntity<Workspace>,
    /// `None` until first counted.
    analytics: Option<AppAnalytics>,
    metric: Metric,
    range: Range,
    counting: Option<Task<()>>,
    /// The workspace changed after the running count read it.
    stale: bool,
    /// Speed shows instead of `metric`.
    speed: bool,
    /// `None` until first measured.
    speed_analytics: Option<SpeedAnalytics>,
    speed_counting: Option<Task<()>>,
    /// Samples arrived since the running speed count read them.
    speed_stale: bool,
    /// The samples' revision the last speed count read.
    speed_seen: u64,
    _workspace_changed: Subscription,
}

impl AnalyticsTab {
    pub(crate) fn new(workspace: &Entity<Workspace>, cx: &mut Context<Self>) -> Self {
        let mut tab = Self {
            workspace: workspace.downgrade(),
            analytics: None,
            metric: Metric::Cost,
            range: Range::default(),
            counting: None,
            stale: false,
            speed: false,
            speed_analytics: None,
            speed_counting: None,
            speed_stale: false,
            speed_seen: 0,
            _workspace_changed: cx.observe(workspace, |this: &mut Self, _, cx| {
                this.stale = true;
                this.count(RECOUNT, cx);
                // Speed changes only with new samples, not as agents stream.
                if this.speed && crate::speed::revision() != this.speed_seen {
                    this.count_speed(RECOUNT, cx);
                }
            }),
        };
        tab.count(Duration::ZERO, cx);
        tab
    }

    /// The section's status line: "$412.80 · 318.4M tokens · 57 tickets
    /// done · last 30 days".
    pub(crate) fn status(&self) -> Option<String> {
        if self.speed {
            return self
                .speed_analytics
                .as_ref()
                .filter(|a| !a.is_empty())
                .map(analytics_speed::status);
        }
        let a = self.analytics.as_ref()?;
        let prices = providers::api_cost::loaded_prices();
        let mut parts = Vec::new();
        if let Some(usd) = analytics::usd(&a.total.models, prices.as_deref()) {
            parts.push(money(usd));
        }
        parts.push(format!(
            "{} tokens",
            human_tokens(a.total.models.tokens().total())
        ));
        parts.push(crate::text::count(
            a.done as usize,
            "ticket done",
            "tickets done",
        ));
        parts.push(a.range.phrase().to_string());
        Some(parts.join(" · "))
    }

    #[cfg(test)]
    pub(crate) fn counted(&self) -> Option<&AppAnalytics> {
        self.analytics.as_ref()
    }

    #[cfg(test)]
    pub(crate) fn measured(&self) -> Option<&SpeedAnalytics> {
        self.speed_analytics.as_ref()
    }

    /// Shows speed, or the usage metric again.
    pub(crate) fn show_speed(&mut self, speed: bool, cx: &mut Context<Self>) {
        if self.speed != speed {
            self.speed = speed;
            if speed {
                self.count_speed(Duration::ZERO, cx);
            }
            cx.notify();
        }
    }

    /// Measures speed again after `delay`, from the samples in `girard.db`,
    /// unless a count is already due.
    fn count_speed(&mut self, delay: Duration, cx: &mut Context<Self>) {
        if self.speed_counting.is_some() {
            self.speed_stale = true;
            return;
        }
        self.speed_counting = Some(cx.spawn(async move |this, cx| {
            if !delay.is_zero() {
                cx.background_executor().timer(delay).await;
            }
            let Ok(range) = this.update(cx, |this, _| {
                this.speed_stale = false;
                this.speed_seen = crate::speed::revision();
                this.range
            }) else {
                return;
            };
            let measured = cx
                .background_executor()
                .spawn(async move {
                    let today = chrono::Local::now().date_naive();
                    let samples = crate::speed::load_since(crate::speed::load_from(range, today))
                        .unwrap_or_else(|e| {
                            tracing::warn!("Cannot read speed samples: {e:#}");
                            Vec::new()
                        });
                    crate::speed::compute(&samples, range, today)
                })
                .await;
            this.update(cx, |this, cx| {
                this.speed_counting = None;
                // A count for a range no longer shown is dropped.
                let current = measured.range == this.range;
                if current {
                    this.speed_analytics = Some(measured);
                }
                if this.speed {
                    if !current {
                        this.count_speed(Duration::ZERO, cx);
                    } else if this.speed_stale {
                        this.count_speed(RECOUNT, cx);
                    }
                }
                cx.notify();
            })
            .ok();
        }));
    }

    fn set_range(&mut self, range: Range, cx: &mut Context<Self>) {
        if self.range != range {
            self.range = range;
            self.stale = true;
            self.count(Duration::ZERO, cx);
            if self.speed {
                self.count_speed(Duration::ZERO, cx);
            }
            cx.notify();
        }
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
            let Ok(Some((range, projects, live))) = this.update(cx, |this, cx| {
                this.stale = false;
                let range = this.range;
                let (projects, live) = this
                    .workspace
                    .upgrade()?
                    .read(cx)
                    .app_analytics_input(range, cx);
                Some((range, projects, live))
            }) else {
                this.update(cx, |this, _| this.counting = None).ok();
                return;
            };
            let counted = cx
                .background_executor()
                .spawn(async move {
                    let now = chrono::Utc::now();
                    let today = chrono::Local::now().date_naive();
                    let archived = crate::archive::load().unwrap_or_else(|e| {
                        tracing::warn!("Cannot read the usage archive: {e:#}");
                        Vec::new()
                    });
                    let projects =
                        app_analytics::with_archive(projects, &archived, &live, now, today);
                    let prices = providers::api_cost::loaded_prices();
                    app_analytics::compute(projects, range, today, prices.as_deref())
                })
                .await;
            this.update(cx, |this, cx| {
                this.counting = None;
                // A count for a range no longer shown is dropped.
                if counted.range == this.range {
                    this.analytics = Some(counted);
                }
                if this.stale {
                    this.count(RECOUNT, cx);
                }
                cx.notify();
            })
            .ok();
        }));
    }

    fn controls(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let (metric, range, speed) = (self.metric, self.range, self.speed);
        let metric_button = |id: &'static str, label: &'static str, value: Metric| {
            crate::design::compact_button(id)
                .label(label)
                .xsmall()
                .ghost()
                .selected(!speed && metric == value)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.metric = value;
                    this.show_speed(false, cx);
                    cx.notify();
                }))
        };
        let speed_button = crate::design::compact_button("settings-analytics-speed")
            .label("Speed")
            .xsmall()
            .ghost()
            .selected(speed)
            .tooltip("Tokens per second and the wait for the first token, by provider and model")
            .on_click(cx.listener(|this, _, _, cx| this.show_speed(true, cx)));
        let mut ranges = h_flex().gap_0p5();
        for value in Range::ALL {
            ranges = ranges.child(
                crate::design::compact_button(SharedString::from(format!(
                    "settings-analytics-range-{}",
                    value.label()
                )))
                .label(value.label())
                .xsmall()
                .ghost()
                .selected(range == value)
                .on_click(cx.listener(move |this, _, _, cx| this.set_range(value, cx))),
            );
        }
        h_flex()
            .gap_3()
            .justify_end()
            .child(
                h_flex()
                    .gap_0p5()
                    .child(metric_button(
                        "settings-analytics-cost",
                        "Cost",
                        Metric::Cost,
                    ))
                    .child(metric_button(
                        "settings-analytics-tokens",
                        "Tokens",
                        Metric::Tokens,
                    ))
                    .child(metric_button(
                        "settings-analytics-time",
                        "Agent time",
                        Metric::Time,
                    ))
                    .child(speed_button),
            )
            .child(ranges)
    }
}

/// `metric` of a chart bar or a total.
fn value(metric: Metric, tokens: &Tally, agent_ms: u64, prices: Option<&Prices>) -> f64 {
    match metric {
        Metric::Cost => analytics::usd(tokens, prices).unwrap_or(0.),
        Metric::Time => agent_ms as f64 / 60_000.,
        Metric::Tokens => tokens.tokens().total() as f64,
    }
}

/// The daily (or weekly) bars, each stacked by project, the biggest at the
/// bottom.
fn chart(
    a: &AppAnalytics,
    metric: Metric,
    prices: Option<&Prices>,
    theme: &Theme,
    cx: &App,
) -> AnyElement {
    let colors: Vec<Hsla> = (0..a.projects.len())
        .map(|ix| design::category_color(ix, cx))
        .collect();
    let bars: Vec<Vec<f64>> = (0..a.starts.len())
        .map(|bar| {
            a.projects
                .iter()
                .map(|p| {
                    let b = &p.buckets[bar];
                    value(metric, &b.tokens, b.time.agent_ms(), prices)
                })
                .collect()
        })
        .collect();
    let max = bars
        .iter()
        .map(|values| values.iter().sum::<f64>())
        .fold(0., f64::max);
    if max <= 0. {
        return div()
            .h(px(CHART_HEIGHT))
            .flex()
            .items_center()
            .justify_center()
            .child(muted(
                &format!("Nothing in the {}.", a.range.phrase()),
                theme,
            ))
            .into_any_element();
    }
    let date = |d: chrono::NaiveDate| d.format("%b %-d").to_string();
    let mut columns = h_flex()
        .flex_1()
        .min_w_0()
        .h(px(CHART_HEIGHT))
        .items_end()
        .gap(px(if a.starts.len() > 45 { 1. } else { 3. }))
        .border_b_1()
        .border_color(theme.border);
    for (ix, values) in bars.iter().enumerate() {
        let start = a.starts[ix];
        let mut lines = vec![if a.bucket_days == 1 {
            start.format("%a, %b %-d").to_string()
        } else {
            format!("Week of {}", date(start))
        }];
        for (p, v) in a.projects.iter().zip(values) {
            if *v > 0. {
                lines.push(format!("{}: {}", p.key.name, value_text(metric, *v)));
            }
        }
        let tooltip = lines.join("\n");
        let mut column = v_flex()
            .id(("settings-analytics-bar", ix))
            .flex_1()
            .min_w(px(1.))
            .h_full()
            .justify_end()
            .tooltip(move |window, cx| Tooltip::new(tooltip.clone()).build(window, cx));
        // Top to bottom: the cheapest project first.
        for (p, v) in values.iter().enumerate().rev() {
            if *v <= 0. {
                continue;
            }
            column = column.child(
                div()
                    .w_full()
                    .h(px((*v / max) as f32 * CHART_HEIGHT).max(px(1.)))
                    .bg(colors[p]),
            );
        }
        columns = columns.child(column);
    }
    let axis = v_flex()
        .w(px(44.))
        .h(px(CHART_HEIGHT))
        .flex_shrink_0()
        .justify_between()
        .text_xs()
        .text_color(theme.muted_foreground)
        .child(div().text_right().child(tick(metric, round(max))))
        .child(div().text_right().child(tick(metric, round(max / 2.))))
        .child(div().text_right().child(tick(metric, 0.)));
    let last = *a
        .starts
        .last()
        .unwrap_or(&chrono::Local::now().date_naive());
    let labels = h_flex()
        .pl(px(52.))
        .justify_between()
        .text_xs()
        .text_color(theme.muted_foreground)
        .child(date(a.starts[0]))
        .child(date(a.starts[a.starts.len() / 2]))
        .child(date(last));
    let mut legend = h_flex().pl(px(52.)).flex_wrap().gap_x_4().gap_y_1();
    for (p, color) in a.projects.iter().zip(&colors) {
        legend = legend.child(
            h_flex()
                .gap_1p5()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(div().size(px(8.)).rounded_full().bg(*color))
                .child(p.key.name.clone()),
        );
    }
    v_flex()
        .gap_2()
        .child(h_flex().gap_2().items_start().child(axis).child(columns))
        .child(labels)
        .child(legend)
        .into_any_element()
}

/// A tick value with two significant digits, so the axis reads cleanly.
fn round(v: f64) -> f64 {
    if v <= 0. {
        return 0.;
    }
    let step = 10f64.powf(v.log10().floor() - 1.);
    (v / step).round() * step
}

/// One row of a ranking: `label`, a bar filled to `share`, and `value`.
fn rank_row(
    id: SharedString,
    label: AnyElement,
    share: f32,
    color: Hsla,
    value: String,
    theme: &Theme,
) -> Stateful<Div> {
    h_flex()
        .id(id)
        .gap_2()
        .text_sm()
        .child(div().w(px(150.)).flex_shrink_0().min_w_0().child(label))
        .child(
            div()
                .flex_1()
                .min_w(px(24.))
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
                .w(px(72.))
                .flex_shrink_0()
                .text_right()
                .truncate()
                .child(value),
        )
}

impl AnalyticsTab {
    fn projects(
        &self,
        a: &AppAnalytics,
        prices: Option<&Prices>,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let metric = self.metric;
        let values: Vec<f64> = a
            .projects
            .iter()
            .map(|p| value(metric, &p.total.models, p.total.time.agent_ms(), prices))
            .collect();
        let max = values.iter().copied().fold(0., f64::max);
        let max_tokens = a
            .projects
            .iter()
            .map(|p| p.total.models.tokens().total())
            .max()
            .unwrap_or(0);
        let mut list = v_flex().gap_2();
        for (ix, (p, v)) in a.projects.iter().zip(&values).enumerate() {
            let fill = share(Some(*v), max, p.total.models.tokens().total(), max_tokens);
            let name = h_flex()
                .gap_1()
                .min_w_0()
                .child(div().min_w_0().truncate().child(p.key.name.clone()))
                .when(p.key.removed, |d| {
                    d.child(
                        div()
                            .flex_shrink_0()
                            .px_1()
                            .rounded(px(4.))
                            .bg(theme.muted)
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child("removed"),
                    )
                })
                .into_any_element();
            let mut row = rank_row(
                SharedString::from(format!("settings-analytics-project-{ix}")),
                name,
                fill,
                design::category_color(ix, cx),
                value_text(metric, *v),
                theme,
            );
            // A live project opens its own analytics.
            if let Some(id) = p.key.id.clone().filter(|_| !p.key.removed) {
                let workspace = self.workspace.clone();
                row = row.cursor_pointer().hover(|s| s.opacity(0.8)).on_click(
                    move |_, window, cx| {
                        workspace
                            .update(cx, |w, cx| w.open_project_analytics(id.clone(), window, cx))
                            .ok();
                    },
                );
            }
            list = list.child(row);
        }
        list.into_any_element()
    }

    fn tickets(&self, a: &AppAnalytics, prices: Option<&Prices>, theme: &Theme) -> AnyElement {
        if a.tickets.is_empty() {
            return muted("No tickets in this range.", theme).into_any_element();
        }
        let mut list = v_flex().gap_2();
        for (ix, t) in a.tickets.iter().take(TOP_TICKETS).enumerate() {
            let project = &a.projects[t.project].key.name;
            let cost = match self.metric {
                Metric::Time => duration_ms(t.usage.time.agent_ms()),
                Metric::Tokens => human_tokens(t.usage.models.tokens().total()),
                Metric::Cost => analytics::usd(&t.usage.models, prices)
                    .map_or_else(|| crate::token_usage::tokens_text(&t.usage), money),
            };
            list = list.child(
                h_flex()
                    .id(SharedString::from(format!(
                        "settings-analytics-ticket-{ix}"
                    )))
                    .gap_2()
                    .text_sm()
                    .child(
                        h_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_1()
                            .child(div().min_w_0().truncate().child(t.title.clone()))
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(format!("· {project}")),
                            ),
                    )
                    .child(div().flex_shrink_0().child(cost)),
            );
        }
        list.into_any_element()
    }
}

impl Render for AnalyticsTab {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let prices = providers::api_cost::loaded_prices();
        let prices = prices.as_deref();
        let controls = self.controls(cx).into_any_element();
        if self.speed {
            let hub = self
                .workspace
                .upgrade()
                .map(|w| w.read(cx).hub.read(cx).providers().to_vec())
                .unwrap_or_default();
            let icons = |id: &str| {
                hub.iter().find(|p| p.id() == id).map_or_else(
                    || Icon::new(Lucide::Globe),
                    |p| crate::usage_panel::provider_icon(p.as_ref()),
                )
            };
            let body = analytics_speed::body(self.speed_analytics.as_ref(), &icons, &theme, cx);
            return v_flex().gap_4().child(controls).child(body).child(caption(
                "Speed is output tokens ÷ the time from a response's first streamed token \
                     to its end; first token is the wait before it. Medians over the range; \
                     subagents aren't measured.",
                &theme,
            ));
        }
        let body = match self.analytics.clone() {
            None => muted("Counting…", &theme).into_any_element(),
            Some(a) if a.is_empty() => muted("No usage recorded yet.", &theme).into_any_element(),
            Some(a) => {
                let column = |title: &'static str, body: AnyElement| {
                    v_flex()
                        .flex_1()
                        .min_w(px(220.))
                        .gap_2()
                        .child(div().text_sm().font_semibold().child(title))
                        .child(body)
                };
                v_flex()
                    .gap_4()
                    .child(chart(&a, self.metric, prices, &theme, cx))
                    .child(
                        h_flex()
                            .items_start()
                            .flex_wrap()
                            .gap_6()
                            .child(column("Projects", self.projects(&a, prices, &theme, cx)))
                            .child(column(
                                "Most expensive tickets",
                                self.tickets(&a, prices, &theme),
                            )),
                    )
                    .into_any_element()
            }
        };
        v_flex().gap_4().child(controls).child(body).child(caption(
            "Estimated at public API prices; subscriptions bill differently. Totals \
                 include deleted tickets and chats. Bars come from Girard's turn records, \
                 which leave out subagents, so they can add up to less than the totals.",
            &theme,
        ))
    }
}

impl Workspace {
    /// Saves a turn's speed samples, named after their providers as they
    /// are now.
    pub(crate) fn record_speed(
        &mut self,
        mut samples: Vec<crate::speed::SpeedSample>,
        cx: &mut Context<Self>,
    ) {
        let hub = self.hub.read(cx);
        for sample in &mut samples {
            sample.provider_name = hub
                .providers()
                .iter()
                .find(|p| p.id() == sample.provider)
                .map(|p| p.name())
                .unwrap_or_else(|| sample.provider.clone());
        }
        let write = cx.background_executor().spawn(async move {
            if let Err(e) = crate::speed::record(&samples) {
                tracing::warn!("Cannot save speed samples: {e:#}");
            }
        });
        // Once they're in, Settings › Analytics › Speed counts again.
        cx.spawn(async move |this, cx| {
            write.await;
            this.update(cx, |_, cx| cx.notify()).ok();
        })
        .detach();
    }

    /// What Settings › Analytics counts of every project, with the turns in
    /// `range`, and the ids of the tickets and sessions still here.
    pub(crate) fn app_analytics_input(
        &self,
        range: Range,
        cx: &App,
    ) -> (Vec<(ProjectKey, AnalyticsInput)>, HashSet<String>) {
        let today = chrono::Local::now().date_naive();
        let since = range.since(today).unwrap_or(chrono::NaiveDate::MIN);
        let mut projects: Vec<(ProjectKey, AnalyticsInput)> = self
            .projects
            .iter()
            .map(|p| {
                let key = ProjectKey {
                    id: Some(p.id.clone()),
                    name: p.name.clone(),
                    removed: false,
                };
                (key, self.analytics_input_since(&p.id, since, cx))
            })
            .collect();
        let live: HashSet<String> = projects
            .first()
            .map(|(_, input)| input.live.clone())
            .unwrap_or_else(|| {
                self.sessions
                    .iter()
                    .map(|s| s.read(cx).id().to_string())
                    .collect()
            });
        // Chats outside any project.
        let loose: Vec<SessionInput> = self
            .sessions
            .iter()
            .map(|s| &s.read(cx).record)
            .filter(|r| {
                r.project_id.is_none()
                    && r.automation_id.is_none()
                    && !r.skills_sync
                    && r.review_of.is_none()
            })
            .map(|r| SessionInput {
                source: Some(analytics::Source::Chats),
                usage: r.usage.clone(),
                turns: analytics::turns_of(r, since),
                active_at: r.updated_at,
            })
            .collect();
        if !loose.is_empty() {
            projects.push((
                ProjectKey {
                    id: None,
                    name: "No project".into(),
                    removed: false,
                },
                AnalyticsInput {
                    tickets: Vec::new(),
                    sessions: loose,
                    now: chrono::Utc::now(),
                    today,
                    live: live.clone(),
                },
            ));
        }
        (projects, live)
    }
}
