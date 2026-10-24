use super::*;

use crate::session::QueuedMessage;
use gpui_kit::component::input::{InputContent, Position};

/// An unsent message of a session not in view: what its composer held.
pub(super) struct Draft {
    content: InputContent,
    cursor: Position,
    pub(super) attachments: Vec<store::SavedAttachment>,
}

impl Default for Draft {
    fn default() -> Self {
        Self {
            content: InputContent::new(""),
            cursor: Position::default(),
            attachments: Vec::new(),
        }
    }
}

impl Draft {
    fn is_empty(&self) -> bool {
        self.content.text().trim().is_empty() && self.attachments.is_empty()
    }
}

/// Keeps `outgoing` as `from`'s draft, unless it is empty, and takes `to`'s.
fn swap_draft(
    drafts: &mut HashMap<String, Draft>,
    from: Option<&str>,
    outgoing: Draft,
    to: Option<&str>,
) -> Draft {
    if let Some(from) = from {
        if outgoing.is_empty() {
            drafts.remove(from);
        } else {
            drafts.insert(from.to_string(), outgoing);
        }
    }
    to.and_then(|to| drafts.remove(to)).unwrap_or_default()
}

/// How much of an assistant's recent chat a new harness conversation gets.
const ASSISTANT_HANDOFF_CHARS: usize = 40_000;

/// The chat's messages as text, for a harness conversation that can't resume
/// the earlier one. With `max_chars`, only the newest whole messages that fit
/// (or the end of the newest one, if it alone is longer).
fn previous_conversation<'a>(
    items: impl IntoIterator<Item = &'a store::ChatItem>,
    max_chars: Option<usize>,
) -> String {
    let messages: Vec<String> = items
        .into_iter()
        .filter_map(|i| match i {
            store::ChatItem::User {
                text, attachments, ..
            } if !attachments.is_empty() => {
                let names: Vec<_> = attachments.iter().map(|a| a.name()).collect();
                Some(format!("User: {text} [Attached: {}]", names.join(", ")))
            }
            store::ChatItem::User { text, .. }
            | store::ChatItem::ImplementationRequest { text } => Some(format!("User: {text}")),
            store::ChatItem::Assistant { text, .. } => Some(format!("Assistant: {text}")),
            _ => None,
        })
        .collect();
    let Some(max) = max_chars else {
        return messages.join("\n\n");
    };
    let mut kept: Vec<&str> = Vec::new();
    let mut len = 0;
    for message in messages.iter().rev() {
        let size = message.chars().count() + 2;
        if len + size > max {
            if kept.is_empty() {
                let skip = message.chars().count().saturating_sub(max);
                let start = message.char_indices().nth(skip).map_or(0, |(i, _)| i);
                kept.push(&message[start..]);
            }
            break;
        }
        len += size;
        kept.push(message);
    }
    let omitted = kept.len() < messages.len()
        || kept
            .first()
            .is_some_and(|k| k.len() < messages.last().map_or(0, String::len));
    kept.reverse();
    let text = kept.join("\n\n");
    if omitted {
        format!("[Earlier messages omitted]\n\n{text}")
    } else {
        text
    }
}

impl Workspace {
    /// Gives the composer the draft of the conversation in view, keeping the
    /// one it held for its own session.
    pub(super) fn sync_composer_draft(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let next = self.active.as_ref().map(|s| s.read(cx).id().to_string());
        if next == self.composer_owner {
            return;
        }
        let outgoing = {
            let c = self.composer.read(cx);
            Draft {
                content: c.content(),
                cursor: c.cursor_position(),
                attachments: std::mem::take(&mut self.composer_attachments),
            }
        };
        let incoming = swap_draft(
            &mut self.drafts,
            self.composer_owner.as_deref(),
            outgoing,
            next.as_deref(),
        );
        self.composer.update(cx, |c, cx| {
            c.set_value(incoming.content, window, cx);
            // Placing the cursor also focuses the composer.
            if incoming.cursor != Position::default() {
                c.set_cursor_position(incoming.cursor, window, cx);
            }
        });
        self.composer_attachments = incoming.attachments;
        self.completion_ix = 0;
        self.completion_dismissed = false;
        self.composer_owner = next;
    }

    /// Drops the draft of a session being removed.
    pub(super) fn forget_draft(&mut self, session_id: &str) {
        self.drafts.remove(session_id);
        if self.composer_owner.as_deref() == Some(session_id) {
            self.composer_owner = None;
        }
    }

    /// How to launch `session`'s harness with its provider and model.
    pub(super) fn spawn_context(
        &self,
        session: &Entity<Session>,
        cx: &App,
    ) -> Result<SpawnContext, String> {
        let r = &session.read(cx).record;
        if session.read(cx).read_only() {
            return Err("This session is locked. Open Kanban to continue its workflow.".into());
        }
        if r.setup.model.is_none() {
            return Err(match self.hub.read(cx).connected_count() {
                0 => "Connect a provider in Settings → Providers first.".to_string(),
                _ => format!("Pick a model {} can use.", r.setup.harness.label()),
            });
        }
        // The agent preset limiting the session's tools, MCP servers and
        // skills, and isolating it in a container.
        let mut container = None;
        let agent = match r
            .setup
            .agent
            .as_deref()
            .filter(|_| r.assistant_id.is_none())
        {
            Some(id) => {
                let preset = crate::agents::try_hub(cx)
                    .and_then(|hub| hub.read(cx).get(id).cloned())
                    .ok_or_else(|| crate::agents::missing(id))?;
                let config = preset
                    .config
                    .clone()
                    .map_err(|_| crate::agents::missing(id))?;
                if config.harness != r.setup.harness {
                    return Err(crate::agents::harness_mismatch(&config, r.setup.harness));
                }
                if let Some(settings) = &config.container {
                    container = Some(crate::agents::container_spec(
                        &preset,
                        settings,
                        r.setup.harness,
                        &r.id,
                        &r.cwd,
                    )?);
                }
                Some(config)
            }
            None => None,
        };
        // The global skills the session may use: an assistant's own pick, or
        // the agent preset's (`None` allows them all).
        let mut allowed_skills = agent.as_ref().and_then(|a| a.skills.clone());
        let mut ctx = self.hub.read(cx).spawn_context(
            r.setup.harness,
            &r.setup.provider,
            r.setup.model.as_deref(),
            container.is_some(),
        )?;
        // A container can't read the Keychain, where macOS keeps Claude
        // Code's sign-in.
        if cfg!(target_os = "macos")
            && container.is_some()
            && r.setup.harness == agent_core::HarnessKind::ClaudeCode
            && matches!(ctx.binding, agent_core::Binding::Native)
            && let Some(token) = providers::subscription_access_token()
        {
            ctx.env.push(("CLAUDE_CODE_OAUTH_TOKEN".into(), token));
        }
        ctx.container = container;
        if let Some(id) = &r.assistant_id {
            let assistant = self
                .assistants
                .read(cx)
                .entry_for(id)
                .ok_or("Assistant is no longer registered.")?;
            if assistant.syncing {
                return Err("Repository sync is in progress. Send again when it finishes.".into());
            }
            if !assistant.mcp.read(cx).ready() || !self.mcp.read(cx).ready() {
                return Err(
                    "MCP secret values are still loading. Send again when they are ready.".into(),
                );
            }
            let snapshot = assistant.snapshot.as_ref().ok_or_else(|| {
                assistant
                    .error
                    .clone()
                    .unwrap_or("Assistant configuration is loading.".into())
            })?;
            let excluded = snapshot
                .mcp
                .servers
                .iter()
                .map(|s| s.id.clone())
                .collect::<Vec<_>>();
            (ctx.mcp_servers, ctx.mcp_skipped) = self.mcp.read(cx).resolved_excluding(&excluded);
            let (own, skipped) = assistant.mcp.read(cx).resolved();
            ctx.mcp_servers.extend(own);
            ctx.mcp_skipped.extend(skipped);
            ctx.agent_context = Some(snapshot.context.clone());
            allowed_skills = snapshot.config.skills.clone();
        } else if let Some(agent) = &agent {
            let excluded = match &agent.mcp_servers {
                Some(allowed) => self
                    .mcp
                    .read(cx)
                    .servers()
                    .iter()
                    .filter(|s| !allowed.contains(&s.id))
                    .map(|s| s.id.clone())
                    .collect(),
                None => Vec::new(),
            };
            (ctx.mcp_servers, ctx.mcp_skipped) = self.mcp.read(cx).resolved_excluding(&excluded);
        } else {
            (ctx.mcp_servers, ctx.mcp_skipped) = self.mcp.read(cx).resolved();
        }
        let agent_tools = agent.as_ref().and_then(|a| a.wisp_tools.as_ref());
        if let Some(peers) = &self.peers {
            peers.set_session_tools(&r.id, agent_tools.cloned());
        }
        // A reviewer only reads the ticket's worktree; it gets no Wisp tools.
        let scope = if r.review_of.is_some() {
            None
        } else if r.assistant_id.is_some() {
            Some(crate::local_server::Scope::Assistants)
        } else {
            r.project_id
                .as_ref()
                .map(|_| crate::local_server::Scope::Project)
        };
        if let Some(scope) = scope
            && crate::wisp_tools::any_enabled_for(scope, agent_tools, cx)
            && let Some(peers) = &self.peers
        {
            ctx.mcp_servers.push(peers.mcp_server(&r.id, scope));
        }
        // Chrome DevTools in the canvas browser of the session's scope.
        if scope.is_some()
            && crate::wisp_tools::enabled(crate::local_server::BROWSER_GROUP, cx)
            && crate::local_server::agent_allows(agent_tools, crate::local_server::BROWSER_GROUP)
            && let Some(peers) = &self.peers
            && let Some(npx) = crate::canvas::browser::npx()
        {
            ctx.mcp_servers.push(peers.browser_mcp_server(&r.id, &npx));
        }
        // A ticket that merges through a pull request keeps it up to date.
        let via_pr = r.ticket.is_some()
            && self
                .workflow
                .tickets
                .iter()
                .find(|t| t.session_id == r.id)
                .zip(r.project_id.as_deref().and_then(|p| self.project(p)))
                .is_some_and(|(t, p)| crate::kanban::via_pull_request(p, t));
        if r.ticket == Some(crate::session::TicketPhase::Planning) {
            ctx.agent_context = Some(crate::kanban::PLAN_INSTRUCTIONS.into());
        } else if r.ticket == Some(crate::session::TicketPhase::Implementing) && via_pr {
            ctx.agent_context = Some(crate::kanban::PR_IMPLEMENT_INSTRUCTIONS.into());
        } else if r.ticket == Some(crate::session::TicketPhase::Merging) {
            ctx.agent_context = Some(
                if via_pr {
                    crate::kanban::MERGE_PR_INSTRUCTIONS
                } else {
                    crate::kanban::MERGE_INSTRUCTIONS
                }
                .into(),
            );
        } else if r.automation_id.is_some() {
            ctx.agent_context = Some(crate::automations::AUTOMATION_INSTRUCTIONS.into());
        } else if r.review_of.is_some() {
            ctx.agent_context = Some(crate::kanban::review::REVIEW_INSTRUCTIONS.into());
        }
        ctx.agent_context = crate::skills::with_context(
            ctx.agent_context,
            &crate::skills::context_for(cx, allowed_skills.as_ref()),
        );
        if r.ticket.is_some() && r.harness_session_id.is_none() && r.items.item_count() > 0 {
            ctx.agent_context = Some(format!(
                "{}\nPrevious conversation (historical context):\n{}",
                ctx.agent_context.unwrap_or_default(),
                previous_conversation(&*r.items.peek(), None)
            ));
        } else if r.assistant_id.is_some() && r.harness_session_id.is_none() && r.started() {
            // A new harness conversation (after a harness switch, or when the
            // old one couldn't resume) continues from the recent chat.
            ctx.agent_context = Some(format!(
                "{}\nPrevious conversation (historical context):\n{}",
                ctx.agent_context.unwrap_or_default(),
                previous_conversation(&*r.items.peek(), Some(ASSISTANT_HANDOFF_CHARS))
            ));
        }
        Ok(ctx)
    }

    pub(super) fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(session) = self.active.clone() else {
            return;
        };
        if session.read(cx).read_only() {
            return;
        }
        let text = self.composer.read(cx).value().trim().to_string();
        if text.is_empty() && self.composer_attachments.is_empty() {
            return;
        }
        if let Some((name, args)) = commands::parse(&text)
            && commands::is_local(name)
        {
            let (name, args) = (name.to_string(), args.to_string());
            self.run_local_command(&name, args, &session, window, cx);
            return;
        }
        self.send_text(text, &session, window, cx);
    }

    /// Sends `text` and the draft's attachments as a prompt; the harness itself
    /// runs any slash command in it.
    pub(super) fn send_text(
        &mut self,
        text: String,
        session: &Entity<Session>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.fill_missing_model(cx);
        let ctx = self.spawn_context(session, cx);
        // An assistant still syncing or loading takes the message once it can.
        let waiting = ctx.is_err()
            && session.read(cx).record.assistant_id.is_some()
            && self.assistant_waiting(session, cx);
        if let Err(err) = &ctx
            && !waiting
        {
            window.push_notification(err.clone(), cx);
            return;
        }
        self.composer
            .update(cx, |c, cx| c.set_value("", window, cx));
        let message = QueuedMessage {
            text,
            presentation: None,
            attachments: std::mem::take(&mut self.composer_attachments),
        };
        let Ok(ctx) = ctx else {
            self.queue_for_assistant(session, message, cx);
            return;
        };
        self.mark_assistant_busy(session, true, cx);
        session.update(cx, |s, cx| s.send(message, &ctx, cx));
        self.mark_assistant_busy(session, session.read(cx).is_busy(), cx);
    }

    /// Sends `text` to `session` on the app's behalf, leaving the composer
    /// draft alone.
    pub(super) fn send_on_behalf(
        &mut self,
        text: String,
        session: &Entity<Session>,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        self.fill_missing_model(cx);
        let ctx = self.spawn_context(session, cx)?;
        self.mark_assistant_busy(session, true, cx);
        session.update(cx, |s, cx| s.send(text, &ctx, cx));
        self.mark_assistant_busy(session, session.read(cx).is_busy(), cx);
        Ok(())
    }

    /// Sends queued message `ix` now, steering the turn in progress.
    pub(super) fn steer_queued(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(session) = self.active.clone() else {
            return;
        };
        match self.spawn_context(&session, cx) {
            Ok(ctx) => {
                self.mark_assistant_busy(&session, true, cx);
                session.update(cx, |s, cx| s.steer(ix, &ctx, cx));
                self.mark_assistant_busy(&session, session.read(cx).is_busy(), cx);
            }
            Err(err) => window.push_notification(err, cx),
        }
    }

    /// Takes queued message `ix` back into the composer, ahead of any draft.
    pub(super) fn edit_queued(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(session) = self.active.clone() else {
            return;
        };
        let Some(QueuedMessage {
            text, attachments, ..
        }) = session.update(cx, |s, cx| s.unqueue(ix, cx))
        else {
            return;
        };
        self.composer_attachments.splice(0..0, attachments);
        self.composer_attachments
            .truncate(crate::attachments::MAX_ATTACHMENTS);
        self.composer.update(cx, |c, cx| {
            let draft = c.value().trim().to_string();
            let value = if draft.is_empty() {
                text
            } else {
                format!("{text}\n\n{draft}")
            };
            c.set_value(value, window, cx);
            c.focus(window, cx);
        });
    }

    /// A quiet "Syncing repository…" line while an assistant's repository
    /// syncs: during startup and requested syncs, or while messages wait on it.
    pub(super) fn render_sync_notice(
        &self,
        session: &Entity<Session>,
        theme: &Theme,
        cx: &App,
    ) -> Option<AnyElement> {
        let s = session.read(cx);
        let entry = self
            .assistants
            .read(cx)
            .entry_for(s.record.assistant_id.as_deref()?)?;
        let queued = if s.is_busy() { 0 } else { s.queue.len() };
        if !entry.syncing || (!entry.remote_sync && queued == 0) {
            return None;
        }
        let label = match queued {
            0 => "Syncing repository…".to_string(),
            1 => "Syncing repository… · your message will send when it finishes".to_string(),
            n => format!("Syncing repository… · {n} messages will send when it finishes"),
        };
        Some(
            h_flex()
                .px_3()
                .gap_2()
                .items_center()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(gpui_kit::component::spinner::Spinner::new().xsmall())
                .child(div().flex_1().min_w_0().truncate().child(label))
                .into_any_element(),
        )
    }

    pub(super) fn render_queue(
        &self,
        queue: &[QueuedMessage],
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        // Nothing to steer into while the assistant waits on its repository.
        let waiting = self
            .active
            .as_ref()
            .is_some_and(|s| self.assistant_waiting(s, cx));
        queue
            .iter()
            .enumerate()
            .map(|(ix, text)| {
                v_flex()
                    .id(SharedString::from(format!("queued-{ix}")))
                    .gap_1()
                    .px_3()
                    .py_2()
                    .rounded(px(9.))
                    .bg(theme.muted)
                    .child(
                        h_flex()
                            .gap_2()
                            .items_start()
                            .child(
                                Icon::new(Lucide::Clock)
                                    .xsmall()
                                    .mt_0p5()
                                    .text_color(theme.muted_foreground),
                            )
                            .child(div().flex_1().min_w_0().text_sm().line_clamp(3).child(
                                match &text.presentation {
                                    Some(store::ChatPresentation::SessionMessage { from }) => {
                                        format!(
                                            "From {from}: {}",
                                            crate::local_server::message_body(&text.text)
                                        )
                                    }
                                    Some(store::ChatPresentation::WakeupCall) => format!(
                                        "Wake-up call: {}",
                                        crate::local_server::message_body(&text.text)
                                    ),
                                    Some(store::ChatPresentation::AutomationRun { name }) => {
                                        format!(
                                            "Scheduled run of {name}: {}",
                                            crate::local_server::message_body(&text.text)
                                        )
                                    }
                                    _ => text.text.clone(),
                                },
                            )),
                    )
                    .when(!text.attachments.is_empty(), |row| {
                        let names: Vec<_> = text.attachments.iter().map(|a| a.name()).collect();
                        row.child(
                            h_flex()
                                .gap_2()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(Icon::new(Lucide::Paperclip).xsmall())
                                .child(div().flex_1().min_w_0().truncate().child(names.join(", "))),
                        )
                    })
                    .child(
                        h_flex()
                            .gap_1()
                            .when(!waiting, |row| {
                                row.child(
                                    crate::design::compact_button(SharedString::from(format!(
                                        "steer-{ix}"
                                    )))
                                    .icon(Icon::new(Lucide::CornerDownRight))
                                    .label("Steer")
                                    .xsmall()
                                    .primary()
                                    .tooltip("Send now, into the running turn")
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.steer_queued(ix, window, cx)
                                    })),
                                )
                            })
                            .child(
                                crate::design::compact_button(SharedString::from(format!(
                                    "edit-{ix}"
                                )))
                                .icon(Icon::new(Lucide::Pencil))
                                .label("Edit")
                                .xsmall()
                                .ghost()
                                .on_click(cx.listener(
                                    move |this, _, window, cx| this.edit_queued(ix, window, cx),
                                )),
                            )
                            .child(
                                crate::design::compact_button(SharedString::from(format!(
                                    "unqueue-{ix}"
                                )))
                                .icon(Icon::new(Lucide::X))
                                .label("Cancel")
                                .xsmall()
                                .ghost()
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        if let Some(s) = &this.active {
                                            s.update(cx, |s, cx| s.unqueue(ix, cx));
                                        }
                                    },
                                )),
                            ),
                    )
                    .into_any_element()
            })
            .collect()
    }

    /// The composer's placeholder for the conversation in view: who it talks
    /// to, then [`COMPOSER_HINT`].
    fn placeholder_for_view(&self, cx: &App) -> String {
        let Some(session) = &self.active else {
            return COMPOSER_HINT.into();
        };
        let r = &session.read(cx).record;
        let lead = if r.ticket == Some(crate::session::TicketPhase::Planning) {
            "Answer or refine the plan".to_string()
        } else if let Some(name) = r
            .assistant_id
            .as_deref()
            .and_then(|id| self.assistants.read(cx).entry_for(id))
            .and_then(|e| e.snapshot.as_ref())
            .map(|s| s.config.name.clone())
        {
            format!("Message {name}")
        } else {
            format!("Ask {}", r.setup.harness.label())
        };
        format!("{lead}…  {COMPOSER_HINT}")
    }

    /// Keeps the composer's placeholder in step with the conversation in
    /// view; it changes only when that conversation does.
    pub(super) fn sync_composer_placeholder(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let placeholder = self.placeholder_for_view(cx);
        if self.composer_placeholder != placeholder {
            self.composer.update(cx, |c, cx| {
                c.set_placeholder(placeholder.clone(), window, cx)
            });
            self.composer_placeholder = placeholder;
        }
    }

    /// Puts the cursor in the composer of the conversation in view.
    pub(crate) fn focus_composer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.active.is_some() && self.settings.active_board.is_none() {
            self.composer.update(cx, |c, cx| c.focus(window, cx));
        }
    }

    /// The agent's task list above the composer: a progress line, expanding
    /// to every item. Shown while something is left to do or the agent works.
    pub(super) fn render_todos(
        &self,
        session: &Entity<Session>,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        use crate::todos::TodoStatus;

        let s = session.read(cx);
        let todos = s.todos.clone().filter(|t| !t.is_empty())?;
        let done = todos
            .iter()
            .filter(|t| t.status == TodoStatus::Completed)
            .count();
        if done == todos.len() && !s.is_busy() {
            return None;
        }
        let id = s.id().to_string();
        let expanded = self.todos_expanded.contains(&id);
        let current = todos
            .iter()
            .find(|t| t.status == TodoStatus::InProgress)
            .map(|t| t.active_form.clone())
            .or_else(|| {
                todos
                    .iter()
                    .find(|t| t.status == TodoStatus::Pending)
                    .map(|t| format!("Next: {}", t.content))
            })
            .unwrap_or_else(|| "All done".into());
        let accent = design::brand(cx).accent;

        let header = h_flex()
            .id("todos-toggle")
            .gap_2()
            .items_center()
            .cursor_pointer()
            .text_sm()
            .child(
                Icon::new(Lucide::ListChecks)
                    .xsmall()
                    .text_color(theme.muted_foreground),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .text_color(theme.muted_foreground)
                    .child(format!("{done} of {}", todos.len())),
            )
            .child(div().flex_1().min_w_0().truncate().child(current))
            .child(
                Icon::new(if expanded {
                    Lucide::ChevronDown
                } else {
                    Lucide::ChevronUp
                })
                .xsmall()
                .text_color(theme.muted_foreground),
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                if !this.todos_expanded.remove(&id) {
                    this.todos_expanded.insert(id.clone());
                }
                cx.notify();
            }));

        let list =
            expanded.then(|| {
                v_flex()
                    .id("todos-list")
                    .max_h(px(200.))
                    .overflow_y_scroll()
                    .gap_1()
                    .children(todos.iter().map(|todo| {
                        crate::canvas::todo_panel::todo_row(todo, false, theme, accent)
                    }))
            });

        Some(
            v_flex()
                .gap_2()
                .px_3()
                .py_2()
                .rounded(px(9.))
                .bg(theme.muted)
                .child(header)
                .children(list)
                .into_any_element(),
        )
    }

    /// The commands Wisp handles so its pickers stay in sync with them.
    pub(super) fn run_local_command(
        &mut self,
        name: &str,
        args: String,
        session: &Entity<Session>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match name {
            "plan" => {
                let harness = session.read(cx).record.setup.harness;
                let Some(plan) = harnesses::get(harness).plan_mode() else {
                    window.push_notification(format!("{} has no plan mode.", harness.label()), cx);
                    return;
                };
                self.apply_mode(plan, cx);
                session.update(cx, |s, cx| s.info("Enabled plan mode".into(), cx));
                if args.is_empty() {
                    self.composer
                        .update(cx, |c, cx| c.set_value("", window, cx));
                } else {
                    self.send_text(args, session, window, cx);
                }
            }
            "model" => {
                let (harness, provider) = {
                    let r = &session.read(cx).record;
                    (r.setup.harness, r.setup.provider.clone())
                };
                let models = self.hub.read(cx).models_for(harness);
                let choices = || {
                    let mut ids: Vec<&str> = models.iter().map(|m| m.model.id.as_str()).collect();
                    ids.dedup();
                    ids.join(", ")
                };
                if models.is_empty() {
                    window.push_notification(
                        format!(
                            "No connected provider has models {} can use. Connect one in Settings.",
                            harness.label()
                        ),
                        cx,
                    );
                    return;
                }
                if args.is_empty() {
                    window.push_notification(
                        format!("Usage: /model <name>. Available: {}", choices()),
                        cx,
                    );
                    return;
                }
                let Some(choice) = commands::resolve_model(&models, &provider, &args).cloned()
                else {
                    window.push_notification(
                        format!("No model matches \"{args}\". Available: {}", choices()),
                        cx,
                    );
                    return;
                };
                self.select_model(&choice, session, window, cx);
            }
            "restart" => {
                session.update(cx, |s, cx| s.restart_harness(cx));
                self.composer
                    .update(cx, |c, cx| c.set_value("", window, cx));
            }
            _ => {}
        }
    }

    /// Switches `session` to `choice`, noting it in the transcript.
    pub(super) fn select_model(
        &mut self,
        choice: &ModelChoice,
        session: &Entity<Session>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let label = format!(
            "Set model to {} ({})",
            choice.model.display_name(),
            choice.provider_name
        );
        self.apply_model(
            ModelKey {
                provider: choice.provider_id.clone().into(),
                model: choice.model.id.clone().into(),
            },
            cx,
        );
        session.update(cx, |s, cx| s.info(label, cx));
        self.composer
            .update(cx, |c, cx| c.set_value("", window, cx));
    }

    // MARK: Slash commands

    // MARK: Render
}

#[cfg(test)]
mod tests {
    use super::{Draft, InputContent, previous_conversation, swap_draft};
    use crate::store;
    use std::collections::HashMap;

    fn draft(text: &str) -> Draft {
        Draft {
            content: InputContent::new(text.to_string()),
            ..Default::default()
        }
    }

    fn text(d: &Draft) -> String {
        d.content.text().to_string()
    }

    #[test]
    fn switching_keeps_each_sessions_draft() {
        let mut drafts = HashMap::new();
        let b = swap_draft(&mut drafts, Some("a"), draft("for a"), Some("b"));
        assert!(b.is_empty());
        let a = swap_draft(&mut drafts, Some("b"), draft("for b"), Some("a"));
        assert_eq!(text(&a), "for a");
        assert!(!drafts.contains_key("a"));
        let b = swap_draft(&mut drafts, Some("a"), a, Some("b"));
        assert_eq!(text(&b), "for b");
    }

    #[test]
    fn empty_draft_clears_a_stale_one() {
        let mut drafts = HashMap::new();
        drafts.insert("a".to_string(), draft("old"));
        swap_draft(&mut drafts, Some("a"), draft("  \n"), Some("b"));
        assert!(drafts.is_empty());
    }

    #[test]
    fn attachments_alone_make_a_draft() {
        let mut drafts = HashMap::new();
        let mut d = draft("");
        d.attachments.push(store::SavedAttachment::File {
            path: "/tmp/x.txt".into(),
        });
        swap_draft(&mut drafts, Some("a"), d, None);
        assert_eq!(drafts["a"].attachments.len(), 1);
    }

    #[test]
    fn leaving_a_board_stores_nothing() {
        let mut drafts = HashMap::new();
        drafts.insert("a".to_string(), draft("kept"));
        let a = swap_draft(&mut drafts, None, Draft::default(), Some("a"));
        assert_eq!(text(&a), "kept");
        assert!(drafts.is_empty());
    }

    fn user(text: &str) -> store::ChatItem {
        store::ChatItem::User {
            text: text.into(),
            presentation: None,
            attachments: Vec::new(),
        }
    }

    fn assistant(text: &str) -> store::ChatItem {
        store::ChatItem::Assistant {
            text: text.into(),
            presentation: None,
        }
    }

    #[test]
    fn previous_conversation_lists_messages() {
        let items = [user("Hi"), assistant("Hello"), user("Bye")];
        assert_eq!(
            previous_conversation(&items, None),
            "User: Hi\n\nAssistant: Hello\n\nUser: Bye"
        );
        assert_eq!(
            previous_conversation(&items, Some(1000)),
            "User: Hi\n\nAssistant: Hello\n\nUser: Bye"
        );
    }

    #[test]
    fn capped_previous_conversation_keeps_the_newest_whole_messages() {
        let items = [user("first message"), assistant("second"), user("third")];
        // "Assistant: second" and "User: third", each with a separator.
        assert_eq!(
            previous_conversation(&items, Some(32)),
            "[Earlier messages omitted]\n\nAssistant: second\n\nUser: third"
        );
        assert_eq!(
            previous_conversation(&[user("abcdefgh")], Some(4)),
            "[Earlier messages omitted]\n\nefgh"
        );
    }
}
