//! Answers paired devices (docs/remote-control.md, "Inside a session"):
//! the v1 calls of `remote_protocol::rpc`, the transcripts they subscribe
//! to, and the changes every connected device hears about.
//!
//! Requests reach the workspace the way agent tools do (`peers.rs`): over
//! a channel drained here, each answered now or, for a ticket move that
//! finishes in the window, once it has. The host already refused what a
//! device's role doesn't allow.
//!
//! Remote access can never change settings, enter or read secrets, sign in
//! to providers or MCP servers, or pair or revoke devices.
//! [`Workspace::remote_call`] is the only way in, and it has no call for
//! any of that: keep it so. A device with the *Control* role can answer an
//! agent's own request to use the computer or change an MCP server, as the
//! desktop card does, but never starts either itself.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::time::Duration;

use chrono::Utc;
use futures::{StreamExt as _, channel::oneshot};
use remote_protocol::rpc::{self, Answer, Call, ErrorCode, ItemUpsert, Reply};

use super::kanban_ui::MoveOrigin;
use super::*;
use crate::{
    kanban::{self, Stage},
    local_server::Sender,
    remote::{self, RemoteDevice, RemoteInbound, RemoteRequest, RemoteResult, mapping},
    store::{ChatItem, Decision, RemoteMark, ReviewItem},
};

/// A snapshot without `limit` has this many items, the latest.
const PAGE: u32 = 200;
const MAX_PAGE: u32 = 500;
/// The longest message a device may send.
const MAX_TEXT: usize = 100_000;
/// Changes are sent at most this often.
const EVENTS_EVERY: Duration = Duration::from_millis(250);

pub(super) fn refuse(code: ErrorCode, message: impl Into<String>) -> RemoteResult {
    Err((code, message.into()))
}

// Short-lived: one per request, moved straight to its answer.
#[allow(clippy::large_enum_variant)]
pub(super) enum RemoteReply {
    Now(RemoteResult),
    Later(oneshot::Receiver<RemoteResult>),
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
    /// Projects devices create, and the repositories they looked through.
    pub(super) projects: super::remote_projects::RemoteProjects,
}

struct RemoteSub {
    device: RemoteDevice,
    _observe: Subscription,
    /// The transcript's revision and length when last sent.
    rev: u64,
    len: usize,
    /// Rows sent while they could still change: pending cards and tools
    /// without a result. A checklist can be edited while it waits, so its
    /// findings are kept as sent.
    open: BTreeMap<usize, Option<Vec<ReviewItem>>>,
    /// The buttons rows were last sent with: they come and go with the
    /// session's state while the row stays the same.
    actions: BTreeMap<usize, Vec<mapping::RowAction>>,
}

/// What devices were last told, as cheap marks of what a summary is made
/// of: a summary is only built again when its mark changed.
#[derive(Default)]
struct Sent {
    sessions: HashMap<String, SessionMark>,
    tickets: HashMap<String, TicketMark>,
    projects: Vec<rpc::ProjectSummary>,
    boards: HashMap<String, rpc::Board>,
    attention: Vec<rpc::Attention>,
}

/// What a session's summary and attention entry depend on.
#[derive(Clone, PartialEq)]
struct SessionMark {
    title: String,
    status: Status,
    flags: crate::transcript::DigestFlags,
    project: Option<String>,
    model: Option<String>,
    harness: agent_core::HarnessKind,
    ticket: Option<String>,
    error: Option<String>,
    tasks: Option<rpc::TaskProgress>,
}

/// What a ticket's summary depends on, but for the columns it can move to,
/// which `tickets.list` reads fresh.
#[derive(Clone, PartialEq)]
struct TicketMark {
    title: String,
    stage: Stage,
    session: String,
    branch: String,
    error: Option<String>,
    issue: Option<u64>,
    pull_request: Option<u64>,
    operating: bool,
    waiting: bool,
    agent: Option<String>,
}

/// Whether a row may still change once sent.
fn open(item: &ChatItem) -> bool {
    match item {
        ChatItem::Tool { result, .. } => result.is_none(),
        ChatItem::ReviewFindings { decision, .. } => *decision == Decision::Pending,
        item => item.is_pending(),
    }
}

/// What of an open row can change before it closes: a checklist's findings.
fn editable(item: &ChatItem) -> Option<Vec<ReviewItem>> {
    match item {
        ChatItem::ReviewFindings { findings, .. } => Some(findings.clone()),
        _ => None,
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
                        this.update(cx, |this, cx| this.remote_closed(Some(channel), cx))
                            .ok();
                        continue;
                    }
                    RemoteInbound::Stopped => {
                        this.update(cx, |this, cx| this.remote_closed(None, cx))
                            .ok();
                        continue;
                    }
                };
                let result = this
                    .update(cx, |this, cx| this.remote_call(device, call, cx))
                    .unwrap_or_else(|_| {
                        RemoteReply::Now(refuse(ErrorCode::Unavailable, "Girard is closing."))
                    });
                match result {
                    RemoteReply::Now(result) => {
                        reply.send(result).ok();
                    }
                    RemoteReply::Later(answer) => cx
                        .background_executor()
                        .spawn(async move {
                            let result = answer.await.unwrap_or_else(|_| {
                                refuse(ErrorCode::Unavailable, "Girard is closing.")
                            });
                            reply.send(result).ok();
                        })
                        .detach(),
                }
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
    ) -> RemoteReply {
        let result = match call {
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
            Call::SessionSend {
                session_id,
                text,
                images,
            } => {
                return self.remote_send_with_images(device, session_id, text, images, cx);
            }
            Call::SessionStop { session_id } => self.remote_stop(&device, &session_id, cx),
            Call::CardRespond {
                session_id,
                request_id,
                answer,
            } => return self.remote_respond(&device, &session_id, &request_id, answer, cx),
            Call::ItemAct {
                session_id,
                ix,
                action,
            } => self.remote_item_act(&device, &session_id, ix as usize, &action, cx),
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
                return self.remote_move(device, &ticket_id, stage, cx);
            }
            Call::TicketCreate {
                project_id,
                title,
                description,
                stage,
                images,
                setup,
            } => {
                return self.remote_ticket_create(
                    device,
                    project_id,
                    title,
                    description,
                    stage,
                    images,
                    setup.map(|setup| *setup),
                    cx,
                );
            }
            Call::TicketGet { ticket_id } => self.remote_ticket_get(&ticket_id, cx),
            Call::TicketAttachment { ticket_id, name } => {
                return self.remote_ticket_attachment(&ticket_id, &name, cx);
            }
            Call::TicketEdit {
                ticket_id,
                title,
                description,
                add_images,
                remove,
                setup,
            } => {
                return self.remote_ticket_edit(
                    device,
                    ticket_id,
                    title,
                    description,
                    add_images,
                    remove,
                    setup.map(|setup| *setup),
                    cx,
                );
            }
            Call::TicketDelete { ticket_id } => {
                return self.remote_ticket_delete(device, &ticket_id, cx);
            }
            Call::SessionOptions { session_id } => self.remote_session_options(&session_id, cx),
            Call::SessionConfigure {
                session_id,
                model,
                mode,
            } => self.remote_session_configure(&device, &session_id, model, mode, cx),
            Call::ProjectOptions => return self.remote_project_options(&device, cx),
            Call::GithubRepos { account, query } => {
                return self.remote_repos(account, query, cx);
            }
            Call::ProjectCreate { name, github } => {
                self.remote_project_create(&device, name, github, cx)
            }
            Call::ProjectClone { account, repo } => {
                return self.remote_project_clone(device, account, repo, cx);
            }
            Call::ProjectCancel { job_id } => self.remote_project_cancel(&device, &job_id, cx),
            Call::SessionChanges { session_id } => {
                return self.remote_session_changes(&session_id, cx);
            }
            Call::SessionDiff {
                session_id,
                path,
                all,
            } => return self.remote_session_diff(&session_id, path, all, cx),
            Call::ItemDiff {
                session_id,
                ix,
                all,
            } => return self.remote_item_diff(&session_id, ix as usize, all, cx),
            Call::SessionTasks { session_id } => self.remote_session_tasks(&session_id, cx),
            Call::BoardGet { project_id } => self.remote_board_get(&project_id, cx),
            Call::BoardSetAutopilot { project_id, on } => {
                return self.remote_set_autopilot(device, project_id, on, cx);
            }
            Call::TicketOptions {
                project_id,
                ticket_id,
            } => self.remote_ticket_options(&project_id, ticket_id.as_deref(), cx),
            Call::FilesList { session_id, path } => {
                return self.remote_files_list(&session_id, path, cx);
            }
            Call::FilesFind { session_id, query } => {
                return self.remote_files_find(&session_id, query, cx);
            }
            Call::FileRead {
                session_id,
                path,
                exact,
            } => return self.remote_file_read(&session_id, path, exact, cx),
            Call::ServersList { session_id } => return self.remote_servers(&session_id, cx),
            Call::TunnelOpen { session_id, port } => {
                return self.remote_tunnel_open(device, &session_id, port, cx);
            }
            // The hub keeps push tokens and names with the devices, and the
            // tunnels.
            Call::DeviceSetPush { .. }
            | Call::DeviceRename { .. }
            | Call::TunnelWrite { .. }
            | Call::TunnelAck { .. }
            | Call::TunnelClose { .. } => refuse(ErrorCode::Internal, "Handled by the host."),
        };
        RemoteReply::Now(result)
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
            .filter(|s| !s.record.is_skills_sync())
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
            .filter(|s| !s.record.is_skills_sync() && !s.read_only())
            .filter_map(mapping::attention)
            .collect();
        items.sort_by_key(|a| std::cmp::Reverse(a.since));
        items
    }

    pub(super) fn remote_ticket(&self, ticket: &kanban::Ticket, cx: &App) -> rpc::TicketSummary {
        let can_move_to = mapping::STAGES
            .into_iter()
            .filter(|&to| {
                ticket.stage.can_move_to(to) && self.ticket_move_block(ticket, to, cx).is_none()
            })
            .collect();
        let waiting = self
            .ticket_session(ticket, cx)
            .is_some_and(|s| s.read(cx).status() == Status::NeedsInput);
        mapping::ticket(
            ticket,
            waiting,
            can_move_to,
            self.remote_ticket_agent(ticket, cx),
        )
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
        let actions = mapping::row_actions(s);
        let snapshot = rpc::Snapshot {
            session: mapping::session_summary(s, ticket.as_deref()),
            first_ix: first as u32,
            total: total as u32,
            items: (first..last)
                .filter_map(|ix| mapping::row(s, ix, busy && ix + 1 == total, &actions))
                .collect(),
        };
        let open = items
            .iter()
            .enumerate()
            .filter(|(_, item)| open(item))
            .map(|(ix, item)| (ix, editable(item)))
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
                actions,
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
        if !items.is_loaded() {
            return;
        }
        let actions = mapping::row_actions(s);
        let same_items = items.rev() == sub.rev;
        if same_items && actions == sub.actions {
            return;
        }
        let len = items.len();
        // A shorter transcript was read back or rewound: send its latest page,
        // and the length that drops the rest.
        let shrunk = len < sub.len;
        let start = if shrunk {
            len.saturating_sub(PAGE as usize)
        } else {
            sub.len.saturating_sub(1)
        };
        // Rows that gained or lost buttons.
        let pressed: BTreeSet<usize> = actions
            .keys()
            .chain(sub.actions.keys())
            .copied()
            .filter(|ix| *ix < len && actions.get(ix) != sub.actions.get(ix))
            .collect();
        let mut rows = pressed;
        if !same_items {
            rows.extend(start..len);
        }
        rows.extend(sub.open.keys().copied().filter(|&ix| ix < len));
        let busy = s.is_busy();
        let mut upserts = Vec::new();
        let mut still_open = BTreeMap::new();
        for ix in rows {
            let Some(item) = items.get(ix) else {
                continue;
            };
            if open(item) {
                let now = editable(item);
                // Rows open before that are still the same need not go again.
                let same = sub.open.get(&ix) == Some(&now);
                still_open.insert(ix, now);
                if same && (ix < start || same_items) {
                    continue;
                }
            }
            let Some(row) = mapping::row(s, ix, busy && ix + 1 == len, &actions) else {
                continue;
            };
            upserts.push(ItemUpsert {
                ix: ix as u32,
                item: row,
            });
        }
        sub.rev = items.rev();
        sub.len = len;
        sub.open = still_open;
        sub.actions = actions;
        if upserts.is_empty() && !shrunk {
            return;
        }
        remote::hub(cx).read(cx).send_event(
            channel,
            rpc::Event::Items {
                session_id: id.to_string(),
                upserts,
                total: Some(len as u32),
            },
        );
    }

    /// A device's session ended (`None`: every device's, with the host):
    /// so do its subscriptions.
    fn remote_closed(&mut self, channel: Option<u32>, cx: &mut Context<Self>) {
        self.remote.projects.closed(channel);
        let before = self.remote.subs.len();
        self.remote
            .subs
            .retain(|(c, _), _| channel.is_some_and(|channel| *c != channel));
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

    /// The devices that have `session` open now: they see it already, so
    /// get no push about it.
    pub(super) fn remote_subscribers(&self, session: &str) -> Vec<String> {
        self.remote
            .subs
            .iter()
            .filter(|((_, id), _)| id == session)
            .map(|(_, sub)| sub.device.id.clone())
            .collect()
    }

    // MARK: Acting

    /// Records what `device` did, for Settings › Remote access › Activity.
    pub(super) fn remote_log(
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
    pub(super) fn remote_target(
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

    pub(super) fn remote_send(
        &mut self,
        device: &RemoteDevice,
        session_id: &str,
        text: &str,
        attachments: Vec<crate::store::SavedAttachment>,
        cx: &mut Context<Self>,
    ) -> RemoteResult {
        let (session, title) = self.remote_target(session_id, cx)?;
        let text = text.trim();
        if text.is_empty() && attachments.is_empty() {
            return refuse(ErrorCode::Invalid, "The message is empty.");
        }
        if text.len() > MAX_TEXT {
            return refuse(ErrorCode::Invalid, "The message is too long.");
        }
        let pictures = attachments.len();
        self.deliver_peer_message_with(
            &session,
            Sender::Remote {
                device: &device.name,
            },
            text,
            attachments,
            cx,
        )
        .map_err(|error| (ErrorCode::Unavailable, error))?;
        let what = match pictures {
            0 => "Sent a message".to_string(),
            n => format!(
                "Sent a message with {}",
                crate::text::count(n, "picture", "pictures")
            ),
        };
        self.remote_log(device, &what, &title, Some(session_id), None, cx);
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

    /// Answers a card, found by its request id. Approving a ticket's plan
    /// moves the ticket to In Progress, answered once that finished.
    fn remote_respond(
        &mut self,
        device: &RemoteDevice,
        session_id: &str,
        request_id: &str,
        answer: Answer,
        cx: &mut Context<Self>,
    ) -> RemoteReply {
        if let Answer::Plan {
            approve: true,
            mode,
            ..
        } = &answer
            && let Some(reply) =
                self.remote_approve_ticket_plan(device, session_id, request_id, mode.as_deref(), cx)
        {
            return reply;
        }
        RemoteReply::Now(self.remote_answer(device, session_id, request_id, answer, cx))
    }

    /// Approves the pending plan of a ticket that plans, as the desktop's
    /// "Approve plan" does: the ticket moves to In Progress and runs in
    /// `mode`, which becomes its execution mode, or in its own. `None` for
    /// any other card, which [`Self::remote_answer`] answers.
    fn remote_approve_ticket_plan(
        &mut self,
        device: &RemoteDevice,
        session_id: &str,
        request_id: &str,
        mode: Option<&str>,
        cx: &mut Context<Self>,
    ) -> Option<RemoteReply> {
        let (session, title) = self.remote_target(session_id, cx).ok()?;
        session.update(cx, |s, cx| s.ensure_transcript(cx));
        let s = session.read(cx);
        if s.record.ticket != Some(crate::session::TicketPhase::Planning) {
            return None;
        }
        let ix = s.record.items.find_request(request_id)?;
        let item = s.record.items.get(ix)?;
        if !matches!(item, ChatItem::Plan { .. }) || !item.is_pending() {
            return None;
        }
        let now = |code, message: &str| Some(RemoteReply::Now(refuse(code, message)));
        match s.plan_approval_item() {
            Some(current) if current != ix => {
                return now(
                    ErrorCode::Conflict,
                    "This plan can't be approved: the ticket's latest plan can.",
                );
            }
            Some(_) if s.plan_ready() => {}
            _ => {
                return now(
                    ErrorCode::Conflict,
                    "Finish planning and answer every question before approving.",
                );
            }
        }
        let modes = Self::remote_approve_modes(s);
        let Some(ticket) = self.workflow.ticket_of_session(s.id()).cloned() else {
            return now(ErrorCode::NotFound, "There's no such ticket.");
        };
        let mode = match mode {
            Some(mode) if modes.iter().any(|m| m.id == mode) => mode.to_string(),
            Some(_) => return now(ErrorCode::Invalid, "There's no such mode."),
            None => ticket.setup.mode.clone(),
        };
        // The move saves the ticket with its new stage, so the mode is only
        // changed in memory before it: a refused move leaves the disk alone.
        let previous = ticket.setup.mode.clone();
        let set_mode = |this: &mut Self, mode: &str| {
            if let Some(t) = this.workflow.ticket_mut(&ticket.id) {
                t.setup.mode = mode.to_string();
            }
        };
        set_mode(self, &mode);
        let finished = match self.move_ticket(&ticket.id, Stage::InProgress, MoveOrigin::Remote, cx)
        {
            Ok(finished) => finished,
            Err(reason) => {
                set_mode(self, &previous);
                self.remote_log(
                    device,
                    "Refused: approve a plan",
                    &format!("{title} · {reason}"),
                    Some(session_id),
                    Some(&ticket.id),
                    cx,
                );
                return Some(RemoteReply::Now(refuse(ErrorCode::Conflict, reason)));
            }
        };
        let (device, session_id, request_id) = (
            device.clone(),
            session_id.to_string(),
            request_id.to_string(),
        );
        Some(
            self.remote_when_moved(finished, cx, move |this, outcome, cx| match outcome {
                Ok(()) => {
                    let mark = RemoteMark {
                        device: device.name.clone(),
                        at: Utc::now(),
                    };
                    session.update(cx, |s, cx| {
                        s.record.remote_marks.insert(request_id, mark);
                        s.save();
                        cx.notify();
                    });
                    this.remote_log(
                        &device,
                        "Approved the plan",
                        &title,
                        Some(&session_id),
                        Some(&ticket.id),
                        cx,
                    );
                    Ok(Reply::Done)
                }
                Err(reason) => {
                    this.remote_log(
                        &device,
                        "Couldn't approve a plan",
                        &format!("{title} · {reason}"),
                        Some(&session_id),
                        Some(&ticket.id),
                        cx,
                    );
                    Err((ErrorCode::Conflict, reason))
                }
            }),
        )
    }

    /// Answers once the move `finished` did, with what `done` makes of it.
    fn remote_when_moved(
        &mut self,
        finished: oneshot::Receiver<Result<(), String>>,
        cx: &mut Context<Self>,
        done: impl FnOnce(&mut Self, Result<(), String>, &mut Context<Self>) -> RemoteResult + 'static,
    ) -> RemoteReply {
        let (reply, answer) = oneshot::channel();
        cx.spawn(async move |this, cx| {
            let outcome = finished
                .await
                .unwrap_or_else(|_| Err("The move didn't finish: Girard's window closed.".into()));
            let result = this
                .update(cx, |this, cx| done(this, outcome, cx))
                .unwrap_or_else(|_| refuse(ErrorCode::Unavailable, "Girard is closing."));
            reply.send(result).ok();
        })
        .detach();
        RemoteReply::Later(answer)
    }

    /// Answers any other card.
    fn remote_answer(
        &mut self,
        device: &RemoteDevice,
        session_id: &str,
        request_id: &str,
        answer: Answer,
        cx: &mut Context<Self>,
    ) -> RemoteResult {
        let (session, title) = self.remote_target(session_id, cx)?;
        session.update(cx, |s, cx| s.ensure_transcript(cx));
        if let Some(ix) = mapping::review_index(request_id) {
            return self.remote_review(
                device, &session, &title, session_id, request_id, ix, answer, cx,
            );
        }
        let s = session.read(cx);
        let Some(ix) = s.record.items.find_request(request_id) else {
            return refuse(ErrorCode::NotFound, "There's no such card.");
        };
        let Some(item) = s.record.items.get(ix) else {
            return refuse(ErrorCode::NotFound, "There's no such card.");
        };
        if !item.is_pending() {
            return refuse(ErrorCode::Conflict, "This card was already answered.");
        }
        // Something that went wrong once the card was answered.
        let mut after: Option<String> = None;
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
            (
                ChatItem::McpRequest { request, .. } | ChatItem::ComputerAccess { request, .. },
                Answer::Permission { choice, .. },
            ) => {
                let mcp = matches!(item, ChatItem::McpRequest { .. });
                let allow = match choice {
                    rpc::PermissionChoice::Allow => true,
                    rpc::PermissionChoice::Deny => false,
                    rpc::PermissionChoice::AllowAlways => {
                        return refuse(ErrorCode::Invalid, "This is asked every time.");
                    }
                };
                // Whatever the device was shown: secrets and signing in
                // stay here, as does what it couldn't show.
                let desktop_only = if mcp {
                    mapping::mcp_desktop_only(request)
                } else {
                    serde_json::from_value::<crate::computer_use::card::AccessView>(request.clone())
                        .is_err()
                        .then_some("This request can only be read on the computer.")
                };
                if let Some(why) = desktop_only.filter(|_| allow) {
                    return refuse(ErrorCode::Forbidden, why);
                }
                let what = match (mcp, allow) {
                    (true, true) => "Allowed an MCP server change",
                    (true, false) => "Denied an MCP server change",
                    (false, true) => "Allowed computer use",
                    (false, false) => "Denied computer use",
                };
                session.update(cx, |s, cx| {
                    if mcp {
                        // A server allowed without the secrets it needs
                        // tells its agent so.
                        s.decide_mcp_request(ix, allow, Vec::new(), cx)
                    } else {
                        s.decide_computer_access(ix, allow, cx)
                    }
                });
                what.into()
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
                    // A ticket that plans was approved above, unless its
                    // plan isn't the one to approve.
                    if s.record.ticket == Some(crate::session::TicketPhase::Planning) {
                        return refuse(
                            ErrorCode::Conflict,
                            "This plan can't be approved: the ticket's latest plan can.",
                        );
                    }
                    let modes: Vec<String> = Self::remote_approve_modes(s)
                        .into_iter()
                        .map(|m| m.id)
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
                    let feedback = feedback
                        .as_deref()
                        .map(str::trim)
                        .filter(|f| !f.is_empty())
                        .map(str::to_string);
                    session.update(cx, |s, cx| s.respond_plan(ix, None, cx));
                    if let Some(feedback) = feedback {
                        after = self
                            .deliver_peer_message(
                                &session,
                                Sender::Remote {
                                    device: &device.name,
                                },
                                &feedback,
                                cx,
                            )
                            .err()
                            .map(|error| {
                                format!("Kept planning, but the feedback couldn't be sent: {error}")
                            });
                    }
                    "Kept planning".into()
                }
            }
            (ChatItem::Elicitation { request, .. }, Answer::Elicitation { action, content }) => {
                let server = request.server.clone();
                // Checked as the desktop card checks its form: a decided card
                // can't be corrected.
                let content = match action {
                    // A page has no form.
                    rpc::ElicitationAction::Accept if request.url.is_none() => Some(
                        crate::elicitation_card::check_content(request, content.as_ref())
                            .map_err(|error| (ErrorCode::Invalid, error))?,
                    ),
                    _ => None,
                };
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
            .and_then(ChatItem::decision)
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
        match after {
            Some(error) => refuse(ErrorCode::Unavailable, error),
            None => Ok(Reply::Done),
        }
    }

    /// Moves a ticket. The device hears back once the move finished: a
    /// move to Merge changes the stage only in the window, right after.
    fn remote_move(
        &mut self,
        device: RemoteDevice,
        ticket_id: &str,
        stage: rpc::Stage,
        cx: &mut Context<Self>,
    ) -> RemoteReply {
        let Some(destination) = mapping::girard_stage(stage) else {
            return RemoteReply::Now(refuse(
                ErrorCode::Invalid,
                "This version of Girard has no such column.",
            ));
        };
        let Some(ticket) = self
            .workflow
            .tickets
            .iter()
            .find(|t| t.id == ticket_id && !t.deletion_pending)
        else {
            return RemoteReply::Now(refuse(ErrorCode::NotFound, "There's no such ticket."));
        };
        let detail = format!("{} → {}", ticket.title, destination.label());
        let finished = match self.move_ticket(ticket_id, destination, MoveOrigin::Remote, cx) {
            Ok(finished) => finished,
            Err(reason) => {
                self.remote_log(
                    &device,
                    "Refused: move a ticket",
                    &format!("{detail} · {reason}"),
                    None,
                    Some(ticket_id),
                    cx,
                );
                return RemoteReply::Now(refuse(ErrorCode::Conflict, reason));
            }
        };
        let ticket_id = ticket_id.to_string();
        self.remote_when_moved(finished, cx, move |this, outcome, cx| {
            let (what, detail) = match &outcome {
                Ok(()) => ("Moved a ticket", detail),
                Err(reason) => ("Couldn't move a ticket", format!("{detail} · {reason}")),
            };
            this.remote_log(&device, what, &detail, None, Some(&ticket_id), cx);
            outcome
                .map(|()| Reply::Done)
                .map_err(|reason| (ErrorCode::Conflict, reason))
        })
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

    fn session_mark(&self, s: &Session) -> SessionMark {
        SessionMark {
            title: s.record.title.clone(),
            status: s.status(),
            flags: s.record.items.flags(),
            project: s.record.project_id.clone(),
            model: s.record.setup.model.clone(),
            harness: s.record.setup.harness,
            ticket: self.remote_ticket_of(s.id()).map(str::to_string),
            error: s.error().map(str::to_string),
            tasks: mapping::task_progress(s),
        }
    }

    fn ticket_mark(&self, ticket: &kanban::Ticket, cx: &App) -> TicketMark {
        TicketMark {
            title: ticket.title.clone(),
            stage: ticket.stage,
            session: ticket.session_id.clone(),
            branch: ticket.branch.clone(),
            error: ticket.error.clone(),
            issue: ticket.issue.as_ref().map(|i| i.number),
            pull_request: ticket.pull_request.as_ref().map(|p| p.number),
            operating: self.workflow.ticket_operations.contains(&ticket.id),
            waiting: self
                .ticket_session(ticket, cx)
                .is_some_and(|s| s.read(cx).status() == Status::NeedsInput),
            agent: self.remote_ticket_agent(ticket, cx),
        }
    }

    /// Tells every connected device what changed since it was last told.
    /// Only what changed is summarized again.
    pub(super) fn send_remote_changes(&mut self, cx: &mut Context<Self>) {
        self.remote.flush = None;
        let mut events = Vec::new();

        let mut seen = std::collections::HashSet::new();
        let mut sessions_changed = false;
        for session in self.sessions.clone() {
            let s = session.read(cx);
            if s.record.is_skills_sync() {
                continue;
            }
            seen.insert(s.id().to_string());
            let mark = self.session_mark(s);
            if self.remote.sent.sessions.get(s.id()) == Some(&mark) {
                continue;
            }
            sessions_changed = true;
            let summary = mapping::session_summary(s, mark.ticket.as_deref());
            self.remote.sent.sessions.insert(s.id().to_string(), mark);
            events.push(rpc::Event::SessionChanged { session: summary });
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
            sessions_changed = true;
            self.remote.sent.sessions.remove(&session_id);
            events.push(rpc::Event::SessionRemoved { session_id });
        }

        let mut changed_tickets = Vec::new();
        for ticket in self.workflow.tickets.iter().filter(|t| !t.deletion_pending) {
            let mark = self.ticket_mark(ticket, cx);
            if self.remote.sent.tickets.get(&ticket.id) != Some(&mark) {
                changed_tickets.push((ticket.id.clone(), mark));
            }
        }
        for (id, mark) in changed_tickets {
            if let Some(ticket) = self.workflow.ticket(&id) {
                events.push(rpc::Event::TicketChanged {
                    ticket: self.remote_ticket(ticket, cx),
                });
            }
            self.remote.sent.tickets.insert(id, mark);
        }

        let projects = self.remote_projects();
        if projects != self.remote.sent.projects {
            self.remote.sent.projects = projects.clone();
            events.push(rpc::Event::ProjectsChanged { projects });
        }
        let boards: HashMap<String, rpc::Board> = self
            .projects
            .iter()
            .map(|p| (p.id.clone(), self.remote_board(&p.id, cx)))
            .collect();
        for (project_id, board) in &boards {
            if self.remote.sent.boards.get(project_id) != Some(board) {
                events.push(rpc::Event::BoardChanged {
                    project_id: project_id.clone(),
                    board: Box::new(board.clone()),
                });
            }
        }
        self.remote.sent.boards = boards;
        if sessions_changed {
            let attention = self.remote_attention(cx);
            if attention != self.remote.sent.attention {
                self.remote.sent.attention = attention.clone();
                events.push(rpc::Event::AttentionChanged { items: attention });
            }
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
