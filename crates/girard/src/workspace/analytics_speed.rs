//! Settings › Analytics › Speed: each provider's models' writing speed and
//! first-token wait, as a daily median line per model above a ranked table.

use crate::design::px;
use gpui_kit::component::tooltip::Tooltip;

use super::analytics_dialog::muted;
use super::*;
use crate::speed::{ModelSpeed, SpeedAnalytics};

/// The chart's height.
const CHART_HEIGHT: f32 = 160.;
/// A table row's height.
const ROW_HEIGHT: f32 = 36.;

/// A wait: `1.4s`, or `850ms` under a second.
pub(super) fn first_token_text(ms: u64) -> String {
    if ms < 1_000 {
        format!("{ms}ms")
    } else {
        format!("{:.1}s", ms as f64 / 1_000.)
    }
}

pub(super) fn tok_s_text(v: f64) -> String {
    format!("{} tok/s", v.round() as u64)
}

/// The status line: "84 tok/s median · 1.4s to first token · 8,911
/// responses · last 30 days".
pub(super) fn status(a: &SpeedAnalytics) -> String {
    let mut parts = Vec::new();
    if let Some(median) = a.median {
        parts.push(format!("{} median", tok_s_text(median)));
    }
    if let Some(ms) = a.first_token_ms {
        parts.push(format!("{} to first token", first_token_text(ms)));
    }
    parts.push(format!(
        "{} {}",
        thousands(a.responses),
        if a.responses == 1 {
            "response"
        } else {
            "responses"
        }
    ));
    parts.push(a.range.phrase().to_string());
    parts.join(" · ")
}

/// `8,911`.
fn thousands(n: usize) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// A round axis maximum above `v`: the next multiple of 50.
fn nice_max(v: f64) -> f64 {
    ((v / 50.).ceil() * 50.).max(50.)
}

/// The change from the prior range: "↑ 3%", "↓ 6%", "0%" or "—".
fn change_text(change: Option<f64>) -> String {
    match change {
        None => "—".into(),
        Some(c) => {
            let pct = (c * 100.).round() as i64;
            match pct {
                0 => "0%".into(),
                p if p > 0 => format!("↑ {p}%"),
                p => format!("↓ {}%", -p),
            }
        }
    }
}

fn model_label(m: &ModelSpeed) -> String {
    format!("{} · {}", m.model, m.provider_name)
}

fn color_of(m: &ModelSpeed, theme: &Theme, cx: &App) -> Hsla {
    m.color
        .map_or(theme.muted_foreground, |c| design::category_color(c, cx))
}

/// The speed view's body, under the controls.
pub(super) fn body(
    a: Option<&SpeedAnalytics>,
    icons: &dyn Fn(&str) -> Icon,
    theme: &Theme,
    cx: &App,
) -> AnyElement {
    let Some(a) = a else {
        return muted("Counting…", theme).into_any_element();
    };
    if a.is_empty() {
        return muted(
            "No speed measured yet. Girard times each response from now on.",
            theme,
        )
        .into_any_element();
    }
    v_flex()
        .gap_4()
        .child(chart(a, theme, cx))
        .child(
            v_flex()
                .gap_1()
                .child(
                    h_flex()
                        .justify_between()
                        .gap_2()
                        .child(
                            div()
                                .text_sm()
                                .font_semibold()
                                .child("By provider and model"),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child("Bar: p10–p90 · tick: median"),
                        ),
                )
                .child(table(a, icons, theme, cx)),
        )
        .into_any_element()
}

/// The median speed per day (or week) of the charted models, one line each.
fn chart(a: &SpeedAnalytics, theme: &Theme, cx: &App) -> AnyElement {
    let period = if a.bucket_days == 1 { "day" } else { "week" };
    let charted: Vec<&ModelSpeed> = a.charted().collect();
    let top = charted
        .iter()
        .flat_map(|m| m.buckets.iter().flatten())
        .copied()
        .fold(0., f64::max);
    if top <= 0. {
        return div()
            .h(px(CHART_HEIGHT))
            .flex()
            .items_center()
            .justify_center()
            .child(muted(
                &format!("Too few responses to chart yet: a {period} needs three of one model."),
                theme,
            ))
            .into_any_element();
    }
    let max = nice_max(top);
    let series: Vec<(Hsla, Vec<Option<f64>>)> = charted
        .iter()
        .map(|m| (color_of(m, theme, cx), m.buckets.clone()))
        .collect();
    let count = a.starts.len();
    let date = |d: chrono::NaiveDate| d.format("%b %-d").to_string();

    // Hairlines at each tick, under everything else.
    let mut grid = v_flex().absolute().inset_0().justify_between();
    for _ in 0..5 {
        grid = grid.child(div().w_full().h(px(1.)).bg(theme.border));
    }
    // A hover column per bucket, with its medians in the tooltip.
    let mut columns = h_flex().absolute().inset_0();
    for ix in 0..count {
        let start = a.starts[ix];
        let mut lines = vec![if a.bucket_days == 1 {
            start.format("%a, %b %-d").to_string()
        } else {
            format!("Week of {}", date(start))
        }];
        for m in &charted {
            if let Some(v) = m.buckets[ix] {
                lines.push(format!("{}: {}", model_label(m), tok_s_text(v)));
            }
        }
        if lines.len() == 1 {
            lines.push("Too few responses".into());
        }
        let tooltip = lines.join("\n");
        columns = columns.child(
            div()
                .id(("settings-analytics-speed-bucket", ix))
                .flex_1()
                .h_full()
                .hover(|s| s.bg(theme.muted.opacity(0.5)))
                .tooltip(move |window, cx| Tooltip::new(tooltip.clone()).build(window, cx)),
        );
    }
    let lines = canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let step = bounds.size.width / count as f32;
            let at = |ix: usize, v: f64| {
                point(
                    bounds.origin.x + step * (ix as f32 + 0.5),
                    bounds.origin.y + bounds.size.height * (1. - (v / max) as f32),
                )
            };
            for (color, buckets) in &series {
                let mut path = PathBuilder::stroke(px(2.));
                let mut drawn = false;
                for (ix, v) in buckets.iter().enumerate() {
                    let Some(v) = v else {
                        continue;
                    };
                    let joined = ix > 0 && buckets[ix - 1].is_some();
                    let alone = !joined && buckets.get(ix + 1).is_none_or(|next| next.is_none());
                    if alone {
                        // A lone day is a dot.
                        window.paint_quad(
                            fill(
                                Bounds::centered_at(at(ix, *v), size(px(5.), px(5.))),
                                *color,
                            )
                            .corner_radii(px(2.5)),
                        );
                    } else if joined {
                        path.line_to(at(ix, *v));
                        drawn = true;
                    } else {
                        path.move_to(at(ix, *v));
                    }
                }
                if drawn && let Ok(path) = path.build() {
                    window.paint_path(path, *color);
                }
            }
        },
    )
    .absolute()
    .inset_0();
    let plot = div()
        .relative()
        .flex_1()
        .min_w_0()
        .h(px(CHART_HEIGHT))
        .child(grid)
        .child(columns)
        .child(lines);

    let mut axis = v_flex()
        .w(px(44.))
        .h(px(CHART_HEIGHT))
        .flex_shrink_0()
        .justify_between()
        .text_xs()
        .font_family(theme.mono_font_family.clone())
        .text_color(theme.muted_foreground);
    for i in (0..5).rev() {
        axis = axis.child(
            div()
                .text_right()
                .child(format!("{}", (max * i as f64 / 4.).round() as u64)),
        );
    }
    let last = a.starts[count - 1];
    let labels = h_flex()
        .pl(px(52.))
        .justify_between()
        .text_xs()
        .text_color(theme.muted_foreground)
        .child(date(a.starts[0]))
        .child(date(a.starts[count / 2]))
        .child(date(last));
    let mut legend = h_flex().pl(px(52.)).flex_wrap().gap_x_4().gap_y_1();
    for m in &charted {
        legend = legend.child(
            h_flex()
                .gap_1p5()
                .text_xs()
                .child(div().size(px(8.)).rounded_full().bg(color_of(m, theme, cx)))
                .child(m.model.clone())
                .child(
                    div()
                        .text_color(theme.muted_foreground)
                        .child(format!("· {}", m.provider_name)),
                ),
        );
    }
    v_flex()
        .gap_2()
        .child(
            h_flex()
                .justify_between()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(
                    div()
                        .font_medium()
                        .text_color(theme.foreground)
                        .child(format!("Median speed per {period}")),
                )
                .child("tok/s"),
        )
        .child(h_flex().gap_2().items_start().child(axis).child(plot))
        .child(labels)
        .child(legend)
        .into_any_element()
}

/// The table's column widths, after the model's, which takes the rest.
const PROVIDER_W: f32 = 112.;
const SPEED_W: f32 = 200.;
const FIRST_W: f32 = 72.;
const RESPONSES_W: f32 = 72.;
const CHANGE_W: f32 = 60.;

fn table(a: &SpeedAnalytics, icons: &dyn Fn(&str) -> Icon, theme: &Theme, cx: &App) -> AnyElement {
    let scale = nice_max(a.models.iter().map(|m| m.p90).fold(0., f64::max));
    let mono = theme.mono_font_family.clone();
    let cell = |w: f32| div().w(px(w)).flex_shrink_0();
    let header = h_flex()
        .h(px(28.))
        .gap_3()
        .border_b_1()
        .border_color(theme.border)
        .text_xs()
        .text_color(theme.muted_foreground)
        .child(div().flex_1().min_w_0().child("Model"))
        .child(cell(PROVIDER_W).child("Provider"))
        .child(cell(SPEED_W).child("Speed"))
        .child(cell(FIRST_W).text_right().child("First token"))
        .child(cell(RESPONSES_W).text_right().child("Responses"))
        .child(cell(CHANGE_W).text_right().child("vs prior"));
    let mut list = v_flex().child(header);
    for (ix, m) in a.models.iter().enumerate() {
        let color = color_of(m, theme, cx);
        let at = |v: f64| relative((v / scale).clamp(0., 1.) as f32);
        let strip = div()
            .relative()
            .flex_1()
            .min_w_0()
            .h(px(10.))
            .child(
                div()
                    .absolute()
                    .left_0()
                    .right_0()
                    .top(px(4.))
                    .h(px(2.))
                    .rounded(px(1.))
                    .bg(theme.border),
            )
            .child(
                div()
                    .absolute()
                    .top(px(2.))
                    .h(px(6.))
                    .rounded(px(3.))
                    .left(at(m.p10))
                    .w(at(m.p90 - m.p10))
                    .bg(theme.muted_foreground.opacity(0.22)),
            )
            .child(
                div()
                    .absolute()
                    .top_0()
                    .h(px(10.))
                    .w(px(3.))
                    .ml(px(-1.))
                    .rounded(px(2.))
                    .left(at(m.median))
                    .bg(color),
            );
        let change = m.change();
        let slower = change.is_some_and(|c| c <= -0.05);
        let harnesses = m
            .harnesses
            .iter()
            .map(|h| h.label())
            .collect::<Vec<_>>()
            .join(", ");
        let mut details = format!(
            "{} · {}\n{} to {} (p10–p90) over {}\nThrough {harnesses}",
            m.model,
            m.provider_name,
            m.p10.round(),
            tok_s_text(m.p90),
            crate::text::count(m.responses, "response", "responses"),
        );
        if !m.per_turn.is_empty() {
            let labels: Vec<&str> = m.per_turn.iter().map(|h| h.label()).collect();
            let verb = if labels.len() == 1 {
                "reports"
            } else {
                "report"
            };
            details.push_str(&format!(
                "\n{} {verb} no tokens per response, so some samples are whole turns.",
                crate::text::join_and(&labels)
            ));
        }
        list = list.child(
            h_flex()
                .id(("settings-analytics-speed-row", ix))
                .h(px(ROW_HEIGHT))
                .gap_3()
                .border_b_1()
                .border_color(theme.border)
                .tooltip(move |window, cx| Tooltip::new(details.clone()).build(window, cx))
                .child(
                    h_flex()
                        .flex_1()
                        .min_w_0()
                        .gap_2()
                        .child(div().size(px(8.)).flex_shrink_0().rounded_full().bg(color))
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_xs()
                                .font_family(mono.clone())
                                .child(m.model.clone()),
                        ),
                )
                .child(
                    cell(PROVIDER_W)
                        .min_w_0()
                        .flex()
                        .items_center()
                        .gap_1p5()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(icons(&m.provider).xsmall().flex_shrink_0())
                        .child(div().min_w_0().truncate().child(m.provider_name.clone())),
                )
                .child(
                    cell(SPEED_W)
                        .flex()
                        .items_center()
                        .gap_2p5()
                        .child(
                            div()
                                .w(px(84.))
                                .flex_shrink_0()
                                .whitespace_nowrap()
                                .text_right()
                                .text_sm()
                                .font_medium()
                                .font_family(mono.clone())
                                .child(tok_s_text(m.median)),
                        )
                        .child(strip),
                )
                .child(
                    cell(FIRST_W)
                        .text_right()
                        .text_xs()
                        .font_family(mono.clone())
                        .child(m.first_token_ms.map_or("—".into(), first_token_text)),
                )
                .child(
                    cell(RESPONSES_W)
                        .text_right()
                        .text_xs()
                        .font_family(mono.clone())
                        .text_color(theme.muted_foreground)
                        .child(thousands(m.responses)),
                )
                .child(
                    cell(CHANGE_W)
                        .text_right()
                        .text_xs()
                        .font_family(mono.clone())
                        .text_color(if slower {
                            theme.warning
                        } else {
                            theme.muted_foreground
                        })
                        .child(change_text(change)),
                ),
        );
    }
    list.into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn speed_texts() {
        assert_eq!(first_token_text(850), "850ms");
        assert_eq!(first_token_text(1_420), "1.4s");
        assert_eq!(tok_s_text(83.6), "84 tok/s");
        assert_eq!(nice_max(164.), 200.);
        assert_eq!(nice_max(0.), 50.);
        assert_eq!(change_text(Some(0.031)), "↑ 3%");
        assert_eq!(change_text(Some(-0.06)), "↓ 6%");
        assert_eq!(change_text(Some(0.001)), "0%");
        assert_eq!(change_text(None), "—");
        assert_eq!(thousands(8_911), "8,911");
        assert_eq!(thousands(1_234_567), "1,234,567");
        assert_eq!(thousands(12), "12");
    }
}
