use std::sync::{Arc, Mutex};

use gpui_kit::{Entity, TestAppContext};

use std::time::Duration;

use gpui_kit::AppContext as _;

use super::actions::fake::FakeDesktop;
use super::{ComputerUse, ComputerUseEvent, Desktop, Display, EndReason, Kind};
use crate::local_server::ComputerCall;

fn fake(_: Kind) -> Result<Box<dyn Desktop>, String> {
    Ok(Box::new(FakeDesktop::default()))
}

fn refused(_: Kind) -> Result<Box<dyn Desktop>, String> {
    Err("The user declined the desktop's remote control dialog.".into())
}

fn hub_with(
    cx: &mut TestAppContext,
    opener: fn(Kind) -> Result<Box<dyn Desktop>, String>,
) -> (Entity<ComputerUse>, Arc<Mutex<Vec<ComputerUseEvent>>>) {
    let hub = cx.new(|_| ComputerUse {
        kind: Kind::Wayland,
        starting: None,
        active: None,
        ended: Default::default(),
        idle: None,
        opener,
    });
    let events = Arc::new(Mutex::new(Vec::new()));
    let seen = events.clone();
    cx.update(|cx| {
        cx.subscribe(&hub, move |_, event: &ComputerUseEvent, _| {
            seen.lock().unwrap().push(event.clone());
        })
        .detach();
    });
    (hub, events)
}

fn grant(
    hub: &Entity<ComputerUse>,
    session: &str,
    apps: &[&str],
    cx: &mut TestAppContext,
) -> Result<Vec<Display>, String> {
    let task = hub.update(cx, |hub, cx| {
        hub.grant(
            session.into(),
            format!("Session {session}"),
            apps.iter().map(|a| a.to_string()).collect(),
            cx,
        )
    });
    cx.executor().allow_parking();
    cx.foreground_executor().block_test(task)
}

fn act(
    hub: &Entity<ComputerUse>,
    session: &str,
    call: ComputerCall,
    cx: &mut TestAppContext,
) -> Result<serde_json::Value, String> {
    let future = hub.update(cx, |hub, cx| hub.act(session, call, cx))?;
    cx.foreground_executor().block_test(future)
}

#[gpui_kit::test]
fn one_session_at_a_time_until_its_turn_ends(cx: &mut TestAppContext) {
    let (hub, events) = hub_with(cx, fake);
    assert!(
        act(&hub, "a", ComputerCall::Screenshot { display: None }, cx)
            .unwrap_err()
            .contains("request_computer_access first")
    );

    let displays = grant(&hub, "a", &["Kate"], cx).unwrap();
    assert_eq!(displays.len(), 1);
    assert!(hub.read_with(cx, |hub, _| hub.is_active_for("a")));
    assert!(
        grant(&hub, "b", &["Kate"], cx)
            .unwrap_err()
            .contains("\"Session a\" is using the computer")
    );
    assert!(
        act(&hub, "b", ComputerCall::Screenshot { display: None }, cx).is_err(),
        "another session can't act"
    );

    // More apps join the running session.
    grant(&hub, "a", &["Dolphin", "kate"], cx).unwrap();
    hub.read_with(cx, |hub, _| {
        assert_eq!(hub.active().unwrap().grant.names, ["Kate", "Dolphin"]);
        assert_eq!(hub.active().unwrap().scope_label(), "whole desktop");
    });

    let shot = act(&hub, "a", ComputerCall::Screenshot { display: None }, cx).unwrap();
    assert_eq!(shot["$mcp_content"][0]["type"], "image");

    hub.update(cx, |hub, cx| hub.end_for("b", EndReason::TurnEnded, cx));
    assert!(hub.read_with(cx, |hub, _| hub.is_active_for("a")));
    hub.update(cx, |hub, cx| hub.end_for("a", EndReason::TurnEnded, cx));
    assert!(hub.read_with(cx, |hub, _| hub.active().is_none()));
    assert!(
        act(&hub, "a", ComputerCall::Screenshot { display: None }, cx)
            .unwrap_err()
            .contains("Computer use ended (your turn ended)")
    );
    assert_eq!(
        events.lock().unwrap().clone(),
        vec![
            ComputerUseEvent::Started {
                session_id: "a".into()
            },
            ComputerUseEvent::Ended {
                session_id: "a".into(),
                title: "Session a".into(),
                reason: EndReason::TurnEnded,
            },
        ]
    );

    // Now session b may.
    grant(&hub, "b", &["Kate"], cx).unwrap();
    assert!(hub.read_with(cx, |hub, _| hub.is_active_for("b")));
}

#[gpui_kit::test]
fn ends_after_five_idle_minutes(cx: &mut TestAppContext) {
    let (hub, events) = hub_with(cx, fake);
    grant(&hub, "a", &["Kate"], cx).unwrap();
    cx.executor().advance_clock(Duration::from_secs(4 * 60));
    act(&hub, "a", ComputerCall::Screenshot { display: None }, cx).unwrap();
    cx.executor().advance_clock(Duration::from_secs(4 * 60));
    assert!(
        hub.read_with(cx, |hub, _| hub.is_active_for("a")),
        "the action reset it"
    );
    cx.executor().advance_clock(Duration::from_secs(2 * 60));
    cx.run_until_parked();
    assert!(hub.read_with(cx, |hub, _| hub.active().is_none()));
    assert!(matches!(
        events.lock().unwrap().last(),
        Some(ComputerUseEvent::Ended {
            reason: EndReason::Idle,
            ..
        })
    ));
}

#[gpui_kit::test]
fn a_refused_desktop_releases_the_lock(cx: &mut TestAppContext) {
    let (hub, events) = hub_with(cx, refused);
    assert!(
        grant(&hub, "a", &["Kate"], cx)
            .unwrap_err()
            .contains("declined")
    );
    assert!(hub.read_with(cx, |hub, _| hub.held_by_other("b").is_none()));
    assert!(events.lock().unwrap().is_empty());
}

#[test]
fn ending_fails_queued_jobs_and_stops_typing() {
    use super::{ENDED, Worker};
    use std::sync::atomic::Ordering;

    let desktop = FakeDesktop::default();
    let inputs = desktop.inputs.clone();
    let (worker, _) = futures::executor::block_on(Worker::start(move || {
        Ok(Box::new(desktop) as Box<dyn Desktop>)
    }))
    .unwrap();
    let grant = super::actions::Grant {
        apps: Default::default(),
        enforce: false,
        own_pid: 0,
        names: Vec::new(),
    };
    // A job runs while two more wait behind it.
    let (release, released) = std::sync::mpsc::channel::<()>();
    let (started_tx, started) = std::sync::mpsc::channel::<()>();
    let running = worker.run(move |_| {
        started_tx.send(()).ok();
        released.recv().ok();
        Ok(())
    });
    let type_grant = grant.clone();
    let queued = worker.run(move |state| {
        state.act(
            &ComputerCall::TypeText {
                text: "a".repeat(100),
            },
            &type_grant,
        )
    });
    started.recv().unwrap();
    let cancelled = worker.cancelled.clone();
    drop(worker);
    assert!(cancelled.load(Ordering::SeqCst));
    release.send(()).unwrap();
    assert!(futures::executor::block_on(running).is_ok());
    assert_eq!(futures::executor::block_on(queued).unwrap_err(), ENDED);
    assert!(
        inputs.lock().unwrap().is_empty(),
        "nothing reached the desktop"
    );
}

#[test]
fn a_cancelled_session_stops_between_chunks_of_text() {
    use std::sync::atomic::{AtomicBool, Ordering};

    let desktop = FakeDesktop::default();
    let inputs = desktop.inputs.clone();
    let cancelled = Arc::new(AtomicBool::new(false));
    let mut state = super::actions::WorkerState::new(Box::new(desktop), cancelled.clone()).unwrap();
    let grant = super::actions::Grant {
        apps: Default::default(),
        enforce: false,
        own_pid: 0,
        names: Vec::new(),
    };
    state
        .act(
            &ComputerCall::TypeText {
                text: "a".repeat(40),
            },
            &grant,
        )
        .unwrap();
    assert_eq!(inputs.lock().unwrap().len(), 3, "typed in chunks of 16");
    cancelled.store(true, Ordering::SeqCst);
    assert!(
        state
            .act(&ComputerCall::TypeText { text: "b".into() }, &grant)
            .is_err()
    );
    assert_eq!(inputs.lock().unwrap().len(), 3);
}
