use super::*;
use agent_core::ElicitationAction;

/// What a code review hears when it proposes a plan or asks a question.
pub(super) const REVIEW_ASKS: &str = "This is a code review: report your findings and stop. \
Don't propose a plan or ask questions; nobody answers them.";

impl Session {
    pub fn respond_permission(
        &mut self,
        ix: usize,
        choice: PermissionChoice,
        cx: &mut Context<Self>,
    ) {
        let Some(ChatItem::Permission {
            request_id,
            tool_name,
            input,
            suggestions,
            mcp_server,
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
            // Girard's saved rule answers the next requests: the harness
            // remembers nothing (none of its suggested, often broader or
            // `localSettings`, rules), so removing the rule revokes it.
            PermissionChoice::AllowAlwaysProject | PermissionChoice::AllowAlwaysGlobal => (
                PermissionDecision::Allow {
                    updated_input: input.clone(),
                },
                Decision::AllowedAlways,
            ),
            PermissionChoice::AllowAlways | PermissionChoice::TrustServer => (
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
        let saved = match choice {
            PermissionChoice::AllowAlwaysProject => saved_key(tool_name, input, false),
            PermissionChoice::AllowAlwaysGlobal => saved_key(tool_name, input, true),
            _ => None,
        };
        // A choice the card doesn't offer for this request (see
        // `saved_choices`) allows just this once.
        let choice = match choice {
            PermissionChoice::AllowAlwaysProject | PermissionChoice::AllowAlwaysGlobal
                if saved.is_none()
                    || (choice == PermissionChoice::AllowAlwaysProject && !self.project_known) =>
            {
                return self.respond_permission(ix, PermissionChoice::Allow, cx);
            }
            choice => choice,
        };
        *decision = new_decision;
        let key = allow_key(tool_name, input);
        let mcp_server = mcp_server.clone();
        if let Some(p) = &self.process {
            p.respond_permission(request_id, response);
        }
        self.after_decision(ix, cx);
        match choice {
            PermissionChoice::AllowAlways => {
                self.always_allowed.insert(key);
                self.allow_pending(cx);
            }
            // Not kept in `always_allowed`: the requests it covers wait for
            // the workspace to save it and hand it back.
            PermissionChoice::AllowAlwaysProject | PermissionChoice::AllowAlwaysGlobal => {
                if let Some(key) = saved {
                    cx.emit(SessionEvent::AllowAlways {
                        key,
                        project: choice == PermissionChoice::AllowAlwaysProject,
                    });
                }
            }
            PermissionChoice::TrustServer => {
                if let Some(id) = self.trust_target(mcp_server.as_deref()).map(str::to_string) {
                    self.mcp_server_trusted(&id, cx);
                    cx.emit(SessionEvent::TrustMcpServer { server: id });
                }
            }
            PermissionChoice::Allow | PermissionChoice::Deny => {}
        }
    }

    /// The id of the MCP server known to the harness as `key`, when the user
    /// can trust it from a permission card.
    pub fn trust_target(&self, key: Option<&str>) -> Option<&str> {
        let server = self.mcp_servers.get(key?)?;
        (!server.trusted).then_some(server.id.as_str())
    }

    /// Whether a request to use `tool_name` is answered without asking.
    pub(super) fn allowed_without_asking(
        &self,
        tool_name: &str,
        input: &Value,
        mcp_server: Option<&str>,
    ) -> bool {
        mcp_server
            .and_then(|key| self.mcp_servers.get(key))
            .is_some_and(|server| server.trusted)
            || {
                let key = allow_key(tool_name, input);
                self.always_allowed.contains(&key) || self.saved_allowed.contains(&key)
            }
    }

    /// The rules saved for this session's project and for every project.
    #[cfg(test)]
    pub(crate) fn saved_allowed(&self) -> &HashSet<String> {
        &self.saved_allowed
    }

    /// The rules saved for this session's project and for every project
    /// are now `keys`: requests they cover, pending ones included, run
    /// without asking.
    /// `project_known`: whether its project is one the workspace has, so
    /// rules can be saved for it.
    pub fn set_saved_allowed(
        &mut self,
        keys: HashSet<String>,
        project_known: bool,
        cx: &mut Context<Self>,
    ) {
        if self.project_known != project_known {
            self.project_known = project_known;
            cx.notify();
        }
        if self.saved_allowed != keys {
            self.saved_allowed = keys;
            self.allow_pending(cx);
        }
    }

    /// Which saved "Always allow" a card asking to use `tool_name` with
    /// `input` offers: (this project, all projects).
    pub fn saved_choices(&self, tool_name: &str, input: &Value) -> (bool, bool) {
        (
            self.project_known && saved_key(tool_name, input, false).is_some(),
            saved_key(tool_name, input, true).is_some(),
        )
    }

    /// MCP server `id` is now trusted: its tools run without asking, pending
    /// requests included.
    pub fn mcp_server_trusted(&mut self, id: &str, cx: &mut Context<Self>) {
        let mut changed = false;
        for server in self.mcp_servers.values_mut() {
            if server.id == id && !server.trusted {
                server.trusted = true;
                changed = true;
            }
        }
        if changed {
            self.allow_pending(cx);
            cx.notify();
        }
    }

    /// Allows the pending permission requests the user has since allowed
    /// for the session, such as parallel calls of a tool just always
    /// allowed.
    fn allow_pending(&mut self, cx: &mut Context<Self>) {
        // Unloaded, nothing waits: pending requests keep it loaded.
        if !self.transcript_loaded() {
            return;
        }
        let rows: Vec<usize> = self
            .record
            .items
            .iter()
            .enumerate()
            .filter(|(_, item)| {
                matches!(item, ChatItem::Permission {
                    tool_name,
                    input,
                    mcp_server,
                    decision: Decision::Pending,
                    ..
                } if self.allowed_without_asking(tool_name, input, mcp_server.as_deref()))
            })
            .map(|(ix, _)| ix)
            .collect();
        for ix in rows {
            self.respond_permission(ix, PermissionChoice::Allow, cx);
        }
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
            .take_while(|i| !i.opens_exchange())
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
        let request_id = request_id.clone();
        self.record.final_plan = None;
        *answers = given.into_iter().map(Some).collect();
        {
            let questions = input["questions"].as_array().cloned().unwrap_or_default();
            let mut map = serde_json::Map::new();
            let mut annotations = serde_json::Map::new();
            for (question, answer) in questions.iter().zip(answers.iter()) {
                let key = question["question"]
                    .as_str()
                    .unwrap_or_default()
                    .to_string();
                let answer = answer.clone().unwrap_or_default();
                // The preview of the option picked, so the agent knows which
                // drawing was chosen.
                if let Some(preview) = question["options"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .find(|o| o["label"].as_str() == Some(answer.as_str()))
                    .and_then(crate::question_card::preview)
                {
                    annotations.insert(key.clone(), serde_json::json!({ "preview": preview }));
                }
                map.insert(key, Value::String(answer));
            }
            let mut updated = input.clone();
            updated["answers"] = Value::Object(map);
            if !annotations.is_empty() {
                updated["annotations"] = Value::Object(annotations);
            }
            *decision = Decision::Allowed;
            if let Some(reply) = self.tool_questions.remove(&request_id) {
                let mut answer = serde_json::json!({ "answers": updated["answers"] });
                if let Some(annotations) = updated.get("annotations") {
                    answer["annotations"] = annotations.clone();
                }
                reply.send(Ok(answer)).ok();
            } else if let Some(p) = &self.process {
                p.respond_permission(
                    &request_id,
                    PermissionDecision::Allow {
                        updated_input: updated,
                    },
                );
            }
        }
        self.after_decision(ix, cx);
    }

    /// Shows the questions of an `ask_user` call (Girard's question tool,
    /// for harnesses without one) in a question card. The answer, or why
    /// there is none, comes through the returned receiver. Like a harness's
    /// own `AskUserQuestion`, only a code review is refused.
    pub fn ask_tool_question(
        &mut self,
        request_id: String,
        input: Value,
        cx: &mut Context<Self>,
    ) -> Result<oneshot::Receiver<Result<Value, String>>, String> {
        if self.record.review_of().is_some() {
            return Err(REVIEW_ASKS.into());
        }
        let n = input["questions"].as_array().map_or(0, Vec::len);
        let (reply, answer) = oneshot::channel();
        self.tool_questions.insert(request_id.clone(), reply);
        self.record.final_plan = None;
        let ix = self.push(ChatItem::Question {
            request_id,
            input,
            answers: vec![None; n],
            decision: Decision::Pending,
        });
        self.after_decision(ix, cx);
        Ok(answer)
    }

    /// Ends `ask_user` question `request_id` the user didn't answer: the
    /// harness gave up on the call, or it waited too long (`expired`).
    pub fn end_tool_question(&mut self, request_id: &str, expired: bool, cx: &mut Context<Self>) {
        let Some(reply) = self.tool_questions.remove(request_id) else {
            return;
        };
        if expired {
            reply
                .send(Err(
                    "The user didn't answer in time. Ask again, or continue with your best \
judgment."
                        .into(),
                ))
                .ok();
        }
        self.permission_cancelled(request_id.to_string(), cx);
        self.save();
    }

    /// Answers every waiting `ask_user` call with the error `why`, returning
    /// their request ids.
    pub(super) fn dismiss_tool_questions(&mut self, why: &str) -> Vec<String> {
        self.tool_questions
            .drain()
            .map(|(id, reply)| {
                reply.send(Err(why.to_string())).ok();
                id
            })
            .collect()
    }

    /// Shows an MCP server's request for input. Sessions nobody watches
    /// (reviews, automations, skills syncs) turn it down so the tool
    /// doesn't wait.
    pub(super) fn elicitation_requested(
        &mut self,
        request: agent_core::ElicitationRequest,
        cx: &mut Context<Self>,
    ) {
        let unattended = self.record.review_of().is_some()
            || self.record.automation_id().is_some()
            || self.record.is_skills_sync();
        if unattended && let Some(p) = &self.process {
            p.respond_elicitation(&request.request_id, ElicitationAction::Decline, None);
        }
        let ix = self.push(ChatItem::Elicitation {
            request,
            content: None,
            decision: if unattended {
                Decision::Denied
            } else {
                Decision::Pending
            },
        });
        self.after_decision(ix, cx);
    }

    /// Answers elicitation card `ix`: `content` holds the form's values
    /// when accepting.
    pub fn respond_elicitation(
        &mut self,
        ix: usize,
        action: ElicitationAction,
        content: Option<Value>,
        cx: &mut Context<Self>,
    ) {
        let Some(ChatItem::Elicitation {
            request,
            content: stored,
            decision,
        }) = self.record.items.get_mut(ix)
        else {
            return;
        };
        if *decision != Decision::Pending {
            return;
        }
        *decision = match action {
            ElicitationAction::Accept => Decision::Allowed,
            ElicitationAction::Decline => Decision::Denied,
            ElicitationAction::Cancel => Decision::Cancelled,
        };
        *stored = content
            .clone()
            .filter(|_| action == ElicitationAction::Accept);
        if let Some(p) = &self.process {
            p.respond_elicitation(&request.request_id, action, content);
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
        if !matches!(self.record.items.get(ix), Some(ChatItem::McpRequest { .. })) {
            return;
        }
        let Some(request_id) = self.settle(ix, allow, cx) else {
            return;
        };
        cx.emit(SessionEvent::McpDecision {
            request_id,
            allow,
            values,
        });
    }

    /// Adds the card for an agent's computer use request, which waits for the user.
    pub fn push_computer_access(
        &mut self,
        request_id: String,
        request: Value,
        cx: &mut Context<Self>,
    ) {
        let ix = self.push(ChatItem::ComputerAccess {
            request_id,
            request,
            decision: Decision::Pending,
        });
        self.after_decision(ix, cx);
    }

    /// Answers computer use request card `ix`; the workspace starts the session.
    pub fn decide_computer_access(&mut self, ix: usize, allow: bool, cx: &mut Context<Self>) {
        if !matches!(
            self.record.items.get(ix),
            Some(ChatItem::ComputerAccess { .. })
        ) {
            return;
        }
        let Some(request_id) = self.settle(ix, allow, cx) else {
            return;
        };
        cx.emit(SessionEvent::ComputerAccessDecision { request_id, allow });
    }

    /// Notes in the chat that computer use started or ended.
    pub fn push_computer_notice(&mut self, text: String, cx: &mut Context<Self>) {
        let ix = self.push(ChatItem::Notice {
            kind: crate::store::NoticeKind::Info,
            text,
            action: None,
        });
        self.after_decision(ix, cx);
    }

    /// Allows or denies waiting card `ix`; its request id, unless it no
    /// longer waits.
    fn settle(&mut self, ix: usize, allow: bool, cx: &mut Context<Self>) -> Option<String> {
        let item = self.record.items.get_mut(ix)?;
        let decision = item.decision_mut().filter(|d| **d == Decision::Pending)?;
        *decision = if allow {
            Decision::Allowed
        } else {
            Decision::Denied
        };
        let request_id = item.request_id()?.to_string();
        self.after_decision(ix, cx);
        Some(request_id)
    }

    /// The last plan card waiting for the user.
    pub(super) fn pending_plan(&self) -> Option<usize> {
        self.record
            .items
            .iter()
            .rposition(|i| matches!(i, ChatItem::Plan { .. }) && i.is_pending())
    }

    /// Ends MCP request `request_id` without an answer.
    pub fn cancel_mcp_request(&mut self, request_id: &str, cx: &mut Context<Self>) {
        self.permission_cancelled(request_id.to_string(), cx);
        self.save();
    }

    pub(super) fn after_decision(&mut self, ix: usize, cx: &mut Context<Self>) {
        self.question_picks.remove(&ix);
        // The card gives way to its summary, which fades in.
        self.fresh.insert(
            ix,
            super::Fresh {
                born: crate::motion::now(cx),
                opens: false,
                sent: false,
            },
        );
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
        for item in self
            .record
            .items
            .iter()
            .rev()
            .take_while(|i| !i.opens_exchange())
        {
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
        // The plan and the message to send need the items.
        self.ensure_transcript(cx);
        if self.record.approved_plan_item.is_none() {
            self.record.approved_plan_item = self.current_plan_item();
        }
        if self.has_process()
            && let Some(ix) = self.pending_plan()
        {
            self.respond_plan(ix, Some(mode), cx);
            return;
        }
        // No process waits on the plan card: the implementation starts as a
        // new message, and the card is approved all the same, so devices
        // and the attention list stop offering it.
        if let Some(ix) = self.record.approved_plan_item
            && let Some(ChatItem::Plan { decision, .. }) = self.record.items.get_mut(ix)
            && *decision == Decision::Pending
        {
            *decision = Decision::Allowed;
            self.after_decision(ix, cx);
        }
        self.set_mode(mode, cx);
        let plan = self.record.final_plan.clone().unwrap_or_default();
        self.dispatch_message(format!("{lead}{plan}").into(), true, spawn, cx);
        self.save();
    }

    // MARK: Events
}

/// What "Always allow" on a request to use `tool_name` covers: the exact
/// command for `Bash`, the whole tool otherwise (an MCP tool is one tool of
/// its server).
pub(crate) fn allow_key(tool_name: &str, input: &Value) -> String {
    match (tool_name, &input["command"]) {
        ("Bash", Value::String(command)) => format!("Bash:{command}"),
        ("Bash", command) => format!("Bash:{command}"),
        _ => tool_name.to_string(),
    }
}

/// The [`allow_key`] a saved "Always allow" of a request to use
/// `tool_name` with `input` keeps, in every project when `global`: only an
/// exact `Bash` command is saved for every project; a whole tool is saved
/// for one project at most; a `Bash` request without a command string is
/// never saved.
pub(crate) fn saved_key(tool_name: &str, input: &Value, global: bool) -> Option<String> {
    match (tool_name, &input["command"]) {
        ("Bash", Value::String(command)) => Some(format!("Bash:{command}")),
        ("Bash", _) => None,
        _ if global => None,
        _ => Some(tool_name.to_string()),
    }
}

/// Key `key` of [`allow_key`] as the tool and what of it is allowed, for
/// showing: `("Bash", Some(command))`, or `(tool, None)` for the whole tool.
pub(crate) fn allow_key_parts(key: &str) -> (&str, Option<&str>) {
    match key.split_once(':') {
        Some(("Bash", command)) => ("Bash", Some(command)),
        _ => (key, None),
    }
}
