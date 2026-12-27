//! A board's autopilot switched from a device, and who works on its tickets.

use super::*;
use crate::agents;
use remote_protocol::rpc::{AutopilotStep, Board, ModelRef, TicketOptions, TicketSetup};

impl Rig {
    fn board(&mut self, ix: usize, call: Call) -> Board {
        match self.ok(ix, call) {
            Reply::Board { board } => *board,
            other => panic!("expected a board, got {other:?}"),
        }
    }

    fn ticket_options(&mut self, ix: usize, project: &str, ticket: Option<&str>) -> TicketOptions {
        let call = Call::TicketOptions {
            project_id: project.into(),
            ticket_id: ticket.map(str::to_string),
        };
        match self.ok(ix, call) {
            Reply::TicketOptions(options) => options,
            other => panic!("expected options, got {other:?}"),
        }
    }
}

#[::core::prelude::v1::test]
fn a_device_switches_autopilot_and_hears_what_it_does() {
    let seed = Seed::new();
    let planning = seed.ticket("Planned", Stage::Planning);
    let next = seed.ticket("Next", Stage::Todo);
    let phone = paired(IPHONE, Role::Full);
    let ipad = paired("iPad mini", Role::View);
    let mut rig = Rig::start(&[&phone, &ipad]);
    let d = rig.connect(&phone, 1);
    let watching = rig.connect(&ipad, 2);
    let id = seed.project.id.clone();
    let get = Call::BoardGet {
        project_id: id.clone(),
    };
    let set = |on| Call::BoardSetAutopilot {
        project_id: seed.project.id.clone(),
        on,
    };

    let manual = rig.board(watching, get.clone());
    assert_eq!(
        manual,
        Board {
            queue: vec![next.id.clone()],
            ..Board::default()
        }
    );
    assert_eq!(rig.error(watching, set(true)), ErrorCode::Forbidden);

    let on = rig.board(d, set(true));
    let current = on.current.clone().expect("a ticket it works on");
    assert!(on.autopilot);
    assert_eq!(
        (current.ticket_id, current.step),
        (planning.id.clone(), AutopilotStep::Plan)
    );
    assert_eq!(on.queue, std::slice::from_ref(&next.id));
    let told = rig.event(watching, "autopilot turned on", |event| match event {
        rpc::Event::BoardChanged { project_id, board } if *project_id == id => {
            board.autopilot.then(|| board.clone())
        }
        _ => None,
    });
    assert_eq!(*told, on);
    assert!(!rig.board(d, set(false)).autopilot);
    let activity = rig.activity();
    for what in ["Turned Autopilot on", "Turned Autopilot off"] {
        assert!(
            activity.contains(&format!("{what} · {IPHONE}")),
            "{activity:?}"
        );
    }
    let gone = Call::BoardGet {
        project_id: "gone".into(),
    };
    assert_eq!(rig.error(d, gone), ErrorCode::NotFound);
}

#[::core::prelude::v1::test]
fn a_device_hears_why_autopilot_switched_itself_off() {
    let seed = Seed::new();
    // No provider is connected, so it can't start.
    seed.ticket("Stuck", Stage::Todo);
    let phone = paired(IPHONE, Role::Full);
    let mut rig = Rig::start(&[&phone]);
    let d = rig.connect(&phone, 1);
    let set = |on| Call::BoardSetAutopilot {
        project_id: seed.project.id.clone(),
        on,
    };
    rig.board(d, set(true));
    let why = rig.event(d, "the reason", |event| match event {
        rpc::Event::BoardChanged { board, .. } => board.paused.clone(),
        _ => None,
    });
    assert_eq!(why, "“Stuck” couldn't start.");
    let get = Call::BoardGet {
        project_id: seed.project.id.clone(),
    };
    let board = rig.board(d, get);
    assert_eq!((board.autopilot, board.paused), (false, Some(why)));
}

#[::core::prelude::v1::test]
fn a_device_picks_who_works_on_a_ticket() {
    let seed = Seed::new();
    std::fs::create_dir_all(&seed.project.path).unwrap();
    crate::git::git(&seed.project.path, &["init", "-q"]).unwrap();
    let agent = agents::create(
        serde_json::from_value(json!({
            "name": "Reviewer",
            "harness": "codex",
            "provider": providers::CHATGPT_ID,
            "model": "gpt-5.4",
        }))
        .unwrap(),
        None,
    )
    .unwrap();
    let phone = paired(IPHONE, Role::Full);
    let mut rig = Rig::start(&[&phone]);
    rig.connect_provider();
    let workspace = rig.workspace.clone();
    rig.cx.update(|cx| {
        let models = ["gpt-5.4", "gpt-5.4-mini"]
            .map(|id| agent_core::ModelInfo::new(id, id))
            .to_vec();
        workspace.update(cx, |w, cx| {
            w.hub
                .update(cx, |h, _| h.seed_models(providers::CHATGPT_ID, models))
        })
    });
    let d = rig.connect(&phone, 1);
    let project = seed.project.id.clone();

    let options = rig.ticket_options(d, &project, None);
    assert_eq!(options.agents.len(), 1);
    assert_eq!(
        (
            options.agents[0].id.as_str(),
            options.agents[0].name.as_str()
        ),
        (agent.as_str(), "Reviewer")
    );
    let codex = options
        .harnesses
        .iter()
        .find(|h| h.id == "codex")
        .expect("Codex");
    assert_eq!(codex.models.len(), 2);
    assert!(codex.modes.iter().all(|m| m.id != "plan"));
    let mode = codex.modes.last().unwrap().id.clone();

    let model = |id: &str| ModelRef {
        provider: providers::CHATGPT_ID.into(),
        id: id.into(),
    };
    let pick = |agent: Option<&str>, harness: Option<&str>, model: Option<ModelRef>, mode: &str| {
        TicketSetup {
            agent: agent.map(str::to_string),
            harness: harness.map(str::to_string),
            model,
            mode: Some(mode.to_string()),
        }
    };
    let create = |setup: TicketSetup| Call::TicketCreate {
        project_id: seed.project.id.clone(),
        title: "Work".into(),
        description: None,
        stage: rpc::Stage::Backlog,
        images: vec![],
        setup: Some(Box::new(setup)),
    };
    for wrong in [
        pick(Some("nobody"), None, None, &mode),
        pick(None, Some("abacus"), Some(model("gpt-5.4")), &mode),
        pick(None, Some("codex"), Some(model("gpt-0")), &mode),
        pick(None, Some("codex"), None, &mode),
        pick(Some(&agent), None, None, "plan"),
        pick(Some(&agent), None, None, "warp"),
    ] {
        assert_eq!(
            rig.error(d, create(wrong.clone())),
            ErrorCode::Invalid,
            "{wrong:?}"
        );
    }

    let workspace = rig.workspace.clone();
    let last = |rig: &mut Rig| {
        rig.cx
            .update(|cx| workspace.read(cx).settings.last_ticket.clone())
    };
    let before = last(&mut rig);
    let Reply::Ticket { ticket, .. } = rig.ok(d, create(pick(Some(&agent), None, None, &mode)))
    else {
        panic!("expected a ticket");
    };
    assert_eq!(ticket.agent.as_deref(), Some("Reviewer"));
    let saved = rig.ticket(&ticket.id).unwrap().setup;
    assert_eq!(
        (saved.agent, saved.mode),
        (Some(agent.clone()), mode.clone())
    );
    // The desktop's next ticket starts as it would have.
    assert_eq!(last(&mut rig), before);

    let edit = Call::TicketEdit {
        ticket_id: ticket.id.clone(),
        title: None,
        description: None,
        add_images: vec![],
        remove: vec![],
        setup: Some(Box::new(TicketSetup {
            mode: None,
            ..pick(None, Some("codex"), Some(model("gpt-5.4-mini")), "")
        })),
    };
    rig.ok(d, edit);
    let options = rig.ticket_options(d, &project, Some(&ticket.id));
    assert_eq!(
        options.setup,
        TicketSetup {
            agent: None,
            harness: Some("codex".into()),
            model: Some(model("gpt-5.4-mini")),
            mode: Some(mode),
        }
    );
    assert_eq!(rig.ticket(&ticket.id).unwrap().title, "Work");
}
