//! Answers paired devices (docs/remote-control.md, "Inside a session"):
//! the v1 calls of `remote_protocol::rpc`, the transcripts they subscribe
//! to, and the changes every connected device hears about.
//!
//! Requests reach the workspace the way agent tools do (`peers.rs`): over
//! a channel drained here. Every call is answered at once. The host already
//! refused what a device's role doesn't allow.
//!
//! Remote access can never change settings, add or edit MCP servers or
//! secrets, turn on computer use, sign in to providers, or pair or revoke
//! devices. [`Workspace::remote_call`] is the only way in, and it has no
//! call for any of that: keep it so.

use std::collections::{BTreeSet, HashMap};
use std::time::Duration;

use chrono::Utc;
use futures::StreamExt as _;
use remote_protocol::rpc::{self, Answer, Call, ErrorCode, ItemUpsert, Reply};

use super::kanban_ui::MoveOrigin;
use super::*;
use crate::{
    kanban::{self, Stage},
    local_server::Sender,
    remote::{self, RemoteDevice, RemoteInbound, RemoteRequest, RemoteResult, mapping},
    store::{ChatItem, Decision, RemoteMark},
};

/// A snapshot without `limit` has this many items, the latest.
const PAGE: u32 = 200;
const MAX_PAGE: u32 = 500;
/// The longest message a device may send.
const MAX_TEXT: usize = 100_000;
/// Changes are sent at most this often.
const EVENTS_EVERY: Duration = Duration::from_millis(250);

fn refuse(code: ErrorCode, message: impl Into<String>) -> RemoteResult {
    Err((code, message.into()))
}

/// What the workspace keeps for remote devices.
#[derive(Default)]
pub(super) struct RemoteState {
    /// Each device session's subscriptions, by channel and session id.
    subs: HashMap<(u32, String), RemoteSub>,
    /// The pending send of changes.
    flush: Option<Task<()>>,
    /// What connected devices were last told.
    sent: Sent,
}

struct RemoteSub {
    device: RemoteDevice,
    _observe: Subscription,
    /// The transcript's revision and length when last sent.
    rev: u64,
    len: usize,
    /// Rows sent while they could still change: pending cards and tools
    /// without a result.
    open: BTreeSet<usize>,
}

#[derive(Default)]
struct Sent {
    sessions: HashMap<String, rpc::SessionSummary>,
    tickets: HashMap<String, rpc::TicketSummary>,
    projects: Vec<rpc::ProjectSummary>,
    attention: Vec<rpc::Attention>,
}

/// Whether a row may still change once sent.
fn open(item: &ChatItem) -> bool {
    match item {
        ChatItem::Tool { result, .. } => result.is_none(),
        item => mapping::card_decision(item) == Some(Decision::Pending),
    }
}

impl Workspace {
    /// Starts the loop handing remote requests to the workspace.
    pub(super) fn start_remote(cx: &mut Context<Self>) -> Subscription {
        let (tx, mut rx) = futures::channel::mpsc::unbounded::<RemoteInbound>();
        remote::hub(cx).update(cx, |hub, _| hub.set_bridge(tx));
        cx.spawn(async move |this, cx| {
            while let Some(inbound) = rx.next().await {
                let RemoteRequest {
                    device,
                    call,
                    reply,
                } = match inbound {
                    RemoteInbound::Request(request) => request,
                    RemoteInbound::Closed { channel } => {
                        this.update(cx, |this, cx| this.remote_closed(channel, cx))
                            .ok();
                        continue;
                    }
                };
                let result = this
                    .update(cx, |this, cx| this.remote_call(device, call, cx))
                    .unwrap_or_else(|_| refuse(ErrorCode::Unavailable, "Girard is closing."));
                reply.send(result).ok();
            }
        })
        .detach();
        // Whatever changes the workspace may change what devices see.
        cx.observe_self(|this, cx| this.remote_changed(cx))
    }

    /// Answers `device`'s `call`. The only way a remote device acts.
    fn remote_call(
        &mut self,
        device: RemoteDevice,
        call: Call,
        cx: &mut Context<Self>,
    ) -> RemoteResult {
        match call {
            Call::Ping => Ok(Reply::Pong),
            Call::ProjectsList => Ok(Reply::Projects {
                projects: self.remote_projects(),
            }),
            Call::SessionsList { project_id } => Ok(Reply::Sessions {
                sessions: self
                    .remote_sessions(cx)
                    .into_iter()
                    .filter(|s| project_id.is_none() || s.project_id == project_id)
                    .collect(),
            }),
            Call::AttentionList => Ok(Reply::Attention {
                items: self.remote_attention(cx),
            }),
            Call::SessionSubscribe {
                session_id,
                from_ix,
                limit,
            } => self.remote_subscribe(device, &session_id, from_ix, limit, cx),
            Call::SessionUnsubscribe { session_id } => {
                if self
                    .remote
                    .subs
                    .remove(&(device.channel, session_id))
                    .is_some()
                {
                    cx.notify();
                }
                Ok(Reply::Done)
            }
            Call::SessionSend { session_id, text } => {
                self.remote_send(&device, &session_id, &text, cx)
            }
            Call::SessionStop { session_id } => self.remote_stop(&device, &session_id, cx),
            Call::CardRespond {
                session_id,
                request_id,
                answer,
            } => self.remote_respond(&device, &session_id, &request_id, answer, cx),
            Call::TicketsList { project_id, stages } => {
                if self.project(&project_id).is_none() {
                    refuse(ErrorCode::NotFound, "There's no such project.")
                } else {
                    let stages: Vec<Stage> = stages
                        .unwrap_or_default()
                        .into_iter()
                        .filter_map(mapping::girard_stage)
                        .collect();
                    Ok(Reply::Tickets {
                        tickets: self.remote_tickets(&project_id, &stages, cx),
                    })
                }
            }
            Call::TicketMove { ticket_id, stage } => {
                self.remote_move(&device, &ticket_id, stage, cx)
            }
            // The hub keeps push tokens with the devices.
            Call::DeviceSetPush { .. } => refuse(ErrorCode::Internal, "Handled by the host."),
        }
    }

    // MARK: Reading

    fn remote_projects(&self) -> Vec<rpc::ProjectSummary> {
        self.sorted_projects()
            .into_iter()
            .map(mapping::project)
            .collect()
    }

    /// The ticket session `session` works on, if any.
    fn remote_ticket_of(&self, session: &str) -> Option<&str> {
        self.workflow
            .tickets
            .iter()
            .find(|t| t.session_id == session && !t.deletion_pending)
            .map(|t| t.id.as_str())
    }

    /// The sessions the sidebar lists, newest first.
    fn remote_sessions(&self, cx: &App) -> Vec<rpc::SessionSummary> {
        let mut sessions: Vec<rpc::SessionSummary> = self
            .sessions
            .iter()
            .map(|s| s.read(cx))
            .filter(|s| !s.record.skills_sync)
            .map(|s| mapping::session_summary(s, self.remote_ticket_of(s.id())))
            .collect();
        sessions.sort_by_key(|s| std::cmp::Reverse(s.updated_at));
        sessions
    }

    /// Everything waiting for the user, newest first.
    fn remote_attention(&self, cx: &App) -> Vec<rpc::Attention> {
        let mut items: Vec<rpc::Attention> = self
            .sessions
            .iter()
            .map(|s| s.read(cx))
            .filter(|s| !s.record.skills_sync && !s.read_only())
            .filter_map(mapping::attention)
            .collect();
        items.sort_by_key(|a| std::cmp::Reverse(a.since));
        items
    }

    fn remote_ticket(&self, ticket: &kanban::Ticket, cx: &App) -> rpc::TicketSummary {
        let can_move_to = mapping::STAGES
            .into_iter()
            .filter(|&to| {
                ticket.stage.can_move_to(to)
                    && !ticket.remote
                    && !self.workflow.ticket_operations.contains(&ticket.id)
                    && self.ticket_move_block(ticket, to, cx).is_none()
            })
            .collect();
        let waiting = self
            .ticket_session(ticket, cx)
            .is_some_and(|s| s.read(cx).status() == Status::NeedsInput);
        mapping::ticket(ticket, waiting, can_move_to)
    }

    /// The project's tickets in `stages` (all when empty), in board order.
    fn remote_tickets(
        &self,
        project_id: &str,
        stages: &[Stage],
        cx: &App,
    ) -> Vec<rpc::TicketSummary> {
        let mut order = self
            .workflow
            .board_orders
            .get(project_id)
            .cloned()
            .unwrap_or_default();
        order.reconcile(project_id, &self.workflow.tickets);
        Stage::ALL
            .into_iter()
            .filter(|stage| stages.is_empty() || stages.contains(stage))
            .flat_map(|stage| order.column(stage).to_vec())
            .filter_map(|id| {
                let ticket = self
                    .workflow
                    .tickets
                    .iter()
                    .find(|t| t.id == id && !t.deletion_pending)?;
                Some(self.remote_ticket(ticket, cx))
            })
            .collect()
    }

    // MARK: Transcripts

    fn remote_subscribe(
        &mut self,
        device: RemoteDevice,
        session_id: &str,
        from_ix: Option<u32>,
        limit: Option<u32>,
        cx: &mut Context<Self>,
    ) -> RemoteResult {
        let Some(session) = self.session_by_id(session_id, cx) else {
            return refuse(ErrorCode::NotFound, "There's no such session.");
        };
        session.update(cx, |s, cx| s.ensure_transcript(cx));
        let ticket = self.remote_ticket_of(session_id).map(str::to_string);
        let s = session.read(cx);
        let items = &s.record.items;
        let total = items.len();
        let limit = limit.unwrap_or(PAGE).clamp(1, MAX_PAGE) as usize;
        let first = match from_ix {
            Some(ix) => (ix as usize).min(total),
            None => total.saturating_sub(limit),
        };
        let last = (first + limit).min(total);
        let busy = s.is_busy();
        let snapshot = rpc::Snapshot {
            session: mapping::session_summary(s, ticket.as_deref()),
            first_ix: first as u32,
            total: total as u32,
            items: (first..last)
                .filter_map(|ix| {
                    let item = items.get(ix)?;
                    Some(mapping::item(item, busy && ix + 1 == total))
                })
                .collect(),
        };
        let open = items
            .iter()
            .enumerate()
            .filter(|(_, item)| open(item))
            .map(|(ix, _)| ix)
            .collect();
        let rev = items.rev();
        let channel = device.channel;
        let id = session_id.to_string();
        let observe = cx.observe(&session, {
            let id = id.clone();
            move |this, session, cx| this.remote_session_changed(channel, &id, &session, cx)
        });
        self.remote.subs.insert(
            (channel, id),
            RemoteSub {
                device,
                _observe: observe,
                rev,
                len: total,
                open,
            },
        );
        cx.notify();
        Ok(Reply::Snapshot(snapshot))
    }

    /// Sends a subscribed transcript's new and changed rows. The row still
    /// streaming is sent again as it grows.
    fn remote_session_changed(
        &mut self,
        channel: u32,
        id: &str,
        session: &Entity<Session>,
        cx: &mut Context<Self>,
    ) {
        let Some(sub) = self.remote.subs.get_mut(&(channel, id.to_string())) else {
            return;
        };
        let s = session.read(cx);
        let items = &s.record.items;
        if !items.is_loaded() || items.rev() == sub.rev {
            return;
        }
        let len = items.len();
        // A shorter transcript was read back or rewound: send its latest page.
        let start = if len < sub.len {
            len.saturating_sub(PAGE as usize)
        } else {
            sub.len.saturating_sub(1)
        };
        let mut rows: BTreeSet<usize> = (start..len).collect();
        rows.extend(sub.open.iter().copied().filter(|&ix| ix < len));
        let busy = s.is_busy();
        let mut upserts = Vec::new();
        let mut still_open = BTreeSet::new();
        for ix in rows {
            let Some(item) = items.get(ix) else {
                continue;
            };
            let was_open = sub.open.contains(&ix);
            if open(item) {
                still_open.insert(ix);
            }
            // Rows open before that are still the same need not go again.
            if ix < start && was_open && open(item) {
                continue;
            }
            upserts.push(ItemUpsert {
                ix: ix as u32,
                item: mapping::item(item, busy && ix + 1 == len),
            });
        }
        sub.rev = items.rev();
        sub.len = len;
        sub.open = still_open;
        if upserts.is_empty() {
            return;
        }
        remote::hub(cx).read(cx).send_event(
            channel,
            rpc::Event::Items {
                session_id: id.to_string(),
                upserts,
            },
        );
    }

    /// A device's session ended: so do its subscriptions.
    fn remote_closed(&mut self, channel: u32, cx: &mut Context<Self>) {
        let before = self.remote.subs.len();
        self.remote.subs.retain(|(c, _), _| *c != channel);
        if self.remote.subs.len() != before {
            cx.notify();
        }
    }

    /// The devices watching `session`, for the conversation's header.
    pub(super) fn remote_watchers(&self, session: &str) -> Vec<&str> {
        let mut names: Vec<&str> = self
            .remote
            .subs
            .iter()
            .filter(|((_, id), _)| id == session)
            .map(|(_, sub)| sub.device.name.as_str())
            .collect();
        names.sort();
        names.dedup();
        names
    }

    // MARK: Acting

    /// Records what `device` did, for Settings › Remote access › Activity.
    fn remote_log(
        &self,
        device: &RemoteDevice,
        what: &str,
        detail: &str,
        session: Option<&str>,
        ticket: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        remote::hub(cx).update(cx, |hub, _| {
            hub.log_action(
                device,
                what,
                detail,
                session.map(str::to_string),
                ticket.map(str::to_string),
            )
        });
    }

    /// A session a device may act on, and its title.
    fn remote_target(
        &self,
        session_id: &str,
        cx: &App,
    ) -> Result<(Entity<Session>, String), (ErrorCode, String)> {
        let Some(session) = self.session_by_id(session_id, cx) else {
            return Err((ErrorCode::NotFound, "There's no such session.".into()));
        };
        if session.read(cx).read_only() {
            return Err((ErrorCode::Invalid, "This conversation is read-only.".into()));
        }
        let title = session.read(cx).record.title.clone();
        Ok((session, title))
    }

    fn remote_send(
        &mut self,
        device: &RemoteDevice,
        session_id: &str,
        text: &str,
        cx: &mut Context<Self>,
    ) -> RemoteResult {
        let (session, title) = self.remote_target(session_id, cx)?;
        let text = text.trim();
        if text.is_empty() {
            return refuse(ErrorCode::Invalid, "The message is empty.");
        }
        if text.len() > MAX_TEXT {
            return refuse(ErrorCode::Invalid, "The message is too long.");
        }
        self.deliver_peer_message(
            &session,
            Sender::Remote {
                device: &device.name,
            },
            text,
            cx,
        )
        .map_err(|error| (ErrorCode::Unavailable, error))?;
        self.remote_log(device, "Sent a message", &title, Some(session_id), None, cx);
        Ok(Reply::Done)
    }

    fn remote_stop(
        &mut self,
        device: &RemoteDevice,
        session_id: &str,
        cx: &mut Context<Self>,
    ) -> RemoteResult {
        let (session, title) = self.remote_target(session_id, cx)?;
        session.update(cx, |s, cx| s.request_stop(cx));
        self.remote_log(device, "Stopped", &title, Some(session_id), None, cx);
        Ok(Reply::Done)
    }

    /// Answers a card, found by its request id.
    fn remote_respond(
        &mut self,
        device: &RemoteDevice,
        session_id: &str,
        request_id: &str,
        answer: Answer,
        cx: &mut Context<Self>,
    ) -> RemoteResult {
        let (session, title) = self.remote_target(session_id, cx)?;
        session.update(cx, |s, cx| s.ensure_transcript(cx));
        let s = session.read(cx);
        let Some(ix) = s.record.items.find_request(request_id) else {
            return refuse(ErrorCode::NotFound, "There's no such card.");
        };
        let Some(item) = s.record.items.get(ix) else {
            return refuse(ErrorCode::NotFound, "There's no such card.");
        };
        if matches!(
            item,
            ChatItem::McpRequest { .. } | ChatItem::ComputerAccess { .. }
        ) {
            return refuse(ErrorCode::Forbidden, "Answer this on the desktop.");
        }
        if mapping::card_decision(item) != Some(Decision::Pending) {
            return refuse(ErrorCode::Conflict, "This card was already answered.");
        }
        let what = match (item, &answer) {
            (ChatItem::Permission { tool_name, .. }, Answer::Permission { choice, .. }) => {
                let choice = match choice {
                    rpc::PermissionChoice::Allow => crate::session::PermissionChoice::Allow,
                    rpc::PermissionChoice::AllowAlways => {
                        crate::session::PermissionChoice::AllowAlways
                    }
                    rpc::PermissionChoice::Deny => crate::session::PermissionChoice::Deny,
                };
                let what = match choice {
                    crate::session::PermissionChoice::Deny => format!("Denied {tool_name}"),
                    crate::session::PermissionChoice::Allow => format!("Allowed {tool_name}"),
                    _ => format!("Always allowed {tool_name}"),
                };
                session.update(cx, |s, cx| s.respond_permission(ix, choice, cx));
                what
            }
            (ChatItem::Question { input, .. }, Answer::Questions { answers }) => {
                if answers.len() != mapping::question_count(input) {
                    return refuse(ErrorCode::Invalid, "Answer every question.");
                }
                let answers = answers.clone();
                session.update(cx, |s, cx| s.submit_answers(ix, answers, cx));
                "Answered a question".into()
            }
            (
                ChatItem::Plan { .. },
                Answer::Plan {
                    approve,
                    mode,
                    feedback,
                },
            ) => {
                if *approve {
                    if s.record.ticket == Some(crate::session::TicketPhase::Planning) {
                        return refuse(
                            ErrorCode::Conflict,
                            "Move the ticket to In Progress to start implementing.",
                        );
                    }
                    let harness = s.record.setup.harness;
                    let plan_mode = harnesses::get(harness).plan_mode();
                    let modes: Vec<String> = harnesses::modes_for(harness, &s.unsupported_modes)
                        .into_iter()
                        .rev()
                        .map(|m| m.id)
                        .filter(|id| Some(id) != plan_mode.as_ref())
                        .collect();
                    let mode = match mode {
                        Some(mode) if modes.contains(mode) => mode.clone(),
                        Some(_) => return refuse(ErrorCode::Invalid, "There's no such mode."),
                        // The most autonomous, as the card's first button.
                        None => match modes.first() {
                            Some(mode) => mode.clone(),
                            None => {
                                return refuse(
                                    ErrorCode::Unavailable,
                                    "There's no mode to continue in.",
                                );
                            }
                        },
                    };
                    session.update(cx, |s, cx| s.respond_plan(ix, Some(mode), cx));
                    "Approved the plan".into()
                } else {
                    session.update(cx, |s, cx| s.respond_plan(ix, None, cx));
                    if let Some(feedback) =
                        feedback.as_deref().map(str::trim).filter(|f| !f.is_empty())
                    {
                        self.deliver_peer_message(
                            &session,
                            Sender::Remote {
                                device: &device.name,
                            },
                            feedback,
                            cx,
                        )
                        .map_err(|error| (ErrorCode::Unavailable, error))?;
                    }
                    "Kept planning".into()
                }
            }
            (ChatItem::Elicitation { request, .. }, Answer::Elicitation { action, content }) => {
                let server = request.server.clone();
                let (action, what) = match action {
                    rpc::ElicitationAction::Accept => (
                        agent_core::ElicitationAction::Accept,
                        format!("Answered {server}"),
                    ),
                    rpc::ElicitationAction::Decline => (
                        agent_core::ElicitationAction::Decline,
                        format!("Declined {server}"),
                    ),
                    rpc::ElicitationAction::Cancel => (
                        agent_core::ElicitationAction::Cancel,
                        format!("Cancelled {server}"),
                    ),
                };
                let content = content.clone();
                session.update(cx, |s, cx| s.respond_elicitation(ix, action, content, cx));
                what
            }
            _ => return refuse(ErrorCode::Invalid, "That answer doesn't fit this card."),
        };
        let answered = session
            .read(cx)
            .record
            .items
            .get(ix)
            .and_then(mapping::card_decision)
            .is_some_and(|d| d != Decision::Pending);
        if !answered {
            return refuse(ErrorCode::Conflict, "Girard couldn't take this answer now.");
        }
        let mark = RemoteMark {
            device: device.name.clone(),
            at: Utc::now(),
        };
        session.update(cx, |s, cx| {
            s.record.remote_marks.insert(request_id.to_string(), mark);
            s.save();
            cx.notify();
        });
        self.remote_log(device, &what, &title, Some(session_id), None, cx);
        Ok(Reply::Done)
    }

    fn remote_move(
        &mut self,
        device: &RemoteDevice,
        ticket_id: &str,
        stage: rpc::Stage,
        cx: &mut Context<Self>,
    ) -> RemoteResult {
        let Some(destination) = mapping::girard_stage(stage) else {
            return refuse(
                ErrorCode::Invalid,
                "This version of Girard has no such column.",
            );
        };
        let Some(ticket) = self
            .workflow
            .tickets
            .iter()
            .find(|t| t.id == ticket_id && !t.deletion_pending)
        else {
            return refuse(ErrorCode::NotFound, "There's no such ticket.");
        };
        let title = ticket.title.clone();
        if let Err(reason) = self.move_ticket(ticket_id, destination, MoveOrigin::Remote, cx) {
            self.remote_log(
                device,
                "Refused: move a ticket",
                &format!("{title} → {} · {reason}", destination.label()),
                None,
                Some(ticket_id),
                cx,
            );
            return refuse(ErrorCode::Conflict, reason);
        }
        self.remote_log(
            device,
            "Moved a ticket",
            &format!("{title} → {}", destination.label()),
            None,
            Some(ticket_id),
            cx,
        );
        Ok(Reply::Done)
    }

    // MARK: Events

    /// Something changed: devices hear about it shortly.
    fn remote_changed(&mut self, cx: &mut Context<Self>) {
        if self.remote.flush.is_some() {
            return;
        }
        let online = crate::hub::try_get::<remote::RemoteHub>(cx)
            .is_some_and(|hub| hub.read(cx).any_online());
        if !online {
            return;
        }
        self.remote.flush = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(EVENTS_EVERY).await;
            this.update(cx, |this, cx| this.send_remote_changes(cx))
                .ok();
        }));
    }

    /// Tells every connected device what changed since it was last told.
    fn send_remote_changes(&mut self, cx: &mut Context<Self>) {
        self.remote.flush = None;
        let mut events = Vec::new();

        let sessions = self.remote_sessions(cx);
        let mut seen = std::collections::HashSet::new();
        for session in sessions {
            seen.insert(session.id.clone());
            if self.remote.sent.sessions.get(&session.id) != Some(&session) {
                self.remote
                    .sent
                    .sessions
                    .insert(session.id.clone(), session.clone());
                events.push(rpc::Event::SessionChanged { session });
            }
        }
        let gone: Vec<String> = self
            .remote
            .sent
            .sessions
            .keys()
            .filter(|id| !seen.contains(*id))
            .cloned()
            .collect();
        for session_id in gone {
            self.remote.sent.sessions.remove(&session_id);
            events.push(rpc::Event::SessionRemoved { session_id });
        }

        let tickets: Vec<rpc::TicketSummary> = self
            .workflow
            .tickets
            .iter()
            .filter(|t| !t.deletion_pending)
            .map(|t| self.remote_ticket(t, cx))
            .collect();
        for ticket in tickets {
            if self.remote.sent.tickets.get(&ticket.id) != Some(&ticket) {
                self.remote
                    .sent
                    .tickets
                    .insert(ticket.id.clone(), ticket.clone());
                events.push(rpc::Event::TicketChanged { ticket });
            }
        }

        let projects = self.remote_projects();
        if projects != self.remote.sent.projects {
            self.remote.sent.projects = projects.clone();
            events.push(rpc::Event::ProjectsChanged { projects });
        }
        let attention = self.remote_attention(cx);
        if attention != self.remote.sent.attention {
            self.remote.sent.attention = attention.clone();
            events.push(rpc::Event::AttentionChanged { items: attention });
        }

        if events.is_empty() {
            return;
        }
        let hub = remote::hub(cx);
        let hub = hub.read(cx);
        for event in events {
            hub.broadcast(event);
        }
    }
}
