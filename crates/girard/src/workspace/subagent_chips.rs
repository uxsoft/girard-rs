//! The chips above the composer, one per subagent of the running turn (or
//! a background one still running), each peeking at what it is doing; the
//! canvas's Subagents tab has the rest.

use super::*;
use crate::canvas::subagents_panel::{status_mark, tag};
use crate::subagents::{Subagent, SubagentStatus, clock, short_tool_name};

/// How many of a subagent's latest tool calls its peek lists.
const PEEK_TOOLS: usize = 3;

/// What one chip shows.
struct Chip {
    launch_id: String,
    label: String,
    status: SubagentStatus,
    elapsed: String,
    background: bool,
}

/// Whether subagent `agent` has a chip, in a session at turn `turn`.
pub(super) fn has_chip(agent: &Subagent, turn: u64, busy: bool) -> bool {
    agent.is_running() || (busy && agent.turn == turn)
}

/// One chip's peek card: what subagent `launch_id` of `session` is doing.
fn peek(
    session: &Entity<Session>,
    launch_id: &str,
    window: &mut Window,
    cx: &mut Context<gpui_kit::component::popover::PopoverState>,
) -> AnyElement {
    let theme = cx.theme().clone();
    let brand = design::brand(cx);
    let now = crate::motion::now(cx);
    let Some(agent) = session.read(cx).subagents.get(launch_id).cloned() else {
        return div().into_any_element();
    };
    let _ = window;
    let mut meta = clock(agent.elapsed(now));
    if agent.tokens > 0 {
        meta.push_str(&format!(
            " · {} tokens",
            crate::text::human_tokens(agent.tokens)
        ));
    }
    let kind = agent.kind.trim().to_string();
    let tag_text = agent
        .model
        .clone()
        .or_else(|| (!kind.is_empty() && kind != agent.label()).then(|| kind.clone()));
    let tools = agent.last_tools(PEEK_TOOLS);
    let last = tools.len().saturating_sub(1);
    let tool_rows = tools.iter().enumerate().map(|(i, tool)| {
        let live = i == last && agent.is_running() && tool.result.is_none();
        h_flex()
            .w_full()
            .gap_2()
            .text_xs()
            .child(
                div()
                    .flex_shrink_0()
                    .w(px(44.))
                    .truncate()
                    .font_medium()
                    .text_color(if live {
                        brand.accent_text
                    } else {
                        theme.foreground
                    })
                    .child(short_tool_name(&tool.name).to_string()),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font_family(theme.mono_font_family.clone())
                    .text_color(if live {
                        theme.foreground
                    } else {
                        theme.muted_foreground
                    })
                    .child(crate::text::one_line(
                        &crate::session::tool_summary(&tool.name, &tool.input),
                        120,
                    )),
            )
    });
    let no_tools = tools.is_empty().then(|| {
        div()
            .text_xs()
            .text_color(theme.muted_foreground)
            .child(if agent.is_running() {
                "No tool calls yet."
            } else {
                "No tool calls reported."
            })
    });
    let stop = agent.can_stop().then(|| {
        let session = session.clone();
        let id = agent.launch_id.clone();
        design::compact_button("subagent-peek-stop")
            .icon(Icon::new(Lucide::Square))
            .label("Stop")
            .xsmall()
            .ghost()
            .tooltip("Stop this background subagent")
            .on_click(move |_, _, cx| session.update(cx, |s, cx| s.stop_subagent(&id, cx)))
    });
    let inspect = {
        let session = session.clone();
        let id = agent.launch_id.clone();
        design::compact_button("subagent-peek-inspect")
            .label("Inspect in canvas")
            .xsmall()
            .on_click(cx.listener(move |state, _, window, cx| {
                state.dismiss(window, cx);
                session.update(cx, |s, cx| s.open_subagent(Some(id.clone()), cx));
            }))
    };
    v_flex()
        .w_full()
        .gap_2()
        .child(
            h_flex()
                .w_full()
                .gap_2()
                .child(status_mark(agent.status, &theme, brand.accent))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .font_semibold()
                        .child(agent.label()),
                )
                .children(tag_text.map(|t| tag(t, &theme)))
                .child(div().flex_1())
                .child(
                    div()
                        .flex_shrink_0()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(meta),
                ),
        )
        .when(
            !agent.description.is_empty() && agent.description != agent.label(),
            |d| {
                d.child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .line_clamp(2)
                        .child(agent.description.clone()),
                )
            },
        )
        .child(
            v_flex()
                .w_full()
                .gap_1()
                .pt_2()
                .border_t_1()
                .border_color(theme.border)
                .children(tool_rows)
                .children(no_tools),
        )
        .child(
            h_flex()
                .w_full()
                .gap_1()
                .justify_end()
                .children(stop)
                .child(inspect),
        )
        .into_any_element()
}

impl Workspace {
    /// The chips of `session`'s subagents, when it has any to show.
    pub(super) fn render_subagent_chips(
        &mut self,
        session: &Entity<Session>,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let brand = design::brand(cx);
        let now = crate::motion::now(cx);
        let s = session.read(cx);
        let (turn, busy) = (s.turn_serial(), s.is_busy());
        // Copy only what the chips show: the transcript redraws them often.
        let agents: Vec<Chip> = s
            .subagents
            .list()
            .iter()
            .filter(|a| has_chip(a, turn, busy))
            .map(|a| Chip {
                launch_id: a.launch_id.clone(),
                label: a.label(),
                status: a.status,
                elapsed: clock(a.elapsed(now)),
                background: a.background,
            })
            .collect();
        if agents.is_empty() {
            return None;
        }
        if agents.iter().any(|a| a.status == SubagentStatus::Running) {
            self.tick_subagent_chips(cx);
        }
        let chips = agents.into_iter().map(|agent| {
            let running = agent.status == SubagentStatus::Running;
            let label = crate::text::one_line(&agent.label, 28);
            let status = match agent.status {
                SubagentStatus::Running => agent.elapsed.clone(),
                other => other.label().to_string(),
            };
            let chip_session = session.clone();
            let id = agent.launch_id.clone();
            let mark = status_mark(agent.status, theme, brand.accent);
            let tooltip = format!("{} · {}", agent.label, agent.status.label());
            let trigger = design::compact_button(SharedString::from(format!(
                "subagent-chip-{}",
                agent.launch_id
            )))
            .rounded(px(14.))
            .xsmall()
            .when(!running, |b| b.ghost())
            .accessibility_label(tooltip.clone())
            .tooltip(tooltip)
            .child(
                h_flex()
                    .gap(px(6.))
                    .items_center()
                    .child(mark)
                    .child(div().child(label))
                    .child(div().text_color(theme.muted_foreground).child(status))
                    .when(agent.background, |d| d.child(tag("bg", theme))),
            );
            let open = self.subagent_peek.as_deref() == Some(agent.launch_id.as_str());
            let workspace = cx.entity().downgrade();
            let peek_id = agent.launch_id.clone();
            Popover::new(SharedString::from(format!(
                "subagent-peek-{}",
                agent.launch_id
            )))
            .anchor(Anchor::BottomLeft)
            .w(design::layout_px(380.))
            .open(open)
            .on_open_change(move |open, _, cx| {
                let id = peek_id.clone();
                workspace
                    .update(cx, |w, cx| {
                        w.subagent_peek = open.then_some(id);
                        cx.notify();
                    })
                    .ok();
            })
            .trigger(trigger)
            .content(move |_, window, cx| peek(&chip_session, &id, window, cx))
            .into_any_element()
        });
        let all = {
            let session = session.clone();
            design::compact_button("subagents-all")
                .label("All in canvas")
                .xsmall()
                .ghost()
                .tooltip("Open the Subagents tab")
                .on_click(move |_, _, cx| session.update(cx, |s, cx| s.open_subagent(None, cx)))
        };
        Some(
            h_flex()
                .id("subagent-chips")
                .w_full()
                .flex_wrap()
                .gap_1p5()
                .items_center()
                .children(chips)
                .child(div().flex_1())
                .child(all)
                .into_any_element(),
        )
    }

    /// Redraws the chips every second while a subagent of the session on
    /// screen runs, for their clocks; it stops once none does, or another
    /// view or session is shown.
    fn tick_subagent_chips(&mut self, cx: &mut Context<Self>) {
        if self.subagent_tick.is_some() {
            return;
        }
        self.subagent_tick = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_secs(1))
                    .await;
                let go_on = this
                    .update(cx, |this, cx| {
                        let running = this.chips_running(cx);
                        if running {
                            cx.notify();
                        } else {
                            this.subagent_tick = None;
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

    /// Whether the session on screen has a subagent running.
    fn chips_running(&self, cx: &App) -> bool {
        matches!(self.pane(), super::main_view::MainPane::Session(s)
            if s.read(cx).subagents.running() > 0)
    }
}
