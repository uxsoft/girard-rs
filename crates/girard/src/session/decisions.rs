use super::*;

impl Session {
    pub fn respond_permission(
        &mut self,
        ix: usize,
        choice: PermissionChoice,
        cx: &mut Context<Self>,
    ) {
        let Some(ChatItem::Permission {
            request_id,
            input,
            suggestions,
            decision,
            ..
        }) = self.record.items.get_mut(ix)
        else {
            return;
        };
        if *decision != Decision::Pending {
            return;
        }
        let (response, new_decision) = match choice {
            PermissionChoice::Allow => (
                PermissionDecision::Allow {
                    updated_input: input.clone(),
                },
                Decision::Allowed,
            ),
            PermissionChoice::AllowAlways => (
                PermissionDecision::AllowAlways {
                    updated_input: input.clone(),
                    suggestions: suggestions.clone(),
                },
                Decision::AllowedAlways,
            ),
            PermissionChoice::Deny => (
                PermissionDecision::Deny {
                    message: "The user denied this action.".into(),
                    interrupt: false,
                },
                Decision::Denied,
            ),
        };
        *decision = new_decision;
        if let Some(p) = &self.process {
            p.respond_permission(request_id, response);
        }
        self.after_decision(ix, cx);
    }

    /// Approve the plan (switching to `mode`) or reject it to keep planning.
    pub fn respond_plan(&mut self, ix: usize, approve: Option<String>, cx: &mut Context<Self>) {
        if approve.is_some() && self.record.ticket == Some(TicketPhase::Planning) {
            return;
        }
        if approve.is_none() {
            self.record.final_plan = None;
        }
        let Some(ChatItem::Plan {
            request_id,
            input,
            decision,
        }) = self.record.items.get_mut(ix)
        else {
            return;
        };
        if *decision != Decision::Pending {
            return;
        }
        let request_id = request_id.clone();
        // A plan captured from the reply: its turn is over, so approving it
        // starts the implementation as a new turn.
        if crate::plan_text::is_text_plan(&request_id) {
            *decision = match approve {
                Some(_) => Decision::Allowed,
                None => Decision::Denied,
            };
            if let Some(mode) = approve {
                self.set_mode(mode, cx);
                cx.emit(SessionEvent::ImplementPlan { item: ix });
            }
            return self.after_decision(ix, cx);
        }
        match approve {
            Some(mode) => {
                *decision = Decision::Allowed;
                let updated_input = input.clone();
                // Leave plan mode before the turn resumes, so the agent's
                // first edits aren't refused. Harnesses whose plan ends the
                // turn (Codex) start the implementation as a new one.
                self.start_busy(cx);
                self.set_mode(mode, cx);
                if let Some(p) = &self.process {
                    p.respond_permission(&request_id, PermissionDecision::Allow { updated_input });
                }
            }
            None => {
                *decision = Decision::Denied;
                if let Some(p) = &self.process {
                    p.respond_permission(
                        &request_id,
                        PermissionDecision::Deny {
                            message: "The user wants to keep planning. Wait for their feedback on the plan.".into(),
                            interrupt: true,
                        },
                    );
                }
            }
        }
        self.after_decision(ix, cx);
    }

    /// Sends the implementation of the plan approved on text plan card `ix`.
    pub fn implement_plan(&mut self, ix: usize, spawn: &SpawnContext, cx: &mut Context<Self>) {
        let Some(ChatItem::Plan {
            request_id,
            input,
            decision: Decision::Allowed,
        }) = self.record.items.get(ix)
        else {
            return;
        };
        if !crate::plan_text::is_text_plan(request_id) {
            return;
        }
        let plan = input["plan"].as_str().unwrap_or_default();
        let text = format!("{}{plan}", crate::plan_text::IMPLEMENT_PLAN_PREFIX);
        self.dispatch_message(text.into(), true, spawn, cx);
        self.save();
    }

    /// Adds a plan card for the plan the turn's reply proposes, when the
    /// harness can't propose it itself ([`Session::text_plans`]).
    pub(super) fn propose_text_plan(&mut self) {
        if !self.text_plans() {
            return;
        }
        let plan = self
            .record
            .items
            .iter()
            .rev()
            .take_while(|i| {
                !matches!(
                    i,
                    ChatItem::User { .. }
                        | ChatItem::ImplementationRequest { .. }
                        | ChatItem::Question { .. }
                )
            })
            .find_map(|item| match item {
                ChatItem::Assistant { text, .. } => {
                    let parsed = crate::plan_text::parse(text, false);
                    parsed.wrapped.then_some(parsed)
                }
                _ => None,
            })
            .filter(|parsed| !parsed.incomplete)
            .and_then(|parsed| parsed.plan);
        if let Some(plan) = plan {
            self.push(ChatItem::Plan {
                request_id: crate::plan_text::text_plan_id(),
                input: serde_json::json!({ "plan": plan }),
                decision: Decision::Pending,
            });
        }
    }

    /// Answers every question of an `AskUserQuestion` request, allowing the
    /// tool call with them.
    pub fn submit_answers(&mut self, ix: usize, given: Vec<String>, cx: &mut Context<Self>) {
        let Some(ChatItem::Question {
            request_id,
            input,
            answers,
            decision,
        }) = self.record.items.get_mut(ix)
        else {
            return;
        };
        if *decision != Decision::Pending || given.len() != answers.len() {
            return;
        }
        self.record.final_plan = None;
        *answers = given.into_iter().map(Some).collect();
        {
            let questions = input["questions"].as_array().cloned().unwrap_or_default();
            let mut map = serde_json::Map::new();
            for (question, answer) in questions.iter().zip(answers.iter()) {
                let key = question["question"]
                    .as_str()
                    .unwrap_or_default()
                    .to_string();
                map.insert(key, Value::String(answer.clone().unwrap_or_default()));
            }
            let mut updated = input.clone();
            updated["answers"] = Value::Object(map);
            *decision = Decision::Allowed;
            if let Some(p) = &self.process {
                p.respond_permission(
                    request_id,
                    PermissionDecision::Allow {
                        updated_input: updated,
                    },
                );
            }
        }
        self.after_decision(ix, cx);
    }

    /// Adds the card for an agent's MCP request, which waits for the user.
    pub fn push_mcp_request(&mut self, request_id: String, request: Value, cx: &mut Context<Self>) {
        let ix = self.push(ChatItem::McpRequest {
            request_id,
            request,
            decision: Decision::Pending,
        });
        self.after_decision(ix, cx);
    }

    /// Answers MCP request card `ix`. The workspace applies the answer; the
    /// secret `values` go with the event and nowhere else.
    pub fn decide_mcp_request(
        &mut self,
        ix: usize,
        allow: bool,
        values: Vec<(String, String)>,
        cx: &mut Context<Self>,
    ) {
        let Some(ChatItem::McpRequest {
            request_id,
            decision,
            ..
        }) = self.record.items.get_mut(ix)
        else {
            return;
        };
        if *decision != Decision::Pending {
            return;
        }
        *decision = if allow {
            Decision::Allowed
        } else {
            Decision::Denied
        };
        let request_id = request_id.clone();
        self.after_decision(ix, cx);
        cx.emit(SessionEvent::McpDecision {
            request_id,
            allow,
            values,
        });
    }

    /// Ends MCP request `request_id` without an answer.
    pub fn cancel_mcp_request(&mut self, request_id: &str, cx: &mut Context<Self>) {
        self.permission_cancelled(request_id.to_string(), cx);
        self.save();
    }

    pub(super) fn after_decision(&mut self, ix: usize, cx: &mut Context<Self>) {
        self.touch(ix);
        self.changed(cx);
        self.save();
    }

    pub(super) fn capture_merge_ready(&mut self) {
        let Some(start) = self.turn_start else { return };
        if self.record.ticket != Some(TicketPhase::Merging) {
            return;
        }
        let Some(ix) = self
            .record
            .items
            .iter()
            .enumerate()
            .skip(start)
            .rev()
            .find_map(|(ix, item)| {
                matches!(
                    item,
                    ChatItem::User { .. }
                        | ChatItem::ImplementationRequest { .. }
                        | ChatItem::Assistant { .. }
                )
                .then_some(ix)
            })
        else {
            return;
        };
        if matches!(self.record.items.get(ix), Some(ChatItem::Assistant { text, .. })
            if crate::kanban::strip_merge_ready(text).is_some())
            && let Some(ChatItem::Assistant { presentation, .. }) = self.record.items.get_mut(ix)
        {
            *presentation = Some(ChatPresentation::MergeReady);
            self.touch(ix);
        }
    }

    pub(super) fn capture_plan(&mut self) {
        if self.record.ticket != Some(TicketPhase::Planning) {
            return;
        }
        for item in self.record.items.iter().rev().take_while(|i| {
            !matches!(
                i,
                ChatItem::User { .. }
                    | ChatItem::ImplementationRequest { .. }
                    | ChatItem::Question { .. }
            )
        }) {
            if let ChatItem::Assistant { text, .. } = item {
                let parsed = crate::plan_text::parse(text, false);
                if parsed.wrapped {
                    self.record.final_plan = parsed.plan;
                    break;
                }
            }
        }
    }

    /// Only the workspace ticket transition may approve ticket implementation,
    /// after moving the session to [`TicketPhase::Implementing`].
    /// `lead` introduces the approved plan in the message that starts the
    /// implementation.
    pub fn implement_ticket(
        &mut self,
        mode: String,
        lead: &str,
        spawn: &SpawnContext,
        cx: &mut Context<Self>,
    ) {
        if self.record.approved_plan_item.is_none() {
            self.record.approved_plan_item = self.current_plan_item();
        }
        if self.has_process()
            && let Some(ix) = self.record.items.iter().rposition(|i| {
                matches!(
                    i,
                    ChatItem::Plan {
                        decision: Decision::Pending,
                        ..
                    }
                )
            })
        {
            self.respond_plan(ix, Some(mode), cx);
            return;
        }
        self.set_mode(mode, cx);
        let plan = self.record.final_plan.clone().unwrap_or_default();
        self.dispatch_message(format!("{lead}{plan}").into(), true, spawn, cx);
        self.save();
    }

    // MARK: Events
}
