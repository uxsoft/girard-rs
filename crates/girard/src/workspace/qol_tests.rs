//! Workspace tests of the small comforts: quitting, drafts, keys, filters.
//! One fixture opens a whole workspace with a project and a conversation;
//! the `#[ignore]`d previews write screenshots under `target/qol-ui-test`.

use super::Workspace;
use crate::{
    assets::Assets,
    design,
    kanban::{Stage, Ticket},
    session::{Session, Status},
    store,
};
use gpui_kit::component::{Theme, ThemeMode, WindowExt as _};
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AnyWindowHandle, App, AppContext as _, Context, Entity, HeadlessAppContext, Window, px, size,
};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

pub(super) struct Fixture {
    pub cx: HeadlessAppContext,
    pub window: AnyWindowHandle,
    pub workspace: Entity<Workspace>,
    /// The active conversation.
    pub session: Entity<Session>,
    pub project: store::ProjectRecord,
    _data: store::TestDataDir,
    _offline: super::OfflineWorkspaces,
    _temp: tempfile::TempDir,
}

impl Fixture {
    /// A workspace without a renderer, so its tests run by default.
    pub fn new() -> Self {
        Self::sized((1240., 820.))
    }

    pub fn sized(window: (f32, f32)) -> Self {
        Self::open(
            HeadlessAppContext::with_asset_source(
                Arc::new(gpui_wgpu::CosmicTextSystem::new("DejaVu Sans")),
                Arc::new(Assets),
            ),
            window,
        )
    }

    /// One that draws, for screenshots, zoomed to `GIRARD_PREVIEW_ZOOM`
    /// percent when that is set.
    pub fn drawing(mode: ThemeMode, window: (f32, f32)) -> Self {
        let cx = HeadlessAppContext::with_platform(
            Arc::new(gpui_wgpu::CosmicTextSystem::new("DejaVu Sans")),
            Arc::new(Assets),
            gpui_kit::platform::current_headless_renderer,
        );
        let mut this = Self::open(cx, window);
        this.cx.update(|cx| Theme::change(mode, None, cx));
        if let Some(percent) = preview_zoom() {
            use crate::design::{self, ZoomStep};
            this.update(|_, window, cx| {
                design::zoom_by(ZoomStep::Reset, window, cx);
                let step = if percent > 100 {
                    ZoomStep::In
                } else {
                    ZoomStep::Out
                };
                while design::percent() != percent {
                    design::zoom_by(step, window, cx);
                }
            });
        }
        this
    }

    fn open(mut cx: HeadlessAppContext, (width, height): (f32, f32)) -> Self {
        let temp = tempfile::tempdir().unwrap();
        let data = store::TestDataDir::new(temp.path().join("data"));
        let offline = super::OfflineWorkspaces::new();
        let folder = temp.path().join("girard");
        std::fs::create_dir_all(&folder).unwrap();
        let project = store::ProjectRecord::new("Girard".into(), folder);
        store::save_projects(std::slice::from_ref(&project)).unwrap();
        cx.update(|cx| {
            gpui_kit::init(cx);
            design::init(cx);
        });
        let mut parts = None;
        let handle = cx
            .open_window(size(px(width), px(height)), |window, cx| {
                let view = cx.new(|cx| Workspace::new(window, cx));
                let session = view.update(cx, |w, cx| {
                    let session = add_session(w, &project, "Fix the login", window, cx);
                    w.active = Some(session.clone());
                    w.settings.active_board = None;
                    session
                });
                parts = Some((view.clone(), session));
                cx.new(|cx| gpui_kit::base::Root::new(view, window, cx))
            })
            .unwrap();
        let (workspace, session) = parts.unwrap();
        let window: AnyWindowHandle = handle.into();
        cx.update(|cx| {
            cx.bind_keys(crate::app_bindings(cx));
            cx.bind_keys(crate::navigation_bindings(cx));
            crate::register_quit(cx);
            crate::register_navigation_actions(window, &workspace.downgrade(), cx);
            crate::register_workspace_actions(window, &workspace.downgrade(), cx);
            crate::register_palette_action(window, &workspace.downgrade(), cx);
        });
        cx.run_until_parked();
        Self {
            cx,
            window,
            workspace,
            session,
            project,
            _data: data,
            _offline: offline,
            _temp: temp,
        }
    }

    /// Runs `run` on the workspace in its window, then lets work settle.
    pub fn update<R>(
        &mut self,
        run: impl FnOnce(&mut Workspace, &mut Window, &mut Context<Workspace>) -> R,
    ) -> R {
        let workspace = self.workspace.clone();
        let result = self
            .cx
            .update_window(self.window, |_, window, cx| {
                workspace.update(cx, |w, cx| run(w, window, cx))
            })
            .unwrap();
        self.cx.run_until_parked();
        result
    }

    /// Runs `run` in the window, drawn as it is now.
    pub fn window<R>(&mut self, run: impl FnOnce(&mut Window, &mut App) -> R) -> R {
        let result = self
            .cx
            .update_window(self.window, |_, window, cx| {
                window.render_frame(cx);
                run(window, cx)
            })
            .unwrap();
        self.cx.run_until_parked();
        result
    }

    /// Presses `keys`, separated by spaces, spelled as key bindings are.
    pub fn press(&mut self, keys: &str) {
        for key in keys.split(' ') {
            self.cx
                .update_window(self.window, |_, window, cx| {
                    window.render_frame(cx);
                    window.dispatch_keystroke(
                        crate::keystroke(key, cx.platform_info().os).unwrap(),
                        cx,
                    );
                })
                .unwrap();
            self.cx.run_until_parked();
        }
    }

    pub fn shows(&mut self, id: &'static str) -> bool {
        self.window(|window, _| window.try_find(id).is_some())
    }

    /// Writes what the window shows to `target/qol-ui-test/<name>.png`.
    pub fn screenshot(&mut self, name: &str) {
        let output = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/qol-ui-test");
        std::fs::create_dir_all(&output).unwrap();
        self.window(|_, _| ());
        self.window(|_, _| ());
        self.cx
            .capture_screenshot(self.window)
            .unwrap()
            .save(output.join(match preview_zoom() {
                Some(percent) => format!("{name}-{percent}.png"),
                None => format!("{name}.png"),
            }))
            .unwrap();
    }
}

/// What `GIRARD_PREVIEW_ZOOM` asks for.
fn preview_zoom() -> Option<u32> {
    let percent = std::env::var("GIRARD_PREVIEW_ZOOM").ok()?.parse().ok()?;
    use crate::design::{MAX_ZOOM, MIN_ZOOM};
    ((MIN_ZOOM..=MAX_ZOOM).contains(&percent) && percent % 10 == 0).then_some(percent)
}

/// Adds an idle conversation of `project` to `w`.
pub(super) fn add_session(
    w: &mut Workspace,
    project: &store::ProjectRecord,
    title: &str,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) -> Entity<Session> {
    let mut record = store::SessionRecord::new(project, store::AgentSetup::default());
    record.title = title.into();
    let session = cx.new(|cx| Session::new(record, cx));
    w._subscriptions
        .extend(Workspace::watch_session(&session, window, cx));
    w.sessions.push(session.clone());
    session
}

/// Adds a started ticket in `stage` with a conversation of its own.
pub(super) fn add_ticket(
    w: &mut Workspace,
    project: &store::ProjectRecord,
    title: &str,
    stage: Stage,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) -> Entity<Session> {
    let session = add_session(w, project, title, window, cx);
    let mut ticket = Ticket::new(
        project,
        title.into(),
        "Prompt".into(),
        store::AgentSetup::default(),
    );
    ticket.session_id = session.read(cx).id().to_string();
    ticket.prepared = !stage.is_unstarted();
    ticket.set_stage(stage);
    ticket.save().unwrap();
    session.update(cx, |s, _| s.record.ticket = Some(stage.phase()));
    w.workflow.tickets.push(ticket);
    session
}

#[::core::prelude::v1::test]
fn quitting_asks_only_when_agents_work() {
    let mut f = Fixture::new();
    let asks = |f: &mut Fixture| {
        f.press("cmd-q");
        f.window(|window, cx| window.has_active_dialog(cx))
    };
    assert!(!asks(&mut f), "nothing to lose");
    let session = f.session.clone();
    f.update(|_, _, cx| session.update(cx, |s, _| s.preview_status(Status::Working)));
    assert!(asks(&mut f));
    f.window(|window, cx| window.click("confirm-cancel", cx));
    f.window(|window, cx| assert!(!window.has_active_dialog(cx)));
    // Cancelled, it asks again; asked twice, it doesn't stack a second one.
    assert!(asks(&mut f));
    assert!(f.update(|w, _, _| w.quit_question.upgrade().is_some()));
    f.press("escape");
    assert!(f.update(|w, _, _| w.quit_question.upgrade().is_none()));
}

/// Quitting goes through the workspace while it is there; without it, the app
/// quits by itself rather than not at all.
#[::core::prelude::v1::test]
fn quitting_works_without_the_main_window() {
    let mut f = Fixture::new();
    assert!(f.cx.update(crate::request_quit));
    f.window(|window, _| window.remove_window());
    assert!(!f.cx.update(crate::request_quit));
}

#[::core::prelude::v1::test]
fn a_clicked_notification_opens_its_conversation() {
    let mut f = Fixture::new();
    let project = f.project.clone();
    let other = f.update(|w, window, cx| add_session(w, &project, "Other", window, cx));
    let id = f.update(|w, _, cx| {
        w.open_board(&project.id, cx);
        other.read(cx).id().to_string()
    });
    f.update(|w, window, cx| w.open_notified(&id, window, cx));
    f.update(|w, _, _| {
        assert_eq!(w.active.as_ref(), Some(&other));
        assert_eq!(w.settings.active_board, None);
    });
    // One about a conversation deleted since opens nothing else.
    f.update(|w, window, cx| w.open_notified("gone", window, cx));
    f.update(|w, _, _| assert_eq!(w.active.as_ref(), Some(&other)));
}

#[::core::prelude::v1::test]
fn only_a_ticket_with_a_worktree_offers_it() {
    let mut f = Fixture::new();
    let project = f.project.clone();
    f.update(|w, window, cx| {
        let started = add_ticket(w, &project, "Started", Stage::InProgress, window, cx);
        let done = add_ticket(w, &project, "Done", Stage::Done, window, cx);
        assert!(w.session_checkout(started.read(cx)).is_some());
        assert!(w.session_checkout(done.read(cx)).is_none());
        assert!(
            w.session_checkout(w.active.clone().unwrap().read(cx))
                .is_none()
        );
    });
}

#[::core::prelude::v1::test]
fn drafts_and_queues_come_back_after_a_restart() {
    let mut f = Fixture::new();
    let project = f.project.clone();
    let session = f.session.clone();
    let other = f.update(|w, window, cx| add_session(w, &project, "Other", window, cx));
    f.window(|_, _| ());
    f.update(|w, window, cx| {
        w.composer
            .update(cx, |c, cx| c.set_value("Half a thought", window, cx));
        other.update(cx, |s, cx| {
            s.queue.push("Then test".into());
            cx.notify();
        });
    });
    f.update(|w, window, cx| w.activate(other.clone(), window, cx));
    f.window(|_, _| ());
    f.cx.advance_clock(std::time::Duration::from_secs(1));
    f.cx.run_until_parked();

    // What the next start reads, into sessions as they load.
    for s in [&session, &other] {
        f.update(|_, _, cx| s.update(cx, |s, _| s.queue.clear()));
    }
    let drafts = f.update(|_, _, cx| super::drafts::restore(&[session.clone(), other.clone()], cx));
    f.update(|_, _, cx| {
        let draft = &drafts[session.read(cx).id()];
        assert_eq!(draft.content.text().as_ref(), "Half a thought");
        assert_eq!(drafts.len(), 1);
        assert_eq!(other.read(cx).queue, ["Then test".into()]);
        assert!(other.read(cx).paused().is_some(), "held for the user");
    });

    // A deleted conversation's go with it.
    f.update(|w, _, cx| {
        w.sessions.clear();
        w.save_drafts(cx);
    });
    let drafts = f.update(|_, _, cx| super::drafts::restore(std::slice::from_ref(&session), cx));
    assert!(drafts.is_empty());
}

#[::core::prelude::v1::test]
fn escape_twice_stops_the_agent() {
    let mut f = Fixture::new();
    let session = f.session.clone();
    f.window(|_, _| ());
    f.update(|w, window, cx| w.focus_composer(window, cx));
    f.press("escape");
    assert!(
        f.update(|w, _, _| w.stop_armed.is_none()),
        "nothing to stop"
    );
    f.update(|_, _, cx| session.update(cx, |s, _| s.preview_status(Status::Working)));
    f.press("escape");
    assert!(f.update(|w, _, _| w.stop_armed.is_some()));
    // Too late, it only asks again.
    f.cx.advance_clock(std::time::Duration::from_secs(2));
    f.cx.run_until_parked();
    assert!(f.update(|w, _, _| w.stop_armed.is_none()));
    assert!(session_busy(&mut f));
    f.press("escape escape");
    assert!(!session_busy(&mut f));
}

#[::core::prelude::v1::test]
fn the_send_now_key_steers_the_running_turn() {
    let mut f = Fixture::new();
    let session = f.session.clone();
    f.window(|_, _| ());
    f.update(|w, window, cx| {
        session.update(cx, |s, _| s.preview_status(Status::Working));
        w.composer
            .update(cx, |c, cx| c.set_value("Mind the tests", window, cx));
        w.focus_composer(window, cx);
    });
    f.press("secondary-enter");
    f.update(|w, _, cx| {
        // No agent takes it here, so it goes first once the turn is cut.
        assert_eq!(session.read(cx).queue, ["Mind the tests".into()]);
        assert!(w.composer.read(cx).value().is_empty());
    });
}

/// A conversation of `count` messages with long replies.
fn long_conversation(f: &mut Fixture, count: usize) {
    use crate::store::ChatItem;
    let session = f.session.clone();
    f.update(|_, _, cx| {
        session.update(cx, |s, cx| {
            for n in 1..=count {
                let text = match n {
                    3 => "Now pause the queue when a turn fails".to_string(),
                    _ => format!("Message {n}"),
                };
                s.preview_item(
                    ChatItem::User {
                        text,
                        presentation: None,
                        attachments: Vec::new(),
                        at: Some(chrono::Utc::now()),
                    },
                    cx,
                );
                let text = "Queued messages live on the session.\n\n".repeat(40);
                s.preview_item(
                    ChatItem::Assistant {
                        text,
                        presentation: None,
                    },
                    cx,
                );
            }
        })
    });
}

#[::core::prelude::v1::test]
fn ticks_and_keys_jump_between_your_messages() {
    let mut f = Fixture::new();
    long_conversation(&mut f, 1);
    f.window(|_, _| ());
    assert!(!f.shows("ticks"), "one message needs no ticks");
    long_conversation(&mut f, 4);
    let session = f.session.clone();
    let mine: Vec<usize> = f.update(|w, window, cx| {
        w.focus_composer(window, cx);
        let items = session.read(cx).record.items.iter().enumerate();
        items
            .filter(|(_, i)| matches!(i, crate::store::ChatItem::User { .. }))
            .map(|(ix, _)| ix)
            .collect()
    });
    let top = |f: &mut Fixture| {
        f.window(|_, _| ());
        f.update(|_, _, cx| {
            let scroller = session.read(cx).scroller.read(cx);
            (
                scroller.logical_scroll_top().item_ix,
                scroller.is_scrolled_up(),
            )
        })
    };
    assert!(!top(&mut f).1, "it starts at the end");
    f.press("alt-up");
    assert_eq!(top(&mut f).0, mine[4], "the start of the last");
    f.press("alt-up alt-up");
    assert_eq!(top(&mut f).0, mine[2]);
    f.press("alt-down");
    assert_eq!(top(&mut f).0, mine[3]);
    assert!(f.shows("ticks"));
    let ticks = f.window(|window, _| window.find("ticks").bounds());
    let second = ticks.top() + ticks.size.height * (1.5 / mine.len() as f32);
    let at = gpui_kit::point(ticks.center().x, second);
    for (position, hovered) in [
        (at, Some(mine[1])),
        (gpui_kit::point(gpui_kit::px(1.), second), None),
    ] {
        f.window(|window, cx| {
            let moved = gpui_kit::MouseMoveEvent {
                position,
                pressed_button: None,
                modifiers: Default::default(),
            };
            window.dispatch_event(gpui_kit::PlatformInput::MouseMove(moved), cx);
        });
        f.update(|_, _, cx| assert_eq!(session.read(cx).tick_hovered, hovered));
    }
    click(&mut f, at);
    assert_eq!(top(&mut f).0, mine[1]);
    f.press("alt-down alt-down alt-down alt-down");
    assert!(!top(&mut f).1, "past the last is the end");
}

#[::core::prelude::v1::test]
#[ignore = "requires Vulkan; writes screenshots under target/qol-ui-test"]
fn qol_ticks_preview() {
    for (name, mode) in [("light", ThemeMode::Light), ("dark", ThemeMode::Dark)] {
        let mut f = Fixture::drawing(mode, (1000., 640.));
        long_conversation(&mut f, 9);
        let session = f.session.clone();
        f.update(|w, window, cx| w.focus_composer(window, cx));
        f.press("alt-up alt-up alt-up alt-up alt-up alt-up");
        f.update(|_, _, cx| {
            session.update(cx, |s, cx| {
                let third = s.record.items.len() - 14;
                s.tick_hovered = Some(third);
                cx.notify();
            })
        });
        f.screenshot(&format!("ticks-{name}"));
    }
}

/// A pending request to run `command`.
fn permission(command: &str) -> crate::store::ChatItem {
    crate::store::ChatItem::Permission {
        request_id: command.into(),
        tool_name: "Bash".into(),
        input: serde_json::json!({ "command": command }),
        reason: None,
        suggestions: serde_json::Value::Null,
        mcp_server: None,
        decision: crate::store::Decision::Pending,
    }
}

fn question(questions: serde_json::Value) -> crate::store::ChatItem {
    crate::store::ChatItem::Question {
        request_id: "question".into(),
        answers: vec![None; questions.as_array().unwrap().len()],
        input: serde_json::json!({ "questions": questions }),
        decision: crate::store::Decision::Pending,
    }
}

/// Past the time keys are ignored once a card shows them.
fn past_key_guard(f: &mut Fixture) {
    f.window(|_, _| ());
    f.cx.advance_clock(std::time::Duration::from_millis(600));
}

#[::core::prelude::v1::test]
fn keys_answer_the_first_permission_card() {
    use crate::store::{ChatItem, Decision};
    let mut f = Fixture::new();
    let session = f.session.clone();
    let start = f.update(|w, window, cx| {
        session.update(cx, |s, cx| {
            s.preview_status(Status::Working);
            for command in ["one", "two", "three", "four"] {
                s.preview_item(permission(command), cx);
            }
        });
        w.focus_composer(window, cx);
        session.read(cx).record.items.len() - 4
    });
    let decisions = |f: &mut Fixture| {
        f.update(|_, _, cx| {
            let items = session.read(cx).record.items.iter().skip(start);
            items
                .filter_map(|item| match item {
                    ChatItem::Permission { decision, .. } => Some(*decision),
                    _ => None,
                })
                .collect::<Vec<_>>()
        })
    };
    use Decision::{Allowed, AllowedAlways, Denied, Pending};
    f.window(|_, _| ());
    f.press("enter");
    assert_eq!(
        decisions(&mut f),
        [Pending; 4],
        "too soon to be meant for it"
    );

    past_key_guard(&mut f);
    f.press("enter enter");
    assert_eq!(
        decisions(&mut f),
        [Allowed, Pending, Pending, Pending],
        "the next card waits again"
    );
    past_key_guard(&mut f);
    f.press("shift-enter");
    past_key_guard(&mut f);
    f.update(|w, window, cx| w.composer.update(cx, |c, cx| c.insert("No", window, cx)));
    past_key_guard(&mut f);
    f.press("escape");
    assert_eq!(
        decisions(&mut f),
        [Allowed, AllowedAlways, Pending, Pending],
        "the keys are the message's"
    );
    f.update(|w, window, cx| w.composer.update(cx, |c, cx| c.set_value("", window, cx)));
    past_key_guard(&mut f);
    f.press("escape");
    assert_eq!(decisions(&mut f)[2], Pending, "it asks for a reason first");
    f.press("N o escape");
    assert_eq!(decisions(&mut f)[2], Pending, "back to the choices");
    f.press("escape escape");
    assert_eq!(decisions(&mut f), [Allowed, AllowedAlways, Denied, Pending]);
    // Typing goes to the message again, not to the field that's gone.
    f.press("a");
    assert_eq!(f.update(|w, _, cx| w.composer.read(cx).value()), "a");
    assert!(session_busy(&mut f), "Esc was the card's");
    assert!(f.update(|w, _, _| w.stop_armed.is_none()));
}

#[::core::prelude::v1::test]
fn keys_answer_a_question_card() {
    use crate::store::ChatItem;
    let mut f = Fixture::new();
    let session = f.session.clone();
    f.update(|w, window, cx| {
        let options = serde_json::json!([{ "label": "Header" }, { "label": "Strip" }]);
        let item = question(serde_json::json!([
            { "question": "Where?", "options": options },
            { "question": "Which?", "options": options, "multiSelect": true },
        ]));
        session.update(cx, |s, cx| s.preview_item(item, cx));
        w.focus_composer(window, cx);
    });
    past_key_guard(&mut f);
    f.press("enter");
    let picks = |f: &mut Fixture| {
        f.update(|_, _, cx| {
            let s = session.read(cx);
            s.question_picks(s.record.items.len() - 1)
        })
    };
    assert_eq!(picks(&mut f).step, 0, "not answered yet");
    f.press("1 2");
    assert_eq!(picks(&mut f).picked[0], [1], "one of them");
    f.press("enter 2 1 enter");
    let answers = f.update(|_, _, cx| match session.read(cx).record.items.last() {
        Some(ChatItem::Question { answers, .. }) => answers.clone(),
        _ => Vec::new(),
    });
    assert_eq!(
        answers,
        [Some("Strip".to_string()), Some("Strip, Header".to_string())]
    );
    assert_eq!(f.update(|w, _, cx| w.composer.read(cx).value()), "");
    // With nothing to pick, a digit is the start of a message.
    f.press("3");
    assert_eq!(f.update(|w, _, cx| w.composer.read(cx).value()), "3");
}

#[::core::prelude::v1::test]
#[ignore = "requires Vulkan; writes screenshots under target/qol-ui-test"]
fn qol_card_keys_preview() {
    for (name, mode) in [("light", ThemeMode::Light), ("dark", ThemeMode::Dark)] {
        let mut f = Fixture::drawing(mode, (1000., 640.));
        let session = f.session.clone();
        f.update(|_, _, cx| {
            session.update(cx, |s, cx| {
                s.preview_item(permission("git push --force-with-lease"), cx)
            })
        });
        f.screenshot(&format!("keys-permission-{name}"));
        f.update(|_, window, cx| {
            session.update(cx, |s, cx| {
                let ix = s.record.items.len() - 1;
                s.start_refusal(ix, window, cx);
                let input = s.refusal_input(ix).unwrap().clone();
                let why = "Use a new branch, don't force-push";
                input.update(cx, |input, cx| input.set_value(why, window, cx));
            })
        });
        f.screenshot(&format!("deny-{name}"));
        f.update(|_, _, cx| session.update(cx, |s, cx| s.cancel_refusal(cx)));
        let item = question(serde_json::json!([{
            "question": "Where should the filter go?",
            "options": [
                { "label": "Header", "description": "next to the board's name" },
                { "label": "Strip below it", "description": "always visible" },
            ],
        }]));
        f.update(|w, window, cx| {
            session.update(cx, |s, cx| s.preview_item(item, cx));
            w.focus_composer(window, cx);
        });
        past_key_guard(&mut f);
        f.press("enter");
        past_key_guard(&mut f);
        f.press("1");
        f.screenshot(&format!("keys-question-{name}"));
    }
}

fn session_busy(f: &mut Fixture) -> bool {
    let session = f.session.clone();
    f.update(|_, _, cx| session.read(cx).is_busy())
}

const OLD_QUEUE: &str = "    let steering = take(&mut self.steering);
    self.queue_ready = true;
    if self.is_working() {
        self.finish();
    }
";

#[::core::prelude::v1::test]
#[ignore = "requires Vulkan; writes screenshots under target/qol-ui-test"]
fn qol_edit_preview() {
    for (name, mode) in [("light", ThemeMode::Light), ("dark", ThemeMode::Dark)] {
        let mut f = Fixture::drawing(mode, (1240., 1000.));
        let session = f.session.clone();
        let cwd = f.update(|_, _, cx| session.read(cx).record.cwd.clone());
        std::fs::create_dir_all(cwd.join("session")).unwrap();
        let filler = "// filler\n".repeat(680);
        std::fs::write(
            cwd.join("session/events.rs"),
            format!("{filler}{OLD_QUEUE}"),
        )
        .unwrap();
        let input = serde_json::json!({
            "file_path": cwd.join("session/events.rs"),
            "old_string": OLD_QUEUE,
            "new_string": OLD_QUEUE.replace("= true;", "= steering\n        || !info.is_error;"),
        });
        let long: String = (1..=90)
            .map(|n| format!("line {n} of the notes\n"))
            .collect();
        let write = serde_json::json!({"file_path": cwd.join("docs/notes.md"), "content": long});
        let (tool, card) = f.update(|w, _, cx| {
            w.settings.sidebar_collapsed = true;
            session.update(cx, |s, cx| s.preview_edits(&input, &write, cx))
        });
        f.window(|_, _| ());
        f.update(|_, _, cx| session.update(cx, |s, cx| s.toggle_expanded(tool, cx)));
        f.window(|_, _| ());
        f.screenshot(&format!("edit-folded-{name}"));
        f.update(|_, _, cx| {
            session.update(cx, |s, cx| {
                s.toggle_edit((tool, 0), cx);
                s.toggle_edit((card, 0), cx);
            })
        });
        f.window(|_, _| ());
        f.screenshot(&format!("edit-open-{name}"));
        f.update(|_, _, cx| session.update(cx, |s, cx| s.set_search("ready", false, cx)));
        f.window(|_, _| ());
        f.screenshot(&format!("edit-search-{name}"));
    }
}

#[::core::prelude::v1::test]
#[ignore = "requires Vulkan; writes screenshots under target/qol-ui-test"]
fn qol_turn_files_preview() {
    for (name, mode) in [("light", ThemeMode::Light), ("dark", ThemeMode::Dark)] {
        let mut f = Fixture::drawing(mode, (1240., 700.));
        let session = f.session.clone();
        f.update(|w, _, cx| {
            w.settings.sidebar_collapsed = true;
            session.update(cx, |s, cx| {
                s.preview_turn(
                    "The queue now pauses after a failed turn, and the cards say so.",
                    &[
                        ("session/events.rs", 12, 3),
                        ("workspace/composer.rs", 41, 9),
                        ("workspace/ui_tests.rs", 58, 0),
                    ],
                    cx,
                );
                s.preview_turn(
                    "Renamed the module everywhere.",
                    &[
                        ("crates/girard/src/canvas/mod.rs", 2, 2),
                        ("crates/girard/src/session/mod.rs", 4, 1),
                        ("crates/girard/src/main.rs", 1, 1),
                        ("README.md", 8, 8),
                        ("DESIGN.md", 120, 14),
                        ("Cargo.toml", 1, 0),
                        ("Cargo.lock", 14, 2),
                        ("mise.toml", 1, 0),
                    ],
                    cx,
                );
            });
        });
        f.window(|_, _| ());
        f.screenshot(&format!("turn-files-{name}"));
    }
}

/// A repository whose branch `work` has two commits over `main`, and an
/// uncommitted file.
fn branch_repo(path: &Path) {
    use crate::git::git;
    std::fs::create_dir_all(path.join("session")).unwrap();
    let run = |args: &[&str]| {
        git(path, args).unwrap();
    };
    let commit = |file: &str, text: &str, subject: &str| {
        std::fs::write(path.join(file), text).unwrap();
        run(&["add", "."]);
        run(&["commit", "-q", "-m", subject]);
    };
    run(&["init", "-q", "-b", "main"]);
    run(&["config", "user.email", "t@example.com"]);
    run(&["config", "user.name", "T"]);
    run(&["config", "commit.gpgsign", "false"]);
    commit("session/events.rs", OLD_QUEUE, "Base");
    run(&["checkout", "-q", "-b", "work"]);
    commit("retry.rs", "pub fn retry() {}\n", "Retry failed turns");
    let new = OLD_QUEUE.replace("= true;", "= steering\n        || !info.is_error;");
    commit("session/events.rs", &new, "Pause the queue");
    std::fs::write(path.join("notes.md"), "# Later\n").unwrap();
}

/// Makes `session` that of a ticket merging into `main`, in its own folder.
fn branch_ticket(
    w: &mut Workspace,
    project: &store::ProjectRecord,
    session: &Entity<Session>,
    cx: &App,
) {
    let record = &session.read(cx).record;
    let setup = store::AgentSetup::default();
    let mut ticket = Ticket::new(project, "Ticket".into(), "Prompt".into(), setup);
    ticket.session_id = record.id.clone();
    ticket.target = Some("main".into());
    ticket.worktree = record.cwd.clone();
    w.workflow.tickets.push(ticket);
}

#[::core::prelude::v1::test]
fn a_changed_file_opens_where_its_change_is() {
    let mut f = Fixture::new();
    let (session, project) = (f.session.clone(), f.project.clone());
    let path = f.update(|_, _, cx| session.read(cx).record.cwd.clone());
    branch_repo(&path);
    f.update(|w, _, cx| {
        branch_ticket(w, &project, &session, cx);
    });
    let mut open = |file: &str| {
        let full = path.join(file);
        f.update(|w, window, cx| w.open_change(full, window, cx));
        for _ in 0..40 {
            std::thread::sleep(std::time::Duration::from_millis(25));
            f.cx.run_until_parked();
        }
        f.update(|w, _, cx| {
            let (viewer, _) = w.diff_viewers.values().next().unwrap();
            let scope = w.canvas_scope(cx);
            let tab = w.settings.canvas_tabs[&scope].active_tab().unwrap();
            (viewer.read(cx).file_paths(), tab.tool)
        })
    };
    use crate::canvas::CanvasTool;
    assert_eq!(
        open("notes.md"),
        (vec!["notes.md".into()], CanvasTool::Diff)
    );
    let all = ["notes.md", "retry.rs", "session/events.rs"].map(String::from);
    assert_eq!(open("retry.rs"), (all.to_vec(), CanvasTool::Diff));
    std::fs::write(path.join(".git/info/exclude"), "ignored.rs\n").unwrap();
    std::fs::write(path.join("ignored.rs"), "x").unwrap();
    assert_eq!(open("ignored.rs").1, CanvasTool::Editor);
}

/// Waits for the files of the conversation's folder to be listed and found.
fn settle_files(f: &mut Fixture) {
    for _ in 0..20 {
        std::thread::sleep(std::time::Duration::from_millis(25));
        f.window(|_, _| ());
    }
}

#[::core::prelude::v1::test]
fn an_at_sign_names_a_file_in_the_message() {
    let mut f = Fixture::new();
    let (session, project) = (f.session.clone(), f.project.clone());
    let path = f.update(|_, _, cx| session.read(cx).record.cwd.clone());
    branch_repo(&path);
    let write = |f: &mut Fixture, text: &str| {
        let text = text.to_string();
        f.update(|w, window, cx| {
            w.focus_composer(window, cx);
            w.composer.update(cx, |c, cx| {
                c.set_value("", window, cx);
                c.insert(text, window, cx);
            });
        });
        settle_files(f);
    };
    let text = |f: &mut Fixture| f.update(|w, _, cx| w.composer.read(cx).value().to_string());
    f.update(|w, _, cx| branch_ticket(w, &project, &session, cx));

    write(&mut f, "Look at @");
    let found = f.update(|w, _, _| w.mentioned().unwrap());
    let changed: Vec<&str> = found.changed.iter().map(|hit| hit.path.as_str()).collect();
    assert_eq!(changed, ["notes.md", "retry.rs", "session/events.rs"]);
    assert!(found.others.is_empty());

    // Enter puts it in and doesn't send.
    write(&mut f, "Look at @even");
    f.press("enter");
    assert_eq!(text(&mut f), "Look at session/events.rs ");
    f.update(|w, _, cx| {
        let tokens = w.composer.read(cx).tokens().len();
        assert_eq!(tokens, 1);
        assert!(w.completion(cx).is_none());
    });

    // Esc closes the list for this one, and typing on leaves it closed.
    write(&mut f, "And @ret");
    f.press("escape");
    assert!(f.update(|w, _, cx| w.completion(cx).is_none()));
    f.update(|w, window, cx| w.composer.update(cx, |c, cx| c.insert("r", window, cx)));
    settle_files(&mut f);
    assert!(f.update(|w, _, cx| w.completion(cx).is_none()));

    // Moving the cursor out of the name closes it too, and back in opens it.
    write(&mut f, "@retry");
    assert!(f.update(|w, _, cx| w.completion(cx).is_some()));
    f.press("home");
    assert!(f.update(|w, _, cx| w.completion(cx).is_none()));
}

/// What the open palette lists.
fn palette_listed(f: &mut Fixture) -> Vec<(String, Vec<String>)> {
    f.update(|w, _, cx| {
        let palette = w.palette.as_ref().and_then(|p| p.upgrade());
        palette.map_or_else(Vec::new, |p| p.read(cx).listed())
    })
}

#[::core::prelude::v1::test]
fn the_palette_finds_files() {
    let mut f = Fixture::new();
    let (session, project) = (f.session.clone(), f.project.clone());
    let path = f.update(|_, _, cx| session.read(cx).record.cwd.clone());
    branch_repo(&path);
    std::fs::write(path.join("retry_later.md"), "x\n").unwrap();
    f.update(|w, window, cx| {
        branch_ticket(w, &project, &session, cx);
        add_session(w, &project, "Retry the build", window, cx);
    });
    let files = || "Files in Girard".to_string();

    // Straight to files: those changed lead before anything is typed.
    f.press(crate::OPEN_FILE_KEY);
    settle_files(&mut f);
    let listed = palette_listed(&mut f);
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].0, files());
    assert_eq!(listed[0].1.len(), 4);
    f.press("r e t r y");
    settle_files(&mut f);
    let listed = palette_listed(&mut f);
    assert_eq!(
        listed[0],
        (files(), vec!["retry.rs".into(), "retry_later.md".into()])
    );
    assert_eq!(listed[1].1, ["Retry the build"]);

    // Esc clears the query, Backspace then takes the chip away.
    f.press("escape backspace");
    settle_files(&mut f);
    assert_eq!(palette_listed(&mut f)[0].0, "Projects");
    // Among everything else, files come last, from two characters on.
    f.press("r");
    settle_files(&mut f);
    assert!(palette_listed(&mut f).iter().all(|(h, _)| *h != files()));
    f.press("e t r y");
    settle_files(&mut f);
    let listed = palette_listed(&mut f);
    assert_eq!(listed[0].0, "Results");
    assert_eq!(listed.last().unwrap().0, files());

    // The key turns an open palette to files, and Enter opens the best one,
    // though its list isn't in yet.
    f.press(crate::OPEN_FILE_KEY);
    settle_files(&mut f);
    f.press("_ l enter");
    f.update(|w, _, cx| {
        assert!(palette_closed(w));
        let scope = w.canvas_scope(cx);
        let tab = w.settings.canvas_tabs[&scope].active_tab().unwrap();
        assert_eq!(tab.path.as_deref(), Some(&*path.join("retry_later.md")));
        assert!(w.settings.recent_targets.is_empty());
    });
}

fn palette_closed(w: &Workspace) -> bool {
    w.palette.as_ref().is_none_or(|p| p.upgrade().is_none())
}

#[::core::prelude::v1::test]
#[ignore = "requires Vulkan; writes screenshots under target/qol-ui-test"]
fn qol_quick_open_preview() {
    for (name, mode) in [("light", ThemeMode::Light), ("dark", ThemeMode::Dark)] {
        let mut f = Fixture::drawing(mode, (1000., 640.));
        let (session, project) = (f.session.clone(), f.project.clone());
        let path = f.update(|_, _, cx| session.read(cx).record.cwd.clone());
        branch_repo(&path);
        for file in ["session/retries.md", "session/entry.rs"] {
            std::fs::write(path.join(file), "x\n").unwrap();
        }
        f.update(|w, window, cx| {
            branch_ticket(w, &project, &session, cx);
            add_session(w, &project, "Retry the build", window, cx);
        });
        f.press(crate::OPEN_FILE_KEY);
        settle_files(&mut f);
        f.screenshot(&format!("quick-open-empty-{name}"));
        f.press("r e t r");
        settle_files(&mut f);
        f.screenshot(&format!("quick-open-{name}"));
        f.press(crate::COMMAND_PALETTE_KEY);
        f.press(crate::COMMAND_PALETTE_KEY);
        f.press("r e t r");
        settle_files(&mut f);
        f.screenshot(&format!("palette-files-{name}"));
    }
}

/// A reply and a tool row that name files of [`branch_repo`], and one that
/// isn't there.
const NAMES_FILES: &str = "The pause comes from `events.rs:4`. The rest is in \
    [the retry module](retry.rs), not in `missing.rs:593` as `the docs` say.";

fn show_files(f: &mut Fixture) -> PathBuf {
    let session = f.session.clone();
    let path = f.update(|_, _, cx| session.read(cx).record.cwd.clone());
    branch_repo(&path);
    let read = store::ChatItem::Tool {
        id: "t".into(),
        name: "Read".into(),
        input: serde_json::json!({ "file_path": path.join("session/events.rs"), "offset": 2 }),
        result: Some("…".into()),
        images: Vec::new(),
        is_error: false,
        nested: false,
        edit: None,
    };
    f.update(|_, _, cx| {
        session.update(cx, |s, cx| {
            s.preview_turn(NAMES_FILES, &[], cx);
            s.preview_item(read, cx);
        })
    });
    settle_files(f);
    path
}

/// Moves the pointer over `id`, and waits for what that brings up.
fn hover(f: &mut Fixture, id: &str) -> gpui_kit::Point<gpui_kit::Pixels> {
    let id = gpui_kit::ElementId::Name(id.to_string().into());
    let at = f.window(|window, cx| {
        let position = window.find(id).bounds().center();
        let input = gpui_kit::MouseMoveEvent {
            position,
            pressed_button: None,
            modifiers: Default::default(),
        };
        window.dispatch_event(gpui_kit::PlatformInput::MouseMove(input), cx);
        position
    });
    f.cx.advance_clock(std::time::Duration::from_millis(400));
    settle_files(f);
    at
}

fn click(f: &mut Fixture, position: gpui_kit::Point<gpui_kit::Pixels>) {
    f.window(|window, cx| {
        let (button, modifiers) = (gpui_kit::MouseButton::Left, Default::default());
        let down = gpui_kit::MouseDownEvent {
            button,
            position,
            modifiers,
            click_count: 1,
            first_mouse: false,
        };
        window.dispatch_event(gpui_kit::PlatformInput::MouseDown(down), cx);
        let up = gpui_kit::MouseUpEvent {
            button,
            position,
            modifiers,
            click_count: 1,
        };
        window.dispatch_event(gpui_kit::PlatformInput::MouseUp(up), cx);
    });
}

#[::core::prelude::v1::test]
fn paths_in_replies_show_and_open_their_file() {
    let mut f = Fixture::new();
    let path = show_files(&mut f);
    let opened = |f: &mut Fixture| {
        f.update(|w, _, cx| {
            let scope = w.canvas_scope(cx);
            let tabs = w.settings.canvas_tabs.get(&scope);
            tabs.and_then(|tabs| tabs.active_tab()?.path.clone())
        })
    };
    let at = |text: &str| format!("file-{}-path", NAMES_FILES.find(text).unwrap());

    assert!(!f.shows("peek-open"));
    let missing = hover(&mut f, &at("`missing"));
    assert!(!f.shows("peek-open"), "not a file after all");
    click(&mut f, missing);
    assert_eq!(opened(&mut f), None);

    let named = hover(&mut f, &at("`events"));
    assert!(f.shows("peek-open"));
    click(&mut f, named);
    assert_eq!(opened(&mut f), Some(path.join("session/events.rs")));

    // Even clicked before its file was looked up. The last card closes first,
    // since it covers the link.
    hover(&mut f, &at("`missing"));
    assert!(!f.shows("peek-open"));
    let link = gpui_kit::ElementId::Name(at("[the retry").into());
    let link = f.window(|window, _| window.find(link).bounds().center());
    click(&mut f, link);
    settle_files(&mut f);
    assert_eq!(opened(&mut f), Some(path.join("retry.rs")));

    // A tool row's path opens the file; the rest of the row still unfolds it.
    let tool = hover(&mut f, "tool-path-2-path");
    click(&mut f, tool);
    assert_eq!(opened(&mut f), Some(path.join("session/events.rs")));
    let session = f.session.clone();
    assert!(f.update(|_, _, cx| !session.read(cx).expanded.contains(&2)));
}

#[::core::prelude::v1::test]
#[ignore = "requires Vulkan; writes screenshots under target/qol-ui-test"]
fn qol_peek_preview() {
    for (name, mode) in [("light", ThemeMode::Light), ("dark", ThemeMode::Dark)] {
        let mut f = Fixture::drawing(mode, (1000., 640.));
        show_files(&mut f);
        f.screenshot(&format!("peek-rest-{name}"));
        let at = NAMES_FILES.find("`events").unwrap();
        hover(&mut f, &format!("file-{at}-path"));
        f.screenshot(&format!("peek-{name}"));
        let session = f.session.clone();
        f.update(|_, _, cx| session.update(cx, |s, cx| s.set_search("events", false, cx)));
        settle_files(&mut f);
        hover(&mut f, "tool-path-2-path");
        f.screenshot(&format!("peek-tool-{name}"));
    }
}

#[::core::prelude::v1::test]
#[ignore = "requires Vulkan; writes screenshots under target/qol-ui-test"]
fn qol_mention_preview() {
    for (name, mode) in [("light", ThemeMode::Light), ("dark", ThemeMode::Dark)] {
        let mut f = Fixture::drawing(mode, (1000., 640.));
        let (session, project) = (f.session.clone(), f.project.clone());
        let path = f.update(|_, _, cx| session.read(cx).record.cwd.clone());
        std::fs::create_dir_all(path.join("session")).unwrap();
        for file in ["search.rs", "seen.rs", "edits.rs", "queue.rs"] {
            std::fs::write(path.join("session").join(file), "x\n").unwrap();
        }
        branch_repo(&path);
        f.update(|w, window, cx| {
            branch_ticket(w, &project, &session, cx);
            w.focus_composer(window, cx);
            w.composer
                .update(cx, |c, cx| c.insert("Look at @retry", window, cx));
        });
        settle_files(&mut f);
        f.press("enter");
        f.update(|w, window, cx| {
            w.composer
                .update(cx, |c, cx| c.insert("and @se", window, cx));
        });
        settle_files(&mut f);
        f.screenshot(&format!("mention-{name}"));
    }
}

#[::core::prelude::v1::test]
#[ignore = "requires Vulkan; writes screenshots under target/qol-ui-test"]
fn qol_branch_preview() {
    for (name, mode) in [("light", ThemeMode::Light), ("dark", ThemeMode::Dark)] {
        let mut f = Fixture::drawing(mode, (1240., 700.));
        let (session, project) = (f.session.clone(), f.project.clone());
        let path = f.update(|_, _, cx| session.read(cx).record.cwd.clone());
        branch_repo(&path);
        f.update(|w, window, cx| {
            branch_ticket(w, &project, &session, cx);
            w.settings.sidebar_collapsed = true;
            w.settings.canvas_width = Some(560.);
            w.open_change(path.join("retry.rs"), window, cx);
        });
        let settle = |f: &mut Fixture| {
            for _ in 0..20 {
                std::thread::sleep(std::time::Duration::from_millis(25));
                f.window(|_, _| ());
            }
        };
        settle(&mut f);
        f.screenshot(&format!("branch-{name}"));
        f.update(|w, _, cx| {
            let (viewer, _) = w.diff_viewers.values().next().unwrap();
            viewer.update(cx, |v, cx| {
                v.pick_step(1, false, cx);
                v.pick_step(2, true, cx);
            });
        });
        settle(&mut f);
        f.screenshot(&format!("branch-commits-{name}"));
    }
}

#[::core::prelude::v1::test]
#[ignore = "requires Vulkan; writes screenshots under target/qol-ui-test"]
fn qol_recovery_preview() {
    for (name, mode) in [("light", ThemeMode::Light), ("dark", ThemeMode::Dark)] {
        let mut f = Fixture::drawing(mode, (1240., 820.));
        let session = f.session.clone();
        f.update(|w, window, cx| {
            w.settings.sidebar_collapsed = true;
            session.update(cx, |s, cx| s.preview_failure(&[], cx));
            w.focus_composer(window, cx);
        });
        f.screenshot(&format!("retry-notice-{name}"));
        f.update(|_, _, cx| {
            session.update(cx, |s, cx| {
                s.preview_failure(
                    &[
                        "Also update DESIGN.md with the new rules",
                        "Then run the UI tests",
                    ],
                    cx,
                )
            })
        });
        f.screenshot(&format!("recovery-{name}"));
        f.update(|_, _, cx| session.update(cx, |s, _| s.preview_status(Status::Working)));
        f.press("escape");
        f.screenshot(&format!("escape-{name}"));
    }
}

#[::core::prelude::v1::test]
#[ignore = "requires Vulkan; writes screenshots under target/qol-ui-test"]
fn qol_quit_preview() {
    for (name, mode) in [("light", ThemeMode::Light), ("dark", ThemeMode::Dark)] {
        let mut f = Fixture::drawing(mode, (1240., 820.));
        let session = f.session.clone();
        f.update(|_, _, cx| session.update(cx, |s, _| s.preview_status(Status::Working)));
        f.press("cmd-q");
        f.screenshot(&format!("quit-{name}"));
    }
}

/// Ends `session`'s turn, as its agent does.
fn finish_turn(f: &mut Fixture, session: &Entity<Session>) {
    for status in [Status::Working, Status::Idle] {
        f.update(|_, _, cx| {
            session.update(cx, |s, cx| {
                s.preview_status(status);
                cx.notify();
            })
        });
    }
}

#[::core::prelude::v1::test]
fn a_turn_that_ends_out_of_view_is_listed_until_seen() {
    let mut f = Fixture::new();
    let project = f.project.clone();
    let (other, done, review) = f.update(|w, window, cx| {
        let other = add_session(w, &project, "Other", window, cx);
        let done = add_ticket(w, &project, "Done", Stage::Done, window, cx);
        let review = add_session(w, &project, "Review", window, cx);
        review.update(cx, |s, _| s.record.review_of = Some("gone".into()));
        (other, done, review)
    });
    let unseen =
        |f: &mut Fixture, s: &Entity<Session>| f.update(|_, _, cx| s.read(cx).record.unseen);

    // The one in view is seen as it ends.
    f.window(|window, _| window.activate_window());
    let shown = f.session.clone();
    finish_turn(&mut f, &shown);
    assert!(!unseen(&mut f, &shown));

    let updated = f.update(|_, _, cx| other.read(cx).record.updated_at);
    finish_turn(&mut f, &other);
    assert!(unseen(&mut f, &other));
    assert_eq!(
        f.update(|_, _, cx| other.read(cx).record.updated_at),
        updated
    );
    finish_turn(&mut f, &review);
    assert!(!unseen(&mut f, &review), "its ticket reports it");

    // Working again, it isn't finished any more.
    f.update(|_, _, cx| {
        other.update(cx, |s, cx| {
            s.preview_status(Status::Working);
            cx.notify();
        })
    });
    assert!(!unseen(&mut f, &other));

    // What needs you comes first, then what finished; opening it marks it.
    finish_turn(&mut f, &other);
    finish_turn(&mut f, &done);
    let waiting = f.update(|w, window, cx| add_session(w, &project, "Waiting", window, cx));
    f.update(|_, _, cx| {
        waiting.update(cx, |s, cx| {
            s.preview_status(Status::NeedsInput);
            cx.notify();
        })
    });
    f.press(crate::NEXT_WAITING_KEY);
    assert!(f.update(|w, _, _| w.active.as_ref() == Some(&waiting)));
    f.press(crate::NEXT_WAITING_KEY);
    assert!(f.update(|w, _, _| w.active.as_ref() == Some(&other)));
    assert!(!unseen(&mut f, &other));

    // Marked as seen from the heading.
    f.update(|w, window, cx| w.activate(shown.clone(), window, cx));
    finish_turn(&mut f, &other);
    f.update(|w, _, cx| w.mark_seen(std::slice::from_ref(&other), cx));
    assert!(!unseen(&mut f, &other));
}

#[::core::prelude::v1::test]
#[ignore = "requires Vulkan; writes screenshots under target/qol-ui-test"]
fn qol_finished_preview() {
    for (name, mode) in [("light", ThemeMode::Light), ("dark", ThemeMode::Dark)] {
        let mut f = Fixture::drawing(mode, (1240., 820.));
        let project = f.project.clone();
        f.window(|window, _| window.activate_window());
        let made = f.update(|w, window, cx| {
            w.unfold_project(&project.id);
            [
                "Pause the queue",
                "Retry failed turns",
                "Filter the board",
                "App icon",
            ]
            .map(|title| add_session(w, &project, title, window, cx))
        });
        finish_turn(&mut f, &made[0]);
        finish_turn(&mut f, &made[1]);
        f.update(|_, _, cx| {
            made[2].update(cx, |s, cx| {
                s.preview_status(Status::Working);
                cx.notify();
            })
        });
        f.screenshot(&format!("finished-{name}"));
        f.update(|w, _, cx| {
            w.settings.sidebar_collapsed = true;
            made[2].update(cx, |s, cx| {
                s.preview_status(Status::Idle);
                cx.notify();
            });
            cx.notify();
        });
        f.screenshot(&format!("finished-rail-{name}"));
    }
}

/// The project's board with tickets that entered their stage a while ago.
fn board(f: &mut Fixture) {
    let project = f.project.clone();
    f.update(|w, window, cx| {
        for (title, stage, hours) in [
            ("Search the board", Stage::Backlog, 24 * 9),
            ("Keyboard shortcuts for the board", Stage::Todo, 26),
            ("Pause the queue after a failed turn", Stage::InProgress, 0),
            ("Retry failed provider requests", Stage::CodeReview, 3),
            ("Quick open for project files", Stage::CodeReview, 24 * 5),
            ("Deploy the relay", Stage::Done, 26),
            ("Copilot: tools show as Read", Stage::Done, 2),
        ] {
            let session = add_ticket(w, &project, title, stage, window, cx);
            let ticket = w.workflow.tickets.last_mut().unwrap();
            let at = chrono::Utc::now() - chrono::Duration::hours(hours);
            ticket.stages.last_mut().unwrap().at = at;
            if title.starts_with("Quick") {
                session.update(cx, |s, cx| {
                    s.preview_status(Status::NeedsInput);
                    s.record.updated_at = at + chrono::Duration::hours(1);
                    cx.notify();
                });
            }
        }
        w.settings.active_board = Some(project.id.clone());
        cx.notify();
    });
}

#[::core::prelude::v1::test]
#[ignore = "requires Vulkan; writes screenshots under target/qol-ui-test"]
fn qol_board_ages_preview() {
    for (name, mode) in [("light", ThemeMode::Light), ("dark", ThemeMode::Dark)] {
        let mut f = Fixture::drawing(mode, (2300., 620.));
        board(&mut f);
        f.screenshot(&format!("board-ages-{name}"));
    }
}

/// The titles the shown board lists, with each column's count.
fn board_titles(f: &mut Fixture) -> Vec<String> {
    f.window(|_, _| ());
    f.update(|w, _, cx| {
        let board = w.workflow.board_views.values().next().unwrap();
        board.read(cx).shown()
    })
}

#[::core::prelude::v1::test]
fn the_board_filters_by_text_and_toggles() {
    let mut f = Fixture::sized((1500., 620.));
    board(&mut f);
    f.update(|w, _, cx| {
        w.workflow.tickets[1].flagged = true;
        cx.notify();
    });
    assert_eq!(board_titles(&mut f).len(), 7);

    f.window(|window, cx| window.click("board-filter-flagged", cx));
    assert_eq!(board_titles(&mut f), ["Keyboard shortcuts for the board"]);
    f.window(|window, cx| window.click("board-filter-flagged", cx));

    f.window(|window, cx| window.click("board-filter-text", cx));
    f.press("t h e space b o a r d");
    assert_eq!(
        board_titles(&mut f),
        ["Search the board", "Keyboard shortcuts for the board"]
    );
    // Both have to hold.
    f.window(|window, cx| window.click("board-filter-needs-you", cx));
    assert!(board_titles(&mut f).is_empty());
    f.window(|window, cx| window.click("board-filter-text", cx));
    f.press("escape");
    let waiting = board_titles(&mut f);
    assert!(waiting.contains(&"Quick open for project files".into()));
    assert!(!waiting.contains(&"Deploy the relay".into()));
    f.window(|window, cx| window.click("board-filter-needs-you", cx));
    assert_eq!(board_titles(&mut f).len(), 7);

    // A narrow header folds it into a button.
    assert!(!f.shows("board-filter-open"));
    let mut f = Fixture::sized((1100., 620.));
    board(&mut f);
    assert!(f.shows("board-filter-open") && !f.shows("board-filter-text"));
    f.window(|window, cx| window.click("board-filter-open", cx));
    f.window(|window, cx| window.click("board-filter-needs-you", cx));
    assert_eq!(board_titles(&mut f).len(), 3);
}

#[::core::prelude::v1::test]
#[ignore = "requires Vulkan; writes screenshots under target/qol-ui-test"]
fn qol_board_filter_preview() {
    for (name, mode) in [("light", ThemeMode::Light), ("dark", ThemeMode::Dark)] {
        // Wide enough for the field at any GIRARD_PREVIEW_ZOOM.
        let mut f = Fixture::drawing(mode, (2200., 620.));
        board(&mut f);
        f.update(|w, _, cx| {
            w.workflow.tickets[4].flagged = true;
            cx.notify();
        });
        f.window(|window, cx| window.click("board-filter-text", cx));
        f.press("t h e");
        f.screenshot(&format!("board-filter-{name}"));
        f.window(|window, cx| window.click("board-filter-needs-you", cx));
        f.screenshot(&format!("board-filter-needs-you-{name}"));
        let mut f = Fixture::drawing(mode, (1000., 620.));
        board(&mut f);
        f.window(|window, cx| window.click("board-filter-open", cx));
        f.window(|window, cx| window.click("board-filter-needs-you", cx));
        f.screenshot(&format!("board-filter-folded-{name}"));
    }
}

/// The last ticket: its title, prompt and stage.
fn last_ticket(f: &mut Fixture) -> Option<(String, String, Stage)> {
    f.update(|w, _, _| {
        let ticket = w.workflow.tickets.last()?;
        Some((ticket.title.clone(), ticket.prompt.clone(), ticket.stage))
    })
}

#[::core::prelude::v1::test]
fn a_line_adds_a_ticket_from_anywhere() {
    let mut f = Fixture::new();
    let project = f.project.clone();
    let open = |f: &mut Fixture| f.window(|window, cx| window.has_active_dialog(cx));
    // The same key closes it again, and an empty line adds nothing.
    f.press(crate::NEW_TICKET_KEY);
    assert!(open(&mut f));
    f.press("enter");
    assert!(open(&mut f) && last_ticket(&mut f).is_none());
    f.press(crate::NEW_TICKET_KEY);
    assert!(!open(&mut f));

    f.press(crate::NEW_TICKET_KEY);
    f.press("F i x enter");
    assert!(!open(&mut f));
    assert_eq!(
        last_ticket(&mut f),
        Some(("Fix".into(), String::new(), Stage::Backlog))
    );
    f.update(|w, _, _| {
        let ticket = w.workflow.tickets.last().unwrap();
        assert_eq!(ticket.agent_prompt(), "Fix");
        assert_eq!(ticket.project_id, project.id);
        assert!(w.settings.active_board.is_none(), "still where you were");
    });

    // Nothing to run it with: it stays in the Backlog.
    f.press(crate::NEW_TICKET_KEY);
    f.press("G o secondary-enter");
    assert_eq!(
        last_ticket(&mut f),
        Some(("Go".into(), String::new(), Stage::Backlog))
    );

    // Tab goes on in the form, which takes a title alone too.
    f.press(crate::NEW_TICKET_KEY);
    f.press("B a r tab");
    assert!(open(&mut f));
    assert_eq!(last_ticket(&mut f).unwrap().0, "Go");
    assert!(f.update(|w, _, _| {
        w.quick_ticket
            .as_ref()
            .is_none_or(|bar| bar.upgrade().is_none())
    }));
}

#[::core::prelude::v1::test]
#[ignore = "requires Vulkan; writes screenshots under target/qol-ui-test"]
fn qol_quick_ticket_preview() {
    for (name, mode) in [("light", ThemeMode::Light), ("dark", ThemeMode::Dark)] {
        let mut f = Fixture::drawing(mode, (1240., 620.));
        f.press(crate::NEW_TICKET_KEY);
        f.press("F i x space t h e space l o g i n");
        f.screenshot(&format!("quick-ticket-{name}"));
        f.press("enter");
        f.screenshot(&format!("quick-ticket-added-{name}"));
        f.press(crate::NEW_TICKET_KEY);
        f.press("O t h e r tab");
        f.screenshot(&format!("quick-ticket-form-{name}"));
    }
}

#[::core::prelude::v1::test]
#[ignore = "requires Vulkan and writes screenshots under target/qol-ui-test; starts a shell"]
fn qol_launch_preview() {
    // SAFETY: this ignored test runs alone, before any shell thread starts.
    unsafe { std::env::set_var("SHELL", "/bin/sh") };
    for (name, mode) in [("light", ThemeMode::Light), ("dark", ThemeMode::Dark)] {
        let mut f = Fixture::drawing(mode, (1240., 620.));
        let session = f.session.clone();
        f.update(|w, window, cx| {
            w.open_launch_terminal(&session, false, window, cx);
            w.settings.canvas_open = false;
            let launch = w.launches.values_mut().next().unwrap();
            launch.port = 4312;
            cx.notify();
        });
        f.screenshot(&format!("launch-starting-{name}"));
        f.update(|w, _, cx| {
            let launch = w.launches.values_mut().next().unwrap();
            launch.state = super::launch_dev::LaunchState::Up;
            cx.notify();
        });
        f.window(|window, cx| window.click("launch-menu", cx));
        f.screenshot(&format!("launch-up-{name}"));
    }
}

/// Settings and the keys zoom everything, saved panel widths included, and
/// back; the pill shows for a moment.
#[::core::prelude::v1::test]
fn zoom_keys_scale_the_interface_and_show_a_pill() {
    use crate::design;
    let mut f = Fixture::new();
    long_conversation(&mut f, 9);
    let sidebar = |f: &mut Fixture| {
        f.window(|window, _| f32::from(window.find("sidebar-resize").bounds().center().x))
    };
    let before = sidebar(&mut f);
    f.press(crate::ZOOM_IN_KEY);
    f.press(crate::ZOOM_IN_KEY);
    assert_eq!(f.update(|_, _, cx| design::zoom(cx).percent()), 120);
    assert!(f.shows("zoom-pill-reset"));
    let zoomed = sidebar(&mut f);
    assert!((zoomed / before - 1.2).abs() < 0.02, "{before} → {zoomed}");
    assert_eq!(f.update(|w, _, _| w.settings.sidebar_width), None);
    // Dragging the edge saves the width it has at 100%.
    f.update(|w, window, cx| {
        w.resize_sidebar(design::units(gpui_kit::px(480.)), 10., window, cx);
        w.finish_sidebar_drag(cx);
    });
    let saved = f.update(|w, _, _| w.settings.sidebar_width).unwrap();
    assert!((saved - 400.).abs() < 0.1, "{saved}");

    f.cx.advance_clock(std::time::Duration::from_secs(2));
    f.cx.run_until_parked();
    assert!(!f.shows("zoom-pill-reset"));

    // The pointer on the pill keeps it, also after clicking its buttons.
    f.press(crate::ZOOM_IN_KEY);
    let larger = hover(&mut f, "zoom-pill-in");
    click(&mut f, larger);
    f.cx.advance_clock(std::time::Duration::from_secs(5));
    f.cx.run_until_parked();
    assert_eq!(f.update(|_, _, cx| design::zoom(cx).percent()), 140);
    assert!(f.shows("zoom-pill-reset"));
    hover(&mut f, "sidebar-resize");
    assert!(f.shows("zoom-pill-reset"));
    f.cx.advance_clock(std::time::Duration::from_secs(2));
    f.cx.run_until_parked();
    assert!(!f.shows("zoom-pill-reset"));

    f.press(crate::RESET_ZOOM_KEY);
    f.press(crate::ZOOM_OUT_KEY);
    assert_eq!(f.update(|_, _, cx| design::zoom(cx).percent()), 90);
    f.press(crate::RESET_ZOOM_KEY);
    assert_eq!(f.update(|_, _, cx| design::zoom(cx).percent()), 100);
}

/// The main views while zooming. `GIRARD_PREVIEW_ZOOM` zooms the other
/// previews.
#[::core::prelude::v1::test]
#[ignore = "requires Vulkan; writes screenshots under target/qol-ui-test"]
fn qol_zoom_preview() {
    use crate::design::{self, ZoomStep};
    for (percent, steps, mode) in [
        (80, (ZoomStep::Out, 2), ThemeMode::Light),
        (100, (ZoomStep::In, 0), ThemeMode::Light),
        (120, (ZoomStep::In, 2), ThemeMode::Dark),
        (150, (ZoomStep::In, 5), ThemeMode::Light),
    ] {
        let mut f = Fixture::drawing(mode, (1600., 900.));
        f.update(|_, window, cx| design::zoom_by(ZoomStep::Reset, window, cx));
        long_conversation(&mut f, 9);
        f.update(|w, window, cx| {
            for _ in 0..steps.1 {
                w.zoom(steps.0, window, cx);
            }
        });
        f.screenshot(&format!("zoom-chat-{percent}"));
        f.update(|w, window, cx| {
            crate::settings_dialog::nav::open_at(8, cx);
            w.open_settings(window, cx)
        });
        f.screenshot(&format!("zoom-settings-{percent}"));
        f.press("escape");
        board(&mut f);
        f.screenshot(&format!("zoom-board-{percent}"));
    }
}
