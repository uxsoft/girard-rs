//! Paired devices against a headless workspace: the real host loop runs
//! over in-memory channels standing in for the relay, and an in-process
//! phone speaks `remote_protocol::noise` to it. No relay, no socket.

use std::time::{Duration, Instant};

use futures::{SinkExt as _, channel::mpsc};
use gpui_kit::test::TestWindowExt as _;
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
use crate::assets::Assets;
use crate::kanban::{Stage, Ticket};
use crate::remote::{self, devices::PairedDevice, keys::HostKeys, test_phone::Phone};
use crate::store::{ChatItem, ChatPresentation, Decision};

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
        let cx = HeadlessAppContext::with_asset_source(
            Arc::new(gpui_wgpu::CosmicTextSystem::new("DejaVu Sans")),
            Arc::new(Assets),
        );
        Self::start_in(cx, devices)
    }

    /// As [`Rig::start`], drawn by the GPU, for screenshots.
    fn start_rendered(devices: &[&Paired]) -> Self {
        let cx = HeadlessAppContext::with_platform(
            Arc::new(gpui_wgpu::CosmicTextSystem::new("DejaVu Sans")),
            Arc::new(Assets),
            gpui_kit::platform::current_headless_renderer,
        );
        Self::start_in(cx, devices)
    }

    fn start_in(mut cx: HeadlessAppContext, devices: &[&Paired]) -> Self {
        cx.update(|cx| {
            gpui_kit::init(cx);
            design::init(cx);
        });
        let mut parts = None;
        let handle = cx
            .open_window(size(px(1100.), px(720.)), |window, cx| {
                let view = cx.new(|cx| Workspace::new(window, cx));
                parts = Some(view.clone());
                cx.new(|cx| gpui_kit::base::Root::new(view, window, cx))
            })
            .unwrap()
            .into();
        let workspace = parts.unwrap();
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
    // MCP servers are never changed remotely.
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
            .filter_map(crate::remote::mapping::card_decision)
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
            .tickets
            .iter()
            .find(|t| t.id == ticket.id)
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
                text: "Hi".into()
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
    let output =
        std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/remote-ui-test");
    std::fs::create_dir_all(&output).unwrap();
    for _ in 0..2 {
        rig.cx.run_until_parked();
        rig.cx
            .update_window(handle, |_, window, cx| window.render_frame(cx))
            .unwrap();
    }
    rig.cx
        .capture_screenshot(handle)
        .unwrap()
        .save(output.join("transcript.png"))
        .unwrap();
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
