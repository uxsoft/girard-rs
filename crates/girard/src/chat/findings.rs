//! The card under a code review's `ReportFindings` call: how many findings
//! of each severity, the first few, and a way to see them all in the canvas.

use super::*;
use crate::design::px;
use crate::kanban::review::Finding;
use crate::review_card::severity_tag;
use crate::session::SessionEvent;

/// How many findings the card lists.
const SHOWN: usize = 3;

/// Where a finding is, as `file:line`.
pub(crate) fn location(finding: &Finding) -> Option<String> {
    let file = finding.file.as_deref()?.trim();
    if file.is_empty() {
        return None;
    }
    Some(match finding.line.as_deref().map(str::trim) {
        Some(line) if !line.is_empty() => format!("{file}:{line}"),
        _ => file.to_string(),
    })
}

/// The number of findings of each severity, most severe first.
pub(crate) fn severity_counts(findings: &[Finding]) -> Vec<(&'static str, usize)> {
    ["high", "medium", "low"]
        .into_iter()
        .map(|severity| {
            let n = findings
                .iter()
                .filter(|f| f.severity.unwrap_or("low") == severity)
                .count();
            (severity, n)
        })
        .filter(|(_, n)| *n > 0)
        .collect()
}

pub(super) fn render(
    session: &Entity<Session>,
    ix: usize,
    findings: Vec<Finding>,
    nested: bool,
    cx: &App,
) -> AnyElement {
    let theme = cx.theme();
    let brand = design::brand(cx);
    let title = match findings.len() {
        0 => "Code review: no findings".to_string(),
        n => format!(
            "Code review: {}",
            crate::text::count(n, "finding", "findings")
        ),
    };
    let open = {
        let session = session.clone();
        move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
            session.update(cx, |_, cx| cx.emit(SessionEvent::OpenFindings { item: ix }));
        }
    };
    let rows = findings.iter().take(SHOWN).map(|finding| {
        h_flex()
            .w_full()
            .gap_2()
            .items_center()
            .text_xs()
            .child(severity_tag(finding.severity.unwrap_or("low"), cx))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .text_ellipsis()
                    .whitespace_nowrap()
                    .child(finding.title.clone()),
            )
            .children(location(finding).map(|location| {
                div()
                    .flex_shrink_0()
                    .max_w(px(240.))
                    .overflow_hidden()
                    .text_ellipsis()
                    .whitespace_nowrap()
                    .font_family(theme.mono_font_family.clone())
                    .text_color(theme.muted_foreground)
                    .child(location)
            }))
    });
    let more = findings.len().saturating_sub(SHOWN);
    v_flex()
        .w_full()
        .when(nested, |d| d.pl_6())
        .child(
            v_flex()
                .w_full()
                .gap_2()
                .px_3()
                .py_2()
                .rounded(theme.radius_lg)
                .border_1()
                .border_color(theme.border)
                .bg(theme.background)
                .child(
                    h_flex()
                        .w_full()
                        .gap_2()
                        .items_center()
                        .child(icon_tile(IconName::Search, &brand))
                        .child(div().flex_1().text_sm().font_semibold().child(title))
                        .children(severity_counts(&findings).into_iter().map(|(severity, n)| {
                            h_flex()
                                .gap_1()
                                .items_center()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(severity_tag(severity, cx))
                                .child(n.to_string())
                        }))
                        .when(!findings.is_empty(), |d| {
                            d.child(
                                design::compact_button(("findings-open", ix))
                                    .label("View findings")
                                    .xsmall()
                                    .primary()
                                    .tooltip("Show every finding in the canvas")
                                    .on_click(open),
                            )
                        }),
                )
                .children(rows)
                .when(more > 0, |d| {
                    d.child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(format!("and {more} more")),
                    )
                }),
        )
        .into_any_element()
}
