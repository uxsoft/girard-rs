//! Agents' requests to use the computer and change MCP servers, and the
//! buttons on a transcript's rows, pressed from a device.

use super::*;
use crate::{
    computer_use::card::AccessView,
    containers::{ContainerRuntime, ContainerSpec},
    kanban::SetupState,
    mcp::McpKind,
    mcp_card::{McpAction, McpRequestView},
    store::{NoticeAction, NoticeKind, SetupStatus},
};

fn mcp(request_id: &str, action: McpAction) -> ChatItem {
    let view = McpRequestView {
        action,
        id: "linear".into(),
        name: "Linear".into(),
        kind: McpKind::Stdio,
        target: "npx -y linear".into(),
        changes: Vec::new(),
        secrets: Vec::new(),
        stored: Vec::new(),
        oauth: false,
        reason: None,
    };
    ChatItem::McpRequest {
        request_id: request_id.into(),
        request: view.to_value(),
        decision: Decision::Pending,
    }
}

fn computer(request_id: &str) -> ChatItem {
    let view = AccessView::new(&["Kate".into()], "Type a note.".into(), false, Vec::new());
    ChatItem::ComputerAccess {
        request_id: request_id.into(),
        request: view.to_value(),
        decision: Decision::Pending,
    }
}

impl Rig {
    fn arrives(&mut self, session: &Entity<Session>, cards: Vec<ChatItem>) {
        self.cx.update(|cx| {
            session.update(cx, |s, cx| {
                s.ensure_transcript(cx);
                for card in cards {
                    s.preview_arrive(card, cx);
                }
            })
        });
    }

    fn decisions(&mut self, session: &Entity<Session>) -> Vec<Decision> {
        self.cx.update(|cx| {
            let items = &session.read(cx).record.items;
            items.iter().filter_map(ChatItem::decision).collect()
        })
    }

    /// Whether `session` went to start its agent, which these tests only
    /// pretend is installed.
    fn reached_the_agent(&mut self, session: &Entity<Session>) -> bool {
        self.cx.update(|cx| {
            let items = &session.read(cx).record.items;
            items.iter().any(|i| {
                matches!(i, ChatItem::Notice { text, .. } if text.starts_with("Failed to start"))
            })
        })
    }

    /// Subscribes device `ix` to `id`; each row's button ids.
    fn buttons(&mut self, ix: usize, id: &str) -> Vec<Vec<String>> {
        let call = Call::SessionSubscribe {
            session_id: id.into(),
            from_ix: None,
            limit: None,
        };
        let Reply::Snapshot(snapshot) = self.ok(ix, call) else {
            panic!("expected a snapshot");
        };
        snapshot.items.iter().map(button_ids).collect()
    }
}

fn button_ids(item: &RemoteItem) -> Vec<String> {
    match item {
        RemoteItem::Notice { actions, .. } => actions.iter().map(|a| a.id.clone()).collect(),
        _ => Vec::new(),
    }
}

fn answer(session_id: &str, request_id: &str, choice: PermissionChoice) -> Call {
    Call::CardRespond {
        session_id: session_id.into(),
        request_id: request_id.into(),
        answer: Answer::Permission {
            choice,
            message: None,
        },
    }
}

fn act(session_id: &str, ix: usize, action: &str) -> Call {
    Call::ItemAct {
        session_id: session_id.into(),
        ix: ix as u32,
        action: action.into(),
    }
}

#[::core::prelude::v1::test]
fn a_device_answers_an_agents_requests_but_never_with_secrets() {
    use PermissionChoice::{Allow, AllowAlways, Deny};
    let seed = Seed::new();
    let id = seed.session("Requests", vec![user("Go")]);
    let (phone, ipad) = (paired(IPHONE, Role::Full), paired("iPad mini", Role::View));
    let mut rig = Rig::start(&[&phone, &ipad]);
    let d = rig.connect(&phone, 1);
    let watching = rig.connect(&ipad, 2);
    let session = rig.session(&id);
    let graph = ChatItem::McpRequest {
        request_id: "graph".into(),
        request: json!({"graph": true, "tool": "send_mail", "area": "mail",
            "title": "Send an email", "fields": [["To", "a@example.com"]], "body": "Hi"}),
        decision: Decision::Pending,
    };
    rig.arrives(
        &session,
        vec![
            mcp("add", McpAction::Create),
            mcp("remove", McpAction::Delete),
            mcp("secrets", McpAction::Secrets),
            mcp("sign-in", McpAction::SignIn),
            graph,
            computer("use"),
            computer("use-again"),
        ],
    );

    // Only watching isn't enough, for either kind.
    for request in ["add", "use"] {
        let call = answer(&id, request, Allow);
        assert_eq!(rig.error(watching, call), ErrorCode::Forbidden);
        let call = answer(&id, request, AllowAlways);
        assert_eq!(rig.error(d, call), ErrorCode::Invalid, "asked every time");
    }
    for request in ["secrets", "sign-in", "graph"] {
        let call = answer(&id, request, Allow);
        assert_eq!(rig.error(d, call), ErrorCode::Forbidden, "{request}");
    }
    assert!(
        rig.decisions(&session)
            .iter()
            .all(|d| *d == Decision::Pending)
    );

    for (request, choice) in [
        ("add", Allow),
        ("remove", Deny),
        ("secrets", Deny),
        ("sign-in", Deny),
        ("graph", Deny),
        ("use", Allow),
        ("use-again", Deny),
    ] {
        assert_eq!(rig.ok(d, answer(&id, request, choice)), Reply::Done);
        let again = answer(&id, request, Allow);
        assert_eq!(rig.error(d, again), ErrorCode::Conflict, "{request}");
    }
    use Decision::{Allowed, Denied};
    assert_eq!(
        rig.decisions(&session),
        [Allowed, Denied, Denied, Denied, Denied, Allowed, Denied]
    );
    let marks = rig
        .cx
        .update(|cx| session.read(cx).record.remote_marks.clone());
    assert_eq!(marks["add"].device, IPHONE);
    assert_eq!(marks["use"].device, IPHONE);
    let activity = rig.activity();
    for what in [
        "Allowed an MCP server change",
        "Denied an MCP server change",
        "Allowed computer use",
        "Denied computer use",
    ] {
        assert!(activity.contains(&format!("{what} · {IPHONE}")), "{what}");
    }
}

#[::core::prelude::v1::test]
fn a_device_retries_a_failed_turn_once() {
    let seed = Seed::new();
    let id = seed.session("Failed", vec![user("Go")]);
    let (phone, ipad) = (paired(IPHONE, Role::Full), paired("iPad mini", Role::View));
    let mut rig = Rig::start(&[&phone, &ipad]);
    let d = rig.connect(&phone, 1);
    let watching = rig.connect(&ipad, 2);
    rig.connect_provider();
    let session = rig.session(&id);
    let notice = rig.cx.update(|cx| {
        session.update(cx, |s, cx| {
            s.ensure_transcript(cx);
            s.preview_failed_turn("Fix it", cx)
        })
    });
    assert_eq!(rig.buttons(d, &id)[notice], ["retry"]);
    let press = act(&id, notice, "retry");
    assert_eq!(rig.error(watching, press.clone()), ErrorCode::Forbidden);
    // Not a button of that row, nor of any.
    assert_eq!(
        rig.error(d, act(&id, notice, "compact")),
        ErrorCode::Conflict
    );
    assert_eq!(rig.error(d, act(&id, 0, "retry")), ErrorCode::Conflict);
    assert_eq!(rig.error(d, act(&id, 99, "nope")), ErrorCode::Conflict);

    assert_eq!(rig.ok(d, press.clone()), Reply::Done);
    // The row itself didn't change, but its button is gone.
    rig.event(d, "the notice without its button", |e| match e {
        rpc::Event::Items { upserts, .. } => upserts
            .iter()
            .find(|u| u.ix as usize == notice && button_ids(&u.item).is_empty())
            .map(|_| ()),
        _ => None,
    });
    assert_eq!(rig.error(d, press), ErrorCode::Conflict);
    assert!(rig.reached_the_agent(&session));
    let activity = rig.activity();
    assert!(activity.contains(&format!("Pressed Retry · {IPHONE}")));
}

#[::core::prelude::v1::test]
fn a_device_gets_an_oversized_conversation_going() {
    let seed = Seed::new();
    let notice = ChatItem::Notice {
        kind: NoticeKind::Error,
        text: "Prompt is too long".into(),
        action: Some(NoticeAction::Oversized {
            compact: true,
            clear: true,
        }),
    };
    let id = seed.session("Long", vec![user("Go"), notice]);
    let phone = paired(IPHONE, Role::Full);
    let mut rig = Rig::start(&[&phone]);
    let d = rig.connect(&phone, 1);
    assert_eq!(rig.buttons(d, &id)[1], ["compact", "new-conversation"]);
    // Without its provider the device hears why nothing would happen.
    assert_eq!(rig.error(d, act(&id, 1, "compact")), ErrorCode::Unavailable);
    rig.connect_provider();
    assert_eq!(rig.ok(d, act(&id, 1, "compact")), Reply::Done);
    let session = rig.session(&id);
    assert!(rig.reached_the_agent(&session));
}

#[::core::prelude::v1::test]
fn a_device_gives_up_on_a_container_and_keeps_its_message() {
    let seed = Seed::new();
    let id = seed.session("Boxed", vec![user("Go")]);
    let phone = paired(IPHONE, Role::Full);
    let mut rig = Rig::start(&[&phone]);
    let d = rig.connect(&phone, 1);
    let session = rig.session(&id);
    rig.cx.update(|cx| {
        session.update(cx, |s, cx| {
            s.ensure_transcript(cx);
            let spec = ContainerSpec {
                agent_id: "dev".into(),
                sandbox_id: "node".into(),
                sandbox_name: "Node".into(),
                dockerfile: "FROM alpine\n".into(),
                runtime: ContainerRuntime::Container,
                harness: s.record.setup.harness,
                session_id: s.record.id.clone(),
                cwd: s.record.cwd.clone(),
                mounts: Default::default(),
                skills: Vec::new(),
            };
            s.preview_failed_container("Held back", spec, cx);
        })
    });
    assert_eq!(
        rig.buttons(d, &id)[1],
        ["container-retry", "container-cancel"]
    );
    let cancel = act(&id, 1, "container-cancel");
    assert_eq!(rig.ok(d, cancel.clone()), Reply::Done);
    let queue = rig.cx.update(|cx| session.read(cx).queue.clone());
    assert_eq!(queue[0].text, "Held back");
    assert_eq!(rig.error(d, cancel), ErrorCode::Conflict);
}

#[::core::prelude::v1::test]
fn a_device_goes_on_after_a_failed_setup() {
    let seed = Seed::new();
    let tickets = ["setup-continue", "setup-retry"].map(|action| {
        let mut ticket = seed.ticket(action, Stage::InProgress);
        ticket.prepared = false;
        ticket.worktree = seed.project.path.join(action);
        std::fs::create_dir_all(ticket.worktree.join(".git")).unwrap();
        ticket.worktree_setup = Some(SetupState {
            status: SetupStatus::Failed,
            error: Some("npm failed".into()),
        });
        ticket.save().unwrap();
        (action, ticket)
    });
    let phone = paired(IPHONE, Role::Full);
    let mut rig = Rig::start(&[&phone]);
    let d = rig.connect(&phone, 1);
    for (action, ticket) in tickets {
        let id = ticket.session_id.clone();
        let session = rig.session(&id);
        let ix = rig.cx.update(|cx| {
            session.update(cx, |s, cx| {
                s.ensure_transcript(cx);
                s.push_failed_setup(cx)
            })
        });
        assert_eq!(rig.buttons(d, &id)[ix], ["setup-retry", "setup-continue"]);
        assert_eq!(rig.ok(d, act(&id, ix, action)), Reply::Done);
        rig.pump_until("the setup to be left behind", |rig| {
            let setup = rig.ticket(&ticket.id).unwrap().worktree_setup.unwrap();
            setup.status != SetupStatus::Failed
        });
        rig.pump_until("its buttons to go", |rig| {
            rig.buttons(d, &id)[ix].is_empty()
        });
        assert_eq!(rig.error(d, act(&id, ix, action)), ErrorCode::Conflict);
    }
}
