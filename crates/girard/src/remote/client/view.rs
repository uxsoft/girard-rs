//! A session on another computer, in the main pane: its transcript as
//! `RemoteItem`s (not the local `ChatItem` view), the cards waiting in it,
//! and a text-only composer. Everything it does goes over
//! [`RemoteComputers::request`].

use crate::design::px;
use std::collections::{HashMap, HashSet};

use gpui_kit::assets::IconName as Lucide;
use gpui_kit::component::message_scroller::{MessageScroller, MessageScrollerState};
use gpui_kit::component::{
    ActiveTheme as _, Icon, Sizable as _, StyledExt as _, Theme,
    button::ButtonVariants as _,
    h_flex,
    input::{InputEvent, InputState, Textarea, TextareaState},
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use remote_protocol::rpc::{
    Call, Decision, ErrorCode, NoticeLevel, RemoteItem, SessionStatus, SessionSummary,
};

use super::conn::ConnStatus;
use super::{Change, RemoteComputers, RemoteTranscript};
use crate::design;
use crate::workspace::main_header::{
    self, MainHeader, Room, crumb, crumb_icon, crumb_separator, crumb_title, crumbs, toolbar,
    toolbar_gap, toolbar_note,
};

/// What a card being filled in holds until it is sent.
#[derive(Default)]
pub(super) struct CardState {
    /// A question card: the options picked, per question.
    pub picks: Vec<HashSet<usize>>,
    /// Text fields: a plan's feedback, an elicitation's text and numbers.
    pub inputs: HashMap<String, Entity<InputState>>,
    /// An elicitation's switches and choices.
    pub values: HashMap<String, serde_json::Value>,
    /// Sent, waiting for the other computer.
    pub sending: bool,
}

pub struct RemoteSessionView {
    pub(super) computers: Entity<RemoteComputers>,
    pub transcript: Entity<RemoteTranscript>,
    scroller: Entity<MessageScrollerState>,
    composer: Entity<TextareaState>,
    /// Rows shown as (a row for earlier items, items, the working row).
    shape: (bool, usize, bool),
    /// Expanded rows, by their index on the other computer.
    expanded: HashSet<u32>,
    pub(super) cards: HashMap<String, CardState>,
    /// The last thing the other computer refused.
    pub(super) error: Option<String>,
    sending: bool,
    /// A message that didn't go out, back to the composer.
    restore: Option<String>,
    header: MainHeader,
    /// The canvas is shown, for the header's toggle; the workspace sets it.
    pub canvas_open: bool,
    _subscriptions: Vec<Subscription>,
}

impl RemoteSessionView {
    /// Forgets the rows' heights, after the interface zoomed.
    pub fn remeasure(&self, cx: &mut App) {
        self.scroller.update(cx, |s, cx| s.remeasure(cx));
    }

    pub fn new(
        host_id: &str,
        session_id: &str,
        header: MainHeader,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let computers = super::computers(cx);
        let transcript = computers.update(cx, |c, cx| c.open(host_id, session_id, cx));
        let scroller = cx.new(|cx| MessageScrollerState::new(0, cx));
        let composer = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 10)
                .placeholder("Message")
                .submit_on_enter(true)
        });
        let subscriptions = vec![
            cx.observe(&computers, |_, _, cx| cx.notify()),
            cx.observe(&transcript, |_, _, cx| cx.notify()),
            cx.subscribe_in(
                &composer,
                window,
                |this, _, event: &InputEvent, window, cx| match event {
                    InputEvent::PressEnter { shift: false, .. } => this.send(window, cx),
                    InputEvent::Change => cx.notify(),
                    _ => {}
                },
            ),
        ];
        Self {
            computers,
            transcript,
            scroller,
            composer,
            shape: (false, 0, false),
            expanded: HashSet::new(),
            cards: HashMap::new(),
            error: None,
            sending: false,
            restore: None,
            header,
            canvas_open: false,
            _subscriptions: subscriptions,
        }
    }

    pub fn host_id(&self, cx: &App) -> String {
        self.transcript.read(cx).host_id.clone()
    }

    pub fn session_id(&self, cx: &App) -> String {
        self.transcript.read(cx).session_id.clone()
    }

    /// What the computer is called.
    pub(super) fn computer_name(&self, cx: &App) -> String {
        let host = self.host_id(cx);
        self.computers
            .read(cx)
            .computer(&host)
            .map(|c| c.host.name.clone())
            .unwrap_or_else(|| "the other computer".into())
    }

    /// Whether this computer may act there now: connected with full
    /// control.
    pub(super) fn can_act(&self, cx: &App) -> bool {
        let host = self.host_id(cx);
        self.computers
            .read(cx)
            .computer(&host)
            .is_some_and(|c| c.is_online() && !c.watches_only())
    }

    fn summary(&self, cx: &App) -> Option<SessionSummary> {
        self.transcript.read(cx).summary.clone()
    }

    /// Sends `call` about this session, reporting a refusal on the view.
    /// `done` runs on the answer, refused or not.
    pub(super) fn call(
        &mut self,
        call: Call,
        cx: &mut Context<Self>,
        done: impl FnOnce(&mut Self, bool, &mut Context<Self>) + 'static,
    ) {
        let host = self.host_id(cx);
        let name = self.computer_name(cx);
        let reply = self.computers.read(cx).request(&host, call);
        cx.spawn(async move |this, cx| {
            let result = reply.await;
            this.update(cx, |this, cx| {
                let ok = match result {
                    Ok(Ok(_)) => {
                        this.error = None;
                        true
                    }
                    Ok(Err((ErrorCode::Conflict, _))) => {
                        this.error = Some(format!("That card was already answered on {name}."));
                        false
                    }
                    Ok(Err((_, message))) => {
                        this.error = Some(message);
                        false
                    }
                    Err(_) => {
                        this.error = Some(format!("{name} didn't answer."));
                        false
                    }
                };
                done(this, ok, cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.composer.read(cx).value().trim().to_string();
        if text.is_empty() || self.sending || !self.can_act(cx) {
            return;
        }
        self.sending = true;
        let session_id = self.session_id(cx);
        self.composer
            .update(cx, |c, cx| c.set_value(String::new(), window, cx));
        let kept = text.clone();
        self.call(
            Call::SessionSend {
                session_id,
                text,
                images: Vec::new(),
            },
            cx,
            move |this, ok, cx| {
                this.sending = false;
                // Not sent: the text comes back to try again.
                if !ok && this.composer.read(cx).value().is_empty() {
                    this.restore_draft(kept, cx);
                }
                this.scroller.update(cx, |s, cx| s.scroll_to_end(cx));
            },
        );
        cx.notify();
    }

    /// Puts `text` back in the composer on the next frame, which has the
    /// window it needs.
    fn restore_draft(&mut self, text: String, cx: &mut Context<Self>) {
        self.restore = Some(text);
        cx.notify();
    }

    pub fn stop(&mut self, cx: &mut Context<Self>) {
        let session_id = self.session_id(cx);
        self.call(Call::SessionStop { session_id }, cx, |_, _, _| {});
    }

    /// Keeps the scroller's rows in step with the transcript.
    fn sync_rows(&mut self, cx: &mut Context<Self>) {
        let (earlier, len, change, working) = {
            let t = self.transcript.read(cx);
            let working = t.summary.as_ref().is_some_and(|s| {
                matches!(s.status, SessionStatus::Working | SessionStatus::NeedsInput)
            });
            (
                t.window.first_ix > 0,
                t.window.items.len(),
                t.change,
                working,
            )
        };
        let shape = (earlier, len, working);
        let count = earlier as usize + len + working as usize;
        let (was_earlier, was_len, _) = self.shape;
        // Rows that went in front keep what was shown in view; a new page
        // shows the latest row.
        let keep = match change {
            Change::Prepended(n) => Some(earlier as usize + n),
            _ => None,
        };
        let reset = change == Change::Reset || keep.is_some() || earlier != was_earlier;
        let from = match change {
            Change::From(ix) => Some(ix.min(was_len).min(len)),
            _ if shape != self.shape => Some(was_len.min(len)),
            _ => None,
        };
        if reset || from.is_some() {
            let previous = self.scroller.read(cx).item_count();
            self.scroller.update(cx, |s, cx| {
                if let Some(row) = keep {
                    s.reset(count, cx);
                    s.scroll_to_item(row, cx);
                } else if change == Change::Reset {
                    s.reset(count, cx);
                    s.scroll_to_end(cx);
                } else if reset {
                    // Only the row for earlier items came or went.
                    s.reset(count, cx);
                } else if let Some(from) = from {
                    let from = (earlier as usize + from).min(previous);
                    s.splice(from..previous, count - from, cx);
                }
            });
            self.transcript.update(cx, |t, _| t.change = Change::None);
            self.shape = shape;
        }
    }

    fn render_row(
        &mut self,
        row: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (earlier, first_ix, item) = {
            let t = self.transcript.read(cx);
            let earlier = t.window.first_ix > 0;
            let item = row
                .checked_sub(earlier as usize)
                .and_then(|i| t.window.items.get(i).cloned());
            (earlier, t.window.first_ix, item)
        };
        if earlier && row == 0 {
            return self.render_earlier(first_ix, cx);
        }
        let Some(item) = item else {
            return self.render_working(cx);
        };
        let ix = first_ix + (row - earlier as usize) as u32;
        self.render_item(ix, item, window, cx)
    }

    fn render_earlier(&self, first_ix: u32, cx: &mut Context<Self>) -> AnyElement {
        let loading = self.transcript.read(cx).loading_earlier;
        h_flex()
            .w_full()
            .justify_center()
            .pb_2()
            .child(
                design::compact_button("remote-earlier")
                    .label(format!(
                        "Show {first_ix} earlier item{}",
                        if first_ix == 1 { "" } else { "s" }
                    ))
                    .small()
                    .secondary()
                    .loading(loading)
                    .on_click(cx.listener(|this, _, _, cx| {
                        let transcript = this.transcript.clone();
                        this.computers
                            .update(cx, |c, cx| c.load_earlier(&transcript, cx));
                    })),
            )
            .into_any_element()
    }

    fn render_working(&self, cx: &App) -> AnyElement {
        let theme = cx.theme();
        let brand = design::brand(cx);
        let waiting = self
            .transcript
            .read(cx)
            .summary
            .as_ref()
            .is_some_and(|s| s.status == SessionStatus::NeedsInput);
        h_flex()
            .id("remote-working")
            .h(px(24.))
            .gap_2()
            .text_xs()
            .child(if waiting {
                div()
                    .size(px(11.))
                    .rounded_full()
                    .border_2()
                    .border_color(brand.accent)
                    .into_any_element()
            } else {
                Icon::new(Lucide::LoaderCircle)
                    .xsmall()
                    .text_color(brand.accent)
                    .into_any_element()
            })
            .child(div().text_color(theme.foreground).child(if waiting {
                "Waiting for you"
            } else {
                "Working"
            }))
            .into_any_element()
    }

    fn toggle(&mut self, ix: u32, cx: &mut Context<Self>) {
        if !self.expanded.remove(&ix) {
            self.expanded.insert(ix);
        }
        self.transcript.update(cx, |t, _| t.mark(ix));
        cx.notify();
    }

    fn render_item(
        &mut self,
        ix: u32,
        item: RemoteItem,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme().clone();
        let expanded = self.expanded.contains(&ix);
        match item {
            RemoteItem::User {
                text,
                images,
                sender,
            } => v_flex()
                .w_full()
                .items_end()
                .gap_1()
                .when(!text.trim().is_empty(), |d| {
                    d.child(
                        div()
                            .max_w(relative(0.85))
                            .px_3()
                            .py_2()
                            .rounded(theme.radius_lg)
                            .bg(theme.muted)
                            .text_sm()
                            .child(crate::markdown::markdown(
                                SharedString::from(format!("remote-user-{ix}")),
                                crate::markdown::plain_text_markdown(&text),
                                std::path::Path::new(""),
                            )),
                    )
                })
                .when(images > 0, |d| {
                    d.child(note(
                        Lucide::Paperclip,
                        format!(
                            "{images} picture{} on that computer",
                            if images == 1 { "" } else { "s" }
                        ),
                        &theme,
                    ))
                })
                .when_some(sender, |d, sender| {
                    d.child(note(
                        Lucide::MessageSquare,
                        format!("From {sender}"),
                        &theme,
                    ))
                })
                .into_any_element(),
            RemoteItem::Assistant { text } => div()
                .w_full()
                .text_sm()
                .child(crate::markdown::markdown(
                    SharedString::from(format!("remote-assistant-{ix}")),
                    text,
                    std::path::Path::new(""),
                ))
                .into_any_element(),
            RemoteItem::Thinking { text } => v_flex()
                .w_full()
                .gap_1()
                .child(
                    h_flex()
                        .id(SharedString::from(format!("remote-think-{ix}")))
                        .gap_1()
                        .cursor_pointer()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(
                            Icon::new(if expanded {
                                Lucide::ChevronDown
                            } else {
                                Lucide::ChevronRight
                            })
                            .xsmall(),
                        )
                        .child("Thought")
                        .on_click(cx.listener(move |this, _, _, cx| this.toggle(ix, cx))),
                )
                .when(expanded, |d| {
                    d.child(
                        div()
                            .pl_4()
                            .text_xs()
                            .italic()
                            .text_color(theme.muted_foreground)
                            .child(text),
                    )
                })
                .into_any_element(),
            RemoteItem::Tool {
                name,
                summary,
                output,
                is_error,
                running,
                truncated,
                ..
            } => self.render_tool(ix, name, summary, output, is_error, running, truncated, cx),
            RemoteItem::Permission {
                request_id,
                tool_name,
                summary,
                reason,
                can_always,
                decision,
                ..
            } => self.render_permission(
                ix, request_id, tool_name, summary, reason, can_always, decision, cx,
            ),
            RemoteItem::Question {
                request_id,
                questions,
                answers,
                decision,
            } => self.render_question(ix, request_id, questions, answers, decision, cx),
            RemoteItem::Plan {
                request_id,
                plan,
                decision,
            } => self.render_plan(ix, request_id, plan, decision, window, cx),
            RemoteItem::Elicitation {
                request_id,
                server,
                message,
                url,
                schema,
                decision,
                ..
            } => self.render_elicitation(
                ix, request_id, server, message, url, schema, decision, window, cx,
            ),
            RemoteItem::Result {
                is_error,
                text,
                duration_ms,
                cost_usd,
            } => {
                let mut parts = Vec::new();
                if let Some(ms) = duration_ms {
                    parts.push(crate::text::duration_ms(ms));
                }
                if let Some(cost) = cost_usd {
                    parts.push(format!("${cost:.2}"));
                }
                v_flex()
                    .w_full()
                    .gap_1()
                    .child(
                        h_flex()
                            .h(px(28.))
                            .gap_2()
                            .px_1p5()
                            .text_sm()
                            .text_color(theme.muted_foreground)
                            .child(if is_error {
                                Icon::new(Lucide::CircleX).xsmall().text_color(theme.danger)
                            } else {
                                Icon::new(Lucide::Check).xsmall().text_color(theme.success)
                            })
                            .child(if is_error {
                                "Stopped with an error"
                            } else {
                                "Done"
                            })
                            .when(!parts.is_empty(), |d| {
                                d.child(
                                    div()
                                        .text_xs()
                                        .font_family(theme.mono_font_family.clone())
                                        .child(parts.join(" · ")),
                                )
                            }),
                    )
                    .when_some(text.filter(|_| is_error), |d, text| {
                        d.child(div().pl_7().text_xs().text_color(theme.danger).child(text))
                    })
                    .into_any_element()
            }
            RemoteItem::Notice { level, text, .. } => {
                let (icon, color) = match level {
                    NoticeLevel::Error => (Lucide::CircleX, theme.danger),
                    NoticeLevel::Warning => (Lucide::TriangleAlert, theme.warning),
                    _ => (Lucide::Info, theme.muted_foreground),
                };
                h_flex()
                    .w_full()
                    .gap_2()
                    .items_start()
                    .text_xs()
                    .text_color(color)
                    .child(Icon::new(icon).xsmall().mt_0p5())
                    .child(div().flex_1().min_w_0().child(text))
                    .into_any_element()
            }
            RemoteItem::Other { label } if label.is_empty() => div().into_any_element(),
            RemoteItem::Other { label } => div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(label)
                .into_any_element(),
            // The checklist is answered on the computer it runs on.
            RemoteItem::Review { findings, .. } => div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(format!(
                    "Code review: {}",
                    crate::text::count(findings.len(), "finding", "findings")
                ))
                .into_any_element(),
            // Read only here: answered on that computer, or its phone app.
            RemoteItem::ComputerAccess {
                apps,
                reason,
                decision,
                ..
            } => {
                let apps: Vec<String> = apps.into_iter().map(|a| a.name).collect();
                request_row(
                    Lucide::Monitor,
                    format!("Use the computer: {}", apps.join(", ")),
                    reason,
                    decision,
                    &theme,
                )
            }
            RemoteItem::McpRequest {
                name,
                target,
                decision,
                ..
            } => request_row(
                Lucide::Network,
                format!("Change MCP server {name}"),
                target,
                decision,
                &theme,
            ),
            RemoteItem::Unknown => div().into_any_element(),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn render_tool(
        &mut self,
        ix: u32,
        name: String,
        summary: String,
        output: Option<String>,
        is_error: bool,
        running: bool,
        truncated: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme().clone();
        let brand = design::brand(cx);
        let expanded = self.expanded.contains(&ix);
        let has_output = output.as_ref().is_some_and(|o| !o.is_empty());
        let icon = if running {
            Icon::new(Lucide::LoaderCircle).text_color(brand.accent)
        } else if is_error {
            Icon::new(Lucide::CircleX).text_color(theme.danger)
        } else {
            Icon::new(Lucide::Check).text_color(theme.success)
        };
        let host = self.computer_name(cx);
        v_flex()
            .w_full()
            .gap_1()
            .child(
                h_flex()
                    .id(SharedString::from(format!("remote-tool-{ix}")))
                    .h(px(28.))
                    .px_1p5()
                    .gap_2()
                    .rounded(px(7.))
                    .when(has_output, |d| {
                        d.cursor_pointer()
                            .hover(|s| s.bg(theme.muted))
                            .on_click(cx.listener(move |this, _, _, cx| this.toggle(ix, cx)))
                    })
                    .child(icon.xsmall())
                    .child(div().flex_shrink_0().text_sm().font_semibold().child(name))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_xs()
                            .font_family(theme.mono_font_family.clone())
                            .text_color(theme.muted_foreground)
                            .child(summary),
                    )
                    .when(has_output, |d| {
                        d.child(
                            Icon::new(if expanded {
                                Lucide::ChevronDown
                            } else {
                                Lucide::ChevronRight
                            })
                            .xsmall()
                            .text_color(theme.muted_foreground),
                        )
                    }),
            )
            .when(expanded && has_output, |d| {
                d.child(div().pl_7().child(crate::chat::mono_block(
                    SharedString::from(format!("remote-tool-output-{ix}")),
                    output.unwrap_or_default(),
                    cx,
                )))
                .when(truncated, |d| {
                    d.child(
                        div()
                            .pl_7()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(format!("Output cut at 4 KB. The full output is on {host}.")),
                    )
                })
            })
            .into_any_element()
    }

    fn render_header(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let brand = design::brand(cx);
        let host = self.host_id(cx);
        let computers = self.computers.read(cx);
        let computer = computers.computer(&host);
        let name = computer.map(|c| c.host.name.clone()).unwrap_or_default();
        let summary = self.summary(cx);
        let project = summary
            .as_ref()
            .and_then(|s| computer.and_then(|c| c.project_name(s.project_id.as_deref())))
            .map(str::to_string);
        let title = summary
            .as_ref()
            .map(|s| s.title.clone())
            .unwrap_or_else(|| "Loading…".into());
        let status = summary.as_ref().and_then(|s| match s.status {
            SessionStatus::Working => Some(("Working", div().bg(brand.accent))),
            SessionStatus::NeedsInput => {
                Some(("Needs input", div().border_1().border_color(brand.accent)))
            }
            SessionStatus::Error => Some(("Error", div().bg(theme.danger))),
            _ => None,
        });
        let engine = summary.as_ref().map(|s| match &s.model {
            Some(model) => format!(
                "{} · {model}",
                crate::remote::client::harness_label(&s.harness)
            ),
            None => crate::remote::client::harness_label(&s.harness).to_string(),
        });
        let room = self.header.room(cx);
        let band = self.header.band(
            crumbs()
                .id("remote-session-crumbs")
                .child(crumb(Some(crumb_icon(Lucide::Monitor)), name, cx))
                .child(crumb_separator(cx))
                // The project gives its room to the session's name.
                .when_some(project.filter(|_| room > Room::Narrow), |d, project| {
                    d.child(crumb(None, project, cx)).child(crumb_separator(cx))
                })
                .child(crumb_title(title).id("remote-session-title"))
                .children(status.map(|(label, mark)| main_header::status(label, mark, cx))),
            self.canvas_open,
            cx,
        );
        v_flex()
            .flex_shrink_0()
            .w_full()
            .child(band)
            .child(
                toolbar(cx)
                    .child(toolbar_gap())
                    .children(engine.map(|engine| toolbar_note(engine, cx))),
            )
            .into_any_element()
    }

    /// Under the header while the computer is away.
    fn render_banner(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let brand = design::brand(cx);
        let host = self.host_id(cx);
        let computer = self.computers.read(cx).computer(&host)?;
        let name = computer.host.name.clone();
        let text = match &computer.status {
            ConnStatus::Online => return None,
            ConnStatus::Connecting => format!("Connecting to {name}…"),
            ConnStatus::Waiting {
                retry_at,
                unreachable,
                ..
            } => {
                let secs = retry_at
                    .saturating_duration_since(std::time::Instant::now())
                    .as_secs();
                if *unreachable {
                    format!("{name} isn't reachable. Trying again in {secs} s.")
                } else {
                    format!("Reconnecting to {name}… retry in {secs} s")
                }
            }
        };
        Some(
            h_flex()
                .id("remote-session-banner")
                .w_full()
                .gap_2()
                .px_4()
                .py_2()
                .bg(brand.accent_soft)
                .text_color(brand.accent_text)
                .text_sm()
                .child(Icon::new(Lucide::LoaderCircle).xsmall())
                .child(div().flex_1().child(text))
                .child(
                    design::compact_button("remote-session-retry")
                        .label("Try now")
                        .xsmall()
                        .ghost()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let host = this.host_id(cx);
                            this.computers.read(cx).reconnect(&host);
                        })),
                )
                .into_any_element(),
        )
    }

    fn render_composer(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let name = self.computer_name(cx);
        let host = self.host_id(cx);
        let computer = self.computers.read(cx).computer(&host);
        let online = computer.is_some_and(|c| c.is_online());
        if computer.is_some_and(|c| c.watches_only()) {
            return h_flex()
                .id("remote-watch-only")
                .w_full()
                .gap_2()
                .px_3()
                .py_2p5()
                .rounded(theme.radius_lg)
                .bg(theme.muted)
                .text_sm()
                .text_color(theme.muted_foreground)
                .child(Icon::new(Lucide::Eye).xsmall())
                .child(format!("This computer can only watch {name}."))
                .into_any_element();
        }
        let working = self
            .summary(cx)
            .is_some_and(|s| s.status == SessionStatus::Working);
        let has_draft = !self.composer.read(cx).value().trim().is_empty();
        v_flex()
            .w_full()
            .gap_1p5()
            .child(
                h_flex()
                    .w_full()
                    .gap_1p5()
                    .items_end()
                    .px_3()
                    .py_2()
                    .rounded(theme.radius_lg)
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.background)
                    .when(!online, |d| d.opacity(0.6))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(Textarea::new(&self.composer).appearance(false)),
                    )
                    .child(
                        crate::send_button::SendButton::new("remote-send", working && !has_draft)
                            .on_send(cx.listener(|this, _, window, cx| this.send(window, cx)))
                            .on_stop(cx.listener(|this, _, _, cx| this.stop(cx))),
                    ),
            )
            .child(
                div()
                    .pl_1()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(if online {
                        format!(
                            "Sends as you on {name}{}. Text only: attachments, models and \
                             commands stay on that computer.",
                            if working {
                                " and steers the running turn"
                            } else {
                                ""
                            }
                        )
                    } else {
                        format!("Message {name} once it’s back.")
                    }),
            )
            .into_any_element()
    }
}

/// A muted line with an icon, under a message.
fn note(icon: Lucide, text: String, theme: &Theme) -> Div {
    h_flex()
        .gap_1()
        .text_xs()
        .text_color(theme.muted_foreground)
        .child(Icon::new(icon).xsmall())
        .child(text)
}

/// An agent's request for something only its own computer, or the phone app,
/// answers.
fn request_row(
    icon: Lucide,
    title: String,
    detail: String,
    decision: Decision,
    theme: &Theme,
) -> AnyElement {
    v_flex()
        .w_full()
        .gap_1()
        .child(note(icon, title, theme))
        .when(!detail.is_empty(), |d| {
            d.child(div().pl_5().text_xs().child(detail))
        })
        .child(
            div()
                .pl_5()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(match decision {
                    Decision::Pending => "Waiting for someone on that computer",
                    Decision::Allowed | Decision::AllowedAlways => "Allowed",
                    Decision::Denied => "Denied",
                    _ => "Cancelled",
                }),
        )
        .into_any_element()
}

impl Render for RemoteSessionView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        if let Some(text) = self.restore.take() {
            self.composer
                .update(cx, |c, cx| c.set_value(text, window, cx));
        }
        self.sync_rows(cx);
        let (loaded, load_error) = {
            let t = self.transcript.read(cx);
            (t.loaded, t.error.clone())
        };
        let view = cx.entity();
        let body = if !loaded {
            let host = self.host_id(cx);
            let unreachable = self.computers.read(cx).computer(&host).is_some_and(|c| {
                matches!(
                    c.status,
                    ConnStatus::Waiting {
                        unreachable: true,
                        ..
                    }
                )
            });
            let name = self.computer_name(cx);
            v_flex()
                .flex_1()
                .items_center()
                .justify_center()
                .gap_2()
                .text_sm()
                .text_color(theme.muted_foreground)
                .child(Icon::new(Lucide::Monitor).large())
                .child(match (&load_error, unreachable) {
                    (Some(error), _) => error.clone(),
                    (None, true) => format!("{name} isn’t reachable"),
                    (None, false) => format!("Loading from {name}…"),
                })
                .when(unreachable, |d| {
                    d.child(
                        div()
                            .text_xs()
                            .child("It may be asleep, paused, or it removed this computer."),
                    )
                    .child(
                        design::button("remote-session-try")
                            .label("Try again")
                            .secondary()
                            .on_click(cx.listener(|this, _, _, cx| {
                                let host = this.host_id(cx);
                                this.computers.read(cx).reconnect(&host);
                            })),
                    )
                })
                .into_any_element()
        } else {
            let id = SharedString::from(format!(
                "remote-scroller-{}",
                self.transcript.read(cx).session_id
            ));
            div()
                .flex_1()
                .min_h_0()
                .child(
                    MessageScroller::new(id, self.scroller.clone(), move |row, window, cx| {
                        let content = view.update(cx, |v, cx| v.render_row(row, window, cx));
                        div().w_full().flex().justify_center().px_4().pt_3().child(
                            div()
                                .w_full()
                                .max_w(px(design::CONTENT_WIDTH))
                                .child(content),
                        )
                    })
                    .with_row_style(StyleRefinement::default().pb_0())
                    .with_jump_button_style(crate::chat::jump_button_style(cx))
                    .with_jump_button_renderer(design::control_size)
                    .size_full(),
                )
                .into_any_element()
        };
        v_flex()
            .id("remote-session")
            .size_full()
            .min_w_0()
            .child(self.render_header(cx))
            .children(self.render_banner(cx))
            .child(body)
            .child(
                div()
                    .w_full()
                    .flex()
                    .justify_center()
                    .px_4()
                    .pb_4()
                    .pt_2()
                    .child(
                        v_flex()
                            .w_full()
                            .max_w(px(design::CONTENT_WIDTH))
                            .gap_2()
                            .when_some(self.error.clone(), |d, error| {
                                d.child(
                                    h_flex()
                                        .id("remote-session-error")
                                        .gap_2()
                                        .px_3()
                                        .py_2()
                                        .rounded(px(9.))
                                        .bg(theme.danger.opacity(0.12))
                                        .text_color(theme.danger)
                                        .text_sm()
                                        .child(Icon::new(Lucide::CircleX).xsmall())
                                        .child(div().flex_1().child(error))
                                        .child(
                                            design::compact_button("remote-error-dismiss")
                                                .icon(Lucide::X)
                                                .xsmall()
                                                .ghost()
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.error = None;
                                                    cx.notify();
                                                })),
                                        ),
                                )
                            })
                            .child(self.render_composer(cx)),
                    ),
            )
    }
}
