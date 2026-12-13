//! What fills a session's context window, shown in a popover from the
//! conversation header: how much is used, one bar split by what uses it, the
//! harness's lists folded, and Compact now and Start fresh.

use crate::design::px;
use std::collections::HashSet;

use agent_core::{ContextKind, ContextUsage, HarnessKind};
use gpui_kit::assets::IconName as Lucide;
use gpui_kit::component::StyledExt as _;
use gpui_kit::component::{
    ActiveTheme as _, Sizable as _, Theme, h_flex, spinner::Spinner, v_flex,
};
use gpui_kit::component::{Disableable as _, Icon, button::ButtonVariants as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::{
    design,
    session::{ContextState, Session},
    text::human_tokens,
};

const SECTION_ROWS: usize = 8;

/// How a slice of the bar or a legend swatch is filled.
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
    /// Titles of the sections shown unfolded.
    open: HashSet<String>,
    _subscription: Subscription,
}

impl ContextPanel {
    pub fn new(session: Entity<Session>, cx: &mut Context<Self>) -> Self {
        let subscription = cx.observe(&session, |_, _, cx| cx.notify());
        Self {
            session,
            open: HashSet::new(),
            _subscription: subscription,
        }
    }

    pub fn session(&self) -> &Entity<Session> {
        &self.session
    }

    fn render_usage(
        &self,
        usage: &ContextUsage,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let model = usage
            .model
            .clone()
            .map(|m| format!(" · {m}"))
            .unwrap_or_default();
        let detail = match usage.limit {
            Some(limit) => format!(
                "of {} · {}{model}",
                human_tokens(limit),
                percent(usage.used, usage.limit).unwrap_or_default()
            ),
            None => format!("tokens used{model}"),
        };
        let headline = h_flex()
            .items_baseline()
            .gap_2()
            .child(
                div()
                    .text_2xl()
                    .font_semibold()
                    .child(human_tokens(usage.used)),
            )
            .child(
                div()
                    .min_w_0()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child(detail),
            );
        let legend = v_flex().gap_1().children(
            slices(usage)
                .into_iter()
                .filter(|s| s.fill != Fill::Free)
                .map(|s| {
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
                }),
        );
        let sections = usage.sections.iter().enumerate().map(|(ix, section)| {
            let open = self.open.contains(&section.title);
            let total: u64 = section.rows.iter().map(|(_, tokens)| tokens).sum();
            let more = section.rows.len().saturating_sub(SECTION_ROWS);
            let title = section.title.clone();
            v_flex()
                .gap_0p5()
                .child(
                    h_flex()
                        .id(("context-section", ix))
                        .gap_2()
                        .px_2()
                        .py_1()
                        .rounded(theme.radius)
                        .bg(theme.muted)
                        .cursor_pointer()
                        .text_xs()
                        .child(
                            Icon::new(if open {
                                Lucide::ChevronDown
                            } else {
                                Lucide::ChevronRight
                            })
                            .xsmall()
                            .text_color(theme.muted_foreground),
                        )
                        .child(div().flex_1().min_w_0().truncate().child(title.clone()))
                        .child(div().text_color(theme.muted_foreground).child(format!(
                            "{} · {}",
                            section.rows.len(),
                            human_tokens(total)
                        )))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if !this.open.remove(&title) {
                                this.open.insert(title.clone());
                            }
                            cx.notify();
                        })),
                )
                .when(open, |d| {
                    d.children(
                        section
                            .rows
                            .iter()
                            .take(SECTION_ROWS)
                            .map(|(label, tokens)| {
                                h_flex()
                                    .gap_2()
                                    .pl(px(28.))
                                    .pr_2()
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
                                .pl(px(28.))
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(format!("+{more} more")),
                        )
                    })
                })
        });
        let session = self.session.read(cx);
        let note = total_only_note(usage, session.harness_label());
        let ready = session.can_recover();
        let (compact, clear) = (session.offers("compact"), session.offers("clear"));
        let actions = h_flex()
            .gap_2()
            .when(compact, |d| {
                d.child(
                    crate::design::button("context-compact")
                        .small()
                        .outline()
                        .icon(Icon::new(Lucide::Minimize2))
                        .label("Compact now")
                        .tooltip("Summarize the conversation so far to free space")
                        .disabled(!ready)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.session.update(cx, |s, cx| s.compact(cx));
                        })),
                )
            })
            .when(clear, |d| {
                d.child(
                    crate::design::button("context-clear")
                        .small()
                        .ghost()
                        .icon(Icon::new(Lucide::Eraser))
                        .label("Start fresh")
                        .tooltip("Clear the conversation; the agent's files stay")
                        .disabled(!ready)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.session
                                .update(cx, |s, cx| s.start_new_conversation(cx));
                        })),
                )
            });
        v_flex()
            .gap_3()
            .child(headline)
            .when(usage.limit.is_some_and(|l| l > 0), |d| {
                d.child(stacked_bar(usage, theme, cx))
            })
            .child(legend)
            .when_some(note, |d, note| {
                d.child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(note),
                )
            })
            .when(!usage.sections.is_empty(), |d| {
                d.child(
                    div()
                        .id("context-sections")
                        .max_h(px(240.))
                        .overflow_y_scroll()
                        .child(v_flex().gap_1().children(sections)),
                )
            })
            .when(compact || clear, |d| d.child(actions))
            .into_any_element()
    }
}

/// Says that `harness` reported only a total, when it gave no breakdown.
fn total_only_note(usage: &ContextUsage, harness: &str) -> Option<String> {
    usage
        .categories
        .is_empty()
        .then(|| format!("{harness} reports a total only, no breakdown."))
}

/// One bar across the window, split by what uses it; the track is free space.
fn stacked_bar(usage: &ContextUsage, theme: &Theme, cx: &App) -> Div {
    let limit = usage.limit.unwrap_or_default().max(1) as f32;
    h_flex()
        .w_full()
        .h(px(10.))
        .rounded(px(5.))
        .overflow_hidden()
        .bg(theme.border)
        .children(slices(usage).into_iter().filter_map(|s| {
            let color = match s.fill {
                Fill::Category(ix) => design::category_color(ix, cx),
                Fill::Buffer => theme.muted_foreground.opacity(0.35),
                Fill::Free | Fill::Deferred => return None,
            };
            Some(
                div()
                    .h_full()
                    .w(relative((s.tokens as f32 / limit).min(1.)))
                    .bg(color),
            )
        }))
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
            ContextState::Ready(usage) => {
                let usage = usage.clone();
                self.render_usage(&usage, &theme, cx)
            }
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

    use super::{Fill, slices, total_only_note};

    fn category(name: &str, tokens: u64, kind: ContextKind) -> ContextCategory {
        ContextCategory {
            name: name.into(),
            tokens,
            kind,
        }
    }

    #[test]
    #[ignore = "requires Vulkan; writes isolated screenshots under target/context-ui-test"]
    fn context_ui_preview() {
        use super::ContextPanel;
        use crate::{assets::Assets, session::ContextState, session::Session, store};
        use agent_core::ContextSection;
        use gpui_kit::component::{ActiveTheme as _, Theme, ThemeMode};
        use gpui_kit::test::TestWindowExt as _;
        use gpui_kit::*;
        use std::sync::Arc;

        struct Host(Entity<ContextPanel>);
        impl Render for Host {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let theme = cx.theme();
                div().size_full().bg(theme.background).child(
                    div()
                        .absolute()
                        .top(px(16.))
                        .right(px(16.))
                        .w(px(360.))
                        .p_3()
                        .rounded(theme.radius_lg)
                        .border_1()
                        .border_color(theme.border)
                        .bg(theme.popover)
                        .child(self.0.clone()),
                )
            }
        }
        let usage = ContextUsage {
            used: 62_500,
            limit: Some(200_000),
            model: Some("claude-opus-5-5".into()),
            categories: vec![
                category("System prompt", 3_100, ContextKind::Used),
                category("System tools", 14_200, ContextKind::Used),
                category("MCP tools", 18_600, ContextKind::Used),
                category("Memory files", 4_300, ContextKind::Used),
                category("Messages", 22_300, ContextKind::Used),
                category("Autocompact buffer", 45_000, ContextKind::Buffer),
                category("Free space", 92_500, ContextKind::Free),
            ],
            sections: vec![
                ContextSection {
                    title: "MCP tools".into(),
                    rows: vec![
                        ("github · create_pull_request".into(), 1_200),
                        ("github · search_code".into(), 1_100),
                        ("girard · create_ticket".into(), 900),
                    ],
                },
                ContextSection {
                    title: "Memory files".into(),
                    rows: vec![("CLAUDE.md".into(), 2_100), ("DESIGN.md".into(), 2_200)],
                },
            ],
        };
        let output = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/context-ui-test");
        std::fs::create_dir_all(&output).unwrap();
        let temp = tempfile::tempdir().unwrap();
        let _data = store::TestDataDir::new(temp.path().join("data"));
        for (appearance, mode) in [("light", ThemeMode::Light), ("dark", ThemeMode::Dark)] {
            let mut cx = HeadlessAppContext::with_platform(
                Arc::new(gpui_wgpu::CosmicTextSystem::new("DejaVu Sans")),
                Arc::new(Assets),
                gpui_kit::platform::current_headless_renderer,
            );
            cx.update(|cx| {
                gpui_kit::init(cx);
                crate::design::init(cx);
                Theme::change(mode, None, cx);
            });
            let project = store::ProjectRecord::new("Girard".into(), temp.path().join("girard"));
            let usage = usage.clone();
            let handle = cx
                .open_window(size(px(820.), px(560.)), |window, cx| {
                    let record = store::SessionRecord::new(&project, store::AgentSetup::default());
                    let session = cx.new(|cx| Session::new(record, cx));
                    session.update(cx, |s, _| s.context = ContextState::Ready(usage));
                    let panel = cx.new(|cx| {
                        let mut panel = ContextPanel::new(session, cx);
                        panel.open.insert("MCP tools".into());
                        panel
                    });
                    let host = cx.new(|_| Host(panel));
                    cx.new(|cx| gpui_kit::base::Root::new(host, window, cx))
                })
                .unwrap();
            for _ in 0..3 {
                cx.run_until_parked();
                cx.update_window(handle.into(), |_, window, cx| window.render_frame(cx))
                    .unwrap();
            }
            cx.capture_screenshot(handle.into())
                .unwrap()
                .save(output.join(format!("context-{appearance}.png")))
                .unwrap();
        }
    }

    #[test]
    fn categories_keep_their_order_and_colors() {
        let usage = ContextUsage {
            used: 60_000,
            limit: Some(200_000),
            categories: vec![
                category("System prompt", 3_100, ContextKind::Used),
                category("MCP tools", 9_000, ContextKind::Deferred),
                category("Messages", 56_800, ContextKind::Used),
                category("Autocompact buffer", 33_000, ContextKind::Buffer),
                category("Free space", 107_000, ContextKind::Free),
            ],
            ..Default::default()
        };
        assert_eq!(total_only_note(&usage, "Claude Code"), None);
        let fills: Vec<Fill> = slices(&usage).iter().map(|s| s.fill).collect();
        // Only what's used takes a color, numbered in order.
        assert_eq!(
            fills,
            [
                Fill::Category(0),
                Fill::Deferred,
                Fill::Category(1),
                Fill::Buffer,
                Fill::Free
            ]
        );
    }

    #[test]
    fn totals_only_show_used_and_free() {
        let usage = ContextUsage {
            used: 42_000,
            limit: Some(272_000),
            ..Default::default()
        };
        let legend = slices(&usage);
        assert_eq!(legend.len(), 2);
        assert_eq!(legend[0].fill, Fill::Category(0));
        assert_eq!(legend[1].tokens, 230_000);
        assert_eq!(
            total_only_note(&usage, "Codex").as_deref(),
            Some("Codex reports a total only, no breakdown.")
        );
        // Without a limit there's no free space to show.
        let usage = ContextUsage {
            used: 1_000,
            ..Default::default()
        };
        assert_eq!(slices(&usage).len(), 1);
    }
}
