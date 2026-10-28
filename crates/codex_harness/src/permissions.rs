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

    pub(super) fn request_id(&mut self) -> String {
        self.next_request += 1;
        format!("codex-{}", self.next_request)
    }

    pub(super) fn request(&mut self, id: Value, method: &str, params: Value) {
        match method {
            "item/commandExecution/requestApproval" => {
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
                }));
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
