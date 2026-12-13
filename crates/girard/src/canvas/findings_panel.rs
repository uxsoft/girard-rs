//! The Findings tab: the code review findings an agent reported with Claude
//! Code's `ReportFindings` tool in the open session, filtered by severity or
//! file, each opening its file at its line.

use crate::design::px;
use gpui_kit::component::{ActiveTheme as _, StyledExt as _, Theme, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::chat::findings::{location, severity_counts};
use crate::kanban::review::Finding;
use crate::review_card::severity_tag;
use crate::session::Session;

/// The user asked to open a finding's file.
pub enum FindingsPanelEvent {
    Open {
        path: String,
        /// The finding's first line, 1-based.
        line: Option<u32>,
    },
}

pub struct FindingsPanel {
    session: Option<WeakEntity<Session>>,
    /// The `ReportFindings` item shown; the session's latest when `None`.
    item: Option<usize>,
    severity: Option<&'static str>,
    file: Option<String>,
}

impl EventEmitter<FindingsPanelEvent> for FindingsPanel {}

impl FindingsPanel {
    pub fn new() -> Self {
        Self {
            session: None,
            item: None,
            severity: None,
            file: None,
        }
    }

    /// Shows the findings of `session`: those of item `item`, or its latest.
    /// Filters reset when what is shown changes.
    pub fn show(&mut self, session: &Entity<Session>, item: Option<usize>, cx: &mut Context<Self>) {
        let same_session = self
            .session
            .as_ref()
            .and_then(WeakEntity::upgrade)
            .is_some_and(|s| &s == session);
        if same_session && self.item == item {
            return;
        }
        self.session = Some(session.downgrade());
        self.item = item;
        self.severity = None;
        self.file = None;
        cx.notify();
    }

    fn findings(&self, cx: &App) -> Option<(String, Vec<Finding>)> {
        let session = self.session.as_ref()?.upgrade()?;
        let s = session.read(cx);
        let (_, findings) = s.reported_findings(self.item)?;
        Some((s.record.title.clone(), findings))
    }

    fn shown(&self, finding: &Finding) -> bool {
        self.severity
            .is_none_or(|s| finding.severity.unwrap_or("low") == s)
            && self
                .file
                .as_deref()
                .is_none_or(|f| finding.file.as_deref() == Some(f))
    }

    fn chip(
        id: impl Into<ElementId>,
        label: String,
        selected: bool,
        theme: &Theme,
        accent: Hsla,
    ) -> Stateful<Div> {
        div()
            .id(id)
            .px_2()
            .py_0p5()
            .rounded(px(10.))
            .border_1()
            .text_xs()
            .cursor_pointer()
            .border_color(if selected { accent } else { theme.border })
            .when(selected, |d| d.bg(accent.opacity(0.12)))
            .when(!selected, |d| d.hover(|s| s.bg(theme.muted)))
            .child(label)
    }

    fn render_finding(&self, ix: usize, finding: &Finding, cx: &mut Context<Self>) -> Div {
        let theme = cx.theme();
        let location = location(finding);
        let path = finding.file.clone();
        // A range like `3-5` opens at its start.
        let line = finding
            .line
            .as_deref()
            .and_then(|l| l.split(['-', ',']).next())
            .and_then(|l| l.trim().parse::<u32>().ok());
        v_flex()
            .w_full()
            .gap_1()
            .px_3()
            .py_2()
            .border_b_1()
            .border_color(theme.border)
            .child(
                h_flex()
                    .w_full()
                    .gap_2()
                    .items_start()
                    .child(severity_tag(finding.severity.unwrap_or("low"), cx))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_sm()
                            .font_semibold()
                            .child(finding.title.clone()),
                    ),
            )
            .child(
                h_flex()
                    .w_full()
                    .gap_2()
                    .flex_wrap()
                    .items_center()
                    .text_xs()
                    .children(location.zip(path).map(|(location, path)| {
                        div()
                            .id(("finding-open", ix))
                            .font_family(theme.mono_font_family.clone())
                            .text_color(theme.link)
                            .cursor_pointer()
                            .hover(|s| s.underline())
                            .child(location)
                            .on_click(cx.listener(move |_, _, _, cx| {
                                cx.emit(FindingsPanelEvent::Open {
                                    path: path.clone(),
                                    line,
                                });
                            }))
                    }))
                    .children(finding.category.clone().map(|category| {
                        div()
                            .px_1p5()
                            .rounded(px(4.))
                            .bg(theme.muted)
                            .text_color(theme.muted_foreground)
                            .child(category)
                    })),
            )
            .children(finding.details.clone().map(|details| {
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(details)
            }))
    }
}

impl Default for FindingsPanel {
    fn default() -> Self {
        Self::new()
    }
}

impl Render for FindingsPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        // The reviewer's chat may have unloaded while it wasn't shown.
        if let Some(session) = self.session.as_ref().and_then(WeakEntity::upgrade)
            && !session.read(cx).transcript_loaded()
        {
            session.update(cx, |s, cx| s.ensure_transcript(cx));
        }
        let Some((title, findings)) = self.findings(cx).filter(|(_, f)| !f.is_empty()) else {
            return v_flex()
                .size_full()
                .items_center()
                .justify_center()
                .gap_2()
                .p_4()
                .child(
                    crate::canvas::CanvasTool::Findings
                        .icon()
                        .size(px(32.))
                        .text_color(theme.muted_foreground),
                )
                .child(div().font_semibold().child("No findings"))
                .child(
                    div()
                        .text_xs()
                        .text_center()
                        .text_color(theme.muted_foreground)
                        .child("Code reviews in this session list their findings here."),
                )
                .into_any_element();
        };
        let accent = crate::design::brand(cx).accent;
        let mut files: Vec<(String, usize)> = Vec::new();
        for file in findings.iter().filter_map(|f| f.file.clone()) {
            match files.iter_mut().find(|(f, _)| *f == file) {
                Some((_, n)) => *n += 1,
                None => files.push((file, 1)),
            }
        }
        let severities = severity_counts(&findings);
        let mut severity_chips = vec![
            Self::chip(
                "findings-all",
                format!("All {}", findings.len()),
                self.severity.is_none(),
                &theme,
                accent,
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.severity = None;
                cx.notify();
            }))
            .into_any_element(),
        ];
        for (severity, n) in severities {
            let label = match severity {
                "high" => "High",
                "medium" => "Medium",
                _ => "Low",
            };
            severity_chips.push(
                Self::chip(
                    SharedString::from(format!("findings-{severity}")),
                    format!("{label} {n}"),
                    self.severity == Some(severity),
                    &theme,
                    accent,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.severity = (this.severity != Some(severity)).then_some(severity);
                    cx.notify();
                }))
                .into_any_element(),
            );
        }
        let file_chips: Vec<AnyElement> = if files.len() > 1 {
            files
                .into_iter()
                .enumerate()
                .map(|(i, (file, n))| {
                    let selected = self.file.as_deref() == Some(file.as_str());
                    let name = std::path::Path::new(&file)
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_else(|| file.clone());
                    Self::chip(
                        ("findings-file", i),
                        format!("{name} {n}"),
                        selected,
                        &theme,
                        accent,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.file = (!selected).then(|| file.clone());
                        cx.notify();
                    }))
                    .into_any_element()
                })
                .collect()
        } else {
            Vec::new()
        };
        let rows: Vec<AnyElement> = findings
            .iter()
            .enumerate()
            .filter(|(_, f)| self.shown(f))
            .map(|(ix, f)| self.render_finding(ix, f, cx).into_any_element())
            .collect();
        v_flex()
            .size_full()
            .child(
                v_flex()
                    .w_full()
                    .gap_2()
                    .px_3()
                    .py_2()
                    .border_b_1()
                    .border_color(theme.border)
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .child(format!(
                                "{} · {title}",
                                crate::text::count(findings.len(), "finding", "findings")
                            )),
                    )
                    .child(h_flex().gap_1().flex_wrap().children(severity_chips))
                    .when(!file_chips.is_empty(), |d| {
                        d.child(h_flex().gap_1().flex_wrap().children(file_chips))
                    }),
            )
            .child(
                v_flex()
                    .id("findings-list")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .children(rows),
            )
            .into_any_element()
    }
}
