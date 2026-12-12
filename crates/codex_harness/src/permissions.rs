use super::*;

impl Driver {
    pub(super) fn respond(&mut self, request_id: &str, decision: PermissionDecision) {
        let Some(pending) = self.pending.remove(request_id) else {
            return;
        };
        match pending {
            Pending::Approval(id) => {
                let decision = match decision {
                    PermissionDecision::Allow { .. } => "accept",
                    PermissionDecision::AllowAlways { .. } => "acceptForSession",
                    PermissionDecision::Deny {
                        interrupt: true, ..
                    } => "cancel",
                    PermissionDecision::Deny { .. } => "decline",
                };
                self.rpc.respond(id, json!({"decision": decision}));
            }
            Pending::McpApproval(id) => {
                let response = match decision {
                    PermissionDecision::Allow { .. } => json!({"action": "accept", "content": {}}),
                    PermissionDecision::AllowAlways { .. } => json!({
                        "action": "accept",
                        "content": {},
                        "_meta": {"persist": "session"},
                    }),
                    PermissionDecision::Deny {
                        interrupt: true, ..
                    } => json!({"action": "cancel"}),
                    PermissionDecision::Deny { .. } => json!({"action": "decline"}),
                };
                self.rpc.respond(id, response);
            }
            Pending::Questions(id, questions) => {
                let mut answers = serde_json::Map::new();
                if let PermissionDecision::Allow { updated_input } = &decision {
                    for (text, qid) in &questions {
                        if let Some(a) = updated_input["answers"][text].as_str() {
                            answers.insert(qid.clone(), json!({"answers": [a]}));
                        }
                    }
                }
                self.rpc.respond(id, json!({"answers": answers}));
            }
            // The implementation starts once the mode has left plan mode,
            // whether the switch came before the approval or comes after.
            Pending::Plan => {
                self.implement_plan = matches!(decision, PermissionDecision::Allow { .. });
            }
        }
    }

    /// Whether command approval `params` asks only to run a command that
    /// reads inside the folders the agent may read, nothing more (no
    /// network, stdin or extra permissions).
    fn only_reads_skills(&self, params: &Value) -> bool {
        !self.read_dirs.is_empty()
            && params["kind"].as_str().is_none_or(|k| k == "command")
            && params["networkApprovalContext"].is_null()
            && params["additionalPermissions"].is_null()
            && params["command"]
                .as_str()
                .and_then(shell_script)
                .is_some_and(|script| agent_core::read_only::reads_within(&script, &self.read_dirs))
    }

    pub(super) fn request_id(&mut self) -> String {
        self.next_request += 1;
        format!("codex-{}", self.next_request)
    }

    pub(super) fn request(&mut self, id: Value, method: &str, params: Value) {
        match method {
            "item/commandExecution/requestApproval" => {
                // Reading Girard's skills needs nobody's permission.
                if self.only_reads_skills(&params) {
                    self.rpc.respond(id, json!({"decision": "accept"}));
                    return;
                }
                let request_id = self.request_id();
                self.pending
                    .insert(request_id.clone(), Pending::Approval(id));
                self.emit(Event::PermissionRequest(PermissionRequest {
                    request_id,
                    tool_name: "Bash".into(),
                    tool_use_id: params["itemId"].as_str().map(str::to_string),
                    input: json!({"command": params["command"], "cwd": params["cwd"]}),
                    decision_reason: params["reason"].as_str().map(str::to_string),
                    blocked_path: None,
                    permission_suggestions: json!([{"type": "session"}]),
                    mcp_server: None,
                }));
            }
            // Plan mode's sandbox refuses a shell write outright, but
            // `apply_patch` asks: one click would change files before any
            // plan is approved.
            "item/fileChange/requestApproval" if mode(&self.mode).collaboration == "plan" => {
                self.rpc.respond(id, json!({"decision": "decline"}));
            }
            "item/fileChange/requestApproval" => {
                let request_id = self.request_id();
                self.pending
                    .insert(request_id.clone(), Pending::Approval(id));
                let item = params["itemId"].as_str().unwrap_or_default();
                let input = self
                    .files
                    .get(item)
                    .cloned()
                    .unwrap_or_else(|| json!({"file_path": params["grantRoot"]}));
                self.emit(Event::PermissionRequest(PermissionRequest {
                    request_id,
                    tool_name: "Edit".into(),
                    tool_use_id: Some(item.to_string()),
                    input,
                    decision_reason: params["reason"].as_str().map(str::to_string),
                    blocked_path: params["grantRoot"].as_str().map(str::to_string),
                    permission_suggestions: json!([{"type": "session"}]),
                    mcp_server: None,
                }));
            }
            "item/tool/requestUserInput" => {
                let request_id = self.request_id();
                let mut map = Vec::new();
                let questions: Vec<Value> = params["questions"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|q| {
                        let text = q["question"].as_str().unwrap_or_default().to_string();
                        map.push((
                            text.clone(),
                            q["id"].as_str().unwrap_or_default().to_string(),
                        ));
                        json!({
                            "question": text,
                            "header": q["header"],
                            "multiSelect": false,
                            "options": q["options"].as_array().cloned().unwrap_or_default(),
                        })
                    })
                    .collect();
                self.pending
                    .insert(request_id.clone(), Pending::Questions(id, map));
                self.emit(Event::PermissionRequest(PermissionRequest {
                    request_id,
                    tool_name: "AskUserQuestion".into(),
                    tool_use_id: params["itemId"].as_str().map(str::to_string),
                    input: json!({"questions": questions}),
                    decision_reason: None,
                    blocked_path: None,
                    permission_suggestions: Value::Null,
                    mcp_server: None,
                }));
            }
            // How Codex asks before an MCP tool runs.
            "mcpServer/elicitation/request"
                if params["_meta"]["codex_approval_kind"] == "mcp_tool_call" =>
            {
                let request_id = self.request_id();
                self.pending
                    .insert(request_id.clone(), Pending::McpApproval(id));
                let meta = &params["_meta"];
                let server = params["serverName"].as_str().unwrap_or_default();
                let tool = meta["tool_name"]
                    .as_str()
                    .or_else(|| meta["tool_title"].as_str())
                    .unwrap_or("tool");
                let input = match &meta["tool_params"] {
                    Value::Object(_) => meta["tool_params"].clone(),
                    _ => json!({}),
                };
                self.emit(Event::PermissionRequest(PermissionRequest {
                    request_id,
                    tool_name: format!("mcp__{server}__{tool}"),
                    tool_use_id: None,
                    input,
                    decision_reason: params["message"].as_str().map(str::to_string),
                    blocked_path: None,
                    permission_suggestions: json!([{"type": "session"}]),
                    mcp_server: (!server.is_empty()).then(|| server.to_string()),
                }));
            }
            "mcpServer/elicitation/request" => {
                self.rpc.respond(id, json!({"action": "decline"}));
            }
            "item/permissions/requestApproval" => {
                self.rpc
                    .respond(id, json!({"permissions": {}, "scope": "turn"}));
            }
            _ => {
                tracing::debug!("codex: unsupported request {method}");
                self.rpc
                    .respond_error(id, -32601, "not supported by Girard");
            }
        }
    }
}

/// The shell script approval `command` runs: Codex joins the argv it runs,
/// usually `/bin/bash -lc '<script>'`; any other argv is the command itself.
/// `None` when it can't be split.
pub(super) fn shell_script(command: &str) -> Option<String> {
    let words = shlex::split(command)?;
    if let [shell, flag, script] = words.as_slice()
        && matches!(flag.as_str(), "-c" | "-lc")
        && std::path::Path::new(shell)
            .file_name()
            .is_some_and(|name| matches!(name.to_str(), Some("bash" | "zsh" | "sh")))
    {
        return Some(script.clone());
    }
    Some(command.to_string())
}
