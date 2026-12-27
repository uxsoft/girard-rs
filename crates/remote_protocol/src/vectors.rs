//! Deterministic test vectors for other implementations (the iOS app's
//! Swift code must reproduce every byte). Written to `testdata/` by the
//! `gen_vectors` binary; a test checks the committed files still match.
//!
//! Binary values are lowercase hex here, unlike on the wire (base64url),
//! so they compare easily against other Noise test vectors.

use serde_json::{Value, json};

use crate::{
    HostId, NoiseKeypair, RelayKey, framing,
    noise::{self, Handshake, Side},
    pairing::{self, PairingOffer},
    push::{self, PushBody},
    relay::{self, AuthRole, ClientMessage, PendingPairing, RelayMessage},
    rpc::*,
};

fn hex(bytes: &[u8]) -> String {
    data_encoding::HEXLOWER.encode(bytes)
}

/// Fixed keys: every vector is reproducible from these.
struct Fixture {
    host_noise: NoiseKeypair,
    host_relay: RelayKey,
    device_noise: NoiseKeypair,
    device_relay: RelayKey,
    host_ephemeral: [u8; 32],
    device_ephemeral: [u8; 32],
    secret: [u8; 32],
}

impl Fixture {
    fn new() -> Self {
        let bytes = |b: u8| std::array::from_fn(|i| b.wrapping_add(i as u8));
        Self {
            host_noise: NoiseKeypair::from_private(bytes(0x10)),
            host_relay: RelayKey::from_seed(bytes(0x30)),
            device_noise: NoiseKeypair::from_private(bytes(0x50)),
            device_relay: RelayKey::from_seed(bytes(0x70)),
            host_ephemeral: bytes(0x90),
            device_ephemeral: bytes(0xb0),
            secret: bytes(0xd0),
        }
    }

    fn host_id(&self) -> HostId {
        HostId::from_relay_public(&self.host_relay.public())
    }
}

fn keys(f: &Fixture) -> Value {
    json!({
        "host_noise_private": hex(&f.host_noise.private),
        "host_noise_public": hex(&f.host_noise.public),
        "host_relay_seed": hex(&f.host_relay.seed()),
        "host_relay_public": hex(&f.host_relay.public()),
        "host_id": f.host_id(),
        "device_noise_private": hex(&f.device_noise.private),
        "device_noise_public": hex(&f.device_noise.public),
        "device_relay_seed": hex(&f.device_relay.seed()),
        "device_relay_public": hex(&f.device_relay.public()),
        "device_id": crate::DeviceId::from_relay_public(&f.device_relay.public()),
        "host_ephemeral_private": hex(&f.host_ephemeral),
        "device_ephemeral_private": hex(&f.device_ephemeral),
        "pairing_secret": hex(&f.secret),
    })
}

/// A handshake with payloads, then two framed transport messages each way.
fn session_vector(f: &Fixture, pairing: bool) -> Value {
    let host_id = f.host_id();
    let (controller, host) = if pairing {
        (
            Side::PairController {
                device: &f.device_noise,
                host_public: &f.host_noise.public,
                secret: &f.secret,
            },
            Side::PairHost {
                host: &f.host_noise,
                secret: &f.secret,
            },
        )
    } else {
        (
            Side::SessionController {
                device: &f.device_noise,
                host_public: &f.host_noise.public,
            },
            Side::SessionHost {
                host: &f.host_noise,
                device_public: &f.device_noise.public,
            },
        )
    };
    let controller = Handshake::with_ephemeral(controller, &host_id, &f.device_ephemeral).unwrap();
    let host = Handshake::with_ephemeral(host, &host_id, &f.host_ephemeral).unwrap();
    // KK's first message is already encrypted; IKpsk2's carries its payload
    // under the host's static key. Both may carry the empty payload.
    let (first, second) = (b"".as_slice(), b"".as_slice());
    let (mut c, mut h, [m1, m2]) = noise::run(controller, host, first, second).unwrap();

    let mut transport = Vec::new();
    for (from_controller, text) in [
        (true, r#"{"type":"request","id":1,"method":"ping"}"#),
        (false, r#"{"type":"response","id":1,"ok":{"kind":"pong"}}"#),
        (true, "second message from the controller"),
        (false, "second message from the host"),
    ] {
        for frame in framing::split(text.as_bytes()) {
            let (sender, receiver) = if from_controller {
                (&mut c, &mut h)
            } else {
                (&mut h, &mut c)
            };
            let ciphertext = sender.seal(&frame).unwrap();
            assert_eq!(receiver.open(&ciphertext).unwrap(), frame);
            transport.push(json!({
                "from": if from_controller { "controller" } else { "host" },
                "plaintext": hex(&frame),
                "ciphertext": hex(&ciphertext),
            }));
        }
    }
    let mut out = json!({
        "pattern": if pairing { noise::PAIR_PATTERN } else { noise::SESSION_PATTERN },
        "prologue": hex(&noise::prologue(pairing, &host_id)),
        "keys": keys(f),
        "handshake": [
            { "from": "controller", "payload": hex(first), "message": hex(&m1) },
            { "from": "host", "payload": hex(second), "message": hex(&m2) },
        ],
        "handshake_hash": hex(&c.handshake_hash()),
        "transport": transport,
    });
    if pairing {
        out["psk_location"] = json!(2);
        out["confirmation_code"] = json!(pairing::confirmation_code(&c.handshake_hash()));
    }
    out
}

fn pairing_vector(f: &Fixture) -> Value {
    let offer = PairingOffer {
        relay: "wss://relay.example.com/girard".into(),
        host: f.host_id(),
        host_noise: f.host_noise.public,
        host_relay: f.host_relay.public(),
        secret: f.secret,
        expires_at: 1_800_000_000,
    };
    let tampered = |relay: &str| {
        PairingOffer {
            relay: relay.into(),
            ..offer.clone()
        }
        .to_uri()
    };
    let check = |uri: String, now: i64| {
        let result = PairingOffer::parse(&uri, now);
        json!({ "uri": uri, "now": now, "accepted": result.is_ok() })
    };
    let relays = [
        "wss://relay.example.com",
        "ws://localhost:8080",
        "ws://127.0.0.1:8080",
        "ws://[::1]:8080",
        "ws://relay.example.com",
        "ws://192.168.1.5:8080",
        "ws://localhost.example.com",
        "https://relay.example.com",
    ]
    .map(|relay| json!({ "relay": relay, "accepted": pairing::check_relay(relay).is_ok() }));
    json!({
        "parse": [
            check(offer.to_uri(), offer.expires_at - pairing::OFFER_TTL_SECS),
            check(offer.to_uri(), offer.expires_at),
            check(offer.to_uri(), offer.expires_at + 1),
            check(tampered("ws://relay.example.com/girard"), offer.expires_at - 60),
            check(tampered("ws://127.0.0.1:8080"), offer.expires_at - 60),
            check(tampered("ws://localhost.example.com"), offer.expires_at - 60),
        ],
        "relays": relays,
        "keys": keys(f),
        "uri": offer.to_uri(),
        "relay": offer.relay,
        "expires_at": offer.expires_at,
        "token_hash": hex(&offer.token_hash()),
        "confirmation_codes": [
            { "handshake_hash": hex(&[0; 32]), "code": pairing::confirmation_code(&[0; 32]) },
            { "handshake_hash": hex(&[0xff; 32]), "code": pairing::confirmation_code(&[0xff; 32]) },
        ],
    })
}

fn relay_auth_vector(f: &Fixture) -> Value {
    let nonce: [u8; 32] = std::array::from_fn(|i| i as u8);
    let host_message = relay::auth_message(AuthRole::Host, &nonce, &f.host_id());
    let controller_message = relay::auth_message(AuthRole::Controller, &nonce, &f.host_id());
    json!({
        "keys": keys(f),
        "nonce": hex(&nonce),
        "host": {
            "message": hex(&host_message),
            "signature": hex(&f.host_relay.sign(&host_message)),
        },
        "controller": {
            "message": hex(&controller_message),
            "signature": hex(&f.device_relay.sign(&controller_message)),
        },
        "host_frame": {
            "channel": 258,
            "message": hex(b"noise"),
            "frame": hex(&relay::HostData { channel: 258, message: b"noise".to_vec() }.encode()),
        },
    })
}

fn push_body() -> PushBody {
    PushBody {
        session_id: "5b1c0a8e-0000-4000-8000-000000000001".into(),
        project: "girard".into(),
        title: "Fix the login redirect".into(),
        kind: AttentionKind::Permission,
        request_id: Some("toolu_01".into()),
        text: "Bash: cargo nextest run".into(),
    }
}

fn push_vector() -> Value {
    let key: [u8; 32] = std::array::from_fn(|i| 0xe0u8.wrapping_add(i as u8));
    let nonce: [u8; 12] = std::array::from_fn(|i| i as u8);
    let body = push_body();
    let sealed = push::seal_with_nonce(&key, &nonce, &body).unwrap();
    json!({
        "key": hex(&key),
        "nonce": hex(&nonce),
        "aad": hex(push::AAD),
        "body": body,
        "body_json": String::from_utf8(serde_json::to_vec(&body).unwrap()).unwrap(),
        "sealed": hex(&sealed),
        "apns_payload": push::apns_payload(&sealed),
    })
}

fn framing_vector() -> Value {
    let example = |message: &[u8]| {
        json!({
            "message": hex(message),
            "frames": framing::split(message).iter().map(|f| hex(f)).collect::<Vec<_>>(),
        })
    };
    let frame_lengths = |len: usize| {
        framing::split(&vec![0; len])
            .iter()
            .map(|f| json!([f[0], f.len()]))
            .collect::<Vec<_>>()
    };
    json!({
        "max_chunk": framing::MAX_CHUNK,
        "max_message": framing::MAX_MESSAGE,
        "examples": [example(b""), example(b"abc")],
        "lengths": {
            "description": "[flag, frame length] per frame for messages of these lengths",
            "max_chunk": frame_lengths(framing::MAX_CHUNK),
            "max_chunk_plus_one": frame_lengths(framing::MAX_CHUNK + 1),
        },
    })
}

fn session() -> SessionSummary {
    SessionSummary {
        id: "5b1c0a8e-0000-4000-8000-000000000001".into(),
        project_id: Some("p1".into()),
        title: "Fix the login redirect".into(),
        kind: SessionKind::Ticket,
        status: SessionStatus::NeedsInput,
        harness: "claude".into(),
        model: Some("claude-opus-5-5".into()),
        mode: Some("acceptEdits".into()),
        ticket_id: Some("t1".into()),
        updated_at: 1_800_000_000_000,
        attention: Some(AttentionKind::Permission),
        tasks: Some(TaskProgress {
            done: 3,
            total: 7,
            step: Some("Running the tests".into()),
        }),
    }
}

fn ticket() -> TicketSummary {
    TicketSummary {
        id: "t1".into(),
        project_id: "p1".into(),
        title: "Fix the login redirect".into(),
        stage: Stage::InProgress,
        session_id: Some(session().id),
        branch: Some("girard/t1".into()),
        flagged: true,
        issue: Some(42),
        pull_request: None,
        error: None,
        can_move_to: vec![Stage::Todo, Stage::CodeReview],
        agent: Some("Frontend".into()),
    }
}

fn changed_file() -> ChangedFile {
    ChangedFile {
        path: "src/router.rs".into(),
        old_path: Some("src/routes.rs".into()),
        status: FileStatus::Renamed,
        added: 1,
        removed: 1,
        binary: false,
    }
}

fn board() -> Board {
    Board {
        autopilot: true,
        current: Some(AutopilotTicket {
            ticket_id: "t1".into(),
            title: ticket().title,
            step: AutopilotStep::Implement,
            waiting: true,
            reached: vec![
                StepReached {
                    step: AutopilotStep::Plan,
                    at: 1_800_000_000_000,
                },
                StepReached {
                    step: AutopilotStep::Implement,
                    at: 1_800_000_600_000,
                },
            ],
        }),
        queue: vec!["t2".into(), "t3".into()],
        paused: None,
    }
}

fn items() -> Vec<RemoteItem> {
    vec![
        RemoteItem::User {
            text: "Fix the login redirect".into(),
            images: 0,
            sender: None,
        },
        RemoteItem::Thinking {
            text: "Looking at the router.".into(),
        },
        RemoteItem::Assistant {
            text: "I'll run the tests first.".into(),
        },
        RemoteItem::Tool {
            id: "toolu_1".into(),
            name: "Read".into(),
            summary: "src/router.rs".into(),
            output: Some("fn route() {}".into()),
            is_error: false,
            running: false,
            truncated: true,
            files: vec!["src/router.rs".into()],
            file: Some("src/router.rs".into()),
        },
        RemoteItem::Permission {
            request_id: "req_1".into(),
            tool_name: "Bash".into(),
            summary: "cargo nextest run".into(),
            input: json!({ "command": "cargo nextest run" }),
            reason: None,
            can_always: true,
            files: vec!["src/router.rs".into()],
            decision: Decision::Pending,
        },
        RemoteItem::Question {
            request_id: "req_2".into(),
            questions: vec![Question {
                question: "Which database?".into(),
                header: "Storage".into(),
                multi_select: false,
                options: vec![
                    QuestionOption {
                        label: "SQLite".into(),
                        description: "Local file".into(),
                    },
                    QuestionOption {
                        label: "Postgres".into(),
                        description: String::new(),
                    },
                ],
            }],
            answers: vec![],
            decision: Decision::Pending,
        },
        RemoteItem::Plan {
            request_id: "req_3".into(),
            plan: "# Plan\n\n1. Fix it".into(),
            decision: Decision::Allowed,
        },
        RemoteItem::Elicitation {
            request_id: "req_4".into(),
            server: "github".into(),
            message: "Pick a repository".into(),
            url: None,
            schema: Some(
                json!({ "type": "object", "properties": { "repo": { "type": "string" } } }),
            ),
            property_order: vec!["repo".into()],
            title: Some("Choose where to file it".into()),
            decision: Decision::Denied,
        },
        RemoteItem::Result {
            is_error: false,
            text: None,
            duration_ms: Some(81_000),
            cost_usd: Some(0.42),
        },
        RemoteItem::Notice {
            level: NoticeLevel::Warning,
            text: "Context is 90% full".into(),
            actions: vec![],
        },
        RemoteItem::Notice {
            level: NoticeLevel::Error,
            text: "The conversation is too large to send".into(),
            actions: vec![
                ItemAction {
                    id: "compact".into(),
                    label: "Compact & continue".into(),
                    destructive: false,
                },
                ItemAction {
                    id: "clear".into(),
                    label: "Start new conversation".into(),
                    destructive: true,
                },
            ],
        },
        RemoteItem::ComputerAccess {
            request_id: "computer-1".into(),
            apps: vec![
                AccessApp {
                    name: "Kate".into(),
                    warning: None,
                },
                AccessApp {
                    name: "Konsole".into(),
                    warning: Some("Equivalent to shell access".into()),
                },
            ],
            reason: "To check the settings page".into(),
            whole_desktop: true,
            kept: vec!["Firefox".into()],
            decision: Decision::Pending,
        },
        RemoteItem::McpRequest {
            request_id: "mcp-1".into(),
            action: McpAction::Update,
            server_id: "linear".into(),
            name: "Linear".into(),
            transport: "http".into(),
            target: "https://mcp.linear.app/mcp".into(),
            changes: vec![FieldChange {
                field: "URL".into(),
                before: "https://mcp.linear.app/sse".into(),
                after: "https://mcp.linear.app/mcp".into(),
            }],
            secrets: vec!["LINEAR_API_KEY".into()],
            oauth: false,
            reason: Some("The old address is gone".into()),
            desktop_only: None,
            decision: Decision::Pending,
        },
        RemoteItem::McpRequest {
            request_id: "mcp-2".into(),
            action: McpAction::SignIn,
            server_id: "linear".into(),
            name: "Linear".into(),
            transport: "http".into(),
            target: "https://mcp.linear.app/mcp".into(),
            changes: vec![],
            secrets: vec![],
            oauth: true,
            reason: None,
            desktop_only: Some("Sign in on the computer.".into()),
            decision: Decision::Denied,
        },
        RemoteItem::Review {
            request_id: "review:12".into(),
            reviewer: "Claude Code".into(),
            findings: vec![
                ReviewFinding {
                    checked: true,
                    text: "The redirect drops the query string".into(),
                    severity: Some("high".into()),
                },
                ReviewFinding {
                    checked: false,
                    text: "Rename `route` to `resolve`".into(),
                    severity: None,
                },
            ],
            decision: Decision::Pending,
        },
        RemoteItem::Other {
            label: "Worktree setup".into(),
        },
    ]
}

fn messages(f: &Fixture) -> Value {
    let client = PeerInfo {
        name: "Girard for iOS".into(),
        version: "1.0".into(),
        platform: "ios".into(),
    };
    let host = PeerInfo {
        name: "Jan's workstation".into(),
        version: "0.1.36".into(),
        platform: "linux".into(),
    };
    let request =
        |id, call| serde_json::to_value(ControllerMessage::Request(Request { id, call })).unwrap();
    let response = |r: Response| serde_json::to_value(HostMessage::Response(r)).unwrap();
    let event = |e: Event| serde_json::to_value(HostMessage::Event(e)).unwrap();
    let attention = Attention {
        session_id: session().id,
        project_id: Some("p1".into()),
        kind: AttentionKind::Permission,
        request_id: Some("req_1".into()),
        title: session().title,
        text: "Bash: cargo nextest run".into(),
        since: 1_800_000_000_000,
    };
    let project = ProjectSummary {
        id: "p1".into(),
        name: "Girard".into(),
        folder: "girard".into(),
        orchestrator_session_id: Some("5b1c0a8e-0000-4000-8000-000000000002".into()),
    };
    let job = |state| ProjectJob {
        id: "job-1".into(),
        name: "my-project".into(),
        state,
    };
    let image = || ImageUpload {
        mime: "image/jpeg".into(),
        data: vec![0xff, 0xd8, 0xff, 0xe0],
    };
    let calls = vec![
        Call::Ping,
        Call::ProjectsList,
        Call::SessionsList {
            project_id: Some("p1".into()),
        },
        Call::AttentionList,
        Call::SessionSubscribe {
            session_id: session().id,
            from_ix: None,
            limit: Some(50),
        },
        Call::SessionUnsubscribe {
            session_id: session().id,
        },
        Call::SessionSend {
            session_id: session().id,
            text: "Looks good, go on".into(),
            images: vec![image()],
        },
        Call::SessionStop {
            session_id: session().id,
        },
        Call::CardRespond {
            session_id: session().id,
            request_id: "req_1".into(),
            answer: Answer::Permission {
                choice: PermissionChoice::Deny,
                message: Some("Not now".into()),
            },
        },
        Call::CardRespond {
            session_id: session().id,
            request_id: "req_2".into(),
            answer: Answer::Questions {
                answers: vec!["SQLite".into()],
            },
        },
        Call::CardRespond {
            session_id: session().id,
            request_id: "req_3".into(),
            answer: Answer::Plan {
                approve: true,
                mode: Some("acceptEdits".into()),
                feedback: None,
            },
        },
        Call::CardRespond {
            session_id: session().id,
            request_id: "req_4".into(),
            answer: Answer::Elicitation {
                action: ElicitationAction::Accept,
                content: Some(json!({ "repo": "uxsoft/girard" })),
            },
        },
        Call::TicketsList {
            project_id: "p1".into(),
            stages: Some(vec![Stage::Todo, Stage::InProgress]),
        },
        Call::TicketMove {
            ticket_id: "t1".into(),
            stage: Stage::CodeReview,
        },
        Call::DeviceSetPush {
            apns_token: Some("a1b2c3".into()),
            finished: true,
        },
        Call::DeviceRename {
            name: "Jan's iPhone".into(),
        },
        Call::CardRespond {
            session_id: session().id,
            request_id: "review:12".into(),
            answer: Answer::Review {
                findings: vec![ReviewFinding {
                    checked: true,
                    text: "Keep the query string in the redirect".into(),
                    severity: Some("high".into()),
                }],
                send: true,
            },
        },
        Call::TicketCreate {
            project_id: "p1".into(),
            title: "Answer reviews from the phone".into(),
            description: Some("The findings checklist, on iOS.".into()),
            stage: Stage::Todo,
            images: vec![image()],
            setup: Some(Box::new(TicketSetup {
                agent: Some("frontend".into()),
                harness: None,
                model: None,
                mode: Some("auto".into()),
            })),
        },
        Call::TicketGet {
            ticket_id: "t1".into(),
        },
        Call::TicketAttachment {
            ticket_id: "t1".into(),
            name: "screenshot.jpg".into(),
        },
        Call::TicketEdit {
            ticket_id: "t1".into(),
            title: None,
            description: Some("Also on iPad.".into()),
            add_images: vec![],
            remove: vec!["screenshot.jpg".into()],
            setup: Some(Box::new(TicketSetup {
                agent: None,
                harness: Some("claude".into()),
                model: Some(ModelRef {
                    provider: "anthropic".into(),
                    id: "claude-opus-5-5".into(),
                }),
                mode: None,
            })),
        },
        Call::TicketDelete {
            ticket_id: "t1".into(),
        },
        Call::SessionOptions {
            session_id: session().id,
        },
        Call::SessionConfigure {
            session_id: session().id,
            model: Some(ModelRef {
                provider: "anthropic".into(),
                id: "claude-sonnet-5-5".into(),
            }),
            mode: Some("plan".into()),
        },
        Call::ItemAct {
            session_id: session().id,
            ix: 12,
            action: "compact".into(),
        },
        Call::ProjectOptions,
        Call::GithubRepos {
            account: "uxsoft".into(),
            query: Some("gir".into()),
        },
        Call::ProjectCreate {
            name: "my-project".into(),
            github: Some(NewRepo {
                owner: "uxsoft/acme".into(),
                private: true,
            }),
        },
        Call::ProjectClone {
            account: "uxsoft".into(),
            repo: "uxsoft/girard".into(),
        },
        Call::ProjectCancel {
            job_id: "job-1".into(),
        },
        Call::SessionChanges {
            session_id: session().id,
        },
        Call::SessionDiff {
            session_id: session().id,
            path: "src/router.rs".into(),
            all: true,
        },
        Call::ItemDiff {
            session_id: session().id,
            ix: 4,
            all: false,
        },
        Call::SessionTasks {
            session_id: session().id,
        },
        Call::BoardGet {
            project_id: "p1".into(),
        },
        Call::BoardSetAutopilot {
            project_id: "p1".into(),
            on: true,
        },
        Call::TicketOptions {
            project_id: "p1".into(),
            ticket_id: Some("t1".into()),
        },
        Call::FilesList {
            session_id: session().id,
            path: "docs".into(),
        },
        Call::FilesFind {
            session_id: session().id,
            query: "export".into(),
        },
        Call::FileRead {
            session_id: session().id,
            path: "docs/export.md".into(),
            exact: true,
        },
        Call::ServersList {
            session_id: session().id,
        },
        Call::TunnelOpen {
            session_id: session().id,
            port: 5173,
        },
        Call::TunnelWrite {
            id: 1,
            data: b"GET / HTTP/1.1\r\n".to_vec(),
        },
        Call::TunnelAck { id: 1, bytes: 4096 },
        Call::TunnelClose { id: 1 },
    ];
    let mut controller = vec![
        serde_json::to_value(ControllerMessage::Hello {
            protocol: crate::PROTOCOL_VERSION,
            client: client.clone(),
            capabilities: vec!["push".into()],
        })
        .unwrap(),
        serde_json::to_value(ControllerMessage::Pair(PairRequest {
            protocol: crate::PROTOCOL_VERSION,
            client: client.clone(),
            device_name: "Jan's iPhone".into(),
            relay_public: f.device_relay.public(),
        }))
        .unwrap(),
    ];
    controller.extend(
        calls
            .into_iter()
            .enumerate()
            .map(|(ix, call)| request(ix as u64 + 1, call)),
    );

    let host_messages = vec![
        serde_json::to_value(HostMessage::Welcome {
            protocol: crate::PROTOCOL_VERSION,
            host: host.clone(),
            role: Role::Full,
        })
        .unwrap(),
        serde_json::to_value(HostMessage::PairAccepted {
            device_id: crate::DeviceId::from_relay_public(&f.device_relay.public()),
            role: Role::Full,
            host,
            push_key: [0xe0; 32],
        })
        .unwrap(),
        serde_json::to_value(HostMessage::PairRejected {
            reason: "Declined on the desktop".into(),
        })
        .unwrap(),
        response(Response::ok(1, Reply::Pong)),
        response(Response::ok(
            2,
            Reply::Projects {
                projects: vec![project.clone()],
            },
        )),
        response(Response::ok(
            3,
            Reply::Sessions {
                sessions: vec![session()],
            },
        )),
        response(Response::ok(
            4,
            Reply::Attention {
                items: vec![attention.clone()],
            },
        )),
        response(Response::ok(
            5,
            Reply::Snapshot(Snapshot {
                session: session(),
                first_ix: 0,
                total: 15,
                items: items(),
            }),
        )),
        response(Response::ok(6, Reply::Done)),
        response(Response::ok(
            13,
            Reply::Tickets {
                tickets: vec![ticket()],
            },
        )),
        response(Response::error(
            14,
            ErrorCode::Conflict,
            "The ticket can't move to Code review yet",
        )),
        response(Response::ok(
            18,
            Reply::Ticket {
                ticket: TicketSummary {
                    stage: Stage::Backlog,
                    ..ticket()
                },
                notice: Some("Connect a provider to plan tickets.".into()),
            },
        )),
        response(Response::ok(
            19,
            Reply::TicketDetail(TicketDetail {
                ticket: ticket(),
                description: "Keep the query string when redirecting.".into(),
                attachments: vec![AttachmentInfo {
                    name: "screenshot.jpg".into(),
                    image: true,
                }],
                editable: false,
                delete_block: Some("Stop the agent first".into()),
            }),
        )),
        response(Response::ok(
            20,
            Reply::File {
                name: "screenshot.jpg".into(),
                mime: "image/jpeg".into(),
                data: vec![0xff, 0xd8, 0xff, 0xe0],
            },
        )),
        response(Response::ok(
            23,
            Reply::SessionOptions(SessionOptions {
                models: vec![ModelOption {
                    provider: "anthropic".into(),
                    provider_name: "Anthropic".into(),
                    id: "claude-opus-5-5".into(),
                    name: "Opus 5.5".into(),
                }],
                model: Some(ModelRef {
                    provider: "anthropic".into(),
                    id: "claude-opus-5-5".into(),
                }),
                modes: vec![
                    ModeOption {
                        id: "plan".into(),
                        label: "Plan".into(),
                        description: String::new(),
                    },
                    ModeOption {
                        id: "acceptEdits".into(),
                        label: "Accept edits".into(),
                        description: "Edits files without asking".into(),
                    },
                ],
                mode: "acceptEdits".into(),
                model_locked: Some("Set by agent “Reviewer”".into()),
                mode_locked: None,
                approve_modes: vec![ModeOption {
                    id: "acceptEdits".into(),
                    label: "Accept edits".into(),
                    description: "Edits files without asking".into(),
                }],
                approve_mode: Some("acceptEdits".into()),
            }),
        )),
        response(Response::ok(
            26,
            Reply::ProjectOptions(ProjectOptions {
                folder: "Repos".into(),
                accounts: vec!["uxsoft".into()],
                owners: vec![
                    RepoOwner {
                        id: "uxsoft".into(),
                        label: "uxsoft".into(),
                    },
                    RepoOwner {
                        id: "uxsoft/acme".into(),
                        label: "acme (as uxsoft)".into(),
                    },
                ],
                owner: Some("uxsoft/acme".into()),
                github: true,
                private: true,
                notice: None,
                jobs: vec![
                    job(JobState::Running {
                        step: "Pushing…".into(),
                    }),
                    job(JobState::Failed {
                        message: "The name is taken".into(),
                    }),
                ],
            }),
        )),
        response(Response::ok(
            27,
            Reply::Repos {
                repos: vec![RepoSummary {
                    name: "uxsoft/girard".into(),
                    description: Some("Coding agents on a desktop".into()),
                    private: true,
                    pushed_at: Some(1_800_000_000_000),
                }],
                more: true,
            },
        )),
        response(Response::ok(
            28,
            Reply::ProjectJob {
                job: job(JobState::Running {
                    step: "Creating local repository…".into(),
                }),
            },
        )),
        response(Response::ok(
            31,
            Reply::Changes(Changes {
                target: Some("origin/main".into()),
                files: vec![changed_file()],
            }),
        )),
        response(Response::ok(
            32,
            Reply::Diffs {
                files: vec![
                    FileDiff {
                        file: changed_file(),
                        hunks: vec![DiffHunk {
                            header: "@@ -1,2 +1,2 @@ fn route()".into(),
                            lines: vec![
                                DiffLine {
                                    kind: LineKind::Context,
                                    old: Some(1),
                                    new: Some(1),
                                    text: "fn route() {".into(),
                                },
                                DiffLine {
                                    kind: LineKind::Removed,
                                    old: Some(2),
                                    new: None,
                                    text: "    go(\"/\")".into(),
                                },
                                DiffLine {
                                    kind: LineKind::Added,
                                    old: None,
                                    new: Some(2),
                                    text: "    go(next)".into(),
                                },
                                DiffLine {
                                    kind: LineKind::Note,
                                    old: None,
                                    new: None,
                                    text: "No newline at end of file".into(),
                                },
                            ],
                        }],
                        hidden: 12,
                        note: None,
                    },
                    FileDiff {
                        file: ChangedFile {
                            path: "logo.png".into(),
                            old_path: None,
                            status: FileStatus::Added,
                            added: 0,
                            removed: 0,
                            binary: true,
                        },
                        hunks: vec![],
                        hidden: 0,
                        note: Some("Binary file".into()),
                    },
                ],
            },
        )),
        response(Response::ok(
            34,
            Reply::Tasks {
                tasks: vec![
                    AgentTask {
                        text: "Read the router".into(),
                        active: "Reading the router".into(),
                        status: TaskStatus::Completed,
                    },
                    AgentTask {
                        text: "Run the tests".into(),
                        active: "Running the tests".into(),
                        status: TaskStatus::InProgress,
                    },
                    AgentTask {
                        text: "Update the docs".into(),
                        active: "Update the docs".into(),
                        status: TaskStatus::Pending,
                    },
                ],
            },
        )),
        response(Response::ok(
            35,
            Reply::Board {
                board: Box::new(board()),
            },
        )),
        response(Response::ok(
            37,
            Reply::TicketOptions(TicketOptions {
                agents: vec![AgentOption {
                    id: "frontend".into(),
                    name: "Frontend".into(),
                    harness: "claude".into(),
                    model: "Sonnet 5.5".into(),
                }],
                harnesses: vec![HarnessOption {
                    id: "claude".into(),
                    name: "Claude Code".into(),
                    models: vec![ModelOption {
                        provider: "anthropic".into(),
                        provider_name: "Anthropic".into(),
                        id: "claude-opus-5-5".into(),
                        name: "Opus 5.5".into(),
                    }],
                    modes: vec![ModeOption {
                        id: "auto".into(),
                        label: "Auto".into(),
                        description: String::new(),
                    }],
                }],
                setup: TicketSetup {
                    agent: Some("frontend".into()),
                    harness: Some("claude".into()),
                    model: Some(ModelRef {
                        provider: "anthropic".into(),
                        id: "claude-sonnet-5-5".into(),
                    }),
                    mode: Some("auto".into()),
                },
            }),
        )),
        response(Response::ok(
            38,
            Reply::Files {
                entries: vec![
                    FileEntry {
                        name: "design".into(),
                        path: "docs/design".into(),
                        dir: true,
                        status: None,
                        changed: 2,
                    },
                    FileEntry {
                        name: "export.md".into(),
                        path: "docs/export.md".into(),
                        dir: false,
                        status: Some(FileStatus::Added),
                        changed: 0,
                    },
                ],
                more: false,
            },
        )),
        response(Response::ok(
            41,
            Reply::Servers {
                servers: vec![LocalServer {
                    port: 5173,
                    process: "node".into(),
                }],
            },
        )),
        response(Response::ok(42, Reply::Tunnel { id: 1 })),
        event(Event::TunnelData {
            id: 1,
            data: b"HTTP/1.1 200 OK\r\n".to_vec(),
        }),
        event(Event::TunnelClosed { id: 1 }),
        event(Event::BoardChanged {
            project_id: "p1".into(),
            board: Box::new(Board {
                autopilot: false,
                current: None,
                queue: vec![],
                paused: Some("“Fix the login redirect” couldn't start".into()),
            }),
        }),
        event(Event::ProjectJob {
            job: job(JobState::Done {
                project_id: "p2".into(),
                warning: Some("Pushing the first commit failed".into()),
            }),
        }),
        event(Event::ProjectsChanged {
            projects: vec![project],
        }),
        event(Event::SessionChanged { session: session() }),
        event(Event::SessionRemoved {
            session_id: session().id,
        }),
        event(Event::Items {
            session_id: session().id,
            upserts: vec![ItemUpsert {
                ix: 2,
                item: RemoteItem::Assistant {
                    text: "I'll run the tests".into(),
                },
            }],
            total: Some(3),
        }),
        event(Event::AttentionChanged {
            items: vec![attention],
        }),
        event(Event::TicketChanged { ticket: ticket() }),
    ];

    let relay_client = vec![
        ClientMessage::AuthHost {
            relay_public: f.host_relay.public(),
            signature: [1; 64],
        },
        ClientMessage::AuthController {
            relay_public: f.device_relay.public(),
            signature: [2; 64],
            pairing_token: Some([3; 32]),
        },
        ClientMessage::Allow {
            devices: vec![f.device_relay.public()],
            pairing: vec![PendingPairing {
                token_hash: [3; 32],
                expires_at: 1_800_000_300,
            }],
        },
        ClientMessage::Close { channel: 1 },
        ClientMessage::Push {
            id: 1,
            apns_token: "a1b2c3".into(),
            sealed: vec![1, 2, 3],
            collapse_id: Some("s1".into()),
        },
    ];
    let relay_server = vec![
        RelayMessage::Challenge {
            nonce: [4; 32],
            relay: "0.1.36".into(),
        },
        RelayMessage::Ready,
        RelayMessage::Opened {
            channel: 1,
            peer: relay::Peer {
                relay_public: f.device_relay.public(),
                pairing: false,
            },
        },
        RelayMessage::Closed { channel: 1 },
        RelayMessage::PushResult {
            id: 1,
            ok: false,
            reason: Some("BadDeviceToken".into()),
        },
        RelayMessage::Error {
            code: relay::RelayError::Unavailable,
            message: "Host unavailable".into(),
        },
    ];
    // Messages from a newer minor version: each must decode, as the
    // `unknown` case named next to it, without failing the message around it.
    let newer = json!([
        { "decode_as": "host", "expect": "unknown", "json": { "type": "toast", "text": "hi" } },
        { "decode_as": "host", "expect": "reply unknown", "json": { "type": "response", "id": 3, "ok": { "kind": "usage", "tokens": 9 } } },
        { "decode_as": "host", "expect": "event unknown", "json": { "type": "event", "event": "weather" } },
        { "decode_as": "host", "expect": "role unknown", "json": { "type": "welcome", "protocol": { "major": 1, "minor": 1 }, "host": { "name": "h", "version": "1", "platform": "linux" }, "role": "auditor" } },
        { "decode_as": "host", "expect": "stage unknown", "json": { "type": "event", "event": "ticket_changed", "ticket": {
            "id": "t2", "project_id": "p1", "title": "Blocked one", "stage": "blocked", "flagged": false, "can_move_to": ["todo", "blocked"] } } },
        { "decode_as": "host", "expect": "item unknown", "json": { "type": "event", "event": "items", "session_id": "s", "upserts": [{ "ix": 0, "item": { "kind": "hologram" } }] } },
        { "decode_as": "host", "expect": "job state unknown", "json": { "type": "event", "event": "project_job", "job": {
            "id": "j", "name": "n", "state": { "state": "queued" } } } },
        { "decode_as": "host", "expect": "autopilot step unknown", "json": { "type": "event", "event": "board_changed", "project_id": "p1", "board": {
            "autopilot": true, "current": { "ticket_id": "t1", "title": "T", "step": "deploy" } } } },
        { "decode_as": "host", "expect": "error code unknown", "json": { "type": "response", "id": 4, "error": { "code": "teapot", "message": "m" } } },
        { "decode_as": "controller", "expect": "unknown", "json": { "type": "bye" } },
        { "decode_as": "relay", "expect": "unknown", "json": { "type": "ping" } },
        { "decode_as": "relay", "expect": "error code unknown", "json": { "type": "error", "code": "maintenance", "message": "m" } },
        { "decode_as": "relay_client", "expect": "unknown", "json": { "type": "stats" } },
    ]);
    // Requests a host can't decode: it answers each with this error code
    // and the request's id (`ControllerMessage::decode`).
    let undecodable = [
        json!({ "type": "request", "id": 9, "method": "session.fork", "params": { "session_id": "s" } }),
        json!({ "type": "request", "id": 10, "method": "session.fork" }),
        json!({ "type": "request", "id": 11, "method": "session.send", "params": { "text": 1 } }),
    ]
    .map(|request| {
        let error = ControllerMessage::decode(request.to_string().as_bytes()).unwrap_err();
        json!({ "json": request, "response": HostMessage::Response(error.response().unwrap()) })
    });
    json!({
        "description": "One example of every message; decoding then re-encoding each must give the same JSON (ignoring key order).",
        "newer": newer,
        "undecodable": undecodable,
        "controller": controller,
        "host": host_messages,
        "relay_client": relay_client,
        "relay": relay_server,
        "push": [push_body()],
        "push_forward": [
            push::ForwardPush {
                apns_token: "a1".repeat(32),
                sealed: vec![1, 0xfe, 0xff],
                collapse_id: Some("5b1c0a8e-0000-4000-8000-000000000001".into()),
            },
            push::ForwardPush { apns_token: "b2".repeat(32), sealed: vec![1], collapse_id: None },
        ],
        "push_forward_result": [
            push::ForwardResult { ok: true, reason: None },
            push::ForwardResult { ok: false, reason: Some("Unregistered".into()) },
        ],
    })
}

/// Every file under `testdata/`, with its contents.
pub fn generate() -> Vec<(&'static str, String)> {
    let f = Fixture::new();
    let pretty = crate::canonical_json;
    vec![
        ("noise_session.json", pretty(session_vector(&f, false))),
        ("noise_pair.json", pretty(session_vector(&f, true))),
        ("pairing.json", pretty(pairing_vector(&f))),
        ("relay_auth.json", pretty(relay_auth_vector(&f))),
        ("push.json", pretty(push_vector())),
        ("framing.json", pretty(framing_vector())),
        ("messages.json", pretty(messages(&f))),
    ]
}
