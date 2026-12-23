use super::*;
use crate::design::px;

use crate::session::QueuedMessage;
use gpui_kit::component::input::{InputContent, Position};

/// An unsent message of a session not in view: what its composer held.
pub(super) struct Draft {
    pub(super) content: InputContent,
    pub(super) cursor: Position,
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
    pub(super) fn is_empty(&self) -> bool {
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

/// How much of the chat a harness switched to mid-conversation gets.
const HANDOFF_CHARS: usize = 40_000;

/// The chat's messages, and its tool calls as one-liners, as text, for a
/// harness conversation that can't resume the earlier one. With
/// `max_chars`, only the newest whole entries that fit (or the end of the
/// newest one, if it alone is longer).
fn previous_conversation<'a>(
    items: impl IntoIterator<Item = &'a store::ChatItem>,
    max_chars: Option<usize>,
) -> String {
    let entries: Vec<String> = items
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
            store::ChatItem::Tool {
                name,
                input,
                is_error,
                nested: false,
                edit: None,
                ..
            } => {
                let call = crate::text::excerpt(
                    &format!("{name} {}", crate::session::tool_summary(name, input)),
                    200,
                );
                let failed = if *is_error { " (failed)" } else { "" };
                Some(format!("Tool: {call}{failed}"))
            }
            _ => None,
        })
        .collect();
    let Some(max) = max_chars else {
        return entries.join("\n\n");
    };
    let mut kept: Vec<&str> = Vec::new();
    let mut len = 0;
    let mut cut = false;
    for entry in entries.iter().rev() {
        let size = entry.chars().count() + 2;
        if len + size > max {
            if kept.is_empty() {
                let skip = entry.chars().count().saturating_sub(max);
                let start = entry.char_indices().nth(skip).map_or(0, |(i, _)| i);
                kept.push(&entry[start..]);
            }
            cut = true;
            break;
        }
        len += size;
        kept.push(entry);
    }
    kept.reverse();
    let text = kept.join("\n\n");
    if cut {
        format!("[Earlier messages omitted]\n\n{text}")
    } else {
        text
    }
}

/// The chat so far, for a new harness conversation that continues it: a
/// ticket's whole chat, or the newest of a chat whose harness was switched.
/// `None` while the harness conversation resumes, and for a fresh start.
fn earlier_chat(r: &store::SessionRecord) -> Option<String> {
    if r.harness_session_id.is_some() {
        return None;
    }
    if r.ticket.is_some() && r.items.item_count() > 0 {
        Some(format!(
            "Previous conversation (historical context):\n{}",
            previous_conversation(&*r.items.peek(), None)
        ))
    } else if r.handoff_pending {
        Some(format!(
            "Previous conversation (historical context, held with another harness; continue it):\n{}",
            previous_conversation(&*r.items.peek(), Some(HANDOFF_CHARS))
        ))
    } else {
        None
    }
}

/// The instructions for `r`'s role: its ticket `phase` (which may be the
/// one it's entering) or an automation run. A code review has none: it runs
/// the harness's own review command. `ask_user` says the session is offered
/// Girard's question tool, in place of a harness's own.
fn instructions(
    r: &store::SessionRecord,
    phase: Option<crate::session::TicketPhase>,
    via_pr: bool,
    ask_user: bool,
) -> Option<&'static str> {
    use crate::session::TicketPhase;
    match phase {
        Some(TicketPhase::Planning) if ask_user => Some(crate::kanban::PLAN_INSTRUCTIONS_ASK_USER),
        Some(TicketPhase::Planning) => Some(crate::kanban::PLAN_INSTRUCTIONS),
        Some(TicketPhase::Implementing) if via_pr => Some(crate::kanban::PR_IMPLEMENT_INSTRUCTIONS),
        Some(TicketPhase::Merging) if via_pr => Some(crate::kanban::MERGE_PR_INSTRUCTIONS),
        Some(TicketPhase::Merging) => Some(crate::kanban::MERGE_INSTRUCTIONS),
        _ if r.automation_id().is_some() => Some(crate::automations::AUTOMATION_INSTRUCTIONS),
        _ => None,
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
        let outgoing = self.composer_draft(cx);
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

    /// What the composer holds now.
    pub(super) fn composer_draft(&self, cx: &App) -> Draft {
        let c = self.composer.read(cx);
        Draft {
            content: c.content(),
            cursor: c.cursor_position(),
            attachments: self.composer_attachments.clone(),
        }
    }

    /// Drops the draft of a session being removed. The saved one goes with
    /// the next save, which keeps only those of sessions there are.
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
        self.spawn_context_as(session, session.read(cx).record.ticket, cx)
    }

    /// [`Self::spawn_context`] for the ticket `phase` the session is
    /// entering, which picks its instructions.
    pub(super) fn spawn_context_as(
        &self,
        session: &Entity<Session>,
        phase: Option<crate::session::TicketPhase>,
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
        // skills, and isolating it in its sandbox's container.
        let mut container = None;
        let agent = match r.setup.agent.as_deref() {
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
                container = crate::agents::container_spec(
                    &preset,
                    &crate::sandboxes::current(cx),
                    r.setup.harness,
                    &r.id,
                    &r.cwd,
                )
                .transpose()?;
                Some(config)
            }
            None => None,
        };
        // The global skills the session may use: the agent preset's (`None`
        // allows them all).
        let allowed_skills = agent.as_ref().and_then(|a| a.skills.clone());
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
        // The servers the agent preset leaves out (`None` allows them all).
        let excluded: Vec<String> = match agent.as_ref().and_then(|a| a.mcp_servers.as_ref()) {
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
        // What agents are told about those servers, such as which to prefer.
        let mcp_notes = self.mcp.read(cx).instructions_block(&excluded);
        let agent_tools = agent.as_ref().and_then(|a| a.girard_tools.as_ref());
        let has_project = r.project_id.is_some();
        // A harness without a question tool of its own gets Girard's.
        let ask_user = !r.setup.harness.spec().asks_questions;
        let home_brief = r.automation_id().is_some()
            && r.automation_id() == self.settings.home.automation_id.as_deref();
        // Every session but a reviewer gets Girard's tools; one without a
        // project only those that don't need one. A reviewer only reads the
        // ticket's worktree, so it gets none.
        let offers_girard = r.review_of().is_none()
            && self.peers.is_some()
            && crate::girard_tools::any_enabled_for(
                agent_tools,
                has_project,
                ask_user,
                home_brief,
                cx,
            );
        // A Claude Code that reads skills over MCP gets them from Girard's
        // server instead of in its context; one in a container keeps the
        // skills mounted there.
        let mcp_skills = (offers_girard
            && r.setup.harness == agent_core::HarnessKind::ClaudeCode
            && ctx.container.is_none()
            && crate::harnesses::claude_reads_mcp_skills())
        .then(|| crate::skills::names_for(cx, allowed_skills.as_ref()));
        if let Some(peers) = &self.peers {
            peers.set_session_tools(
                &r.id,
                agent_tools.cloned(),
                has_project,
                ask_user,
                home_brief,
                mcp_skills.clone(),
            );
        }
        let mut offers_ask_user = false;
        if offers_girard && let Some(peers) = &self.peers {
            ctx.mcp_servers.push(peers.mcp_server(&r.id));
            // Agents' lists always let it through (`agent_allows`); settings
            // may still turn it off.
            offers_ask_user = ask_user
                && crate::girard_tools::enabled(crate::local_server::QUESTIONS_GROUP, cx)
                && crate::girard_tools::enabled("ask_user", cx);
        }
        // Chrome DevTools in the canvas browser of the session's project.
        if r.review_of().is_none()
            && has_project
            && crate::girard_tools::enabled(crate::local_server::BROWSER_GROUP, cx)
            && crate::local_server::agent_allows(agent_tools, crate::local_server::BROWSER_GROUP)
            && let Some(peers) = &self.peers
            && let Some(npx) = crate::canvas::browser::npx()
        {
            ctx.mcp_servers.push(peers.browser_mcp_server(&r.id, &npx));
        }
        // A ticket that merges through a pull request keeps it up to date.
        let via_pr = phase.is_some()
            && self
                .workflow
                .ticket_of_session(&r.id)
                .zip(r.project_id.as_deref().and_then(|p| self.project(p)))
                .is_some_and(|(t, p)| crate::kanban::via_pull_request(p, t));
        ctx.agent_context = instructions(r, phase, via_pr, offers_ask_user).map(str::to_string);
        ctx.agent_context = crate::skills::with_context(ctx.agent_context, &mcp_notes);
        // The port its worktree scripts get, for the dev servers it starts.
        if r.review_of().is_none()
            && let Some(ticket) = self.workflow.ticket_of_session(&r.id)
        {
            let port = crate::kanban::hooks::port(&ticket.id);
            ctx.env.push(("GIRARD_PORT".into(), port.to_string()));
        }
        // A container mounts the skills its agent may use, each its own
        // folder, as they were when it started.
        let readable: Option<Vec<String>> = ctx.container.as_ref().map(|spec| {
            let mounted = crate::hub::try_get::<crate::containers::sessions::ContainerHub>(cx)
                .and_then(|hub| hub.read(cx).mounted_skills(spec).map(<[String]>::to_vec));
            mounted
                .unwrap_or_else(|| spec.skills.clone())
                .into_iter()
                .filter(|name| allowed_skills.as_ref().is_none_or(|a| a.contains(name)))
                .collect()
        });
        let skills = if mcp_skills.is_some() {
            String::new()
        } else {
            crate::skills::context_for(cx, allowed_skills.as_ref(), readable.as_deref())
        };
        // One reading its skills over MCP may still get their paths in
        // Girard's server instructions, if its harness falls back to the
        // handshake.
        if !skills.is_empty() || mcp_skills.as_ref().is_some_and(|s| !s.is_empty()) {
            ctx.read_dirs = match &readable {
                Some(names) => names.iter().map(|n| crate::skills::dir().join(n)).collect(),
                None => vec![crate::skills::dir()],
            };
        }
        ctx.agent_context = crate::skills::with_context(ctx.agent_context, &skills);
        if let Some(history) = earlier_chat(r) {
            ctx.agent_context = Some(format!(
                "{}\n{history}",
                ctx.agent_context.unwrap_or_default()
            ));
        }
        Ok(ctx)
    }

    pub(super) fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(session) = self.active.clone() else {
            return;
        };
        let text = self.composer.read(cx).value().trim().to_string();
        // A side question needs nothing of the session but its transcript,
        // so it works in a session that can't take messages too.
        if let Some(("btw", args)) = commands::parse(&text) {
            let args = args.to_string();
            self.run_local_command("btw", args, &session, window, cx);
            return;
        }
        if session.read(cx).read_only() {
            return;
        }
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
        let ctx = match self.spawn_context(session, cx) {
            Ok(ctx) => ctx,
            Err(err) => {
                window.push_notification(err, cx);
                return;
            }
        };
        self.composer
            .update(cx, |c, cx| c.set_value("", window, cx));
        let message = QueuedMessage {
            text,
            presentation: None,
            attachments: std::mem::take(&mut self.composer_attachments),
        };
        session.update(cx, |s, cx| {
            s.as_yours(cx, |s, cx| s.send(message, &ctx, cx))
        });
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
        session.update(cx, |s, cx| s.send(text, &ctx, cx));
        Ok(())
    }

    /// Sends queued message `ix` now, steering the turn in progress.
    pub(super) fn steer_queued(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(session) = self.active.clone() else {
            return;
        };
        match self.spawn_context(&session, cx) {
            Ok(ctx) => session.update(cx, |s, cx| s.as_yours(cx, |s, cx| s.steer(ix, &ctx, cx))),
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

    pub(super) fn render_queue(
        &self,
        session: &Entity<Session>,
        queue: &[QueuedMessage],
        paused: bool,
        theme: &Theme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        // When each card was queued. Cards are matched to the last draw's by
        // what they say, so removing one anywhere, or one going while another
        // comes, keeps each card's own time; the first draw of a
        // conversation's queue arrives as it is.
        let arrivals = window.use_keyed_state(
            SharedString::from(format!("queue-arrivals-{}", session.read(cx).id())),
            cx,
            |_, _| {
                queue
                    .iter()
                    .map(|message| (message.clone(), None))
                    .collect()
            },
        );
        let born = arrivals.update(cx, |drawn: &mut Vec<_>, cx| {
            let now = crate::motion::now(cx);
            *drawn = queue_arrivals(drawn, queue, now);
            drawn.iter().map(|(_, born)| *born).collect::<Vec<_>>()
        });
        queue
            .iter()
            .enumerate()
            .map(|(ix, text)| {
                let t = born[ix].map_or(1., |born| crate::motion::arrival(born, window, cx));
                crate::motion::arrive(v_flex(), t)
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
                                    Some(
                                        store::ChatPresentation::SessionMessage { from }
                                        | store::ChatPresentation::RemoteDevice { device: from },
                                    ) => {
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
                            // A paused queue goes on from the card above it.
                            .when(!paused, |row| {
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
    /// to. What the keys do is in the caption under it.
    fn placeholder_for_view(&self, cx: &App) -> String {
        let Some(session) = &self.active else {
            return COMPOSER_PLACEHOLDER.into();
        };
        let r = &session.read(cx).record;
        if r.ticket == Some(crate::session::TicketPhase::Planning) {
            "Answer or refine the plan…".to_string()
        } else {
            format!("Ask {}…", r.setup.harness.label())
        }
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
        if self.active.is_some() && self.settings.ui.active_board.is_none() {
            self.composer.update(cx, |c, cx| c.focus(window, cx));
        }
    }

    /// The agent's task list above the composer: a progress line, expanding
    /// to every item. Shown while something is left to do or the agent works.
    pub(super) fn render_todos(
        &self,
        session: &Entity<Session>,
        theme: &Theme,
        window: &mut Window,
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
        let key = SharedString::from(format!("todos-{id}"));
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
                Icon::new(Lucide::ChevronUp)
                    .xsmall()
                    .text_color(theme.muted_foreground)
                    .rotate(percentage(
                        0.5 * crate::motion::turn(key.clone(), expanded, window, cx),
                    )),
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                if !this.todos_expanded.remove(&id) {
                    this.todos_expanded.insert(id.clone());
                }
                cx.notify();
            }));

        let list = crate::motion::reveal(
            (ElementId::from(key), "list"),
            expanded,
            window,
            cx,
            |_, _| {
                v_flex()
                    .id("todos-list")
                    .max_h(px(200.))
                    .overflow_y_scroll()
                    .gap_1()
                    .children(todos.iter().map(|todo| {
                        crate::canvas::todo_panel::todo_row(todo, false, theme, accent)
                    }))
                    .into_any_element()
            },
        );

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

    /// The commands Girard handles so its pickers stay in sync with them.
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
            "btw" => {
                // A side chat takes text only: keep the draft whole rather
                // than drop what's attached.
                if !self.composer_attachments.is_empty() {
                    window.push_notification(
                        "Side chats can't take attachments. Remove them to ask with /btw.",
                        cx,
                    );
                    return;
                }
                self.composer
                    .update(cx, |c, cx| c.set_value("", window, cx));
                self.open_side_chat(Some(session.clone()), args, window, cx);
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

/// Each card of `queue` with when it arrived: the time of the first card
/// left in `drawn` (the last draw's, in order) that says the same, or `now`
/// for a new one.
fn queue_arrivals(
    drawn: &[(QueuedMessage, Option<std::time::Instant>)],
    queue: &[QueuedMessage],
    now: std::time::Instant,
) -> Vec<(QueuedMessage, Option<std::time::Instant>)> {
    let mut next = 0;
    queue
        .iter()
        .map(|message| {
            let born = match drawn[next..].iter().position(|(m, _)| m == message) {
                Some(at) => {
                    next += at + 1;
                    drawn[next - 1].1
                }
                None => Some(now),
            };
            (message.clone(), born)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{
        Draft, InputContent, earlier_chat, instructions, previous_conversation, swap_draft,
    };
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
            at: None,
        }
    }

    fn assistant(text: &str) -> store::ChatItem {
        store::ChatItem::Assistant {
            text: text.into(),
            presentation: None,
        }
    }

    fn tool(name: &str, input: serde_json::Value, is_error: bool, nested: bool) -> store::ChatItem {
        store::ChatItem::Tool {
            id: "t".into(),
            name: name.into(),
            input,
            result: Some("lots of output".into()),
            images: Vec::new(),
            is_error,
            nested,
            edit: None,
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

    #[test]
    fn only_switched_or_ticket_chats_carry_over() {
        let project = store::ProjectRecord::new("p".into(), "/p".into());
        let mut r = store::SessionRecord::new(&project, store::AgentSetup::default());
        r.items = crate::transcript::Transcript::from(vec![user("Hi"), assistant("Hello")]);
        // A fresh conversation on purpose, as automation runs start.
        assert_eq!(earlier_chat(&r), None);
        r.handoff_pending = true;
        assert_eq!(
            earlier_chat(&r).as_deref(),
            Some(
                "Previous conversation (historical context, held with another harness; continue it):\nUser: Hi\n\nAssistant: Hello"
            )
        );
        // Once the new harness's conversation started, it resumes.
        r.harness_session_id = Some("new".into());
        assert_eq!(earlier_chat(&r), None);
    }

    #[test]
    fn instructions_follow_the_phase_being_entered() {
        use crate::session::TicketPhase;
        let project = store::ProjectRecord::new("p".into(), "/p".into());
        let mut r = store::SessionRecord::new(&project, store::AgentSetup::default());
        // Moving to In Progress: the record is still planning.
        r.ticket = Some(TicketPhase::Planning);
        assert_eq!(
            instructions(&r, Some(TicketPhase::Implementing), true, false),
            Some(crate::kanban::PR_IMPLEMENT_INSTRUCTIONS)
        );
        assert_eq!(
            instructions(&r, Some(TicketPhase::Implementing), false, false),
            None
        );
        assert_eq!(
            instructions(&r, r.ticket, false, false),
            Some(crate::kanban::PLAN_INSTRUCTIONS)
        ); // A harness without a question tool of its own hears of `ask_user`.
        assert_eq!(
            instructions(&r, r.ticket, false, true),
            Some(crate::kanban::PLAN_INSTRUCTIONS_ASK_USER)
        );
    }

    #[test]
    fn previous_conversation_sums_up_top_level_tool_calls() {
        let items = [
            user("Build it"),
            tool(
                "Bash",
                serde_json::json!({"command": "cargo build"}),
                false,
                false,
            ),
            tool("Read", serde_json::json!({"file_path": "/x"}), false, true),
            tool(
                "Edit",
                serde_json::json!({"file_path": "src/a.rs"}),
                true,
                false,
            ),
            assistant("Done"),
        ];
        assert_eq!(
            previous_conversation(&items, None),
            "User: Build it\n\nTool: Bash cargo build\n\nTool: Edit src/a.rs (failed)\n\nAssistant: Done"
        );
    }

    #[test]
    fn queued_cards_keep_their_own_arrival() {
        use crate::session::QueuedMessage;
        use std::time::{Duration, Instant};
        let then = Instant::now();
        let now = then + Duration::from_secs(1);
        let msg = |text: &str| QueuedMessage::from(text);
        let drawn = vec![(msg("A"), None), (msg("B"), Some(then))];
        // C comes while B is steered away: A and C keep theirs, C is new.
        let next = super::queue_arrivals(&drawn, &[msg("A"), msg("C")], now);
        assert_eq!(next, [(msg("A"), None), (msg("C"), Some(now))]);
        // The front goes as another comes, leaving the length as it was.
        let next = super::queue_arrivals(&drawn, &[msg("B"), msg("D")], now);
        assert_eq!(next, [(msg("B"), Some(then)), (msg("D"), Some(now))]);
    }
}
