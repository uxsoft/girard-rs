use super::*;
use crate::edit_diff::EditBase;

/// How many ended background tasks are kept for a late `task_notification`.
const ENDED_KEPT: usize = 16;

/// How long the end of the last background task waits for the turn the
/// harness begins on it before the session's work counts as finished.
pub(super) const BACKGROUND_SETTLE: std::time::Duration = std::time::Duration::from_secs(1);

/// How often subagents' streamed text redraws the views.
const SUBAGENT_REDRAW: std::time::Duration = std::time::Duration::from_millis(250);

#[derive(Clone, Copy)]
enum StreamKind {
    Text,
    Thinking,
}

impl Session {
    /// Handles events that arrived together, syncing the transcript view
    /// once rather than after each. Stops if the process is replaced, as
    /// its remaining events no longer apply.
    pub(super) fn handle_events(&mut self, events: Vec<Event>, cx: &mut Context<Self>) {
        let generation = self.events_generation;
        self.defer_changes = true;
        for event in events {
            self.handle_event(event, cx);
            if self.events_generation != generation {
                break;
            }
        }
        self.defer_changes = false;
        if self.change_deferred {
            self.changed(cx);
        }
    }

    pub(super) fn handle_event(&mut self, event: Event, cx: &mut Context<Self>) {
        if progress::from_subagent(&event) {
            self.time_nested();
        }
        self.feed_subagents(&event, cx);
        match event {
            Event::ImplementationRequest { text } => {
                self.push(ChatItem::ImplementationRequest { text });
                self.save();
            }
            Event::Init {
                session_id,
                model,
                permission_mode,
                mcp_problems,
                ..
            } => {
                return self.initialized(session_id, model, permission_mode, mcp_problems, cx);
            }
            Event::McpProblems(problems) => {
                self.report_mcp_problems(problems);
                self.save();
            }
            Event::ModeChanged { mode } => {
                return self.mode_changed(mode, cx);
            }
            Event::MessageStart {
                parent_tool_use_id: None,
            } => {
                self.streaming_text = None;
                self.streaming_thinking = None;
            }
            Event::TextDelta {
                parent_tool_use_id: None,
                text,
            } => {
                self.time_token();
                self.stream_delta(text, StreamKind::Text)
            }
            Event::ThinkingDelta {
                parent_tool_use_id: None,
                text,
            } => {
                self.time_token();
                self.stream_delta(text, StreamKind::Thinking)
            }
            Event::OutputTokens {
                parent_tool_use_id: None,
                tokens,
            } => {
                self.count_reported(tokens);
                self.time_response_end(tokens);
                // Only the working row changes.
                cx.notify();
                return;
            }
            Event::Assistant {
                parent_tool_use_id,
                content,
                ..
            } => {
                return self.assistant_message(parent_tool_use_id, content, cx);
            }
            Event::ToolInput { tool_use_id, input } => {
                return self.tool_input(&tool_use_id, input, cx);
            }
            Event::ToolResults { results, .. } => {
                return self.tool_results(results, cx);
            }
            Event::PermissionRequest(req) => {
                return self.permission_requested(req, cx);
            }
            Event::PermissionCancelled { request_id } => {
                return self.permission_cancelled(request_id, cx);
            }
            Event::Elicitation(request) => {
                return self.elicitation_requested(request, cx);
            }
            Event::ControlError { error } => {
                self.notice(
                    NoticeKind::Error,
                    format!("{} rejected the request: {error}", self.harness_label()),
                );
            }
            Event::Commands(commands) => {
                self.commands = commands;
                cx.emit(SessionEvent::CommandsChanged);
            }
            Event::ContextUsage(usage) => {
                self.context = ContextState::Ready(usage);
                cx.notify();
                return;
            }
            Event::ContextUsageFailed { error } => {
                self.context = ContextState::Failed(error);
                cx.notify();
                return;
            }
            Event::ConversationReset => {
                self.context = ContextState::Unavailable;
                self.recovery = recovery::Recovery::Idle;
                return self.conversation_reset(cx);
            }
            Event::TurnStarted => self.harness_turn_started(cx),
            Event::BackgroundTasks(tasks) => self.background_tasks_changed(tasks, cx),
            Event::System { subtype, raw } if subtype == "task_notification" => {
                let id = raw["task_id"].as_str().unwrap_or_default();
                // It may come before or after the list without the task.
                let task = match self.background.ended.iter().rposition(|t| t.id == id) {
                    Some(ix) => Some(self.background.ended.remove(ix)),
                    None => self.background.tasks.iter().find(|t| t.id == id).cloned(),
                };
                let Some(text) = cli_notices::task_notice(task.as_ref(), &raw) else {
                    return;
                };
                self.notice(NoticeKind::Info, text);
                self.save();
            }
            Event::System { subtype, .. } if subtype == "compact_boundary" => {
                self.compacted = true;
                return;
            }
            Event::System { subtype, raw } => {
                if !self.system_message(&subtype, &raw) {
                    return;
                }
                self.save();
            }
            Event::Result(info) => {
                return self.turn_finished(info, cx);
            }
            Event::EffortRefused(why) => {
                self.effort_refused = Some(why);
                return;
            }
            Event::Stderr(line) => {
                tracing::debug!("{} stderr: {line}", self.record.setup.harness.id());
                if self.stderr_tail.len() >= 12 {
                    self.stderr_tail.pop_front();
                }
                self.stderr_tail.push_back(line);
                // Only shown if the process fails.
                return;
            }
            Event::Exited { code, signal } => {
                return self.process_exited(code, signal, cx);
            }
            // Sub-agents' streaming and other status messages show nothing.
            _ => return,
        }
        self.change_soon(cx);
    }

    /// Keeps [`Self::subagents`] up to date with `event`. Streamed text and
    /// token counts redraw the views at most a few times a second; the
    /// rest redraw as the transcript does.
    fn feed_subagents(&mut self, event: &Event, cx: &mut Context<Self>) {
        let now = cx.background_executor().now();
        let turn = self.turn_serial;
        let subagents = &mut self.subagents;
        let streamed = match event {
            Event::Assistant {
                parent_tool_use_id,
                content,
                ..
            } => {
                subagents.assistant(parent_tool_use_id.as_deref(), content, turn, now);
                false
            }
            Event::ToolResults { results, .. } => {
                for r in results {
                    let content = strip_reminders(&r.content);
                    subagents.tool_result(&r.tool_use_id, &content, r.is_error, now);
                }
                false
            }
            Event::TextDelta {
                parent_tool_use_id: Some(parent),
                text,
            } => subagents.delta(parent, crate::subagents::StreamKind::Text, text),
            Event::ThinkingDelta {
                parent_tool_use_id: Some(parent),
                text,
            } => subagents.delta(parent, crate::subagents::StreamKind::Thinking, text),
            Event::MessageStart {
                parent_tool_use_id: Some(parent),
            } => {
                subagents.message_start(parent);
                false
            }
            Event::OutputTokens {
                parent_tool_use_id: Some(parent),
                tokens,
            } => subagents.tokens(parent, *tokens),
            Event::BackgroundTasks(tasks) => {
                subagents.background_tasks(tasks, now);
                false
            }
            Event::Result(_) => {
                subagents.turn_ended(false, now);
                false
            }
            Event::Exited { .. } => {
                subagents.turn_ended(true, now);
                false
            }
            _ => false,
        };
        if !streamed {
            return;
        }
        let since = now.saturating_duration_since(self.subagents_drawn);
        if since >= SUBAGENT_REDRAW {
            self.subagents_drawn = now;
            self._subagents_redraw = None;
            cx.notify();
        } else if self._subagents_redraw.is_none() {
            // The rest of the burst is drawn at the window's end, should
            // nothing else draw it first.
            let wait = SUBAGENT_REDRAW - since;
            self._subagents_redraw = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(wait).await;
                this.update(cx, |s, cx| {
                    s._subagents_redraw = None;
                    s.subagents_drawn = cx.background_executor().now();
                    cx.notify();
                })
                .ok();
            }));
        }
    }

    /// [`Self::changed`], once the events being handled together are.
    fn change_soon(&mut self, cx: &mut Context<Self>) {
        if self.defer_changes {
            self.change_deferred = true;
        } else {
            self.changed(cx);
        }
    }

    fn initialized(
        &mut self,
        session_id: String,
        model: String,
        permission_mode: String,
        mcp_problems: Vec<(String, String)>,
        cx: &mut Context<Self>,
    ) {
        self.time_ready();
        tracing::info!(
            "session {} init: harness={} model={model} mode={permission_mode}",
            self.record.id,
            self.record.setup.harness.id()
        );
        self.got_init = true;
        let conversation = (self.process_harness, session_id.clone());
        if !self.record.conversations.contains(&conversation) {
            // Older sessions remember only the conversation they resume.
            if self.record.conversations.is_empty()
                && let Some(previous) = self.record.harness_session_id.clone()
                && previous != session_id
            {
                self.record
                    .conversations
                    .push((self.process_harness, previous));
            }
            self.record.conversations.push(conversation);
        }
        self.init_model = Some(model.clone()).filter(|m| !m.is_empty());
        if self.process_harness != self.record.setup.harness {
            // The harness was switched during this turn: this process ends
            // with it, and its conversation can't be resumed by the new one.
            self.save();
            self.changed(cx);
            return;
        }
        self.record.harness_session_id = Some(session_id);
        // The new harness's conversation has the handoff now.
        self.record.handoff_pending = false;
        let harness = harnesses::get(self.record.setup.harness);
        let requested = harness.normalize_mode(&self.record.setup.mode);
        let known = harness.modes().iter().any(|m| m.id == permission_mode);
        if self.record.ticket == Some(TicketPhase::Planning)
            && !harness.is_plan_mode(&permission_mode)
        {
            self.stop(cx);
            self.notice(NoticeKind::Error, "Harness did not enter plan mode. Planning stopped; check the harness configuration and retry.".into());
            self.save();
            self.changed(cx);
            return;
        }
        self.report_mcp_problems(mcp_problems);
        // The harness may refuse or override the requested mode
        // (e.g. auto mode unavailable); show the one actually in use.
        if known && permission_mode != requested {
            self.notice(
                NoticeKind::Info,
                format!(
                    "{} started in {} mode instead of {}.",
                    self.harness_label(),
                    harnesses::mode_label(self.record.setup.harness, &permission_mode),
                    harnesses::mode_label(self.record.setup.harness, &requested),
                ),
            );
            self.record.setup.mode = permission_mode;
            cx.emit(SessionEvent::ModeChanged);
        }
        self.save();
        self.changed(cx);
    }

    /// Reports MCP servers the harness couldn't use. Harnesses connect to
    /// them once per process and may repeat a failure (init repeats every
    /// turn), so each is reported once.
    pub(super) fn report_mcp_problems(&mut self, problems: Vec<(String, String)>) {
        for (name, why) in problems {
            if !self.mcp_reported.insert(name.clone()) {
                continue;
            }
            match self.mcp_oauth.get(&name).cloned() {
                Some(server) => self.sign_in_notice(
                    format!(
                        "MCP server {name} is unavailable: {why}. If its sign-in expired, sign \
in again; the session restarts to load it."
                    ),
                    server,
                ),
                None => self.notice(
                    NoticeKind::Error,
                    format!(
                        "MCP server {name} is unavailable: {why}. Run /restart once it's reachable."
                    ),
                ),
            }
        }
    }

    fn mode_changed(&mut self, mode: String, cx: &mut Context<Self>) {
        let harness = harnesses::get(self.record.setup.harness);
        if self.record.ticket == Some(TicketPhase::Planning) && !harness.is_plan_mode(&mode) {
            self.stop(cx);
            self.notice(
                NoticeKind::Error,
                "Planning cannot enter execution until the ticket moves to In Progress.".into(),
            );
            self.save();
            self.changed(cx);
            return;
        }
        if harness.modes().iter().any(|m| m.id == mode) && mode != self.record.setup.mode {
            self.record.setup.mode = mode;
            cx.emit(SessionEvent::ModeChanged);
            self.save();
        }
        self.changed(cx);
    }

    fn assistant_message(
        &mut self,
        parent_tool_use_id: Option<String>,
        content: Vec<ContentBlock>,
        cx: &mut Context<Self>,
    ) {
        let nested = parent_tool_use_id.is_some();
        for block in content {
            match block {
                ContentBlock::Text(text) if !nested => {
                    if let Some(ix) = self.streaming_text.take() {
                        self.record.items.set(
                            ix,
                            ChatItem::Assistant {
                                text,
                                presentation: None,
                            },
                        );
                        self.touch(ix);
                    } else if !text.trim().is_empty() {
                        self.count_streamed(text.chars().count());
                        self.push(ChatItem::Assistant {
                            text,
                            presentation: None,
                        });
                    }
                }
                ContentBlock::Thinking(text) if !nested => {
                    if let Some(ix) = self.streaming_thinking.take() {
                        self.record.items.set(ix, ChatItem::Thinking { text });
                        self.touch(ix);
                    } else if !text.trim().is_empty() {
                        self.count_streamed(text.chars().count());
                        self.push(ChatItem::Thinking { text });
                    }
                }
                ContentBlock::ToolUse { id, name, input } => {
                    if !nested {
                        self.count_streamed(input.to_string().len());
                    }
                    if self.progress.is_some() && !progress::runs_subagent(&name) {
                        self.open_tools.insert(id.clone());
                    }
                    if progress::runs_subagent(&name) {
                        self.time_nested();
                    }
                    let reported = !nested && name == crate::kanban::review::REPORT_FINDINGS_TOOL;
                    let push = (!nested && name == "PushNotification")
                        .then(|| input["message"].as_str().map(str::trim).map(str::to_string))
                        .flatten()
                        .filter(|m| !m.is_empty());
                    let ix = self.push(ChatItem::Tool {
                        id: id.clone(),
                        name,
                        input,
                        result: None,
                        images: Vec::new(),
                        is_error: false,
                        nested,
                        edit: None,
                    });
                    self.tool_index.insert(id, ix);
                    self.read_edit_base(ix, cx);
                    if reported {
                        cx.emit(SessionEvent::FindingsReported);
                    }
                    if let Some(message) = push {
                        cx.emit(SessionEvent::PushNotification { message });
                    }
                }
                _ => {}
            }
        }
        self.refresh_todos();
        self.changed(cx);
    }

    fn tool_results(&mut self, results: Vec<agent_core::ToolResult>, cx: &mut Context<Self>) {
        for r in results {
            self.open_tools.remove(&r.tool_use_id);
            if let Some(&ix) = self.tool_index.get(&r.tool_use_id)
                && let Some(ChatItem::Tool {
                    name,
                    input,
                    result,
                    is_error,
                    edit,
                    ..
                }) = self.record.items.get_mut(ix)
            {
                *result = Some(strip_reminders(&r.content));
                *is_error = r.is_error;
                let overwrote = r.patch.and_then(EditBase::patch);
                let edited = overwrote.is_some();
                if edited {
                    *edit = overwrote;
                }
                let published = (name == crate::chat::artifact::ARTIFACT_TOOL)
                    .then(|| {
                        crate::chat::artifact::artifact_link(input, result.as_deref(), r.is_error)
                    })
                    .flatten();
                if let Some(link) = published {
                    let first = self.artifacts.insert(link.id().to_string());
                    cx.emit(SessionEvent::ArtifactPublished {
                        url: link.url,
                        first,
                    });
                }
                if edited {
                    self.edit_changed(ix, cx);
                } else {
                    self.touch(ix);
                }
                if !r.images.is_empty() {
                    self.save_tool_images(r.tool_use_id, r.images, cx);
                }
            }
        }
        self.refresh_todos();
        self.changed(cx);
    }

    /// Decodes and stores a tool's pictures off the UI thread, then shows them.
    fn save_tool_images(
        &mut self,
        tool_use_id: String,
        images: Vec<agent_core::ImageData>,
        cx: &mut Context<Self>,
    ) {
        let saving = cx.background_spawn(async move {
            images
                .iter()
                .filter_map(|image| {
                    store::save_image(image)
                        .inspect_err(|err| tracing::warn!("{err:#}"))
                        .ok()
                })
                .collect::<Vec<_>>()
        });
        cx.spawn(async move |this, cx| {
            let saved = saving.await;
            this.update(cx, |this, cx| {
                // The conversation may have been cleared meanwhile.
                if let Some(&ix) = this.tool_index.get(&tool_use_id)
                    && let Some(ChatItem::Tool { images, .. }) = this.record.items.get_mut(ix)
                {
                    *images = saved;
                    this.touch(ix);
                    this.save();
                    this.changed(cx);
                }
            })
            .ok();
        })
        .detach();
    }

    fn permission_requested(&mut self, req: agent_core::PermissionRequest, cx: &mut Context<Self>) {
        // A reviewer runs in plan mode only to stay read-only; a plan it
        // proposes, or a question it asks after reporting, would hold the
        // review on a card nobody waits for.
        if self.record.review_of().is_some()
            && matches!(req.tool_name.as_str(), "ExitPlanMode" | "AskUserQuestion")
        {
            if let Some(p) = &self.process {
                p.respond_permission(
                    &req.request_id,
                    PermissionDecision::Deny {
                        message: super::decisions::REVIEW_ASKS.into(),
                        interrupt: false,
                    },
                );
            }
            return;
        }
        if self.record.ticket == Some(TicketPhase::Planning) && req.tool_name == "ExitPlanMode" {
            if let Some(plan) = req.input["plan"].as_str().filter(|p| !p.trim().is_empty()) {
                self.record.final_plan = Some(plan.to_string());
            } else {
                self.capture_plan();
            }
        }
        let item = match req.tool_name.as_str() {
            "ExitPlanMode" => ChatItem::Plan {
                request_id: req.request_id,
                input: req.input,
                decision: Decision::Pending,
            },
            "AskUserQuestion" if req.input["questions"].is_array() => {
                let n = req.input["questions"].as_array().map_or(0, Vec::len);
                ChatItem::Question {
                    request_id: req.request_id,
                    input: req.input,
                    answers: vec![None; n],
                    decision: Decision::Pending,
                }
            }
            _ if self.allowed_without_asking(
                &req.tool_name,
                &req.input,
                req.mcp_server.as_deref(),
            ) =>
            {
                if let Some(p) = &self.process {
                    p.respond_permission(
                        &req.request_id,
                        PermissionDecision::Allow {
                            updated_input: req.input,
                        },
                    );
                }
                return;
            }
            _ => ChatItem::Permission {
                request_id: req.request_id,
                tool_name: req.tool_name,
                input: req.input,
                reason: req.decision_reason,
                suggestions: req.permission_suggestions,
                mcp_server: req.mcp_server,
                decision: Decision::Pending,
            },
        };
        let auto_allow = matches!(item, ChatItem::Permission { .. })
            && std::env::var_os("GIRARD_DEV_UPSTREAM").is_some()
            && std::env::var_os("GIRARD_DEV_AUTO_ALLOW").is_some();
        if matches!(item, ChatItem::Question { .. }) {
            self.record.final_plan = None;
        }
        if matches!(item, ChatItem::Permission { .. }) && self.reviews_automatically() {
            self.review_permission(item, cx);
            return;
        }
        let ix = self.push(item);
        self.read_edit_base(ix, cx);
        self.save();
        if auto_allow {
            // Dev-only: lets scripted UI checks exercise the allow path.
            let ix = self.record.items.len() - 1;
            cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(std::time::Duration::from_secs(4))
                    .await;
                this.update(cx, |this, cx| {
                    this.respond_permission(ix, PermissionChoice::Allow, cx)
                })
                .ok();
            })
            .detach();
        }
        self.changed(cx);
    }

    /// Marks the pending request `request_id` as cancelled.
    pub(crate) fn permission_cancelled(&mut self, request_id: String, cx: &mut Context<Self>) {
        if self.review_cancelled(&request_id) {
            return;
        }
        let rows: Vec<usize> = self
            .record
            .items
            .iter()
            .enumerate()
            .filter(|(_, item)| item.is_pending() && item.request_id() == Some(&request_id))
            .map(|(ix, _)| ix)
            .collect();
        for ix in rows {
            if let Some(decision) = self
                .record
                .items
                .get_mut(ix)
                .and_then(ChatItem::decision_mut)
            {
                *decision = Decision::Cancelled;
            }
            self.touch(ix);
        }
        self.changed(cx);
    }

    fn conversation_reset(&mut self, cx: &mut Context<Self>) {
        if self.record.ticket.is_some() {
            self.info(
                "Harness context cleared. Ticket history is retained locally.".into(),
                cx,
            );
            return;
        }
        self.record.items.clear();
        self.turn_start = None;
        self.tool_index.clear();
        self.expanded.clear();
        self.question_picks.clear();
        self.streaming_text = None;
        self.streaming_thinking = None;
        self.touched = None;
        self.todos = None;
        self.subagents.clear();
        self.notice(NoticeKind::Info, "Conversation cleared".into());
        self.save();
        self.changed(cx);
    }

    fn background_tasks_changed(
        &mut self,
        tasks: Vec<agent_core::BackgroundTask>,
        cx: &mut Context<Self>,
    ) {
        let all_ended = !self.background.tasks.is_empty() && tasks.is_empty();
        let ended = std::mem::take(&mut self.background.tasks)
            .into_iter()
            .filter(|t| !tasks.iter().any(|now| now.id == t.id));
        self.background.ended.extend(ended);
        let over = self.background.ended.len().saturating_sub(ENDED_KEPT);
        self.background.ended.drain(..over);
        self.background.tasks = tasks;
        if all_ended && !self.busy {
            // The harness usually acts on what finished in a turn of its
            // own, which begins moments later; a stopped task gets none.
            // Until then the session keeps working, so it doesn't flicker
            // idle (and alert) in between.
            self.background.settling = true;
            self._background_settle = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(BACKGROUND_SETTLE).await;
                this.update(cx, |s, cx| {
                    if !std::mem::take(&mut s.background.settling) {
                        return;
                    }
                    s.background.stop_next_turn = false;
                    // The turn that ended while the work ran is done now.
                    if !s.is_working() && std::mem::take(&mut s.background.finish_pending) {
                        cx.emit(SessionEvent::TurnFinished);
                    }
                    s.changed(cx);
                })
                .ok();
            }));
        }
    }

    /// A turn the harness began on its own, e.g. on a finished background
    /// task: the session works until its result, as for a sent message.
    fn harness_turn_started(&mut self, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let stop = self.background.stop_next_turn;
        self.begin_turn(self.record.items.len(), cx);
        if stop {
            self.request_stop(cx);
        }
    }

    fn turn_finished(&mut self, info: agent_core::ResultInfo, cx: &mut Context<Self>) {
        if !info.is_error && info.subtype != "interrupted" {
            self.capture_plan();
            self.capture_merge_ready();
        }
        let turn_start = self.turn_start.take();
        self.cli_notices.clear();
        self.retry_notice = None;
        let timing = self.finish_turn_clock();
        let speed = self.finish_response_timer(info.usage.output_tokens);
        if !speed.is_empty() {
            cx.emit(SessionEvent::SpeedSamples(speed));
        }
        self.end_busy();
        self._stop_timer = None;
        // A stopped or failed turn keeps the queue for the user to
        // decide on; steering stopped it on purpose.
        let steering = std::mem::take(&mut self.steering);
        self.queue_ready = steering || !info.is_error && info.subtype != "interrupted";
        // Background work goes on: the turn is finished once it ends.
        if self.is_working() {
            self.background.finish_pending = true;
        } else {
            cx.emit(SessionEvent::TurnFinished);
        }
        self.streaming_text = None;
        self.streaming_thinking = None;
        self.cancel_pending(cx);
        // After cancelling, which would end the card too.
        if !info.is_error && info.subtype != "interrupted" {
            self.propose_text_plan();
        }
        let error_notice = info.is_error.then(|| {
            let msg = info
                .result
                .clone()
                .filter(|r| !r.trim().is_empty())
                .unwrap_or_else(|| format!("Turn ended with {}", info.subtype));
            self.last_error = Some(msg.clone());
            self.push(ChatItem::Notice {
                kind: NoticeKind::Error,
                text: msg,
                action: None,
            })
        });
        // Slash commands like /clear or /context finish without a model
        // turn; a "0 turns · 0 tokens" footer would just be noise.
        if info.num_turns > 0 || info.is_error {
            self.push(ChatItem::Result {
                is_error: info.is_error,
                duration_ms: info.duration_ms,
                num_turns: info.num_turns,
                input_tokens: info.usage.input_tokens
                    + info.usage.cache_read_input_tokens
                    + info.usage.cache_creation_input_tokens,
                output_tokens: info.usage.output_tokens,
                cached_tokens: info.usage.cache_read_input_tokens,
                at: Some(chrono::Utc::now()),
                model: self
                    .init_model
                    .clone()
                    .or_else(|| self.record.setup.model.clone()),
                harness: Some(self.process_harness),
                timing,
                files: self.turn_files(turn_start),
            });
        }
        self.recover(&info, error_notice, turn_start);
        // Unless recovery took the next step already.
        if !self.queue_ready && self.turn_end.is_none() {
            if info.is_error {
                self.note_failure(turn_start, error_notice);
            } else if info.subtype == "interrupted" {
                self.note_stop();
            }
        }
        if self.auth_resend_pending {
            // Signed in again during this turn; a failure gave a new button.
            if info.is_error {
                self.auth_resend_pending = false;
            } else {
                self.resend_after_sign_in(cx);
            }
        }
        // Messages from before a restart wait for the user; recovery's own
        // next step, put ahead of them, doesn't.
        let held = self.queue_held && self.recovery == recovery::Recovery::Idle;
        if !self.queue.is_empty() && self.queue_ready && !held {
            cx.emit(SessionEvent::SendQueued);
        }
        if self.restart_after_turn {
            self.restart();
        }
        self.save();
        self.refresh_usage(cx);
        self.changed(cx);
    }

    /// The harness refused the effort it was started with for this model:
    /// back to Default, launched with no effort at all from now on, and the
    /// turn's message sent again (once; no effort can't be refused). A start
    /// without a message (a prestart) has nothing to send.
    fn effort_refused_retry(&mut self, turn_start: Option<usize>, cx: &mut Context<Self>) {
        let chosen = self.record.setup.effort.take().is_some();
        self.record.no_effort = Some(self.effort_key());
        // Taken out of the transcript: sending it again shows it again.
        let message = turn_start.and_then(|ix| {
            let message = self.turn_message(ix)?;
            self.record.items.remove(ix);
            Some(message)
        });
        let model = self
            .record
            .setup
            .model
            .clone()
            .unwrap_or_else(|| "this model".into());
        let what = if chosen {
            "effort is back to Default and it starts without one"
        } else {
            "it starts without one, not even the model's default"
        };
        let resent = if message.is_some() {
            " The message was sent again."
        } else {
            ""
        };
        self.notice(
            NoticeKind::Info,
            format!(
                "{} doesn't accept a reasoning effort for {model}, so {what}.{resent}",
                self.harness_label()
            ),
        );
        if let Some(message) = message {
            self.resend = Some(message);
            self.queue_ready = true;
            cx.emit(SessionEvent::SendQueued);
        }
    }

    /// The message that started a turn, item `ix`; `None` when `ix` is no
    /// such message.
    pub(super) fn turn_message(&self, ix: usize) -> Option<TurnMessage> {
        match self.record.items.get(ix)? {
            ChatItem::User {
                text,
                presentation,
                attachments,
                at: _,
            } => Some(TurnMessage {
                message: QueuedMessage {
                    text: text.clone(),
                    presentation: presentation.clone(),
                    attachments: attachments.clone(),
                },
                implementation: false,
            }),
            ChatItem::ImplementationRequest { text } => Some(TurnMessage {
                message: text.clone().into(),
                implementation: true,
            }),
            _ => None,
        }
    }

    fn process_exited(&mut self, code: Option<i32>, signal: Option<i32>, cx: &mut Context<Self>) {
        tracing::info!(
            "session {} {} exited: code={code:?} signal={signal:?}",
            self.record.id,
            self.record.setup.harness.id()
        );
        let in_container = self.process_in_container;
        let turn_start = self.turn_start;
        self.process = None;
        self.turn_start = None;
        self._events = None;
        // The container may have gone with it: the next start checks.
        if std::mem::take(&mut self.process_in_container) {
            let id = self.record.id.clone();
            crate::containers::sessions::hub(cx).update(cx, |hub, _| hub.forget(&id));
        }
        // Its reply will never come.
        if self.context == ContextState::Loading {
            self.context = ContextState::Unavailable;
        }
        let was_busy = self.busy;
        self.end_busy();
        if self.end_background() {
            // What the finished turn waited for ended with the process.
            cx.emit(SessionEvent::TurnFinished);
        }
        self._stop_timer = None;
        self.steering = false;
        self.recovery = recovery::Recovery::Idle;
        self.cancel_pending(cx);
        // SIGKILL that Girard didn't send: almost always the system ending
        // the process for memory (`podman exec` reports it as 137).
        let killed = !self.killing && killed_by_system(code, signal, in_container);
        if killed {
            tracing::warn!(
                "session {} {} was killed by the system, likely out of memory",
                self.record.id,
                self.record.setup.harness.id()
            );
        }
        // Launched with an effort: the retry without one can't be refused.
        if self.effort_refused.take().is_some()
            && !self.killing
            && !self.got_init
            && self.process_effort != ProcessEffort::default()
        {
            self.effort_refused_retry(turn_start, cx);
        } else if !self.killing && (was_busy || killed || code.is_some_and(|c| c != 0)) {
            let tail = self
                .stderr_tail
                .iter()
                .cloned()
                .collect::<Vec<_>>()
                .join("\n");
            let label = self.harness_label();
            if killed {
                // The conversation is intact: keep it to resume.
                let msg = format!(
                    "{label} was killed by the system (SIGKILL) — most likely it ran out of memory. Send a message to resume.\n\n{tail}"
                );
                self.last_error = Some(msg.clone());
                self.notice(NoticeKind::Error, msg);
            } else if !self.got_init && signal.is_none() && self.record.harness_session_id.is_some()
            {
                // Usually: the conversation to resume no longer exists.
                self.record.harness_session_id = None;
                self.notice(
                    NoticeKind::Error,
                    format!(
                        "Couldn't resume the previous {label} conversation; the next message starts a new one.\n\n{tail}"
                    ),
                );
            } else {
                let how = match (code, signal) {
                    (Some(code), _) => format!("code {code}"),
                    (None, Some(signal)) => format!("signal {signal}"),
                    (None, None) => "code ?".into(),
                };
                let msg = format!("{label} exited unexpectedly ({how}).\n\n{tail}");
                self.last_error = Some(msg.clone());
                self.notice(NoticeKind::Error, msg);
            }
            if was_busy {
                self.note_failure(turn_start, self.record.items.len().checked_sub(1));
            }
        }
        self.killing = false;
        self.save();
        self.changed(cx);
    }
    fn stream_delta(&mut self, text: String, kind: StreamKind) {
        self.count_streamed(text.chars().count());
        let current = match kind {
            StreamKind::Text => self.streaming_text,
            StreamKind::Thinking => self.streaming_thinking,
        };
        let ix = current.unwrap_or_else(|| {
            let item = match kind {
                StreamKind::Text => ChatItem::Assistant {
                    text: String::new(),
                    presentation: None,
                },
                StreamKind::Thinking => ChatItem::Thinking {
                    text: String::new(),
                },
            };
            let ix = self.push(item);
            match kind {
                StreamKind::Text => self.streaming_text = Some(ix),
                StreamKind::Thinking => self.streaming_thinking = Some(ix),
            }
            ix
        });
        if let Some(ChatItem::Assistant { text: value, .. } | ChatItem::Thinking { text: value }) =
            self.record.items.get_mut(ix)
        {
            value.push_str(&text);
        }
        self.touch(ix);
    }
}

/// Whether an agent process was SIGKILLed by someone other than Girard,
/// as the kernel's or systemd-oomd's out-of-memory killer does. In a
/// container `podman exec` reports the signal as exit code 137.
pub(crate) fn killed_by_system(code: Option<i32>, signal: Option<i32>, in_container: bool) -> bool {
    const SIGKILL: i32 = 9;
    signal == Some(SIGKILL) || (in_container && code == Some(128 + SIGKILL))
}
