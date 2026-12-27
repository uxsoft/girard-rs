//! Paired devices against a headless workspace: the real host loop runs
//! over in-memory channels standing in for the relay, and an in-process
//! phone speaks `remote_protocol::noise` to it. No relay, no socket.

use std::time::{Duration, Instant};

use crate::test_support::{HeadlessExt as _, drawing_cx, plain_cx, preview_output};
use futures::{SinkExt as _, channel::mpsc};
use remote_protocol::{
    DeviceId, NoiseKeypair, RelayKey,
    relay::{HostData, Peer, RelayMessage},
    rpc::{
        self, Answer, Call, ElicitationAction, ErrorCode, HostMessage, PermissionChoice,
        RemoteItem, Reply, Response, Role,
    },
};
use serde_json::json;
use tokio_tungstenite::tungstenite::Message;

use super::*;
use crate::kanban::{Stage, Ticket};
use crate::remote::{self, devices::PairedDevice, keys::HostKeys, test_phone::Phone};
use crate::store::{ChatItem, ChatPresentation, Decision};

mod board;
mod changes;
mod files;
mod projects;
mod requests;

const IPHONE: &str = "Jan’s iPhone";

fn setup() -> store::AgentSetup {
    store::AgentSetup {
        agent: None,
        effort: None,
        harness: agent_core::HarnessKind::Codex,
        provider: providers::CHATGPT_ID.into(),
        model: Some("gpt-5.4".into()),
        mode: "auto".into(),
    }
}

/// A paired device and the keys only it holds.
struct Paired {
    device: PairedDevice,
    noise: NoiseKeypair,
    relay: RelayKey,
}

fn paired(name: &str, role: Role) -> Paired {
    let noise = NoiseKeypair::generate();
    let relay = RelayKey::generate();
    let id = DeviceId::from_relay_public(&relay.public()).0;
    Paired {
        device: PairedDevice {
            device_id: id.clone(),
            name: name.into(),
            platform: "ios".into(),
            noise_public: noise.public,
            relay_public: relay.public(),
            role,
            paired_at: 0,
            last_seen: None,
            apns_token: None,
            push_key_id: format!("push.{id}"),
            push_enabled: true,
            push_finished: false,
        },
        noise,
        relay,
    }
}

/// A connected device's session.
struct Device {
    phone: Phone,
    channel: u32,
    next_id: u64,
    inbox: Vec<HostMessage>,
}

/// The data directory and a seeded project, kept for the test's length.
pub(super) struct Seed {
    _temp: tempfile::TempDir,
    _data: store::TestDataDir,
    _offline: super::OfflineWorkspaces,
    pub(super) project: store::ProjectRecord,
}

impl Seed {
    pub(super) fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let data = store::TestDataDir::new(temp.path().join("data"));
        let offline = super::OfflineWorkspaces::new();
        let project = store::ProjectRecord::new("Girard".into(), temp.path().join("girard"));
        store::save_projects(std::slice::from_ref(&project)).unwrap();
        Self {
            _temp: temp,
            _data: data,
            _offline: offline,
            project,
        }
    }

    /// A conversation of the project with `items`; its id.
    pub(super) fn session(&self, title: &str, items: Vec<ChatItem>) -> String {
        let mut record = store::SessionRecord::new(&self.project, setup());
        record.title = title.into();
        record.items = items.into();
        store::save_session(&record).unwrap();
        record.id
    }

    fn ticket(&self, title: &str, stage: Stage) -> Ticket {
        let mut ticket = Ticket::new(&self.project, title.into(), "Do it".into(), setup());
        ticket.stage = stage;
        let mut record = store::SessionRecord::new(&self.project, setup());
        record.id = ticket.session_id.clone();
        store::save_session(&record).unwrap();
        ticket.save().unwrap();
        ticket
    }
}

struct Rig {
    cx: HeadlessAppContext,
    handle: AnyWindowHandle,
    workspace: Entity<Workspace>,
    to_host: mpsc::UnboundedSender<Result<Message, String>>,
    from_host: mpsc::UnboundedReceiver<Message>,
    keys: HostKeys,
    devices: Vec<Device>,
}

impl Rig {
    /// A workspace whose host knows `devices`, signed in to a test relay.
    fn start(devices: &[&Paired]) -> Self {
        let cx = plain_cx();
        Self::start_in(cx, devices)
    }

    /// As [`Rig::start`], drawn by the GPU, for screenshots.
    fn start_rendered(devices: &[&Paired]) -> Self {
        let cx = drawing_cx();
        Self::start_in(cx, devices)
    }

    fn start_in(mut cx: HeadlessAppContext, devices: &[&Paired]) -> Self {
        let (handle, workspace) = cx.open_workspace((1100., 720.));
        let handle: AnyWindowHandle = handle.into();
        let keys = HostKeys::generate();
        let (to_host, host_stream) = mpsc::unbounded::<Result<Message, String>>();
        let (host_sink, from_host) = mpsc::unbounded::<Message>();
        let paired: Vec<PairedDevice> = devices.iter().map(|d| d.device.clone()).collect();
        let host_keys = keys.clone();
        cx.update(|cx| {
            let hub = remote::hub(cx);
            hub.update(cx, |hub, cx| {
                hub.set_devices_for_test(paired);
                hub.load_activity(cx);
                hub.start_with_transport(
                    host_keys,
                    host_stream,
                    host_sink.sink_map_err(|e| e.to_string()),
                    cx,
                );
            });
        });
        let mut rig = Self {
            cx,
            handle,
            workspace,
            to_host,
            from_host,
            keys,
            devices: Vec::new(),
        };
        rig.relay(RelayMessage::Challenge {
            nonce: [1; 32],
            relay: "test".into(),
        });
        rig.wait_for_control("auth_host");
        rig.relay(RelayMessage::Ready);
        rig.wait_for_control("allow");
        rig
    }

    fn relay(&mut self, message: RelayMessage) {
        let text = serde_json::to_string(&message).unwrap();
        self.to_host
            .unbounded_send(Ok(Message::text(text)))
            .unwrap();
    }

    fn frame(&mut self, channel: u32, message: Vec<u8>) {
        let data = HostData { channel, message }.encode();
        self.to_host
            .unbounded_send(Ok(Message::binary(data)))
            .unwrap();
    }

    /// Lets the app and the host run a little; returns the host's frames
    /// that no device has read yet, by channel, and its control texts.
    fn step(&mut self) -> (Vec<HostData>, Vec<String>) {
        self.cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(2));
        self.cx.advance_clock(Duration::from_millis(50));
        self.cx.run_until_parked();
        let (mut data, mut controls) = (Vec::new(), Vec::new());
        while let Ok(message) = self.from_host.try_recv() {
            match message {
                Message::Binary(bytes) => data.push(HostData::decode(&bytes).unwrap()),
                Message::Text(text) => controls.push(text.to_string()),
                _ => {}
            }
        }
        (data, controls)
    }

    /// Runs until `done` holds, delivering frames to the devices.
    fn pump_until(&mut self, what: &str, mut done: impl FnMut(&mut Self) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let (data, _) = self.step();
            for frame in data {
                if let Some(device) = self.devices.iter_mut().find(|d| d.channel == frame.channel) {
                    device.inbox.extend(device.phone.receive(&[frame.message]));
                }
            }
            if done(self) {
                return;
            }
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
        }
    }

    fn wait_for_control(&mut self, kind: &str) {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let (_, controls) = self.step();
            if controls.iter().any(|c| c.contains(&format!("\"{kind}\""))) {
                return;
            }
            assert!(Instant::now() < deadline, "timed out waiting for {kind}");
        }
    }

    /// Connects `paired` on `channel` with `KK` and says hello; its index.
    fn connect(&mut self, paired: &Paired, channel: u32) -> usize {
        self.relay(RelayMessage::Opened {
            channel,
            peer: Peer {
                relay_public: paired.relay.public(),
                pairing: false,
            },
        });
        let (mut kk, first) =
            Phone::dial(&paired.noise, &self.keys.noise.public, &self.keys.host_id());
        self.frame(channel, first);
        let deadline = Instant::now() + Duration::from_secs(10);
        let reply = loop {
            let (data, _) = self.step();
            if let Some(frame) = data.into_iter().find(|d| d.channel == channel) {
                break frame.message;
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for the handshake"
            );
        };
        kk.read(&reply).unwrap();
        let mut phone = Phone::connected(
            paired.noise.clone(),
            paired.relay.clone(),
            kk.into_session().unwrap(),
        );
        for frame in phone.send(&crate::remote::test_phone::hello()) {
            self.frame(channel, frame);
        }
        self.devices.push(Device {
            phone,
            channel,
            next_id: 1,
            inbox: Vec::new(),
        });
        let ix = self.devices.len() - 1;
        self.pump_until("welcome", |rig| {
            rig.devices[ix]
                .inbox
                .iter()
                .any(|m| matches!(m, HostMessage::Welcome { .. }))
        });
        ix
    }

    /// Makes `call` from device `ix`; the host's response.
    fn call(&mut self, ix: usize, call: Call) -> Response {
        let device = &mut self.devices[ix];
        let id = device.next_id;
        device.next_id += 1;
        let channel = device.channel;
        for frame in device.phone.request(id, call) {
            self.frame(channel, frame);
        }
        let mut response = None;
        self.pump_until("a response", |rig| {
            let inbox = &mut rig.devices[ix].inbox;
            if let Some(at) = inbox
                .iter()
                .position(|m| matches!(m, HostMessage::Response(r) if r.id == id))
            {
                let HostMessage::Response(r) = inbox.remove(at) else {
                    unreachable!()
                };
                response = Some(r);
            }
            response.is_some()
        });
        response.unwrap()
    }

    fn ok(&mut self, ix: usize, call: Call) -> Reply {
        let response = self.call(ix, call);
        response
            .ok
            .unwrap_or_else(|| panic!("expected success, got {:?}", response.error))
    }

    fn error(&mut self, ix: usize, call: Call) -> ErrorCode {
        let response = self.call(ix, call);
        response.error.expect("expected an error").code
    }

    /// Waits for an event device `ix` hears that `pick` takes.
    fn event<T>(
        &mut self,
        ix: usize,
        what: &str,
        mut pick: impl FnMut(&rpc::Event) -> Option<T>,
    ) -> T {
        let mut found = None;
        self.pump_until(what, |rig| {
            let inbox = &mut rig.devices[ix].inbox;
            if let Some(at) = inbox.iter().position(|m| match m {
                HostMessage::Event(e) => pick(e).is_some(),
                _ => false,
            }) {
                let HostMessage::Event(event) = inbox.remove(at) else {
                    unreachable!()
                };
                found = pick(&event);
            }
            found.is_some()
        });
        found.unwrap()
    }

    fn session(&mut self, id: &str) -> Entity<Session> {
        let workspace = self.workspace.clone();
        self.cx
            .update(|cx| workspace.read(cx).session_by_id(id, cx).unwrap())
    }

    fn watchers(&mut self, id: &str) -> Vec<String> {
        let workspace = self.workspace.clone();
        self.cx.update(|cx| {
            workspace
                .read(cx)
                .remote_watchers(id)
                .into_iter()
                .map(str::to_string)
                .collect()
        })
    }

    fn activity(&mut self) -> Vec<String> {
        self.cx.update(|cx| {
            remote::hub(cx)
                .read(cx)
                .activity()
                .iter()
                .map(|e| format!("{} · {}", e.what, e.device_name))
                .collect()
        })
    }
}

fn user(text: &str) -> ChatItem {
    ChatItem::User {
        text: text.into(),
        presentation: None,
        attachments: Vec::new(),
        at: None,
    }
}

fn assistant(text: &str) -> ChatItem {
    ChatItem::Assistant {
        text: text.into(),
        presentation: None,
    }
}

#[::core::prelude::v1::test]
fn a_device_subscribes_and_follows_a_reply_as_it_streams() {
    let seed = Seed::new();
    let id = seed.session(
        "Fix the login redirect",
        vec![user("Fix it"), assistant("Looking.")],
    );
    let phone = paired(IPHONE, Role::Full);
    let mut rig = Rig::start(&[&phone]);
    let d = rig.connect(&phone, 1);

    let Reply::Snapshot(snapshot) = rig.ok(
        d,
        Call::SessionSubscribe {
            session_id: id.clone(),
            from_ix: None,
            limit: None,
        },
    ) else {
        panic!("expected a snapshot");
    };
    assert_eq!(snapshot.session.title, "Fix the login redirect");
    assert_eq!((snapshot.first_ix, snapshot.total), (0, 2));
    assert_eq!(
        snapshot.items[1],
        RemoteItem::Assistant {
            text: "Looking.".into()
        }
    );
    assert_eq!(rig.watchers(&id), vec![IPHONE.to_string()]);

    // A paged snapshot starts where asked.
    let Reply::Snapshot(page) = rig.ok(
        d,
        Call::SessionSubscribe {
            session_id: id.clone(),
            from_ix: Some(1),
            limit: Some(1),
        },
    ) else {
        panic!("expected a snapshot");
    };
    assert_eq!((page.first_ix, page.total, page.items.len()), (1, 2, 1));

    // The user sends from the desktop and the reply streams: the device
    // gets the reply's row again as it grows.
    let session = rig.session(&id);
    rig.cx.update(|cx| {
        session.update(cx, |s, cx| {
            s.preview_arrive(user("Also add a test"), cx);
            s.preview_stream("Tests ", cx);
        })
    });
    let text_at = |ix: u32| {
        move |e: &rpc::Event| match e {
            rpc::Event::Items { upserts, .. } => upserts.iter().find_map(|u| match &u.item {
                RemoteItem::Assistant { text } if u.ix == ix => Some(text.clone()),
                _ => None,
            }),
            _ => None,
        }
    };
    assert_eq!(rig.event(d, "the reply", text_at(3)), "Tests ");
    rig.cx
        .update(|cx| session.update(cx, |s, cx| s.preview_stream("pass.", cx)));
    assert_eq!(rig.event(d, "more of the reply", text_at(3)), "Tests pass.");

    assert_eq!(
        rig.ok(
            d,
            Call::SessionUnsubscribe {
                session_id: id.clone()
            }
        ),
        Reply::Done
    );
    assert!(rig.watchers(&id).is_empty());
    // An unknown session is not found.
    assert_eq!(
        rig.error(
            d,
            Call::SessionSubscribe {
                session_id: "nope".into(),
                from_ix: None,
                limit: None
            }
        ),
        ErrorCode::NotFound
    );
}

#[::core::prelude::v1::test]
fn closing_the_channel_drops_its_subscriptions() {
    let seed = Seed::new();
    let id = seed.session("Watched", vec![user("Hi")]);
    let phone = paired(IPHONE, Role::Full);
    let mut rig = Rig::start(&[&phone]);
    let d = rig.connect(&phone, 4);
    rig.ok(
        d,
        Call::SessionSubscribe {
            session_id: id.clone(),
            from_ix: None,
            limit: None,
        },
    );
    assert_eq!(rig.watchers(&id).len(), 1);
    rig.relay(RelayMessage::Closed { channel: 4 });
    rig.pump_until("the subscription to go", |rig| rig.watchers(&id).is_empty());
}

#[::core::prelude::v1::test]
fn every_card_kind_is_answered_from_a_device_once() {
    let seed = Seed::new();
    let elicitation = agent_core::ElicitationRequest {
        request_id: "e1".into(),
        server: "github".into(),
        message: "Pick a repo".into(),
        url: None,
        schema: json!({"type": "object", "properties": {"repo": {"type": "string"}},
            "required": ["repo"]}),
        property_order: Vec::new(),
        title: None,
    };
    let id = seed.session("Cards", vec![user("Go")]);
    // Cards wait only in a running session: restored ones are cancelled.
    let cards = vec![
        ChatItem::Permission {
            request_id: "p1".into(),
            tool_name: "Bash".into(),
            input: json!({"command": "cargo nextest run -p auth"}),
            reason: None,
            suggestions: serde_json::Value::Null,
            mcp_server: None,
            decision: Decision::Pending,
        },
        ChatItem::Question {
            request_id: "q1".into(),
            input: json!({"questions": [{"question": "Which?", "header": "Pick",
                    "options": [{"label": "A"}, {"label": "B"}]}]}),
            answers: vec![None],
            decision: Decision::Pending,
        },
        ChatItem::Plan {
            request_id: "plan1".into(),
            input: json!({"plan": "1. Do it"}),
            decision: Decision::Pending,
        },
        ChatItem::Elicitation {
            request: elicitation,
            content: None,
            decision: Decision::Pending,
        },
        ChatItem::McpRequest {
            request_id: "m1".into(),
            request: json!({}),
            decision: Decision::Pending,
        },
    ];
    let phone = paired(IPHONE, Role::Full);
    let mut rig = Rig::start(&[&phone]);
    let d = rig.connect(&phone, 1);
    let session = rig.session(&id);
    rig.cx.update(|cx| {
        session.update(cx, |s, cx| {
            s.ensure_transcript(cx);
            for card in cards {
                s.preview_arrive(card, cx);
            }
        })
    });

    // The session waits, and says for what.
    let Reply::Attention { items } = rig.ok(d, Call::AttentionList) else {
        panic!("expected attention");
    };
    assert!(
        items
            .iter()
            .any(|a| a.session_id == id && a.request_id.is_some()),
        "{items:?}"
    );

    let respond = |request_id: &str, answer: Answer| Call::CardRespond {
        session_id: id.clone(),
        request_id: request_id.into(),
        answer,
    };
    let allow = Answer::Permission {
        choice: PermissionChoice::Allow,
        message: None,
    };
    // An answer of the wrong kind doesn't fit.
    assert_eq!(
        rig.error(
            d,
            respond(
                "p1",
                Answer::Questions {
                    answers: vec!["A".into()]
                }
            )
        ),
        ErrorCode::Invalid
    );
    assert_eq!(rig.ok(d, respond("p1", allow.clone())), Reply::Done);
    assert_eq!(
        rig.ok(
            d,
            respond(
                "q1",
                Answer::Questions {
                    answers: vec!["B".into()]
                }
            )
        ),
        Reply::Done
    );
    assert_eq!(
        rig.ok(
            d,
            respond(
                "plan1",
                Answer::Plan {
                    approve: true,
                    mode: None,
                    feedback: None
                }
            )
        ),
        Reply::Done
    );
    // A form is checked as the desktop card checks it; the card still waits.
    assert_eq!(
        rig.error(
            d,
            respond(
                "e1",
                Answer::Elicitation {
                    action: ElicitationAction::Accept,
                    content: None
                }
            )
        ),
        ErrorCode::Invalid
    );
    assert_eq!(
        rig.ok(
            d,
            respond(
                "e1",
                Answer::Elicitation {
                    action: ElicitationAction::Accept,
                    content: Some(json!({"repo": "girard"}))
                }
            )
        ),
        Reply::Done
    );
    // A request that can't be read is only allowed where it was made.
    assert_eq!(
        rig.error(d, respond("m1", allow.clone())),
        ErrorCode::Forbidden
    );
    // Answered once: again is a conflict.
    assert_eq!(
        rig.error(d, respond("p1", allow.clone())),
        ErrorCode::Conflict
    );
    assert_eq!(rig.error(d, respond("nope", allow)), ErrorCode::NotFound);

    let (decisions, marks) = rig.cx.update(|cx| {
        let s = session.read(cx);
        let decisions: Vec<Decision> = s
            .record
            .items
            .iter()
            .filter_map(ChatItem::decision)
            .collect();
        (decisions, s.record.remote_marks.clone())
    });
    assert_eq!(
        decisions,
        vec![
            Decision::Allowed,
            Decision::Allowed,
            Decision::Allowed,
            Decision::Allowed,
            Decision::Pending
        ]
    );
    for id in ["p1", "q1", "plan1", "e1"] {
        assert_eq!(marks[id].device, IPHONE, "{id} is marked");
    }
    rig.cx.update(|cx| {
        let s = session.read(cx);
        let ix = s.record.items.find_request("q1").unwrap();
        assert!(matches!(
            s.record.items.get(ix),
            Some(ChatItem::Question { answers, .. }) if answers == &vec![Some("B".to_string())]
        ));
    });
    let activity = rig.activity();
    for what in [
        "Allowed Bash",
        "Answered a question",
        "Approved the plan",
        "Answered github",
    ] {
        assert!(
            activity.contains(&format!("{what} · {IPHONE}")),
            "{what} in {activity:?}"
        );
    }
}

#[::core::prelude::v1::test]
fn a_device_sends_as_the_user_and_stops_the_turn() {
    let seed = Seed::new();
    let id = seed.session("Busy", vec![user("Go")]);
    let phone = paired(IPHONE, Role::Full);
    let mut rig = Rig::start(&[&phone]);
    let d = rig.connect(&phone, 1);
    let session = rig.session(&id);
    rig.cx.update(|cx| {
        session.update(cx, |s, cx| {
            s.ensure_transcript(cx);
            s.preview_arrive(assistant("Working on it"), cx);
        })
    });

    let send = |text: &str| Call::SessionSend {
        session_id: id.clone(),
        text: text.into(),
        images: Vec::new(),
    };
    assert_eq!(rig.error(d, send("  ")), ErrorCode::Invalid);
    assert_eq!(rig.ok(d, send("Also open the PR")), Reply::Done);
    // Mid-turn it waits in the queue, labelled with the device, headed for
    // the agent as the user's own message.
    let queued = rig.cx.update(|cx| session.read(cx).queue.clone());
    let message = queued.last().expect("a queued message");
    assert_eq!(
        message.presentation,
        Some(ChatPresentation::RemoteDevice {
            device: IPHONE.into()
        })
    );
    assert!(
        message
            .text
            .starts_with("[Girard message from the user's device")
    );
    assert!(message.text.ends_with("\nAlso open the PR"));

    assert_eq!(
        rig.ok(
            d,
            Call::SessionStop {
                session_id: id.clone()
            }
        ),
        Reply::Done
    );
    rig.pump_until("the turn to stop", |rig| {
        rig.cx.update(|cx| !session.read(cx).is_busy())
    });
    let activity = rig.activity();
    assert!(activity.contains(&format!("Sent a message · {IPHONE}")));
    assert!(activity.contains(&format!("Stopped · {IPHONE}")));
}

#[::core::prelude::v1::test]
fn a_device_moves_tickets_as_the_board_allows() {
    let seed = Seed::new();
    let ticket = seed.ticket("Queue me", Stage::Backlog);
    let phone = paired(IPHONE, Role::Full);
    let mut rig = Rig::start(&[&phone]);
    let workspace = rig.workspace.clone();
    rig.cx.update(|cx| {
        workspace.update(cx, |w, cx| {
            w.hub
                .update(cx, |h, _| h.seed_usage_preview(providers::CHATGPT_ID));
            cx.notify();
        })
    });
    let d = rig.connect(&phone, 1);

    let Reply::Projects { projects } = rig.ok(d, Call::ProjectsList) else {
        panic!("expected projects");
    };
    assert_eq!(projects[0].folder, "girard");
    let list = Call::TicketsList {
        project_id: seed.project.id.clone(),
        stages: None,
    };
    let Reply::Tickets { tickets } = rig.ok(d, list.clone()) else {
        panic!("expected tickets");
    };
    assert_eq!(tickets.len(), 1);
    assert_eq!(tickets[0].stage, rpc::Stage::Backlog);
    assert!(tickets[0].can_move_to.contains(&rpc::Stage::Todo));
    assert!(!tickets[0].can_move_to.contains(&rpc::Stage::Done));

    let to = |stage| Call::TicketMove {
        ticket_id: ticket.id.clone(),
        stage,
    };
    assert_eq!(rig.ok(d, to(rpc::Stage::Todo)), Reply::Done);
    let stage = rig.cx.update(|cx| {
        workspace
            .read(cx)
            .workflow
            .ticket(&ticket.id)
            .unwrap()
            .stage
    });
    assert_eq!(stage, Stage::Todo);
    // Every connected device hears of it.
    let moved = rig.event(d, "the ticket's change", |e| match e {
        rpc::Event::TicketChanged { ticket: t } if t.id == ticket.id => Some(t.stage),
        _ => None,
    });
    assert_eq!(moved, rpc::Stage::Todo);

    // A column the board doesn't allow is refused, and says why.
    let response = rig.call(d, to(rpc::Stage::Done));
    let error = response.error.expect("refused");
    assert_eq!(error.code, ErrorCode::Conflict);
    assert!(!error.message.is_empty());
    assert_eq!(
        rig.error(
            d,
            Call::TicketMove {
                ticket_id: "nope".into(),
                stage: rpc::Stage::Todo
            }
        ),
        ErrorCode::NotFound
    );
    let activity = rig.activity();
    assert!(activity.contains(&format!("Moved a ticket · {IPHONE}")));
    assert!(activity.contains(&format!("Refused: move a ticket · {IPHONE}")));
}

#[::core::prelude::v1::test]
fn a_device_renames_itself() {
    let ipad = paired("iPad mini", Role::View);
    let mut rig = Rig::start(&[&ipad]);
    let d = rig.connect(&ipad, 2);
    let rename = |name: &str| Call::DeviceRename { name: name.into() };
    // Even a device that only watches may, and the name is trimmed.
    assert_eq!(rig.ok(d, rename("  Kitchen iPad ")), Reply::Done);
    let name = |rig: &mut Rig| {
        rig.cx
            .update(|cx| remote::hub(cx).read(cx).devices()[0].name.clone())
    };
    assert_eq!(name(&mut rig), "Kitchen iPad");
    assert_eq!(rig.error(d, rename("   ")), ErrorCode::Invalid);
    assert_eq!(rig.error(d, rename(&"x".repeat(65))), ErrorCode::Invalid);
    // Nor may it span lines or flip direction to pass for another device.
    assert_eq!(
        rig.error(d, rename("Mac\nRenamed · Jan's iPhone")),
        ErrorCode::Invalid
    );
    assert_eq!(rig.error(d, rename("iPad\u{202E}daPi")), ErrorCode::Invalid);
    assert_eq!(name(&mut rig), "Kitchen iPad");
    let activity = rig.activity();
    assert!(
        activity.contains(&"Renamed · iPad mini".to_string()),
        "{activity:?}"
    );
}

#[::core::prelude::v1::test]
fn a_device_that_only_watches_is_refused_on_the_host() {
    let seed = Seed::new();
    let id = seed.session("Watched", vec![user("Hi")]);
    let ipad = paired("iPad mini", Role::View);
    let mut rig = Rig::start(&[&ipad]);
    let d = rig.connect(&ipad, 2);
    assert_eq!(
        rig.error(
            d,
            Call::SessionSend {
                session_id: id.clone(),
                text: "Hi".into(),
                images: Vec::new(),
            }
        ),
        ErrorCode::Forbidden
    );
    // Reading is fine.
    let Reply::Sessions { sessions } = rig.ok(
        d,
        Call::SessionsList {
            project_id: Some(seed.project.id.clone()),
        },
    ) else {
        panic!("expected sessions");
    };
    assert!(sessions.iter().any(|s| s.id == id));
    assert_eq!(rig.ok(d, Call::Ping), Reply::Pong);
    // Its own push token is the one thing it may change.
    assert_eq!(
        rig.ok(
            d,
            Call::DeviceSetPush {
                apns_token: Some("ab".repeat(32)),
                finished: false,
            }
        ),
        Reply::Done
    );
    let token = rig
        .cx
        .update(|cx| remote::hub(cx).read(cx).devices()[0].apns_token.clone());
    assert_eq!(token, Some("ab".repeat(32)));
    let activity = rig.activity();
    assert!(
        activity.contains(&"Refused: session.send · iPad mini".to_string()),
        "{activity:?}"
    );
    let messages = rig.cx.update(|cx| {
        let session = rig.workspace.read(cx).session_by_id(&id, cx).unwrap();
        session.read(cx).queue.len()
    });
    assert_eq!(messages, 0);
}

/// Draws what remote actions look like in a conversation, to
/// `target/remote-ui-test/`: a message from a phone, a card it allowed,
/// and the phone watching.
#[::core::prelude::v1::test]
#[ignore = "needs a GPU; run to look at the screenshots"]
fn remote_actions_preview() {
    let seed = Seed::new();
    let id = seed.session(
        "Fix the login redirect",
        vec![user("Fix the double redirect after login.")],
    );
    let phone = paired(IPHONE, Role::Full);
    let mut rig = Rig::start_rendered(&[&phone]);
    let d = rig.connect(&phone, 1);
    let (session, handle, workspace) = (rig.session(&id), rig.handle, rig.workspace.clone());
    rig.cx
        .update_window(handle, |_, window, cx| {
            workspace.update(cx, |w, cx| w.activate(session.clone(), window, cx))
        })
        .unwrap();
    rig.cx.update(|cx| {
        session.update(cx, |s, cx| {
            s.ensure_transcript(cx);
            s.preview_arrive(
                ChatItem::Permission {
                    request_id: "p1".into(),
                    tool_name: "Bash".into(),
                    input: json!({"command": "cargo nextest run -p auth"}),
                    reason: None,
                    suggestions: serde_json::Value::Null,
                    mcp_server: None,
                    decision: Decision::Pending,
                },
                cx,
            );
        })
    });
    rig.ok(
        d,
        Call::CardRespond {
            session_id: id.clone(),
            request_id: "p1".into(),
            answer: Answer::Permission {
                choice: PermissionChoice::Allow,
                message: None,
            },
        },
    );
    // What delivering a message from the phone adds once the turn is over.
    let message = super::peers::peer_message(
        crate::local_server::Sender::Remote { device: IPHONE },
        "Tests pass. Also add a regression test for the double redirect, then open the PR.",
    );
    rig.cx.update(|cx| {
        session.update(cx, |s, cx| {
            s.preview_arrive(
                ChatItem::User {
                    text: message.text,
                    presentation: message.presentation,
                    attachments: Vec::new(),
                    at: None,
                },
                cx,
            );
            s.preview_arrive(
                assistant("I’ll add a test that follows two redirects in a row."),
                cx,
            );
        })
    });
    rig.ok(
        d,
        Call::SessionSubscribe {
            session_id: id.clone(),
            from_ix: None,
            limit: None,
        },
    );
    let output = preview_output("remote-ui-test");
    for _ in 0..2 {
        rig.cx.run_until_parked();
        rig.cx.redraw(handle);
    }
    rig.cx.save_shot(handle, output.join("transcript.png"));
}

#[::core::prelude::v1::test]
fn a_rewound_transcript_tells_the_device_its_new_length() {
    let seed = Seed::new();
    let id = seed.session(
        "Rewound",
        vec![
            user("One"),
            assistant("Two"),
            user("Three"),
            assistant("Four"),
        ],
    );
    let phone = paired(IPHONE, Role::Full);
    let mut rig = Rig::start(&[&phone]);
    let d = rig.connect(&phone, 1);
    rig.ok(
        d,
        Call::SessionSubscribe {
            session_id: id.clone(),
            from_ix: None,
            limit: None,
        },
    );
    let session = rig.session(&id);
    rig.cx.update(|cx| {
        session.update(cx, |s, cx| {
            s.record.items.truncate(2);
            cx.notify();
        })
    });
    let total = rig.event(d, "the new length", |e| match e {
        rpc::Event::Items { total, .. } => *total,
        _ => None,
    });
    assert_eq!(total, 2);
}

#[::core::prelude::v1::test]
fn pausing_remote_control_ends_every_subscription() {
    let seed = Seed::new();
    let id = seed.session("Watched", vec![user("Hi")]);
    let phone = paired(IPHONE, Role::Full);
    let mut rig = Rig::start(&[&phone]);
    let d = rig.connect(&phone, 3);
    rig.ok(
        d,
        Call::SessionSubscribe {
            session_id: id.clone(),
            from_ix: None,
            limit: None,
        },
    );
    assert_eq!(rig.watchers(&id).len(), 1);
    rig.cx
        .update(|cx| remote::hub(cx).update(cx, |hub, cx| hub.set_paused(true, cx).unwrap()));
    rig.pump_until("the subscription to go", |rig| rig.watchers(&id).is_empty());
}

// MARK: Pushes

/// A device with an APNs token and the push key only it and the host know.
fn with_push(mut paired: Paired, token: char) -> Paired {
    paired.device.apns_token = Some(token.to_string().repeat(64));
    paired
}

fn push_key(paired: &Paired) -> [u8; 32] {
    [paired.device.name.len() as u8; 32]
}

/// One push the host handed the relay.
#[derive(Debug)]
struct SentPush {
    id: u64,
    token: String,
    sealed: Vec<u8>,
    collapse_id: Option<String>,
}

impl Rig {
    /// Gives the hub the devices' push keys, and keeps the session out of
    /// view so pushes aren't skipped for it.
    fn ready_for_pushes(&mut self, devices: &[&Paired]) {
        let keys: Vec<(String, [u8; 32])> = devices
            .iter()
            .map(|d| (d.device.device_id.clone(), push_key(d)))
            .collect();
        let workspace = self.workspace.clone();
        self.cx.update(|cx| {
            remote::hub(cx).update(cx, |hub, _| {
                for (id, key) in keys {
                    hub.set_push_key_for_test(&id, key);
                }
            });
            workspace.update(cx, |w, _| w.active = None);
        });
        self.pump_until("the relay to be ready", |rig| {
            rig.cx.update(|cx| remote::hub(cx).read(cx).wants_pushes())
        });
    }

    /// Loads `id`'s transcript, as opening it would.
    fn open_transcript(&mut self, id: &str) -> Entity<Session> {
        let session = self.session(id);
        self.cx
            .update(|cx| session.update(cx, |s, cx| s.ensure_transcript(cx)));
        self.step();
        session
    }

    fn arrive(&mut self, session: &Entity<Session>, item: ChatItem) {
        self.cx
            .update(|cx| session.update(cx, |s, cx| s.preview_arrive(item, cx)));
    }

    /// The pushes sent while the app settles.
    fn pushes(&mut self) -> Vec<SentPush> {
        let mut pushes = Vec::new();
        for _ in 0..10 {
            let (_, controls) = self.step();
            for text in controls {
                if let Ok(remote_protocol::relay::ClientMessage::Push {
                    id,
                    apns_token,
                    sealed,
                    collapse_id,
                }) = serde_json::from_str(&text)
                {
                    pushes.push(SentPush {
                        id,
                        token: apns_token,
                        sealed,
                        collapse_id,
                    });
                }
            }
        }
        pushes
    }

    fn token(&mut self, paired: &Paired) -> Option<String> {
        let id = paired.device.device_id.clone();
        self.cx.update(|cx| {
            remote::hub(cx)
                .read(cx)
                .devices()
                .iter()
                .find(|d| d.device_id == id)
                .and_then(|d| d.apns_token.clone())
        })
    }
}

fn permission(request_id: &str) -> ChatItem {
    ChatItem::Permission {
        request_id: request_id.into(),
        tool_name: "Bash".into(),
        input: json!({"command": "cargo nextest run -p auth"}),
        reason: None,
        suggestions: serde_json::Value::Null,
        mcp_server: None,
        decision: Decision::Pending,
    }
}

fn token_of(paired: &Paired) -> String {
    paired.device.apns_token.clone().unwrap()
}

#[::core::prelude::v1::test]
fn a_new_card_pushes_each_device_once_sealed_with_its_key() {
    use remote_protocol::push::{self, PushBody};
    let seed = Seed::new();
    let id = seed.session("Fix the login redirect", vec![user("Go")]);
    let phone = with_push(paired(IPHONE, Role::Full), 'a');
    let ipad = with_push(paired("iPad mini", Role::View), 'b');
    let mut rig = Rig::start(&[&phone, &ipad]);
    rig.ready_for_pushes(&[&phone, &ipad]);
    let session = rig.open_transcript(&id);

    rig.arrive(&session, permission("p1"));
    let pushes = rig.pushes();
    assert_eq!(pushes.len(), 2, "{pushes:?}");
    for device in [&phone, &ipad] {
        let sent = pushes
            .iter()
            .find(|p| p.token == token_of(device))
            .expect("a push to each device");
        assert_eq!(sent.collapse_id.as_deref(), Some(id.as_str()));
        assert_eq!(
            push::open(&push_key(device), &sent.sealed).unwrap(),
            PushBody {
                session_id: id.clone(),
                project: "Girard".into(),
                title: "Fix the login redirect".into(),
                kind: rpc::AttentionKind::Permission,
                request_id: Some("p1".into()),
                text: "Asks to use Bash.".into(),
            }
        );
        assert!(push::open(&[0; 32], &sent.sealed).is_err());
    }

    // The session changes while the same card waits: no second push.
    rig.arrive(&session, assistant("Still waiting"));
    assert!(rig.pushes().is_empty());

    // Another card while the first waits pushes again.
    rig.arrive(
        &session,
        ChatItem::Plan {
            request_id: "plan1".into(),
            input: json!({"plan": "1. Do it"}),
            decision: Decision::Pending,
        },
    );
    let pushes = rig.pushes();
    assert_eq!(pushes.len(), 2);
    let body = push::open(
        &push_key(&phone),
        &pushes
            .iter()
            .find(|p| p.token == token_of(&phone))
            .unwrap()
            .sealed,
    )
    .unwrap();
    assert_eq!(body.kind, rpc::AttentionKind::Plan);
}

#[::core::prelude::v1::test]
fn a_device_that_has_the_session_open_gets_no_push() {
    let seed = Seed::new();
    let id = seed.session("Watched", vec![user("Go")]);
    let phone = with_push(paired(IPHONE, Role::Full), 'a');
    let ipad = with_push(paired("iPad mini", Role::View), 'b');
    let mut rig = Rig::start(&[&phone, &ipad]);
    rig.ready_for_pushes(&[&phone, &ipad]);
    let d = rig.connect(&phone, 1);
    rig.ok(
        d,
        Call::SessionSubscribe {
            session_id: id.clone(),
            from_ix: None,
            limit: None,
        },
    );
    let session = rig.open_transcript(&id);
    rig.arrive(&session, permission("p1"));
    let pushes = rig.pushes();
    let tokens: Vec<&str> = pushes.iter().map(|p| p.token.as_str()).collect();
    assert_eq!(tokens, vec![token_of(&ipad).as_str()]);
}

#[::core::prelude::v1::test]
fn finished_turns_push_only_where_asked_and_switches_are_respected() {
    use remote_protocol::push;
    let seed = Seed::new();
    let id = seed.session("Busy", vec![user("Go")]);
    let phone = with_push(paired(IPHONE, Role::Full), 'a');
    let ipad = with_push(paired("iPad mini", Role::View), 'b');
    let mut rig = Rig::start(&[&phone, &ipad]);
    rig.ready_for_pushes(&[&phone, &ipad]);
    // The phone asks for finished turns too.
    let d = rig.connect(&phone, 1);
    rig.ok(
        d,
        Call::DeviceSetPush {
            apns_token: Some(token_of(&phone)),
            finished: true,
        },
    );
    let session = rig.open_transcript(&id);

    rig.arrive(&session, assistant("Working on it"));
    assert!(rig.pushes().is_empty());
    rig.cx
        .update(|cx| session.update(cx, |s, cx| s.request_stop(cx)));
    let pushes = rig.pushes();
    assert!(rig.cx.update(|cx| !session.read(cx).is_busy()));
    assert_eq!(pushes.len(), 1, "{pushes:?}");
    assert_eq!(pushes[0].token, token_of(&phone));
    let body = push::open(&push_key(&phone), &pushes[0].sealed).unwrap();
    assert_eq!(body.kind, rpc::AttentionKind::Finished);
    assert_eq!(body.text, "Working on it");

    // Desktop notifications off: nothing.
    rig.cx.update(|cx| {
        cx.set_global(crate::notifications::NotificationPrefs {
            enabled: false,
            ..Default::default()
        })
    });
    rig.arrive(&session, permission("p1"));
    assert!(rig.pushes().is_empty());

    // Back on, with the phone's own switch off: only the iPad.
    rig.cx.update(|cx| {
        cx.set_global(crate::notifications::NotificationPrefs::default());
        let id = phone.device.device_id.clone();
        remote::hub(cx).update(cx, |hub, cx| hub.set_push_enabled(&id, false, cx));
    });
    rig.arrive(&session, permission("p2"));
    let tokens: Vec<String> = rig.pushes().into_iter().map(|p| p.token).collect();
    assert_eq!(tokens, vec![token_of(&ipad)]);
}

#[::core::prelude::v1::test]
fn a_dead_token_is_dropped() {
    let seed = Seed::new();
    let id = seed.session("Cards", vec![user("Go")]);
    let phone = with_push(paired(IPHONE, Role::Full), 'a');
    let ipad = with_push(paired("iPad mini", Role::View), 'b');
    let mut rig = Rig::start(&[&phone, &ipad]);
    rig.ready_for_pushes(&[&phone, &ipad]);
    let session = rig.open_transcript(&id);
    rig.arrive(&session, permission("p1"));
    let pushes = rig.pushes();
    let sent_to = |token: String| pushes.iter().find(|p| p.token == token).unwrap().id;
    let (to_phone, to_ipad) = (sent_to(token_of(&phone)), sent_to(token_of(&ipad)));

    // A refusal that isn't about the token keeps it.
    rig.relay(RelayMessage::PushResult {
        id: to_ipad,
        ok: false,
        reason: Some("TooManyRequests".into()),
    });
    rig.relay(RelayMessage::PushResult {
        id: to_phone,
        ok: false,
        reason: Some("Unregistered".into()),
    });
    rig.pump_until("the token to go", |rig| rig.token(&phone).is_none());
    assert_eq!(rig.token(&ipad), Some(token_of(&ipad)));
    assert!(
        rig.activity()
            .contains(&format!("Push token dropped · {IPHONE}"))
    );

    // Only the iPad hears of the next card; its token turns out bad too.
    rig.arrive(&session, permission("p2"));
    let pushes = rig.pushes();
    assert_eq!(pushes.len(), 1);
    rig.relay(RelayMessage::PushResult {
        id: pushes[0].id,
        ok: false,
        reason: Some("BadDeviceToken".into()),
    });
    rig.pump_until("the iPad's token to go", |rig| rig.token(&ipad).is_none());

    // Revoking forgets the push key along with the device.
    let phone_id = phone.device.device_id.clone();
    rig.cx.update(|cx| {
        remote::hub(cx).update(cx, |hub, cx| {
            assert!(hub.has_push_key(&phone_id));
            hub.revoke(&phone_id, cx);
            assert!(!hub.has_push_key(&phone_id));
        })
    });
}

#[::core::prelude::v1::test]
fn a_card_that_arrives_as_the_transcript_is_read_pushes() {
    let seed = Seed::new();
    let id = seed.session("Woken", vec![user("Go")]);
    let phone = with_push(paired(IPHONE, Role::Full), 'a');
    let mut rig = Rig::start(&[&phone]);
    rig.ready_for_pushes(&[&phone]);
    let session = rig.session(&id);
    // Put away, as an idle session is.
    rig.cx
        .update(|cx| session.update(cx, |s, cx| s.unload_transcript(cx)));
    rig.step();
    let session = rig.session(&id);
    assert!(
        rig.cx
            .update(|cx| !session.read(cx).record.items.is_loaded())
    );
    // Loaded and asked in one change: the card is new all the same.
    rig.cx.update(|cx| {
        session.update(cx, |s, cx| {
            s.ensure_transcript(cx);
            s.preview_arrive(permission("p1"), cx);
        })
    });
    let tokens: Vec<String> = rig.pushes().into_iter().map(|p| p.token).collect();
    assert_eq!(tokens, vec![token_of(&phone)]);
}

// MARK: Protocol 1.4

/// The smallest header `imagesize` reads: a 1×1 PNG.
fn png() -> Vec<u8> {
    let mut bytes = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
    bytes.extend([0, 0, 0, 13]);
    bytes.extend(*b"IHDR");
    bytes.extend([0, 0, 0, 1, 0, 0, 0, 1, 8, 6, 0, 0, 0]);
    bytes.extend([0, 0, 0, 0]);
    bytes
}

fn upload() -> rpc::ImageUpload {
    rpc::ImageUpload {
        mime: "image/png".into(),
        data: png(),
    }
}

impl Rig {
    /// Connects the provider the seeded setup uses, so tickets can queue
    /// and their agents start, whether or not the CLI is installed here.
    fn connect_provider(&mut self) {
        crate::harnesses::pretend_installed(agent_core::HarnessKind::Codex);
        let workspace = self.workspace.clone();
        self.cx.update(|cx| {
            workspace.update(cx, |w, cx| {
                w.hub
                    .update(cx, |h, _| h.seed_usage_preview(providers::CHATGPT_ID));
                cx.notify();
            })
        });
    }

    fn ticket(&mut self, id: &str) -> Option<Ticket> {
        let workspace = self.workspace.clone();
        self.cx
            .update(|cx| workspace.read(cx).workflow.ticket(id).cloned())
    }
}

#[::core::prelude::v1::test]
fn a_device_adds_reads_edits_and_deletes_tickets() {
    let seed = Seed::new();
    std::fs::create_dir_all(&seed.project.path).unwrap();
    let git = std::process::Command::new("git")
        .args(["init", "-q"])
        .current_dir(&seed.project.path)
        .status()
        .unwrap();
    assert!(git.success());
    let started = seed.ticket("Started", Stage::InProgress);
    let phone = paired(IPHONE, Role::Full);
    let mut rig = Rig::start(&[&phone]);
    rig.connect_provider();
    let d = rig.connect(&phone, 1);
    let create = |title: &str, stage, images| Call::TicketCreate {
        project_id: seed.project.id.clone(),
        title: title.into(),
        description: Some("  Answer reviews on the phone.  ".into()),
        stage,
        images,
        setup: None,
    };

    assert_eq!(
        rig.error(d, create(" ", rpc::Stage::Backlog, vec![])),
        ErrorCode::Invalid
    );
    assert_eq!(
        rig.error(d, create("Late", rpc::Stage::Done, vec![])),
        ErrorCode::Invalid
    );
    let bad = rpc::ImageUpload {
        mime: "image/gif".into(),
        data: png(),
    };
    assert_eq!(
        rig.error(d, create("Gif", rpc::Stage::Backlog, vec![bad])),
        ErrorCode::Invalid
    );
    assert_eq!(
        rig.error(d, create("Many", rpc::Stage::Backlog, vec![upload(); 5])),
        ErrorCode::Invalid
    );

    let Reply::Ticket { ticket, notice } = rig.ok(
        d,
        create("Phone reviews", rpc::Stage::Backlog, vec![upload()]),
    ) else {
        panic!("expected a ticket");
    };
    assert_eq!((ticket.stage, notice), (rpc::Stage::Backlog, None));
    let saved = rig.ticket(&ticket.id).expect("the ticket is on the board");
    assert_eq!(saved.prompt, "Answer reviews on the phone.");
    assert_eq!(saved.attachments.len(), 1);
    assert_eq!(saved.attachments[0].name, "Photo.png");

    let Reply::TicketDetail(detail) = rig.ok(
        d,
        Call::TicketGet {
            ticket_id: ticket.id.clone(),
        },
    ) else {
        panic!("expected details");
    };
    assert_eq!(detail.description, "Answer reviews on the phone.");
    assert_eq!(
        detail.attachments,
        [rpc::AttachmentInfo {
            name: "Photo.png".into(),
            image: true
        }]
    );
    assert!(detail.editable);
    assert_eq!(detail.delete_block, None);

    let Reply::File { name, mime, data } = rig.ok(
        d,
        Call::TicketAttachment {
            ticket_id: ticket.id.clone(),
            name: "Photo.png".into(),
        },
    ) else {
        panic!("expected a file");
    };
    assert_eq!((name.as_str(), mime.as_str()), ("Photo.png", "image/png"));
    assert_eq!(data, png());

    let edit = |title: Option<&str>, remove: Vec<String>| Call::TicketEdit {
        ticket_id: ticket.id.clone(),
        title: title.map(str::to_string),
        description: None,
        add_images: vec![],
        remove,
        setup: None,
    };
    assert_eq!(
        rig.error(d, edit(None, vec!["Nope.png".into()])),
        ErrorCode::NotFound
    );
    let Reply::Ticket { ticket: edited, .. } =
        rig.ok(d, edit(Some("Reviews on iOS"), vec!["Photo.png".into()]))
    else {
        panic!("expected a ticket");
    };
    assert_eq!(edited.title, "Reviews on iOS");
    assert!(rig.ticket(&ticket.id).unwrap().attachments.is_empty());

    // To Do queues it, as the quick ticket bar's Ctrl+Enter does, or says
    // why it stayed in the Backlog (no harness installed here).
    let Reply::Ticket {
        ticket: queued,
        notice,
    } = rig.ok(d, create("Queued", rpc::Stage::Todo, vec![]))
    else {
        panic!("expected a ticket");
    };
    match (queued.stage, notice) {
        (rpc::Stage::Todo, None) | (rpc::Stage::Backlog, Some(_)) => {}
        other => panic!("unexpected {other:?}"),
    }
    // A started ticket no longer takes edits.
    assert_eq!(
        rig.error(d, edit(Some("x"), vec![]).with_ticket(&started.id)),
        ErrorCode::Conflict
    );

    assert_eq!(
        rig.ok(
            d,
            Call::TicketDelete {
                ticket_id: ticket.id.clone()
            }
        ),
        Reply::Done
    );
    assert!(rig.ticket(&ticket.id).is_none());
    assert_eq!(
        rig.error(
            d,
            Call::TicketGet {
                ticket_id: ticket.id.clone()
            }
        ),
        ErrorCode::NotFound
    );
    let activity = rig.activity();
    for what in ["Added a ticket", "Edited a ticket", "Deleted a ticket"] {
        assert!(
            activity.contains(&format!("{what} · {IPHONE}")),
            "{what}: {activity:?}"
        );
    }
}

trait WithTicket {
    fn with_ticket(self, id: &str) -> Self;
}

impl WithTicket for Call {
    fn with_ticket(mut self, id: &str) -> Self {
        if let Call::TicketEdit { ticket_id, .. } = &mut self {
            *ticket_id = id.into();
        }
        self
    }
}

fn findings() -> Vec<store::ReviewItem> {
    vec![
        store::ReviewItem {
            checked: true,
            text: "The redirect drops the query string".into(),
            severity: Some("high".into()),
        },
        store::ReviewItem {
            checked: true,
            text: "Rename route".into(),
            severity: Some("low".into()),
        },
    ]
}

#[::core::prelude::v1::test]
fn a_device_answers_a_code_review_checklist() {
    let seed = Seed::new();
    let mut ticket = seed.ticket("Reviewed", Stage::CodeReview);
    ticket.prepared = true;
    ticket.save().unwrap();
    let phone = paired(IPHONE, Role::Full);
    let mut rig = Rig::start(&[&phone]);
    rig.connect_provider();
    let d = rig.connect(&phone, 1);
    let session = rig.session(&ticket.session_id);
    rig.cx.update(|cx| {
        session.update(cx, |s, cx| {
            s.ensure_transcript(cx);
            s.add_review_findings("Claude Code".into(), findings(), cx);
        })
    });
    let ix = rig
        .cx
        .update(|cx| session.read(cx).pending_review().unwrap());
    let request_id = format!("review:{ix}");

    // It waits for the user, as a review, though the session is idle.
    let Reply::Attention { items } = rig.ok(d, Call::AttentionList) else {
        panic!("expected attention");
    };
    let waiting = items
        .iter()
        .find(|a| a.session_id == ticket.session_id)
        .expect("the review waits");
    assert_eq!(waiting.kind, rpc::AttentionKind::Review);
    assert_eq!(waiting.request_id.as_deref(), Some(request_id.as_str()));
    assert_eq!(waiting.text, "2 findings to review");

    let Reply::Snapshot(snapshot) = rig.ok(
        d,
        Call::SessionSubscribe {
            session_id: ticket.session_id.clone(),
            from_ix: None,
            limit: None,
        },
    ) else {
        panic!("expected a snapshot");
    };
    let review = snapshot
        .items
        .iter()
        .find_map(|item| match item {
            RemoteItem::Review {
                request_id,
                findings,
                decision,
                ..
            } => Some((request_id.clone(), findings.len(), *decision)),
            _ => None,
        })
        .expect("the checklist");
    assert_eq!(review, (request_id.clone(), 2, rpc::Decision::Pending));

    // The agent is at work, so the findings wait in its queue.
    rig.cx
        .update(|cx| session.update(cx, |s, cx| s.preview_arrive(assistant("Working"), cx)));
    let respond = |answer| Call::CardRespond {
        session_id: ticket.session_id.clone(),
        request_id: request_id.clone(),
        answer,
    };
    assert_eq!(
        rig.error(
            d,
            respond(Answer::Questions {
                answers: vec!["x".into()]
            })
        ),
        ErrorCode::Invalid
    );
    let answer = Answer::Review {
        findings: vec![
            rpc::ReviewFinding {
                checked: true,
                text: "Keep the query string when redirecting".into(),
                severity: Some("high".into()),
            },
            rpc::ReviewFinding {
                checked: false,
                text: "Rename route".into(),
                severity: Some("low".into()),
            },
            rpc::ReviewFinding {
                checked: true,
                text: "Add a test for it".into(),
                severity: None,
            },
        ],
        send: true,
    };
    assert_eq!(rig.ok(d, respond(answer.clone())), Reply::Done);
    let (decision, queued) = rig.cx.update(|cx| {
        let s = session.read(cx);
        let decision = match s.record.items.get(ix) {
            Some(ChatItem::ReviewFindings {
                decision, findings, ..
            }) => {
                assert_eq!(findings.len(), 3);
                *decision
            }
            _ => panic!("no checklist"),
        };
        (decision, s.queue.last().cloned())
    });
    assert_eq!(decision, Decision::Allowed);
    let queued = queued.expect("the findings go to the agent");
    assert_eq!(queued.presentation, Some(ChatPresentation::ReviewFindings));
    assert!(
        queued
            .text
            .contains("Keep the query string when redirecting")
    );
    assert!(queued.text.contains("Add a test for it"));
    assert!(!queued.text.contains("Rename route"));
    // Answered once.
    assert_eq!(rig.error(d, respond(answer)), ErrorCode::Conflict);
    assert!(
        rig.activity()
            .contains(&format!("Sent 2 review findings to the agent · {IPHONE}"))
    );
}

#[::core::prelude::v1::test]
fn a_device_dismisses_a_code_review() {
    let seed = Seed::new();
    let mut ticket = seed.ticket("Reviewed", Stage::CodeReview);
    ticket.prepared = true;
    ticket.save().unwrap();
    let phone = paired(IPHONE, Role::Full);
    let mut rig = Rig::start(&[&phone]);
    let d = rig.connect(&phone, 1);
    let session = rig.session(&ticket.session_id);
    rig.cx.update(|cx| {
        session.update(cx, |s, cx| {
            s.ensure_transcript(cx);
            s.add_review_findings("Codex".into(), findings(), cx);
        })
    });
    let ix = rig
        .cx
        .update(|cx| session.read(cx).pending_review().unwrap());
    let answer = Answer::Review {
        findings: vec![],
        send: false,
    };
    let call = Call::CardRespond {
        session_id: ticket.session_id.clone(),
        request_id: format!("review:{ix}"),
        answer,
    };
    assert_eq!(rig.ok(d, call), Reply::Done);
    let (decision, queued) = rig.cx.update(|cx| {
        let s = session.read(cx);
        let decision = match s.record.items.get(ix) {
            Some(ChatItem::ReviewFindings { decision, .. }) => Some(*decision),
            _ => None,
        };
        (decision, s.queue.len())
    });
    assert_eq!((decision, queued), (Some(Decision::Denied), 0));
    let Reply::Attention { items } = rig.ok(d, Call::AttentionList) else {
        panic!("expected attention");
    };
    assert!(items.iter().all(|a| a.session_id != ticket.session_id));
    assert!(
        rig.activity()
            .contains(&format!("Dismissed a code review · {IPHONE}"))
    );
}

#[::core::prelude::v1::test]
fn a_device_switches_a_sessions_mode_and_model_as_the_pickers_allow() {
    let seed = Seed::new();
    let id = seed.session("Chat", vec![user("Hi")]);
    let phone = paired(IPHONE, Role::Full);
    let mut rig = Rig::start(&[&phone]);
    rig.connect_provider();
    let d = rig.connect(&phone, 1);
    let options = |rig: &mut Rig| match rig.ok(
        d,
        Call::SessionOptions {
            session_id: id.clone(),
        },
    ) {
        Reply::SessionOptions(options) => options,
        other => panic!("expected options, got {other:?}"),
    };
    let first = options(&mut rig);
    assert_eq!(first.mode, "auto");
    assert_eq!((first.model_locked, first.mode_locked), (None, None));
    let other = first
        .modes
        .iter()
        .find(|m| m.id != "auto")
        .expect("another mode")
        .id
        .clone();
    let configure = |model: Option<rpc::ModelRef>, mode: Option<&str>| Call::SessionConfigure {
        session_id: id.clone(),
        model,
        mode: mode.map(str::to_string),
    };
    assert_eq!(
        rig.error(d, configure(None, Some("warp"))),
        ErrorCode::Invalid
    );
    assert_eq!(rig.ok(d, configure(None, Some(&other))), Reply::Done);
    let session = rig.session(&id);
    assert_eq!(
        rig.cx
            .update(|cx| session.read(cx).record.setup.mode.clone()),
        other
    );
    let nowhere = rpc::ModelRef {
        provider: "nowhere".into(),
        id: "nothing".into(),
    };
    assert_eq!(
        rig.error(d, configure(Some(nowhere.clone()), None)),
        ErrorCode::Invalid
    );
    if let Some(model) = first.models.iter().find(|m| {
        Some(&rpc::ModelRef {
            provider: m.provider.clone(),
            id: m.id.clone(),
        }) != first.model.as_ref()
    }) {
        let pick = rpc::ModelRef {
            provider: model.provider.clone(),
            id: model.id.clone(),
        };
        assert_eq!(rig.ok(d, configure(Some(pick), None)), Reply::Done);
        assert_eq!(
            rig.cx
                .update(|cx| session.read(cx).record.setup.model.clone()),
            Some(model.id.clone())
        );
    }

    // An agent sets the model, and planning keeps plan mode.
    rig.cx.update(|cx| {
        session.update(cx, |s, _| {
            s.record.setup.agent = Some("reviewer".into());
            s.record.ticket = Some(crate::session::TicketPhase::Planning);
        })
    });
    let locked = options(&mut rig);
    assert!(locked.model_locked.is_some());
    assert!(locked.mode_locked.is_some());
    assert_eq!(
        rig.error(d, configure(Some(nowhere), None)),
        ErrorCode::Forbidden
    );
    assert_eq!(
        rig.error(d, configure(None, Some("auto"))),
        ErrorCode::Forbidden
    );
}

#[::core::prelude::v1::test]
fn a_device_sends_pictures_with_a_message() {
    let seed = Seed::new();
    let id = seed.session("Busy", vec![user("Go")]);
    let phone = paired(IPHONE, Role::Full);
    let ipad = paired("iPad mini", Role::View);
    let mut rig = Rig::start(&[&phone, &ipad]);
    let d = rig.connect(&phone, 1);
    let session = rig.session(&id);
    rig.cx.update(|cx| {
        session.update(cx, |s, cx| {
            s.ensure_transcript(cx);
            s.preview_arrive(assistant("Working on it"), cx);
        })
    });
    let send = |text: &str, images| Call::SessionSend {
        session_id: id.clone(),
        text: text.into(),
        images,
    };
    assert_eq!(
        rig.error(d, send("Look", vec![upload(); 5])),
        ErrorCode::Invalid
    );
    let broken = rpc::ImageUpload {
        mime: "image/png".into(),
        data: b"not a picture".to_vec(),
    };
    assert_eq!(rig.error(d, send("Look", vec![broken])), ErrorCode::Invalid);
    // A picture alone is a message.
    assert_eq!(rig.ok(d, send("", vec![upload()])), Reply::Done);
    let queued = rig.cx.update(|cx| session.read(cx).queue.last().cloned());
    let queued = queued.expect("a queued message");
    assert_eq!(queued.attachments.len(), 1);
    assert!(matches!(
        queued.attachments[0],
        store::SavedAttachment::Image(_)
    ));
    assert!(
        rig.activity()
            .contains(&format!("Sent a message with 1 picture · {IPHONE}"))
    );

    // A device that only watches may read tickets, never write them.
    let v = rig.connect(&ipad, 2);
    assert_eq!(
        rig.error(
            v,
            Call::TicketCreate {
                project_id: seed.project.id.clone(),
                title: "No".into(),
                description: None,
                stage: rpc::Stage::Backlog,
                images: vec![],
                setup: None,
            }
        ),
        ErrorCode::Forbidden
    );
    assert_eq!(
        rig.error(
            v,
            Call::TicketGet {
                ticket_id: "missing".into()
            }
        ),
        ErrorCode::NotFound
    );
}

/// A picture in `format`.
fn picture(width: u32, height: u32, format: image::ImageFormat) -> Vec<u8> {
    let mut out = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgb8(image::RgbImage::new(width, height))
        .write_to(&mut out, format)
        .unwrap();
    out.into_inner()
}

#[::core::prelude::v1::test]
fn a_file_named_twice_is_removed_once() {
    let seed = Seed::new();
    let phone = paired(IPHONE, Role::Full);
    let mut rig = Rig::start(&[&phone]);
    let d = rig.connect(&phone, 1);
    let Reply::Ticket { ticket, .. } = rig.ok(
        d,
        Call::TicketCreate {
            project_id: seed.project.id.clone(),
            title: "Photo".into(),
            description: None,
            stage: rpc::Stage::Backlog,
            images: vec![upload()],
            setup: None,
        },
    ) else {
        panic!("expected a ticket");
    };
    rig.ok(
        d,
        Call::TicketEdit {
            ticket_id: ticket.id.clone(),
            title: None,
            description: None,
            add_images: vec![],
            remove: vec!["Photo.png".into(); 2],
            setup: None,
        },
    );
    assert!(rig.ticket(&ticket.id).unwrap().attachments.is_empty());
}

#[::core::prelude::v1::test]
fn a_devices_pictures_are_stored_by_their_bytes_in_a_size_models_take() {
    let seed = Seed::new();
    let id = seed.session("Busy", vec![user("Go")]);
    let phone = paired(IPHONE, Role::Full);
    let mut rig = Rig::start(&[&phone]);
    let d = rig.connect(&phone, 1);
    let session = rig.session(&id);
    rig.cx
        .update(|cx| session.update(cx, |s, cx| s.preview_arrive(assistant("Working"), cx)));
    let images = [
        picture(8, 8, image::ImageFormat::Jpeg),
        picture(4000, 100, image::ImageFormat::Png),
    ]
    .map(|data| rpc::ImageUpload {
        mime: "image/png".into(),
        data,
    });
    rig.ok(
        d,
        Call::SessionSend {
            session_id: id.clone(),
            text: "Look".into(),
            images: images.into(),
        },
    );
    let queued = rig.cx.update(|cx| session.read(cx).queue.last().cloned());
    let sent = queued.expect("a queued message").attachments;
    let agent_core::Attachment::Image { media_type, .. } = sent[0].to_agent() else {
        panic!("expected a picture");
    };
    assert_eq!(media_type, "image/jpeg");
    let store::SavedAttachment::Image(large) = &sent[1] else {
        panic!("expected a picture");
    };
    assert_eq!((large.width, large.height), (2000, 50));
}

#[::core::prelude::v1::test]
fn a_mode_has_to_suit_the_model_set_with_it() {
    let seed = Seed::new();
    let id = seed.session("Chat", vec![user("Hi")]);
    let phone = paired(IPHONE, Role::Full);
    let mut rig = Rig::start(&[&phone]);
    let modes = harnesses::modes_for(agent_core::HarnessKind::Codex, &[]);
    let other = modes.iter().find(|m| m.id != "auto").unwrap().id.clone();
    let mut picky = agent_core::ModelInfo::new("picky", "Picky");
    picky.unsupported_modes = vec![other.clone()];
    let models = vec![agent_core::ModelInfo::new("gpt-5.4", "GPT-5.4"), picky];
    let workspace = rig.workspace.clone();
    rig.cx.update(|cx| {
        workspace.update(cx, |w, cx| {
            w.hub
                .update(cx, |h, _| h.seed_models(providers::CHATGPT_ID, models))
        })
    });
    let d = rig.connect(&phone, 1);
    let session = rig.session(&id);
    let configure = |model: Option<&str>, mode: &str| Call::SessionConfigure {
        session_id: id.clone(),
        model: model.map(|id| rpc::ModelRef {
            provider: providers::CHATGPT_ID.into(),
            id: id.into(),
        }),
        mode: Some(mode.into()),
    };
    let current = |rig: &mut Rig| {
        rig.cx.update(|cx| {
            let setup = &session.read(cx).record.setup;
            (setup.model.clone().unwrap(), setup.mode.clone())
        })
    };
    // Refused, with nothing changed; also when it's in that mode already.
    assert_eq!(
        rig.error(d, configure(Some("picky"), &other)),
        ErrorCode::Invalid
    );
    assert_eq!(current(&mut rig), ("gpt-5.4".into(), "auto".into()));
    rig.ok(d, configure(None, &other));
    assert_eq!(
        rig.error(d, configure(Some("picky"), &other)),
        ErrorCode::Invalid
    );
    assert_eq!(current(&mut rig), ("gpt-5.4".into(), other.clone()));
    // One that suits it goes through with the model.
    rig.ok(d, configure(Some("picky"), "auto"));
    assert_eq!(current(&mut rig), ("picky".into(), "auto".into()));
    // And back, to a mode only the model being switched to takes.
    rig.ok(d, configure(Some("gpt-5.4"), &other));
    assert_eq!(current(&mut rig), ("gpt-5.4".into(), other));
}

/// A ticket with a review waiting in its chat: its session, the
/// checklist's item, and the answer sending one reworded finding.
fn waiting_review(rig: &mut Rig, ticket: &Ticket) -> (Entity<Session>, usize, Call) {
    let session = rig.session(&ticket.session_id);
    let ix = rig.cx.update(|cx| {
        session.update(cx, |s, cx| {
            s.ensure_transcript(cx);
            s.add_review_findings("Codex".into(), findings(), cx);
            s.pending_review().unwrap()
        })
    });
    let call = Call::CardRespond {
        session_id: ticket.session_id.clone(),
        request_id: format!("review:{ix}"),
        answer: Answer::Review {
            findings: vec![rpc::ReviewFinding {
                checked: true,
                text: "Reworded".into(),
                severity: None,
            }],
            send: true,
        },
    };
    (session, ix, call)
}

fn reviewed_ticket(seed: &Seed) -> Ticket {
    let mut ticket = seed.ticket("Reviewed", Stage::CodeReview);
    ticket.prepared = true;
    ticket.save().unwrap();
    ticket
}

fn checklist(
    rig: &mut Rig,
    session: &Entity<Session>,
    ix: usize,
) -> (Vec<store::ReviewItem>, Decision) {
    rig.cx
        .update(|cx| match session.read(cx).record.items.get(ix) {
            Some(ChatItem::ReviewFindings {
                findings, decision, ..
            }) => (findings.clone(), *decision),
            _ => panic!("no checklist"),
        })
}

#[::core::prelude::v1::test]
fn a_review_that_cant_be_sent_keeps_the_desktops_checklist() {
    let seed = Seed::new();
    let ticket = reviewed_ticket(&seed);
    let phone = paired(IPHONE, Role::Full);
    // No provider is connected.
    let mut rig = Rig::start(&[&phone]);
    let d = rig.connect(&phone, 1);
    let (session, ix, call) = waiting_review(&mut rig, &ticket);
    assert_eq!(rig.error(d, call), ErrorCode::Unavailable);
    assert_eq!(
        checklist(&mut rig, &session, ix),
        (findings(), Decision::Pending)
    );
}

#[::core::prelude::v1::test]
fn a_review_sent_is_logged_even_when_its_ticket_cant_be_saved() {
    let seed = Seed::new();
    let ticket = reviewed_ticket(&seed);
    let phone = paired(IPHONE, Role::Full);
    let mut rig = Rig::start(&[&phone]);
    rig.connect_provider();
    let d = rig.connect(&phone, 1);
    let (session, ix, call) = waiting_review(&mut rig, &ticket);
    rig.cx
        .update(|cx| session.update(cx, |s, cx| s.preview_arrive(assistant("Working"), cx)));
    // A folder where the ticket's file goes can't be written over.
    let file = store::data_dir()
        .join("tickets")
        .join(format!("{}.json", ticket.id));
    std::fs::remove_file(&file).unwrap();
    std::fs::create_dir_all(file.join("in the way")).unwrap();
    assert_eq!(rig.ok(d, call), Reply::Done);
    assert_eq!(checklist(&mut rig, &session, ix).1, Decision::Allowed);
    assert!(rig.cx.update(|cx| {
        let marks = &session.read(cx).record.remote_marks;
        marks.contains_key(&format!("review:{ix}"))
    }));
    assert!(
        rig.activity()
            .contains(&format!("Sent 1 review finding to the agent · {IPHONE}"))
    );
}

#[::core::prelude::v1::test]
fn a_device_hears_why_a_closed_projects_ticket_stays() {
    let seed = Seed::new();
    let ticket = seed.ticket("Orphan", Stage::Backlog);
    let phone = paired(IPHONE, Role::Full);
    let mut rig = Rig::start(&[&phone]);
    let d = rig.connect(&phone, 1);
    let workspace = rig.workspace.clone();
    rig.cx
        .update(|cx| workspace.update(cx, |w, _| w.projects.clear()));
    let response = rig.call(
        d,
        Call::TicketDelete {
            ticket_id: ticket.id.clone(),
        },
    );
    let error = response.error.expect("a refusal");
    assert_eq!(error.code, ErrorCode::Conflict);
    assert_eq!(error.message, "Its project isn't open in Girard");
    assert!(rig.ticket(&ticket.id).is_some());
}

#[::core::prelude::v1::test]
fn a_checklist_edited_on_the_desktop_reaches_a_device_further_down() {
    let seed = Seed::new();
    let ticket = reviewed_ticket(&seed);
    let phone = paired(IPHONE, Role::Full);
    let mut rig = Rig::start(&[&phone]);
    let d = rig.connect(&phone, 1);
    let (session, ix, _) = waiting_review(&mut rig, &ticket);
    rig.cx.update(|cx| {
        session.update(cx, |s, cx| {
            s.preview_arrive(user("Hold on"), cx);
            s.preview_arrive(assistant("Sure."), cx);
        })
    });
    rig.ok(
        d,
        Call::SessionSubscribe {
            session_id: ticket.session_id.clone(),
            from_ix: None,
            limit: None,
        },
    );
    let review_in = move |e: &rpc::Event| match e {
        rpc::Event::Items { upserts, .. } => Some(upserts.iter().find_map(|u| match &u.item {
            RemoteItem::Review { findings, .. } if u.ix == ix as u32 => Some(findings.clone()),
            _ => None,
        })),
        _ => None,
    };
    rig.cx.update(|cx| {
        session.update(cx, |s, cx| {
            s.edit_review(ix, |f| f[0].checked = false, cx);
        })
    });
    let edited = rig
        .event(d, "the edited checklist", review_in)
        .expect("the review is sent again");
    assert!(!edited[0].checked);
    // Unchanged, it isn't sent along with the rows after it.
    rig.cx
        .update(|cx| session.update(cx, |s, cx| s.preview_arrive(assistant("Done."), cx)));
    assert_eq!(rig.event(d, "the next row", review_in), None);
}

#[::core::prelude::v1::test]
fn a_device_approves_a_tickets_plan_by_moving_it_to_in_progress() {
    let seed = Seed::new();
    std::fs::create_dir_all(&seed.project.path).unwrap();
    let git = std::process::Command::new("git")
        .args(["init", "-q"])
        .current_dir(&seed.project.path)
        .status()
        .unwrap();
    assert!(git.success());
    // The ticket runs in a mode other than the most autonomous, so the
    // phone's first offer is visibly the ticket's.
    let approvable: Vec<String> = crate::harnesses::approve_modes(setup().harness, &[])
        .into_iter()
        .map(|m| m.id)
        .collect();
    assert!(approvable.len() >= 2, "{approvable:?}");
    let mut ticket = seed.ticket("Planned", Stage::Planning);
    ticket.prepared = true;
    ticket.initial_sent = true;
    ticket.target = Some("main".into());
    ticket.setup.mode = approvable[1].clone();
    ticket.save().unwrap();
    let phone = paired(IPHONE, Role::Full);
    let mut rig = Rig::start(&[&phone]);
    rig.connect_provider();
    let d = rig.connect(&phone, 1);
    let session = rig.session(&ticket.session_id);
    let plan = |ix| ChatItem::Plan {
        request_id: format!("plan{ix}"),
        input: json!({"plan": "# Plan\nDo it"}),
        decision: Decision::Pending,
    };
    rig.cx.update(|cx| {
        session.update(cx, |s, cx| {
            s.ensure_transcript(cx);
            s.record.ticket = Some(crate::session::TicketPhase::Planning);
            // An older proposal, from before the last message.
            s.record.items.push(plan(0));
            s.record.items.push(user("Plan it"));
            s.record.items.push(plan(1));
        })
    });
    let respond = |request_id: &str, mode: Option<&str>| Call::CardRespond {
        session_id: ticket.session_id.clone(),
        request_id: request_id.into(),
        answer: Answer::Plan {
            approve: true,
            mode: mode.map(str::to_string),
            feedback: None,
        },
    };
    let refusal = |rig: &mut Rig, call: Call| {
        let error = rig.call(d, call).error.expect("refused");
        assert_eq!(error.code, ErrorCode::Conflict);
        error.message
    };

    // The phone offers the modes a plan continues in, the ticket's first.
    let Reply::SessionOptions(options) = rig.ok(
        d,
        Call::SessionOptions {
            session_id: ticket.session_id.clone(),
        },
    ) else {
        panic!("expected options");
    };
    let ids: Vec<String> = options.approve_modes.iter().map(|m| m.id.clone()).collect();
    assert_eq!(ids, approvable);
    assert!(!ids.iter().any(|id| id == "plan"), "{ids:?}");
    assert_eq!(options.approve_mode.as_ref(), Some(&approvable[1]));

    // Without a final plan there's nothing to approve yet, and it says so.
    let message = refusal(&mut rig, respond("plan1", None));
    assert!(message.contains("Finish planning"), "{message}");

    rig.cx.update(|cx| {
        session.update(cx, |s, _| {
            s.record.final_plan = Some("# Plan\nDo it".into())
        })
    });
    // Only the latest proposal can be approved, and the older one says so.
    let message = refusal(&mut rig, respond("plan0", None));
    assert!(message.contains("latest plan"), "{message}");
    assert_eq!(
        rig.error(d, respond("plan1", Some("nowhere"))),
        ErrorCode::Invalid
    );
    assert_eq!(rig.ticket(&ticket.id).unwrap().setup.mode, approvable[1]);

    let response = rig.call(d, respond("plan1", Some(&approvable[0])));
    assert!(response.error.is_none(), "{:?}", response.error);
    let saved = rig.ticket(&ticket.id).unwrap();
    assert_eq!(saved.stage, Stage::InProgress);
    assert_eq!(saved.setup.mode, approvable[0]);
    // On disk too: the move saved the mode with the stage.
    let on_disk = crate::kanban::load()
        .unwrap()
        .tickets
        .into_iter()
        .find(|t| t.id == ticket.id)
        .unwrap();
    assert_eq!(on_disk.setup.mode, approvable[0]);
    // No process waited on the card, yet it is approved: the phone and the
    // attention list stop offering it.
    let (decision, marked) = rig.cx.update(|cx| {
        let s = session.read(cx);
        let ix = s.record.items.find_request("plan1").unwrap();
        (
            s.record.items.get(ix).and_then(ChatItem::decision),
            s.record.remote_marks.contains_key("plan1"),
        )
    });
    assert_eq!(decision, Some(Decision::Allowed));
    assert!(marked);
    assert!(
        rig.activity()
            .contains(&format!("Approved the plan · {IPHONE}"))
    );
    let Reply::Attention { items } = rig.ok(d, Call::AttentionList) else {
        panic!("expected attention");
    };
    assert!(
        !items
            .iter()
            .any(|a| a.request_id.as_deref() == Some("plan1")),
        "{items:?}"
    );
}
