use super::*;

impl Driver {
    pub(super) fn on_message(&mut self, msg: Incoming) {
        match msg {
            Incoming::Notification { method, params } => self.notification(&method, &params),
            Incoming::Request { id, method, params } => self.request(id, &method, params),
            Incoming::Closed { .. } => {}
        }
    }

    pub(super) fn notification(&mut self, method: &str, params: &Value) {
        self.track_commands(method, params);
        if let Some(thread) = params["threadId"]
            .as_str()
            .filter(|id| *id != self.thread_id)
        {
            // A subagent's, or the previous thread's: notifications from it
            // may still be queued when /clear creates its replacement.
            if let Some(call) = self.subagents.get(thread).map(|s| s.call.clone()) {
                self.subagent_notification(thread.to_string(), &call, method, params);
            }
            return;
        }
        match method {
            "turn/started" => {
                self.turn_id = params["turn"]["id"].as_str().map(str::to_string);
                if std::mem::take(&mut self.interrupt_pending) {
                    self.interrupt();
                }
            }
            // Servers start with the thread, after `Init` went out.
            "mcpServer/startupStatus/updated" if params["status"] == "failed" => {
                let name = params["name"].as_str().unwrap_or("mcp").to_string();
                let why = params["error"]
                    .as_str()
                    .filter(|e| !e.trim().is_empty())
                    .unwrap_or("failed to start");
                self.emit(Event::McpProblems(vec![(name, why.to_string())]));
            }
            "turn/completed" => {
                self.turn_id = None;
                self.interrupt_pending = false;
                let turn = &params["turn"];
                let status = turn["status"].as_str().unwrap_or("completed");
                let error = turn["error"]["message"]
                    .as_str()
                    .map(str::to_string)
                    .or(self.last_error.take());
                let is_error = status == "failed";
                // Codex follows the review item with the same text as a
                // message; should it not, the review is the reply.
                if let Some(review) = self
                    .review
                    .take()
                    .filter(|r| !is_error && self.last_text.as_ref() != Some(r))
                {
                    self.emit(Event::Assistant {
                        message_id: None,
                        parent_tool_use_id: None,
                        content: vec![ContentBlock::Text(review.clone())],
                    });
                    self.last_text = Some(review);
                }
                let result = if is_error {
                    error
                } else {
                    self.last_text.take()
                };
                let usage = std::mem::take(&mut self.usage);
                let plan = self.proposed_plan.take().filter(|_| !is_error);
                self.emit(Event::Result(ResultInfo {
                    subtype: match status {
                        "completed" => "success",
                        "interrupted" => "interrupted",
                        _ => "error_during_execution",
                    }
                    .into(),
                    is_error,
                    result,
                    duration_ms: turn["durationMs"].as_u64().unwrap_or(0),
                    num_turns: 1,
                    usage,
                }));
                // After the result, which cancels whatever is still pending.
                if let Some(plan) = plan {
                    let request_id = self.request_id();
                    self.pending.insert(request_id.clone(), Pending::Plan);
                    self.emit(Event::PermissionRequest(PermissionRequest {
                        request_id,
                        tool_name: "ExitPlanMode".into(),
                        tool_use_id: None,
                        input: json!({"plan": plan}),
                        decision_reason: None,
                        blocked_path: None,
                        permission_suggestions: Value::Null,
                        mcp_server: None,
                    }));
                }
            }
            "thread/tokenUsage/updated" => {
                // The turn's usage grows by what the thread total grew by;
                // the first update of a turn has only `last` to go on.
                let t = &params["tokenUsage"]["last"];
                let last = split_usage(t);
                let thread = &params["tokenUsage"]["total"];
                let total = (!thread.is_null()).then(|| split_usage(thread));
                let grown = match (&self.usage_total, &total) {
                    (Some(prev), Some(total)) => Usage {
                        input_tokens: total.input_tokens.saturating_sub(prev.input_tokens),
                        output_tokens: total.output_tokens.saturating_sub(prev.output_tokens),
                        cache_read_input_tokens: total
                            .cache_read_input_tokens
                            .saturating_sub(prev.cache_read_input_tokens),
                        cache_creation_input_tokens: 0,
                    },
                    _ => last,
                };
                self.usage_total = total;
                self.usage.input_tokens += grown.input_tokens;
                self.usage.output_tokens += grown.output_tokens;
                self.usage.cache_read_input_tokens += grown.cache_read_input_tokens;
                if grown.output_tokens > 0 {
                    self.emit(Event::OutputTokens {
                        parent_tool_use_id: None,
                        tokens: grown.output_tokens,
                    });
                }
                if let Some(usage) = context_usage(&params["tokenUsage"]) {
                    self.emit(Event::ContextUsage(usage));
                }
            }
            "error" => {
                let message = params["error"]["message"].as_str().unwrap_or("error");
                if params["willRetry"].as_bool() == Some(true) {
                    self.emit(Event::System {
                        subtype: "retry".into(),
                        raw: params.clone(),
                    });
                } else {
                    self.last_error = Some(message.to_string());
                }
            }
            "item/agentMessage/delta" => {
                if let Some(text) = params["delta"].as_str() {
                    self.emit(Event::TextDelta {
                        parent_tool_use_id: None,
                        text: text.to_string(),
                    });
                }
            }
            "item/reasoning/summaryTextDelta" => {
                if let Some(text) = params["delta"].as_str() {
                    self.emit(Event::ThinkingDelta {
                        parent_tool_use_id: None,
                        text: text.to_string(),
                    });
                }
            }
            "item/started" => self.item_started(None, &params["item"]),
            "item/completed" => self.item_completed(None, &params["item"]),
            "turn/plan/updated" => {
                let steps = params["plan"].as_array().into_iter().flatten();
                let items = steps.filter_map(|s| {
                    let status = match s["status"].as_str()? {
                        "inProgress" => "in_progress",
                        "completed" => "completed",
                        _ => "pending",
                    };
                    Some((s["step"].as_str()?.to_string(), status.to_string()))
                });
                for event in agent_core::todo_write_events(items) {
                    self.emit(event);
                }
            }
            _ => {}
        }
    }

    /// What subagent `thread`, spawned by call `call`, did: its items nest
    /// under the call, and its first turn's end ends it. The rest of its
    /// turn (usage, plans, streamed text) stays out of the parent's.
    pub(super) fn subagent_notification(
        &mut self,
        thread: String,
        call: &str,
        method: &str,
        params: &Value,
    ) {
        match method {
            "item/started" => self.item_started(Some(call), &params["item"]),
            "item/completed" => {
                let item = &params["item"];
                if item["type"] == "agentMessage"
                    && let Some(subagent) = self.subagents.get_mut(&thread)
                {
                    subagent.text = item["text"].as_str().map(str::to_string);
                }
                self.item_completed(Some(call), item);
            }
            "turn/completed" => {
                let Some(subagent) = self.subagents.get_mut(&thread) else {
                    return;
                };
                if std::mem::replace(&mut subagent.done, true) {
                    return;
                }
                let within = subagent.within.clone();
                let turn = &params["turn"];
                let status = turn["status"].as_str().unwrap_or("completed");
                let (content, is_error) = match status {
                    "completed" => (subagent.text.clone().unwrap_or_default(), false),
                    "interrupted" => ("Interrupted".to_string(), true),
                    _ => (
                        turn["error"]["message"]
                            .as_str()
                            .unwrap_or("The subagent failed")
                            .to_string(),
                        true,
                    ),
                };
                self.tool_result(within.as_deref(), call, content, is_error);
            }
            _ => {}
        }
    }

    /// A collab tool call: spawning a subagent shows as an `Agent` call,
    /// the others as their own tools.
    fn collab_started(&mut self, parent: Option<&str>, id: &str, item: &Value) {
        let tool = item["tool"].as_str().unwrap_or_default();
        let prompt = item["prompt"].as_str().unwrap_or_default();
        if tool == "spawnAgent" {
            let description = prompt.lines().next().unwrap_or_default();
            let description: String = description.chars().take(80).collect();
            let model = item["model"].as_str().filter(|m| !m.is_empty());
            self.tool_use(
                parent,
                id,
                "Agent",
                json!({"description": description, "prompt": prompt, "model": model}),
            );
            return;
        }
        let name = match tool {
            "wait" => "WaitAgent",
            "sendInput" | "sendMessage" | "followupTask" => "SendToAgent",
            "resumeAgent" => "ResumeAgent",
            "closeAgent" => "CloseAgent",
            "interruptAgent" => "InterruptAgent",
            "listAgents" => "ListAgents",
            other => other,
        };
        let mut input = json!({"agents": item["receiverThreadIds"]});
        if !prompt.is_empty() {
            input["message"] = json!(prompt);
        }
        self.tool_use(parent, id, name, input);
    }

    fn collab_completed(&mut self, parent: Option<&str>, id: &str, item: &Value) {
        let failed = matches!(item["status"].as_str(), Some("failed" | "interrupted"));
        let threads: Vec<String> = item["receiverThreadIds"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|t| Some(t.as_str()?.to_string()))
            .collect();
        if item["tool"] == "spawnAgent" && !failed && !threads.is_empty() {
            // The call ends with the subagent's first turn.
            for thread in threads {
                self.subagents.insert(
                    thread,
                    Subagent {
                        call: id.to_string(),
                        within: parent.map(str::to_string),
                        ..Default::default()
                    },
                );
            }
            return;
        }
        let states = item["agentsStates"].as_object().into_iter().flatten();
        let content = states
            .map(|(thread, state)| {
                let status = state["status"].as_str().unwrap_or("unknown");
                match state["message"].as_str() {
                    Some(message) => format!("{thread}: {status}\n{message}"),
                    None => format!("{thread}: {status}"),
                }
            })
            .collect::<Vec<_>>()
            .join("\n\n");
        self.tool_result(parent, id, content, failed || item["tool"] == "spawnAgent");
    }

    pub(super) fn tool_use(&self, parent: Option<&str>, id: &str, name: &str, input: Value) {
        self.emit(Event::Assistant {
            message_id: None,
            parent_tool_use_id: parent.map(str::to_string),
            content: vec![ContentBlock::ToolUse {
                id: id.to_string(),
                name: name.to_string(),
                input,
            }],
        });
    }

    pub(super) fn tool_result(
        &self,
        parent: Option<&str>,
        id: &str,
        content: String,
        is_error: bool,
    ) {
        self.emit(Event::ToolResults {
            parent_tool_use_id: parent.map(str::to_string),
            results: vec![ToolResult {
                tool_use_id: id.to_string(),
                content,
                images: Vec::new(),
                is_error,
                patch: None,
            }],
        });
    }

    /// Item `item` started, in the call `parent` when it's a subagent's.
    pub(super) fn item_started(&mut self, parent: Option<&str>, item: &Value) {
        let id = item["id"].as_str().unwrap_or_default();
        match item["type"].as_str().unwrap_or_default() {
            "agentMessage" => self.emit(Event::MessageStart {
                parent_tool_use_id: parent.map(str::to_string),
            }),
            "collabAgentToolCall" => self.collab_started(parent, id, item),
            "commandExecution" => self.tool_use(
                parent,
                id,
                "Bash",
                json!({"command": item["command"], "cwd": item["cwd"]}),
            ),
            "fileChange" => {
                let input = file_change_input(item);
                self.files.insert(id.to_string(), input.clone());
                self.tool_use(parent, id, "Edit", input);
            }
            "mcpToolCall" => self.tool_use(
                parent,
                id,
                &format!(
                    "mcp__{}__{}",
                    item["server"].as_str().unwrap_or("mcp"),
                    item["tool"].as_str().unwrap_or("tool")
                ),
                item["arguments"].clone(),
            ),
            "dynamicToolCall" => self.tool_use(
                parent,
                id,
                item["tool"].as_str().unwrap_or("tool"),
                item["arguments"].clone(),
            ),
            "webSearch" => self.tool_use(parent, id, "WebSearch", json!({"query": item["query"]})),
            _ => {}
        }
    }

    /// Item `item` completed, in the call `parent` when it's a subagent's.
    pub(super) fn item_completed(&mut self, parent: Option<&str>, item: &Value) {
        let id = item["id"].as_str().unwrap_or_default();
        let status = item["status"].as_str().unwrap_or_default();
        let failed = matches!(status, "failed" | "declined");
        match item["type"].as_str().unwrap_or_default() {
            "agentMessage" => {
                let text = item["text"].as_str().unwrap_or_default().to_string();
                if parent.is_none() {
                    self.last_text = Some(text.clone());
                }
                self.emit(Event::Assistant {
                    message_id: Some(id.to_string()),
                    parent_tool_use_id: parent.map(str::to_string),
                    content: vec![ContentBlock::Text(text)],
                });
            }
            "reasoning" => {
                let text = join_text(&item["summary"]);
                if !text.trim().is_empty() {
                    self.emit(Event::Assistant {
                        message_id: Some(id.to_string()),
                        parent_tool_use_id: parent.map(str::to_string),
                        content: vec![ContentBlock::Thinking(text)],
                    });
                }
            }
            "plan" if parent.is_none() => {
                if let Some(text) = item["text"].as_str().filter(|t| !t.trim().is_empty()) {
                    self.proposed_plan = Some(text.to_string());
                }
            }
            "commandExecution" => {
                let output = item["aggregatedOutput"].as_str().unwrap_or_default();
                let code = item["exitCode"].as_i64();
                let content = match (status, code) {
                    ("declined", _) => "Declined".to_string(),
                    (_, Some(c)) if c != 0 => format!("{output}\n[exit code {c}]"),
                    _ => output.to_string(),
                };
                self.tool_result(parent, id, content, failed || code.is_some_and(|c| c != 0));
            }
            "fileChange" => {
                self.files.remove(id);
                let content = match status {
                    "declined" => "Declined".to_string(),
                    _ => file_change_input(item)["diff"]
                        .as_str()
                        .unwrap_or_default()
                        .to_string(),
                };
                self.tool_result(parent, id, content, failed);
            }
            "mcpToolCall" | "dynamicToolCall" => {
                let content = item["error"]["message"]
                    .as_str()
                    .map(str::to_string)
                    .unwrap_or_else(|| {
                        let r = &item["result"];
                        let text = join_text(&r["content"]);
                        if text.is_empty() && !r.is_null() {
                            r.to_string()
                        } else {
                            text
                        }
                    });
                self.tool_result(parent, id, content, failed || !item["error"].is_null());
            }
            "webSearch" => self.tool_result(parent, id, String::new(), false),
            "collabAgentToolCall" => self.collab_completed(parent, id, item),
            "exitedReviewMode" if parent.is_none() => {
                self.review = item["review"].as_str().map(str::to_string);
            }
            "contextCompaction" if parent.is_none() => self.emit(Event::System {
                subtype: "compact_boundary".into(),
                raw: item.clone(),
            }),
            _ => {}
        }
    }
}

/// A `tokenUsage` breakdown; OpenAI counts cached input within input.
fn split_usage(t: &Value) -> Usage {
    let cached = t["cachedInputTokens"].as_u64().unwrap_or(0);
    Usage {
        input_tokens: t["inputTokens"]
            .as_u64()
            .unwrap_or(0)
            .saturating_sub(cached),
        output_tokens: t["outputTokens"].as_u64().unwrap_or(0),
        cache_read_input_tokens: cached,
        cache_creation_input_tokens: 0,
    }
}

/// The context window from `thread/tokenUsage/updated`: the latest request's
/// size against the model's window.
pub(super) fn context_usage(token_usage: &Value) -> Option<agent_core::ContextUsage> {
    let last = &token_usage["last"];
    let used = last["totalTokens"].as_u64().or_else(|| {
        Some(last["inputTokens"].as_u64()? + last["outputTokens"].as_u64().unwrap_or(0))
    })?;
    Some(agent_core::ContextUsage {
        used,
        limit: token_usage["modelContextWindow"]
            .as_u64()
            .filter(|&w| w > 0),
        ..Default::default()
    })
}
