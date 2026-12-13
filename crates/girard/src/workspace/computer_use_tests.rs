//! Computer use through the workspace: the access card, the session it
//! starts on a fake desktop, what shows while it runs, and how it ends.

use std::{path::PathBuf, sync::Arc, time::Duration};

use futures::{FutureExt as _, future::BoxFuture};
use gpui_kit::component::{Theme, ThemeMode};
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AnyWindowHandle, AppContext as _, Entity, HeadlessAppContext, px, size};
use serde_json::Value;

use super::{Workspace, peer_mcp::PeerReply};
use crate::{
    assets::Assets,
    computer_use::{self, EndReason},
    design,
    local_server::ComputerCall,
    session::{Session, SessionEvent, Status},
    store::{self, ChatItem, Decision},
};

struct Fixture {
    cx: HeadlessAppContext,
    handle: AnyWindowHandle,
    workspace: Entity<Workspace>,
    session: Entity<Session>,
}

fn open(cx: HeadlessAppContext, project: &store::ProjectRecord, mode: ThemeMode) -> Fixture {
    let mut cx = cx;
    cx.update(|cx| {
        gpui_kit::init(cx);
        design::init(cx);
        Theme::change(mode, None, cx);
    });
    let mut parts = None;
    let handle = cx
        .open_window(size(px(1100.), px(760.)), |window, cx| {
            let view = cx.new(|cx| Workspace::new(window, cx));
            let session = view.update(cx, |w, cx| {
                let mut record = store::SessionRecord::new(project, store::AgentSetup::default());
                record.title = "Check the build".into();
                let session = cx.new(|cx| Session::new(record, cx));
                w._subscriptions
                    .extend(Workspace::watch_session(&session, window, cx));
                w.sessions.push(session.clone());
                w.active = Some(session.clone());
                w.settings.active_board = None;
                w.settings.canvas_open = false;
                cx.notify();
                session
            });
            parts = Some((view.clone(), session));
            cx.new(|cx| gpui_kit::base::Root::new(view, window, cx))
        })
        .unwrap();
    let (workspace, session) = parts.unwrap();
    Fixture {
        cx,
        handle: handle.into(),
        workspace,
        session,
    }
}

impl Fixture {
    fn settle(&mut self) {
        for _ in 0..3 {
            self.cx.run_until_parked();
            self.cx
                .update_window(self.handle, |_, window, cx| window.render_frame(cx))
                .unwrap();
        }
    }

    fn call(&mut self, call: ComputerCall) -> BoxFuture<'static, Result<Value, String>> {
        let (workspace, session) = (self.workspace.clone(), self.session.clone());
        let reply = self
            .cx
            .update(|cx| workspace.update(cx, |w, cx| w.computer_call(&session, call, false, cx)));
        match reply {
            PeerReply::Now(result) => async move { result }.boxed(),
            PeerReply::Later(answer) => answer,
        }
    }

    /// Waits for `answer`, which the worker thread may give.
    fn wait(
        &mut self,
        mut answer: BoxFuture<'static, Result<Value, String>>,
    ) -> Result<Value, String> {
        for _ in 0..400 {
            self.settle();
            if let Some(result) = (&mut answer).now_or_never() {
                return result;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("no answer");
    }

    fn last(&mut self) -> (Status, usize, Option<ChatItem>) {
        let session = self.session.clone();
        self.cx.update(|cx| {
            let s = session.read(cx);
            (
                s.status(),
                s.record.items.len() - 1,
                s.record.items.last().cloned(),
            )
        })
    }

    fn last_notice(&mut self) -> String {
        let session = self.session.clone();
        self.cx.update(|cx| {
            session
                .read(cx)
                .record
                .items
                .iter()
                .rev()
                .find_map(|i| match i {
                    ChatItem::Notice { text, .. } => Some(text.clone()),
                    _ => None,
                })
                .unwrap_or_default()
        })
    }

    fn active(&mut self) -> bool {
        self.cx
            .update(|cx| computer_use::hub(cx).read(cx).active().is_some())
    }

    fn request(&mut self, apps: &[&str]) -> BoxFuture<'static, Result<Value, String>> {
        self.call(ComputerCall::RequestAccess {
            apps: apps.iter().map(|a| a.to_string()).collect(),
            reason: "Open the build log in Kate and check the last error.".into(),
        })
    }

    fn decide(&mut self, ix: usize, allow: bool) {
        let session = self.session.clone();
        self.cx
            .update(|cx| session.update(cx, |s, cx| s.decide_computer_access(ix, allow, cx)));
    }
}

fn data() -> (tempfile::TempDir, store::TestDataDir, store::ProjectRecord) {
    let temp = tempfile::tempdir().unwrap();
    let data = store::TestDataDir::new(temp.path().join("data"));
    let project = store::ProjectRecord::new("Computer use".into(), temp.path().into());
    store::save_projects(std::slice::from_ref(&project)).unwrap();
    (temp, data, project)
}

/// Without a renderer, so it runs everywhere.
#[::core::prelude::v1::test]
fn computer_use_asks_runs_and_stops_on_input_to_girard() {
    let (_temp, _data, project) = data();
    let _offline = super::OfflineWorkspaces::new();
    let cx = HeadlessAppContext::with_asset_source(
        Arc::new(gpui_wgpu::CosmicTextSystem::new("DejaVu Sans")),
        Arc::new(Assets),
    );
    let mut f = open(cx, &project, ThemeMode::Light);
    f.settle();

    // Acting first needs access.
    let early = f.call(ComputerCall::Screenshot { display: None });
    assert!(
        f.wait(early)
            .unwrap_err()
            .contains("request_computer_access")
    );

    // The request waits in a card; denying answers the agent.
    let mut answer = f.request(&["Kate"]);
    let (status, ix, item) = f.last();
    assert_eq!(status, Status::NeedsInput);
    let Some(ChatItem::ComputerAccess {
        request, decision, ..
    }) = item
    else {
        panic!("expected a computer use card");
    };
    assert_eq!(decision, Decision::Pending);
    assert_eq!(request["apps"][0]["name"], "Kate");
    assert_eq!(request["whole_desktop"], true);
    assert!((&mut answer).now_or_never().is_none());
    f.decide(ix, false);
    assert_eq!(f.wait(answer).unwrap()["status"], "denied");
    assert!(!f.active());

    // Allowing starts the session on the (fake) desktop.
    let answer = f.request(&["Kate"]);
    let ix = f.last().1;
    f.decide(ix, true);
    let granted = f.wait(answer).unwrap();
    assert_eq!(granted["status"], "granted");
    assert_eq!(granted["scope"], "whole_desktop");
    assert_eq!(granted["displays"].as_array().unwrap().len(), 1);
    assert!(f.active());
    assert!(f.last_notice().starts_with("Computer use started"));

    // Asking again during the session answers at once: it already covers
    // the whole desktop.
    let again = f.request(&["Dolphin"]);
    assert_eq!(f.wait(again).unwrap()["status"], "granted");

    let shot = f.call(ComputerCall::Screenshot { display: None });
    let shot = f.wait(shot).unwrap();
    assert_eq!(shot["$mcp_content"][0]["type"], "image");

    // A click anywhere in Girard ends it first and does nothing else: the
    // project crumb doesn't open the board.
    f.settle();
    let handle = f.handle;
    f.cx.update_window(handle, |_, window, cx| window.click("session-project", cx))
        .unwrap();
    f.settle();
    assert!(!f.active());
    assert_eq!(f.last_notice(), "Computer use ended: you used Girard.");
    let workspace = f.workspace.clone();
    assert_eq!(
        f.cx.update(|cx| workspace.read(cx).settings.active_board.clone()),
        None
    );
    let after = f.call(ComputerCall::Screenshot { display: None });
    assert!(
        f.wait(after)
            .unwrap_err()
            .contains("Computer use ended (the user stopped it)")
    );

    // The strip's Stop says you stopped it.
    let answer = f.request(&["Kate"]);
    let ix = f.last().1;
    f.decide(ix, true);
    f.wait(answer).unwrap();
    f.settle();
    f.cx.update_window(handle, |_, window, cx| {
        window.click("computer-use-strip-stop", cx)
    })
    .unwrap();
    f.settle();
    assert!(!f.active());
    assert_eq!(f.last_notice(), "Computer use ended: you stopped it.");

    // So does the pill's, in a window as Girard opens it: without
    // gpui-component's root.
    let answer = f.request(&["Kate"]);
    let ix = f.last().1;
    f.decide(ix, true);
    f.wait(answer).unwrap();
    let pill: AnyWindowHandle =
        f.cx.open_window(
            computer_use::indicator::pill_size(),
            computer_use::indicator::pill_view,
        )
        .unwrap()
        .into();
    for _ in 0..3 {
        f.cx.run_until_parked();
        f.cx.update_window(pill, |_, window, cx| window.render_frame(cx))
            .unwrap();
    }
    f.cx.update_window(pill, |_, window, cx| {
        window.click("computer-use-pill-stop", cx)
    })
    .unwrap();
    f.cx.update_window(pill, |_, window, _| window.remove_window())
        .unwrap();
    f.settle();
    assert!(!f.active());
    assert_eq!(f.last_notice(), "Computer use ended: you stopped it.");

    // The end of the agent's turn ends it too.
    let answer = f.request(&["Kate"]);
    let ix = f.last().1;
    f.decide(ix, true);
    f.wait(answer).unwrap();
    let session = f.session.clone();
    f.cx.update(|cx| session.update(cx, |_, cx| cx.emit(SessionEvent::TurnFinished)));
    f.settle();
    assert!(!f.active());
    assert_eq!(f.last_notice(), "Computer use ended: the turn ended.");

    // And the agent can stop it.
    let answer = f.request(&["Kate"]);
    let ix = f.last().1;
    f.decide(ix, true);
    f.wait(answer).unwrap();
    let stop = f.call(ComputerCall::Stop);
    assert_eq!(f.wait(stop).unwrap()["stopped"], true);
    assert!(!f.active());
    f.cx.update(|cx| {
        let hub = computer_use::hub(cx);
        hub.update(cx, |hub, cx| hub.end(EndReason::UserStopped, cx));
    });
}

/// Where Girard keeps the agent to its apps, asking for more shows a card
/// you can click while the session runs, and allowing keeps the apps it had,
/// also when the session ended while the card waited.
#[::core::prelude::v1::test]
fn asking_for_more_apps_keeps_the_ones_it_has() {
    let (_temp, _data, project) = data();
    let _offline = super::OfflineWorkspaces::new();
    let cx = HeadlessAppContext::with_asset_source(
        Arc::new(gpui_wgpu::CosmicTextSystem::new("DejaVu Sans")),
        Arc::new(Assets),
    );
    let mut f = open(cx, &project, ThemeMode::Light);
    f.cx.update(|cx| {
        computer_use::hub(cx).update(cx, |hub, _| hub.set_kind(computer_use::desktop::Kind::X11))
    });
    f.settle();
    let names = |f: &mut Fixture| {
        f.cx.update(|cx| {
            computer_use::hub(cx)
                .read(cx)
                .active()
                .map(|a| a.grant.names.clone())
        })
    };

    let answer = f.request(&["Kate"]);
    let ix = f.last().1;
    f.decide(ix, true);
    assert_eq!(f.wait(answer).unwrap()["scope"], "apps");

    // The card asks about Firefox, and says Kate stays; clicking its Allow
    // goes through the guard without ending the session.
    let answer = f.request(&["Kate", "Firefox"]);
    let (_, ix, item) = f.last();
    let Some(ChatItem::ComputerAccess { request, .. }) = item else {
        panic!("expected a computer use card");
    };
    assert_eq!(request["apps"].as_array().unwrap().len(), 1);
    assert_eq!(request["kept"], serde_json::json!(["Kate"]));
    f.settle();
    let handle = f.handle;
    f.cx.update_window(handle, |_, window, cx| {
        window.click(("computer-allow", ix), cx)
    })
    .unwrap();
    let granted = f.wait(answer).unwrap();
    assert_eq!(granted["apps"], serde_json::json!(["Kate", "Firefox"]));
    assert!(f.active());
    assert_eq!(names(&mut f), Some(vec!["Kate".into(), "Firefox".into()]));

    // The session ends while a card waits: allowing starts a new one with
    // every app.
    let answer = f.request(&["Dolphin"]);
    let ix = f.last().1;
    let session = f.session.clone();
    f.cx.update(|cx| session.update(cx, |_, cx| cx.emit(SessionEvent::TurnFinished)));
    f.settle();
    assert!(!f.active());
    f.decide(ix, true);
    f.wait(answer).unwrap();
    assert_eq!(
        names(&mut f),
        Some(vec!["Kate".into(), "Firefox".into(), "Dolphin".into()])
    );
    f.cx.update(|cx| {
        let hub = computer_use::hub(cx);
        hub.update(cx, |hub, cx| hub.end(EndReason::UserStopped, cx));
    });
}

#[test]
#[ignore = "requires Vulkan; writes screenshots under target/computer-use-ui-test"]
fn computer_use_ui_preview() {
    let output =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/computer-use-ui-test");
    std::fs::create_dir_all(&output).unwrap();
    let (_temp, _data, project) = data();
    for (appearance, mode) in [("light", ThemeMode::Light), ("dark", ThemeMode::Dark)] {
        let cx = HeadlessAppContext::with_platform(
            Arc::new(gpui_wgpu::CosmicTextSystem::new("DejaVu Sans")),
            Arc::new(Assets),
            gpui_kit::platform::current_headless_renderer,
        );
        let mut f = open(cx, &project, mode);
        let shot = |f: &mut Fixture, name: &str| {
            for _ in 0..6 {
                f.settle();
                f.cx.advance_clock(Duration::from_millis(100));
            }
            f.cx.capture_screenshot(f.handle)
                .unwrap()
                .save(output.join(format!("{name}-{appearance}.png")))
                .unwrap();
        };

        // The card, with a warning for an app that is as good as a shell.
        let answer = f.request(&["Kate", "Konsole"]);
        shot(&mut f, "card");

        // Running: the strip, the header's status and the sidebar's mark.
        let ix = f.last().1;
        f.decide(ix, true);
        f.wait(answer).unwrap();
        shot(&mut f, "running");

        // The pill, in a window of its own, as Girard opens it.
        let pill =
            f.cx.open_window(
                computer_use::indicator::pill_size(),
                computer_use::indicator::pill_view,
            )
            .unwrap();
        for _ in 0..4 {
            f.cx.run_until_parked();
            f.cx.update_window(pill.into(), |_, window, cx| window.render_frame(cx))
                .unwrap();
        }
        f.cx.capture_screenshot(pill.into())
            .unwrap()
            .save(output.join(format!("pill-{appearance}.png")))
            .unwrap();

        let session = f.session.clone();
        f.cx.update(|cx| session.update(cx, |_, cx| cx.emit(SessionEvent::TurnFinished)));
        shot(&mut f, "ended");
    }
}
