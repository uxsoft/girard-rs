use super::*;

impl Driver {
    pub(super) fn on_message(&mut self, msg: Incoming) {
        match msg {
            Incoming::Notification { method, params } if method == "session/update" => {
                let left = params["sessionId"]
                    .as_str()
                    .is_some_and(|id| self.left_sessions.contains(id));
                if !self.loading && !left {
                    self.update(&params["update"]);
                }
            }
            Incoming::Request { id, method, params } if method == "session/request_permission" => {
                let call = &params["toolCall"];
                let options = params["options"].as_array().cloned().unwrap_or_default();
                // Reading Girard's skills needs nobody's permission.
                if read_only::auto_allowed(call, &self.read_dirs)
                    && let Some(option) = permissions::option_id(&options, &["allow_once"])
                {
                    self.rpc.respond(
                        id,
                        json!({"outcome": {"outcome": "selected", "optionId": option}}),
                    );
                    return;
                }
                self.next_request += 1;
                let request_id = format!("acp-{}", self.next_request);
                // The request gives an MCP tool's own name or display title;
                // its `tool_call` came first and named it in full. A shell
                // command's request is never one.
                let title = call["title"].as_str().unwrap_or_default();
                let mcp_call = call["toolCallId"]
                    .as_str()
                    .filter(|_| call["kind"] != "execute")
                    .and_then(|id| self.mcp_calls.get(id));
                let (name, input, mcp_server) = match mcp_call {
                    Some(name) => (
                        name.clone(),
                        call["rawInput"].clone(),
                        server_of(name, title, &self.mcp_keys).map(str::to_string),
                    ),
                    None => {
                        let tool = map_tool(call);
                        (tool.name, tool.input, None)
                    }
                };
                let can_always = options.iter().any(|o| o["kind"] == "allow_always");
                self.pending.insert(request_id.clone(), (id, options));
                self.emit(Event::PermissionRequest(PermissionRequest {
                    request_id,
                    tool_name: name,
                    tool_use_id: call["toolCallId"].as_str().map(str::to_string),
                    input,
                    decision_reason: call["title"].as_str().map(str::to_string),
                    blocked_path: None,
                    permission_suggestions: if can_always {
                        json!([{"type": "always"}])
                    } else {
                        Value::Null
                    },
                    mcp_server,
                }));
            }
            Incoming::Request { id, method, .. } => {
                tracing::debug!("copilot acp: unsupported request {method}");
                self.rpc
                    .respond_error(id, -32601, "not supported by Girard");
            }
            _ => {}
        }
    }

    pub(super) fn update(&mut self, u: &Value) {
        match u["sessionUpdate"].as_str().unwrap_or_default() {
            "usage_update" => {
                if let Some(usage) = context_usage(u) {
                    self.emit(Event::ContextUsage(usage));
                }
            }
            "agent_message_chunk" => {
                if let Some(text) = u["content"]["text"].as_str() {
                    if !self.in_message {
                        self.in_message = true;
                        self.last_text.clear();
                    }
                    self.last_text.push_str(text);
                    self.emit(Event::TextDelta {
                        parent_tool_use_id: None,
                        text: text.to_string(),
                    });
                }
            }
            "agent_thought_chunk" => {
                if let Some(text) = u["content"]["text"].as_str() {
                    self.emit(Event::ThinkingDelta {
                        parent_tool_use_id: None,
                        text: text.to_string(),
                    });
                }
            }
            "tool_call" => {
                let id = u["toolCallId"].as_str().unwrap_or_default().to_string();
                let MappedTool { name, input, mcp } = map_tool(u);
                self.in_message = false;
                self.emit(Event::MessageStart {
                    parent_tool_use_id: None,
                });
                if mcp {
                    self.mcp_calls.insert(id.clone(), name.clone());
                }
                if name == "Edit" && input["changes"].is_null() {
                    self.edits.insert(id.clone(), input.clone());
                }
                self.emit(Event::Assistant {
                    message_id: None,
                    parent_tool_use_id: None,
                    content: vec![ContentBlock::ToolUse { id, name, input }],
                });
                if matches!(u["status"].as_str(), Some("completed" | "failed")) {
                    self.tool_done(u);
                }
            }
            "tool_call_update" => {
                // What an edit changes may only come with its result.
                if let Some(id) = u["toolCallId"].as_str()
                    && let Some(changes) = diffs(&u["content"])
                    && let Some(mut input) = self.edits.remove(id)
                {
                    input["changes"] = changes;
                    self.emit(Event::ToolInput {
                        tool_use_id: id.to_string(),
                        input,
                    });
                }
                if matches!(u["status"].as_str(), Some("completed" | "failed")) {
                    self.tool_done(u);
                }
            }
            "available_commands_update" => {
                let mut commands: Vec<_> = u["availableCommands"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|c| {
                        Some(SlashCommand {
                            name: c["name"].as_str()?.to_string(),
                            description: c["description"].as_str().unwrap_or_default().into(),
                            argument_hint: c["input"]["hint"].as_str().unwrap_or_default().into(),
                        })
                    })
                    .collect();
                // Handled here: see `Driver::clear`.
                if !commands.iter().any(|c| c.name == "clear") {
                    commands.push(SlashCommand {
                        name: "clear".into(),
                        description: "Clear the conversation and start a new Copilot session"
                            .into(),
                        argument_hint: String::new(),
                    });
                }
                self.emit(Event::Commands(commands));
            }
            "current_mode_update" => {
                if let Some(mode) = u["currentModeId"].as_str() {
                    let mode = CopilotHarness.normalize_mode(mode);
                    if mode != self.mode {
                        self.mode = mode.clone();
                        self.emit(Event::ModeChanged { mode });
                    }
                }
            }
            "config_option_update" => {
                if let Some(mode) = current_mode(u)
                    && mode != self.mode
                {
                    self.mode = mode.clone();
                    self.emit(Event::ModeChanged { mode });
                }
            }
            "plan" => {
                let entries = u["entries"].as_array().into_iter().flatten();
                let items = entries.filter_map(|e| {
                    let status = e["status"].as_str().unwrap_or("pending");
                    Some((e["content"].as_str()?.to_string(), status.to_string()))
                });
                // Like a tool call, it ends the message being streamed.
                self.in_message = false;
                self.emit(Event::MessageStart {
                    parent_tool_use_id: None,
                });
                for event in agent_core::todo_write_events(items) {
                    self.emit(event);
                }
            }
            _ => {}
        }
    }

    pub(super) fn tool_done(&mut self, u: &Value) {
        let id = u["toolCallId"].as_str().unwrap_or_default().to_string();
        self.mcp_calls.remove(&id);
        self.edits.remove(&id);
        let failed = u["status"] == "failed";
        let mut content = tool_content(&u["content"]);
        if content.is_empty() {
            content = u["rawOutput"]["content"]
                .as_str()
                .map(str::to_string)
                .unwrap_or_default();
        }
        self.emit(Event::ToolResults {
            parent_tool_use_id: None,
            results: vec![ToolResult {
                tool_use_id: id,
                content,
                images: tool_images(&u["content"]),
                is_error: failed,
                patch: None,
            }],
        });
    }
}

/// The context window from an ACP `usage_update`.
pub(super) fn context_usage(u: &Value) -> Option<agent_core::ContextUsage> {
    Some(agent_core::ContextUsage {
        used: u["used"].as_u64()?,
        limit: u["size"].as_u64().filter(|&s| s > 0),
        ..Default::default()
    })
}
