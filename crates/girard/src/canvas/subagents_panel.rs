//! The Subagents tab: what the open session's subagents are doing, live
//! (see [`crate::subagents`]). The list of them on the left, the selected
//! one's prompt, steps and result on the right. Read-only, but for Stop on
//! a background subagent.

use std::collections::HashSet;
use std::time::{Duration, Instant};

use crate::design::px;
use gpui_kit::assets::IconName as Lucide;
use gpui_kit::component::{
    ActiveTheme as _, Icon, Sizable as _, StyledExt as _, Theme, button::ButtonVariants as _,
    h_flex, spinner::Spinner, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::session::Session;
use crate::subagents::{
    Step, Subagent, SubagentStatus, ToolStep, clock, line_changes, short_duration, short_tool_name,
};

/// The most lines of a tool's output shown; the last ones.
const OUTPUT_LINES: usize = 40;
/// The most characters of a result shown.
const RESULT_CHARS: usize = 4000;

pub struct SubagentsPanel {
    session: Option<WeakEntity<Session>>,
    /// The subagent shown, by its launch id; else the newest running one,
    /// or the newest.
    selected: Option<String>,
    /// Tool calls whose output the user opened or closed, against what
    /// they show at first.
    toggled: HashSet<String>,
    prompt_open: bool,
    scroll: ScrollHandle,
    /// The steps stay scrolled to the end as they arrive.
    follow: bool,
    _observe: Option<Subscription>,
    /// Redraws every second while a subagent runs, for its clock.
    _tick: Option<Task<()>>,
}

impl SubagentsPanel {
    pub fn new() -> Self {
        Self {
            session: None,
            selected: None,
            toggled: HashSet::new(),
            prompt_open: false,
            scroll: ScrollHandle::new(),
            follow: true,
            _observe: None,
            _tick: None,
        }
    }

    /// Shows the subagents of `session`. A `request` selects the subagent
    /// it names, or with `None` goes back to the newest running one; without
    /// one, the selection stays as the user left it.
    pub fn show(
        &mut self,
        session: &Entity<Session>,
        request: Option<Option<String>>,
        cx: &mut Context<Self>,
    ) {
        let same = self
            .session
            .as_ref()
            .and_then(WeakEntity::upgrade)
            .is_some_and(|s| &s == session);
        if !same {
            self.session = Some(session.downgrade());
            self._observe = Some(cx.observe(session, |this, _, cx| {
                this.keep_ticking(cx);
                cx.notify();
            }));
            self.selected = None;
            self.reset_detail();
            self.keep_ticking(cx);
            cx.notify();
        }
        if let Some(select) = request
            && select != self.selected
        {
            self.selected = select;
            self.reset_detail();
            cx.notify();
        }
    }

    #[cfg(test)]
    pub fn selected(&self) -> Option<&str> {
        self.selected.as_deref()
    }

    fn reset_detail(&mut self) {
        self.toggled.clear();
        self.prompt_open = false;
        self.follow = true;
    }

    /// Shows subagent `launch_id`, as a click on its row does.
    pub fn select(&mut self, launch_id: String, cx: &mut Context<Self>) {
        if self.selected.as_deref() != Some(&launch_id) {
            self.selected = Some(launch_id);
            self.reset_detail();
            cx.notify();
        }
    }

    fn running(&self, cx: &App) -> bool {
        self.session
            .as_ref()
            .and_then(WeakEntity::upgrade)
            .is_some_and(|s| s.read(cx).subagents.running() > 0)
    }

    /// Starts the clock's timer while a subagent runs; it stops itself once
    /// none does.
    fn keep_ticking(&mut self, cx: &mut Context<Self>) {
        if self._tick.is_some() || !self.running(cx) {
            return;
        }
        self._tick = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                let go_on = this
                    .update(cx, |this, cx| {
                        cx.notify();
                        let running = this.running(cx);
                        if !running {
                            this._tick = None;
                        }
                        running
                    })
                    .unwrap_or(false);
                if !go_on {
                    break;
                }
            }
        }));
    }

    /// The subagent shown, of `list`.
    fn shown<'a>(&self, list: &'a [Subagent]) -> Option<&'a Subagent> {
        self.selected
            .as_deref()
            .and_then(|id| list.iter().find(|a| a.launch_id == id))
            .or_else(|| list.iter().rev().find(|a| a.is_running()))
            .or_else(|| list.last())
    }
}

/// A small gray label: a subagent's kind, "Background".
pub(crate) fn tag(text: impl Into<SharedString>, theme: &Theme) -> Div {
    div()
        .flex_shrink_0()
        .px(px(6.))
        .h(px(18.))
        .flex()
        .items_center()
        .rounded(px(5.))
        .bg(theme.secondary)
        .text_color(theme.muted_foreground)
        .text_xs()
        .child(text.into())
}

/// A subagent's status mark: a spinner while it runs, else a dot.
pub(crate) fn status_mark(status: SubagentStatus, theme: &Theme, accent: Hsla) -> AnyElement {
    let dot = |color: Hsla| {
        div()
            .flex_shrink_0()
            .size(px(8.))
            .rounded_full()
            .bg(color)
            .into_any_element()
    };
    match status {
        SubagentStatus::Running => Spinner::new().xsmall().color(accent).into_any_element(),
        SubagentStatus::Done => dot(theme.success),
        SubagentStatus::Failed => dot(theme.danger),
        SubagentStatus::Stopped => dot(theme.muted_foreground),
    }
}

/// The last `n` lines of `text`, marked when cut.
fn last_lines(text: &str, n: usize) -> String {
    let lines: Vec<&str> = text.lines().collect();
    if lines.len() <= n {
        return text.trim_end().to_string();
    }
    format!("…\n{}", lines[lines.len() - n..].join("\n"))
}

fn cut(text: &str, max: usize) -> String {
    match text.char_indices().nth(max) {
        Some((at, _)) => format!("{}…", &text[..at]),
        None => text.to_string(),
    }
}

impl SubagentsPanel {
    fn render_list(
        &self,
        rows: &[Row],
        shown: Option<&str>,
        turn: u64,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let theme = cx.theme().clone();
        let accent = crate::design::brand(cx).accent;
        let row = |agent: &Row, cx: &mut Context<Self>| {
            let id = agent.launch_id.clone();
            let selected = shown == Some(agent.launch_id.as_str());
            v_flex()
                .id(SharedString::from(format!(
                    "subagent-row-{}",
                    agent.launch_id
                )))
                .w_full()
                .gap_0p5()
                .pr_2()
                .py(px(6.))
                .pl(px(8. + 12. * agent.depth as f32))
                .rounded(theme.radius)
                .cursor_pointer()
                .when(selected, |d| d.bg(theme.sidebar_accent))
                .when(!selected, |d| d.hover(|d| d.bg(theme.muted)))
                .on_click(cx.listener(move |this, _, _, cx| this.select(id.clone(), cx)))
                .child(
                    h_flex()
                        .w_full()
                        .gap_2()
                        .text_sm()
                        .child(status_mark(agent.status, &theme, accent))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .font_medium()
                                .child(agent.label.clone()),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(agent.elapsed.clone()),
                        ),
                )
                .when(
                    !agent.description.is_empty() && agent.description != agent.label,
                    |d| {
                        d.child(
                            div()
                                .w_full()
                                .pl(px(20.))
                                .truncate()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(agent.description.clone()),
                        )
                    },
                )
        };
        let group = |label: &'static str| {
            div()
                .px_2()
                .pt_2()
                .pb_1()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(label)
        };
        // Each top-level subagent with the ones it launched under it; the
        // earlier ones newest first.
        let (this_turn, earlier): (Vec<&[Row]>, Vec<&[Row]>) = rows
            .chunk_by(|_, next| next.depth > 0)
            .partition(|block| block[0].turn == turn);
        let mut col = v_flex()
            .id("subagents-list")
            .w(relative(0.34))
            .min_w(px(150.))
            .max_w(px(220.))
            .flex_shrink_0()
            .h_full()
            .overflow_y_scroll()
            .p_2()
            .gap_0p5()
            .border_r_1()
            .border_color(theme.border);
        if !this_turn.is_empty() {
            col = col.child(group("This turn"));
            for agent in this_turn.into_iter().flatten() {
                col = col.child(row(agent, cx));
            }
        }
        if !earlier.is_empty() {
            col = col.child(group("Earlier this run"));
            for agent in earlier.into_iter().rev().flatten() {
                col = col.child(row(agent, cx));
            }
        }
        col
    }

    fn render_tool(
        &self,
        tool: &ToolStep,
        last: bool,
        running: bool,
        now: Instant,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme().clone();
        let brand = crate::design::brand(cx);
        let live = running && last && tool.result.is_none();
        let open_at_first = tool.is_error || live;
        let open = open_at_first != self.toggled.contains(&tool.id);
        let id = tool.id.clone();
        let summary =
            crate::text::one_line(&crate::session::tool_summary(&tool.name, &tool.input), 140);
        let trailing: AnyElement = if tool.is_error {
            div()
                .flex_shrink_0()
                .text_xs()
                .text_color(theme.danger)
                .child("Failed")
                .into_any_element()
        } else if let Some((added, removed)) = line_changes(&tool.name, &tool.input) {
            h_flex()
                .flex_shrink_0()
                .gap_1()
                .text_xs()
                .font_family(theme.mono_font_family.clone())
                .child(div().text_color(theme.success).child(format!("+{added}")))
                .when(removed > 0, |d| {
                    d.child(div().text_color(theme.danger).child(format!("−{removed}")))
                })
                .into_any_element()
        } else {
            let elapsed = short_duration(tool.elapsed(now));
            div()
                .flex_shrink_0()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(if tool.ended.is_none() {
                    format!("running {elapsed}")
                } else {
                    elapsed
                })
                .into_any_element()
        };
        let output = tool
            .result
            .as_deref()
            .filter(|r| open && !r.trim().is_empty())
            .map(|r| {
                div()
                    .w_full()
                    .mt_1()
                    .px(px(10.))
                    .py(px(8.))
                    .rounded(px(7.))
                    .bg(theme.muted)
                    .text_xs()
                    .font_family(theme.mono_font_family.clone())
                    .text_color(theme.muted_foreground)
                    .whitespace_normal()
                    .child(last_lines(r, OUTPUT_LINES))
            });
        let has_output = tool.result.as_deref().is_some_and(|r| !r.trim().is_empty());
        v_flex()
            .w_full()
            .min_w_0()
            .child(
                h_flex()
                    .id(SharedString::from(format!("subagent-tool-{}", tool.id)))
                    .w_full()
                    .gap_2()
                    .text_sm()
                    .when(has_output, |d| {
                        d.cursor_pointer()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if !this.toggled.remove(&id) {
                                    this.toggled.insert(id.clone());
                                }
                                cx.notify();
                            }))
                    })
                    .child(
                        div()
                            .flex_shrink_0()
                            .font_medium()
                            .when(live, |d| d.text_color(brand.accent_text))
                            .child(short_tool_name(&tool.name).to_string()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_xs()
                            .font_family(theme.mono_font_family.clone())
                            .text_color(if live {
                                theme.foreground
                            } else {
                                theme.muted_foreground
                            })
                            .child(summary),
                    )
                    .child(trailing),
            )
            .children(output)
            .into_any_element()
    }

    fn render_detail(
        &self,
        agent: &Subagent,
        session: &Entity<Session>,
        cx: &mut Context<Self>,
    ) -> Div {
        let theme = cx.theme().clone();
        let accent = crate::design::brand(cx).accent;
        let now = crate::motion::now(cx);
        let running = agent.is_running();

        // Header: name, kind, Stop.
        let launch_id = agent.launch_id.clone();
        let stop = agent.can_stop().then(|| {
            let session = session.clone();
            crate::design::compact_button("subagent-stop")
                .icon(Icon::new(Lucide::Square))
                .label("Stop")
                .xsmall()
                .secondary()
                .tooltip("Stop this background subagent")
                .on_click(move |_, _, cx| {
                    session.update(cx, |s, cx| s.stop_subagent(&launch_id, cx));
                })
        });
        let kind = agent.kind.trim();
        let header = h_flex()
            .w_full()
            .gap_2()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_base()
                    .font_semibold()
                    .child(agent.label()),
            )
            .children(stop);
        let mut tags = Vec::new();
        if !kind.is_empty() && kind != agent.label() {
            tags.push(tag(kind.to_string(), &theme));
        }
        if agent.background {
            tags.push(tag("Background", &theme));
        }

        let mut stats = vec![format!(
            "{} {}",
            agent.status.label(),
            clock(agent.elapsed(now))
        )];
        if let Some(model) = &agent.model {
            stats.push(model.clone());
        }
        let tools = agent.tool_count();
        stats.push(match tools {
            1 => "1 tool call".into(),
            n => format!("{n} tool calls"),
        });
        if agent.tokens > 0 {
            stats.push(format!(
                "{} tokens",
                crate::text::human_tokens(agent.tokens)
            ));
        }
        match agent.files_edited() {
            0 => {}
            1 => stats.push("1 file edited".into()),
            n => stats.push(format!("{n} files edited")),
        }
        let stats = h_flex()
            .w_full()
            .flex_wrap()
            .gap_x_4()
            .gap_y_0p5()
            .items_center()
            .text_xs()
            .text_color(theme.muted_foreground)
            .children(tags)
            .children(stats.into_iter().map(|s| div().child(s)));

        let prompt = (!agent.prompt.is_empty()).then(|| {
            let open = self.prompt_open;
            div()
                .id("subagent-prompt")
                .w_full()
                .px(px(10.))
                .py(px(8.))
                .rounded(px(8.))
                .bg(theme.muted)
                .text_xs()
                .cursor_pointer()
                .when(!open, |d| d.line_clamp(3))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.prompt_open = !this.prompt_open;
                    cx.notify();
                }))
                .child(
                    div()
                        .text_color(theme.muted_foreground)
                        .child(format!("Prompt · {}", agent.prompt)),
                )
        });

        // The timeline: a rail of dots beside each step.
        let rail = |mark: AnyElement, line: bool| {
            v_flex()
                .w(px(12.))
                .flex_shrink_0()
                .items_center()
                .pt(px(5.))
                .child(mark)
                .when(line, |d| {
                    d.child(div().flex_1().w(px(1.)).mt_1().bg(theme.border))
                })
        };
        let dot = || {
            div()
                .size(px(7.))
                .rounded_full()
                .bg(theme.border)
                .into_any_element()
        };
        let last_tool = agent.steps.iter().rposition(|s| matches!(s, Step::Tool(_)));
        let streaming = agent
            .streaming
            .as_ref()
            .filter(|(_, t)| !t.trim().is_empty());
        let count = agent.steps.len() + usize::from(streaming.is_some());
        let mut steps = v_flex().w_full();
        for (ix, step) in agent.steps.iter().enumerate() {
            let line = ix + 1 < count || agent.result.is_some();
            let (mark, body): (AnyElement, AnyElement) = match step {
                Step::Thinking(text) => (
                    dot(),
                    div()
                        .text_xs()
                        .italic()
                        .text_color(theme.muted_foreground)
                        .child(format!("Thinking · {}", text.trim()))
                        .into_any_element(),
                ),
                Step::Text(text) => (
                    dot(),
                    div()
                        .text_sm()
                        .child(text.trim().to_string())
                        .into_any_element(),
                ),
                Step::Tool(tool) => {
                    let last = Some(ix) == last_tool;
                    let live = running && last && tool.result.is_none();
                    let mark = if live {
                        Spinner::new().xsmall().color(accent).into_any_element()
                    } else {
                        dot()
                    };
                    (mark, self.render_tool(tool, last, running, now, cx))
                }
            };
            steps = steps.child(
                h_flex()
                    .w_full()
                    .gap(px(10.))
                    .items_stretch()
                    .child(rail(mark, line))
                    .child(div().flex_1().min_w_0().pb(px(10.)).child(body)),
            );
        }
        if let Some((kind, text)) = streaming {
            let body = match kind {
                crate::subagents::StreamKind::Thinking => div()
                    .text_xs()
                    .italic()
                    .text_color(theme.muted_foreground)
                    .child(format!("Thinking · {}", text.trim())),
                crate::subagents::StreamKind::Text => {
                    div().text_sm().child(text.trim().to_string())
                }
            };
            steps = steps.child(
                h_flex()
                    .w_full()
                    .gap(px(10.))
                    .items_stretch()
                    .child(rail(
                        Spinner::new().xsmall().color(accent).into_any_element(),
                        false,
                    ))
                    .child(div().flex_1().min_w_0().pb(px(10.)).child(body)),
            );
        }
        if let Some(result) = agent.result.as_deref().filter(|r| !r.trim().is_empty()) {
            let failed = agent.status == SubagentStatus::Failed;
            steps = steps.child(
                h_flex()
                    .w_full()
                    .gap(px(10.))
                    .items_stretch()
                    .child(rail(status_mark(agent.status, &theme, accent), false))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_1()
                            .p(px(10.))
                            .rounded(px(8.))
                            .border_1()
                            .border_color(theme.border)
                            .child(
                                div()
                                    .text_xs()
                                    .font_medium()
                                    .text_color(if failed {
                                        theme.danger
                                    } else {
                                        theme.muted_foreground
                                    })
                                    .child(if failed {
                                        "Failed"
                                    } else {
                                        "Returned to the main agent"
                                    }),
                            )
                            .child(div().text_sm().child(cut(result.trim(), RESULT_CHARS))),
                    ),
            );
        }
        if count == 0 && agent.result.is_none() {
            steps = steps.child(div().text_xs().text_color(theme.muted_foreground).child(
                if running {
                    "Waiting for its first step…"
                } else {
                    "Its harness didn't report this subagent's steps."
                },
            ));
        }

        let footer = if running {
            "Follows live".to_string()
        } else {
            format!(
                "{} after {}",
                agent.status.label(),
                clock(agent.elapsed(now))
            )
        };

        v_flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .child(
                v_flex()
                    .w_full()
                    .gap_2()
                    .px(px(18.))
                    .pt(px(14.))
                    .pb(px(12.))
                    .border_b_1()
                    .border_color(theme.border)
                    .child(header)
                    .child(stats)
                    .children(prompt),
            )
            .child(
                div()
                    .id("subagent-steps")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .on_scroll(cx.listener(|this, event: &ScrollEvent, _, _| {
                        if event.delta.pixel_delta(px(20.)).y > px(0.) {
                            this.follow = false;
                        }
                    }))
                    .px(px(18.))
                    .py(px(12.))
                    .child(steps),
            )
            .child(
                h_flex()
                    .w_full()
                    .px(px(18.))
                    .py(px(10.))
                    .border_t_1()
                    .border_color(theme.border)
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(footer),
            )
    }
}

/// A subagent as the list shows it.
struct Row {
    launch_id: String,
    label: String,
    description: String,
    status: SubagentStatus,
    elapsed: String,
    depth: usize,
    /// The turn of the top-level subagent it's under, or its own.
    turn: u64,
}

/// `list` in tree order: each top-level subagent (one whose parent isn't
/// followed) in launch order, the ones it launched right under it. Each
/// with its depth and the turn of the top-level one.
fn tree_order(list: &[Subagent]) -> Vec<(&Subagent, usize, u64)> {
    fn visit<'a>(
        list: &'a [Subagent],
        ix: usize,
        depth: usize,
        turn: u64,
        seen: &mut Vec<bool>,
        out: &mut Vec<(&'a Subagent, usize, u64)>,
    ) {
        if std::mem::replace(&mut seen[ix], true) {
            return;
        }
        let agent = &list[ix];
        out.push((agent, depth, turn));
        for (child, a) in list.iter().enumerate() {
            if a.parent.as_deref() == Some(agent.launch_id.as_str()) {
                visit(list, child, depth + 1, turn, seen, out);
            }
        }
    }
    let mut seen = vec![false; list.len()];
    let mut out = Vec::with_capacity(list.len());
    for (ix, agent) in list.iter().enumerate() {
        let followed_parent = agent
            .parent
            .as_deref()
            .is_some_and(|p| list.iter().any(|a| a.launch_id == p));
        if !followed_parent {
            visit(list, ix, 0, agent.turn, &mut seen, &mut out);
        }
    }
    out
}

impl Render for SubagentsPanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let Some(session) = self.session.as_ref().and_then(WeakEntity::upgrade) else {
            return div().size_full().into_any_element();
        };
        // Copy what's drawn, so the session isn't held across listeners:
        // the list's lines, and the one subagent shown in full.
        let now = crate::motion::now(cx);
        let (rows, shown, turn) = {
            let s = session.read(cx);
            let list = s.subagents.list();
            let rows: Vec<Row> = tree_order(list)
                .into_iter()
                .map(|(a, depth, turn)| Row {
                    launch_id: a.launch_id.clone(),
                    label: a.label(),
                    description: a.description.clone(),
                    status: a.status,
                    elapsed: clock(a.elapsed(now)),
                    depth,
                    turn,
                })
                .collect();
            (rows, self.shown(list).cloned(), s.turn_serial())
        };
        if rows.is_empty() {
            return v_flex()
                .size_full()
                .items_center()
                .justify_center()
                .gap_2()
                .p_4()
                .child(
                    Icon::new(Lucide::Bot)
                        .size(px(32.))
                        .text_color(theme.muted_foreground),
                )
                .child(div().font_semibold().child("No subagents yet"))
                .child(
                    div()
                        .text_xs()
                        .text_center()
                        .text_color(theme.muted_foreground)
                        .child("Subagents your agents start show here while Girard runs."),
                )
                .into_any_element();
        }
        // Back at the end, the steps follow again; following, they stay
        // at the end as they grow.
        let max = self.scroll.max_offset().y;
        let offset = self.scroll.offset().y;
        if offset <= -max + px(4.) {
            self.follow = true;
        }
        if self.follow && shown.as_ref().is_some_and(Subagent::is_running) {
            self.scroll.set_offset(point(px(0.), -max));
        }
        let list_view = self.render_list(
            &rows,
            shown.as_ref().map(|a| a.launch_id.as_str()),
            turn,
            cx,
        );
        h_flex()
            .size_full()
            .items_start()
            .child(list_view)
            .children(shown.map(|agent| self.render_detail(&agent, &session, cx)))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::subagents::Subagents;
    use agent_core::ContentBlock;
    use serde_json::json;

    #[::core::prelude::v1::test]
    fn nested_subagents_sit_under_their_own_parent() {
        let now = Instant::now();
        let launch = |id: &str| ContentBlock::ToolUse {
            id: id.into(),
            name: "Agent".into(),
            input: json!({"description": id, "prompt": "go"}),
        };
        let mut s = Subagents::default();
        s.assistant(None, &[launch("A"), launch("B")], 1, now);
        // A launches A1 after B started.
        s.assistant(Some("A"), &[launch("A1")], 1, now);
        s.assistant(Some("A1"), &[launch("A1a")], 1, now);
        let order: Vec<(&str, usize)> = tree_order(s.list())
            .into_iter()
            .map(|(a, depth, _)| (a.launch_id.as_str(), depth))
            .collect();
        assert_eq!(order, [("A", 0), ("A1", 1), ("A1a", 2), ("B", 0)]);
    }
}
