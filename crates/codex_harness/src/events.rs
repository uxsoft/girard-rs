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
        // Notifications from the previous thread may still be queued when
        // /clear creates its replacement.
        if params["threadId"]
            .as_str()
            .is_some_and(|id| id != self.thread_id)
        {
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
            "item/started" => self.item_started(&params["item"]),
            "item/completed" => self.item_completed(&params["item"]),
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

    pub(super) fn tool_use(&self, id: &str, name: &str, input: Value) {
        self.emit(Event::Assistant {
            message_id: None,
            parent_tool_use_id: None,
            content: vec![ContentBlock::ToolUse {
                id: id.to_string(),
                name: name.to_string(),
                input,
            }],
        });
    }

    pub(super) fn tool_result(&self, id: &str, content: String, is_error: bool) {
        self.emit(Event::ToolResults {
            parent_tool_use_id: None,
            results: vec![ToolResult {
                tool_use_id: id.to_string(),
                content,
                images: Vec::new(),
                is_error,
            }],
        });
    }

    pub(super) fn item_started(&mut self, item: &Value) {
        let id = item["id"].as_str().unwrap_or_default();
        match item["type"].as_str().unwrap_or_default() {
            "agentMessage" => self.emit(Event::MessageStart {
                parent_tool_use_id: None,
            }),
            "commandExecution" => self.tool_use(
                id,
                "Bash",
                json!({"command": item["command"], "cwd": item["cwd"]}),
            ),
            "fileChange" => {
                let input = file_change_input(item);
                self.files.insert(id.to_string(), input.clone());
                self.tool_use(id, "Edit", input);
            }
            "mcpToolCall" => self.tool_use(
                id,
                &format!(
                    "mcp__{}__{}",
                    item["server"].as_str().unwrap_or("mcp"),
                    item["tool"].as_str().unwrap_or("tool")
                ),
                item["arguments"].clone(),
            ),
            "dynamicToolCall" => self.tool_use(
                id,
                item["tool"].as_str().unwrap_or("tool"),
                item["arguments"].clone(),
            ),
            "webSearch" => self.tool_use(id, "WebSearch", json!({"query": item["query"]})),
            _ => {}
        }
    }

    pub(super) fn item_completed(&mut self, item: &Value) {
        let id = item["id"].as_str().unwrap_or_default();
        let status = item["status"].as_str().unwrap_or_default();
        let failed = matches!(status, "failed" | "declined");
        match item["type"].as_str().unwrap_or_default() {
            "agentMessage" => {
                let text = item["text"].as_str().unwrap_or_default().to_string();
                self.last_text = Some(text.clone());
                self.emit(Event::Assistant {
                    message_id: Some(id.to_string()),
                    parent_tool_use_id: None,
                    content: vec![ContentBlock::Text(text)],
                });
            }
            "reasoning" => {
                let text = join_text(&item["summary"]);
                if !text.trim().is_empty() {
                    self.emit(Event::Assistant {
                        message_id: Some(id.to_string()),
                        parent_tool_use_id: None,
                        content: vec![ContentBlock::Thinking(text)],
                    });
                }
            }
            "plan" => {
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
                self.tool_result(id, content, failed || code.is_some_and(|c| c != 0));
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
                self.tool_result(id, content, failed);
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
                self.tool_result(id, content, failed || !item["error"].is_null());
            }
            "webSearch" => self.tool_result(id, String::new(), false),
            "contextCompaction" => self.emit(Event::System {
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
