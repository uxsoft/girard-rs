//! Tickets: the strip, reviews and worktree setup.

use super::*;

/// A ticket's steps and moves in its conversation's toolbar, in both appearances: an
/// implementation ready to move on, a plan waiting for approval, and a review
/// with findings to fix.
#[test]
#[ignore = "requires Vulkan; writes isolated screenshots under target/ticket-strip-test"]
fn ticket_strip_preview() {
    use crate::kanban::{Review, ReviewStatus, Stage, Ticket};
    use crate::store;
    let output = preview_output("ticket-strip-test");
    let temp = tempfile::tempdir().unwrap();
    let _data = store::TestDataDir::new(temp.path().join("data"));
    let project = store::ProjectRecord::new("Girard".into(), temp.path().join("girard"));
    store::save_projects(std::slice::from_ref(&project)).unwrap();
    let setup = store::AgentSetup {
        agent: None,
        effort: None,
        harness: agent_core::HarnessKind::Codex,
        provider: providers::CHATGPT_ID.into(),
        model: Some("gpt-5.4".into()),
        mode: "auto".into(),
    };
    let mut sessions = Vec::new();
    for (name, title, stage) in [
        (
            "in-progress",
            "Move tickets from their conversation",
            Stage::InProgress,
        ),
        ("planning", "Plan the ticket strip", Stage::Planning),
        ("code-review", "Review the ticket strip", Stage::CodeReview),
    ] {
        let mut ticket = Ticket::new(&project, title.into(), "Do it".into(), setup.clone());
        ticket.stage = stage;
        ticket.prepared = true;
        ticket.initial_sent = true;
        let mut record = store::SessionRecord::new(&project, setup.clone());
        record.id = ticket.session_id.clone();
        record.title = title.into();
        if stage == Stage::Planning {
            record.final_plan = Some("# Plan\n\nAdd the strip.".into());
        }
        if stage == Stage::CodeReview {
            let mut review = Review::running("reviewer".into());
            review.status = ReviewStatus::Findings;
            ticket.review = Some(review);
        }
        store::save_session(&record).unwrap();
        ticket.save().unwrap();
        sessions.push((name, record.id));
    }
    for (appearance, mode) in [("light", ThemeMode::Light), ("dark", ThemeMode::Dark)] {
        let mut cx = preview_cx(mode);
        let (handle, workspace, ()) = cx.open_workspace_with((1100., 360.), |w, _window, cx| {
            w.hub
                .update(cx, |h, _| h.seed_usage_preview(providers::CHATGPT_ID))
        });
        cx.run_until_parked();
        for (name, id) in &sessions {
            cx.update(|cx| {
                workspace.update(cx, |w, cx| {
                    w.active = w.session_by_id(id, cx);
                    w.settings.active_board = None;
                    cx.notify();
                })
            });
            cx.run_until_parked();
            cx.update_window(handle.into(), |_, window, cx| {
                window.render_frame(cx);
                assert!(window.try_find("ticket-strip").is_some(), "{name}");
            })
            .unwrap();
            cx.save_shot(handle, output.join(format!("{name}-{appearance}.png")));
        }
    }
}

/// A ticket's conversation moves it on from its toolbar, by
/// its button or Cmd/Ctrl+Shift+Enter, and stays in front; a move that can't
/// run is disabled and says why. Needs no renderer, so it runs with the
/// default tests.
#[test]
fn the_ticket_strip_moves_its_ticket() {
    use crate::kanban::{Stage, Ticket};
    use crate::{session::Session, store};
    let temp = tempfile::tempdir().unwrap();
    let _data = store::TestDataDir::new(temp.path().join("data"));
    let _offline = crate::workspace::OfflineWorkspaces::new();
    let project = store::ProjectRecord::new("Girard".into(), temp.path().join("girard"));
    store::save_projects(std::slice::from_ref(&project)).unwrap();
    let setup = store::AgentSetup {
        agent: None,
        effort: None,
        harness: agent_core::HarnessKind::Codex,
        provider: providers::CHATGPT_ID.into(),
        model: Some("gpt-5.4".into()),
        mode: "auto".into(),
    };
    let ticket = |title: &str, stage| {
        let mut ticket = Ticket::new(&project, title.into(), "Do it".into(), setup.clone());
        ticket.stage = stage;
        let mut record = store::SessionRecord::new(&project, setup.clone());
        record.id = ticket.session_id.clone();
        store::save_session(&record).unwrap();
        ticket.save().unwrap();
        ticket
    };
    let backlog = ticket("Queue me", Stage::Backlog);
    let planning = ticket("Plan me", Stage::Planning);
    let mut cx = plain_cx();
    let (handle, workspace) = cx.open_workspace((1100., 720.));
    cx.update(|cx| {
        cx.bind_keys(crate::app_bindings(cx));
        crate::register_workspace_actions(handle.into(), &workspace.downgrade(), cx);
    });
    cx.run_until_parked();
    let open = |cx: &mut HeadlessAppContext, session_id: &str| {
        cx.update_window(handle.into(), |_, window, cx| {
            workspace.update(cx, |w, cx| {
                let session = w.session_by_id(session_id, cx).unwrap();
                w.activate(session, window, cx);
            })
        })
        .unwrap();
        cx.run_until_parked();
    };
    let press = |cx: &mut HeadlessAppContext, key: &str| {
        cx.update_window(handle.into(), |_, window, cx| {
            window.dispatch_keystroke(crate::keystroke(key, cx.platform_info().os).unwrap(), cx);
        })
        .unwrap();
        cx.run_until_parked();
    };
    // Whether the strip shows, and its next move's and skip's labels.
    let strip = |cx: &mut HeadlessAppContext| {
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            let button = |id: &'static str| {
                window
                    .try_find(id)
                    .map(|b| b.label().unwrap_or_default().to_owned())
            };
            (
                window.try_find("ticket-strip").is_some(),
                button("ticket-strip-next"),
                button("ticket-strip-skip"),
            )
        })
        .unwrap()
    };
    // The palette's entry for the conversation's ticket, if it offers one.
    let palette_move = |cx: &mut HeadlessAppContext| {
        cx.update(|cx| {
            workspace
                .read(cx)
                .palette_entries(cx)
                .into_iter()
                .find(|e| {
                    e.target
                        == crate::palette::Target::Action(
                            crate::palette::PaletteAction::MoveTicketToNextStage,
                        )
                })
                .map(|e| e.title)
        })
    };
    let set_background = |cx: &mut HeadlessAppContext, id: &str| {
        cx.update(|cx| {
            workspace.update(cx, |w, _| {
                w.workflow.background_tickets.insert(id.to_owned());
            })
        })
    };
    let background = |cx: &mut HeadlessAppContext, id: &str| {
        cx.update(|cx| workspace.read(cx).workflow.background_tickets.contains(id))
    };
    let click = |cx: &mut HeadlessAppContext, id: &'static str| {
        cx.update_window(handle.into(), |_, window, cx| window.click(id, cx))
            .unwrap();
        cx.run_until_parked();
    };
    let stage = |cx: &mut HeadlessAppContext, id: &str| {
        cx.update(|cx| {
            workspace
                .read(cx)
                .workflow
                .tickets
                .iter()
                .find(|t| t.id == id)
                .unwrap()
                .stage
        })
    };
    let active = |cx: &mut HeadlessAppContext| {
        cx.update(|cx| {
            workspace
                .read(cx)
                .active
                .as_ref()
                .map(|s| s.read(cx).id().to_owned())
        })
    };

    // Planning waits for a final plan: the move says so and doesn't run.
    open(&mut cx, &planning.session_id);
    assert_eq!(
        strip(&mut cx),
        (true, Some("Move to In Progress".into()), None)
    );
    // Work the board started in the background stays there.
    set_background(&mut cx, &planning.id);
    click(&mut cx, "ticket-strip-next");
    press(&mut cx, crate::MOVE_TICKET_KEY);
    assert_eq!(stage(&mut cx, &planning.id), Stage::Planning);
    assert!(background(&mut cx, &planning.id), "a blocked move keeps it");
    assert_eq!(
        palette_move(&mut cx),
        None,
        "the palette offers no blocked move"
    );

    // Queueing needs a usable model; with one, the button and the key both
    // move the ticket, and its conversation stays in front.
    open(&mut cx, &backlog.session_id);
    assert_eq!(
        strip(&mut cx),
        (
            true,
            Some("Move to To Do".into()),
            Some("Start planning".into())
        )
    );
    click(&mut cx, "ticket-strip-next");
    assert_eq!(stage(&mut cx, &backlog.id), Stage::Backlog);
    cx.update(|cx| {
        workspace.update(cx, |w, cx| {
            w.hub
                .update(cx, |h, _| h.seed_usage_preview(providers::CHATGPT_ID));
            cx.notify();
        })
    });
    cx.run_until_parked();
    assert_eq!(
        palette_move(&mut cx).as_deref(),
        Some("Move ticket to To Do")
    );
    strip(&mut cx);
    click(&mut cx, "ticket-strip-next");
    assert_eq!(stage(&mut cx, &backlog.id), Stage::Todo);
    assert_eq!(
        active(&mut cx).as_deref(),
        Some(backlog.session_id.as_str())
    );

    cx.update_window(handle.into(), |_, window, cx| {
        workspace.update(cx, |w, cx| {
            w.transition_ticket(&backlog.id, Stage::Backlog, window, cx)
        })
    })
    .unwrap();
    cx.run_until_parked();
    assert_eq!(stage(&mut cx, &backlog.id), Stage::Backlog);
    set_background(&mut cx, &backlog.id);
    // An unstarted ticket's conversation is read-only, with nothing to
    // focus, and the key still moves it.
    press(&mut cx, crate::MOVE_TICKET_KEY);
    assert_eq!(stage(&mut cx, &backlog.id), Stage::Todo);
    assert!(
        !background(&mut cx, &backlog.id),
        "a move from here brings it forward"
    );
    assert_eq!(
        active(&mut cx).as_deref(),
        Some(backlog.session_id.as_str())
    );

    // A conversation without a ticket has no strip, and the key does nothing.
    cx.update(|cx| {
        workspace.update(cx, |w, cx| {
            let record = store::SessionRecord::new(&project, store::AgentSetup::default());
            let session = cx.new(|cx| Session::new(record, cx));
            w.sessions.push(session.clone());
            w.active = Some(session);
            cx.notify();
        })
    });
    cx.run_until_parked();
    assert_eq!(strip(&mut cx), (false, None, None));
    press(&mut cx, crate::MOVE_TICKET_KEY);
    assert_eq!(stage(&mut cx, &backlog.id), Stage::Todo);
}

/// A ticket in Code Review and its reviewer, saved for a workspace to open:
/// the ticket and the reviewer's session id.
fn ticket_under_review(project: &crate::store::ProjectRecord) -> (crate::kanban::Ticket, String) {
    use crate::kanban::{Review, Stage, Ticket};
    use crate::store;
    let setup = store::AgentSetup {
        agent: None,
        effort: None,
        harness: agent_core::HarnessKind::Codex,
        provider: providers::CHATGPT_ID.into(),
        model: Some("gpt-5.4".into()),
        mode: "auto".into(),
    };
    let title = "Resume automations after sleep";
    let mut ticket = Ticket::new(project, title.into(), "Do it".into(), setup.clone());
    ticket.stage = Stage::CodeReview;
    ticket.prepared = true;
    ticket.initial_sent = true;
    let mut record = store::SessionRecord::new(project, setup.clone());
    record.id = ticket.session_id.clone();
    record.title = title.into();
    record.items.push(store::ChatItem::Assistant {
        text: "All 38 automation tests pass, including two new ones for missed runs.".into(),
        presentation: None,
    });
    store::save_session(&record).unwrap();
    let mut reviewer = store::SessionRecord::new(project, setup);
    reviewer.title = format!("Review: {title}");
    reviewer.review_of = Some(ticket.id.clone());
    ticket.review = Some(Review::running(reviewer.id.clone()));
    store::save_session(&reviewer).unwrap();
    ticket.save().unwrap();
    (ticket, reviewer.id)
}

/// A tool call of the reviewer's, finished or still running.
fn review_step(name: &str, input: serde_json::Value, done: bool) -> crate::store::ChatItem {
    crate::store::ChatItem::Tool {
        id: uuid::Uuid::new_v4().to_string(),
        name: name.into(),
        input,
        result: done.then(String::new),
        images: Vec::new(),
        is_error: false,
        nested: false,
        edit: None,
    }
}

/// A ticket's conversation and its code review's lead to each other with one
/// click, or Cmd/Ctrl+Shift+R, until the findings join the ticket's chat,
/// whose checklist then leads to the review. Needs no renderer, so it runs
/// with the default tests.
#[test]
fn a_ticket_and_its_code_review_open_each_other() {
    use crate::kanban::{Review, ReviewStatus};
    use crate::{session::Session, store};
    let temp = tempfile::tempdir().unwrap();
    let _data = store::TestDataDir::new(temp.path().join("data"));
    let _offline = crate::workspace::OfflineWorkspaces::new();
    let project = store::ProjectRecord::new("Girard".into(), temp.path().join("girard"));
    store::save_projects(std::slice::from_ref(&project)).unwrap();
    let (ticket, reviewer) = ticket_under_review(&project);
    let mut cx = plain_cx();
    let (handle, workspace) = cx.open_workspace((1100., 720.));
    cx.update(|cx| {
        cx.bind_keys(crate::app_bindings(cx));
        crate::register_workspace_actions(handle.into(), &workspace.downgrade(), cx);
    });
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        workspace.update(cx, |w, cx| {
            let session = w.session_by_id(&ticket.session_id, cx).unwrap();
            w.activate(session, window, cx);
        })
    })
    .unwrap();
    cx.run_until_parked();
    let shown = |cx: &mut HeadlessAppContext, id: &str| {
        let id = gpui_kit::SharedString::from(id.to_owned());
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            window.try_find(id).is_some()
        })
        .unwrap()
    };
    let click = |cx: &mut HeadlessAppContext, id: &str| {
        let id = gpui_kit::SharedString::from(id.to_owned());
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            window.click(id, cx)
        })
        .unwrap();
        cx.run_until_parked();
    };
    let press = |cx: &mut HeadlessAppContext| {
        cx.update_window(handle.into(), |_, window, cx| {
            let key = crate::keystroke(crate::CODE_REVIEW_KEY, cx.platform_info().os).unwrap();
            window.dispatch_keystroke(key, cx);
        })
        .unwrap();
        cx.run_until_parked();
    };
    let active = |cx: &mut HeadlessAppContext| {
        cx.update(|cx| {
            let active = workspace.read(cx).active.as_ref();
            active.map(|s| s.read(cx).id().to_owned()).unwrap()
        })
    };
    let palette = |cx: &mut HeadlessAppContext| {
        cx.update(|cx| {
            let entries = workspace.read(cx).palette_entries(cx);
            entries
                .into_iter()
                .find(|e| {
                    e.target
                        == crate::palette::Target::Action(
                            crate::palette::PaletteAction::ToggleCodeReview,
                        )
                })
                .map(|e| e.title)
        })
    };

    // Girard closed during the review, so it failed; without a code review
    // agent it can't run again, and trying doesn't leave the conversation.
    assert!(shown(&mut cx, "review-peek-retry"));
    click(&mut cx, "review-peek-retry");
    assert_eq!(active(&mut cx), ticket.session_id);

    // At work, it offers no retry, and the whole card opens it.
    cx.update(|cx| {
        workspace.update(cx, |w, cx| {
            let t = w.workflow.tickets.iter_mut().find(|t| t.id == ticket.id);
            t.unwrap().review = Some(Review::running(reviewer.clone()));
            cx.notify();
        });
        let session = workspace.read(cx).session_by_id(&reviewer, cx).unwrap();
        session.update(cx, |s, cx| {
            let input = serde_json::json!({"command": "git diff master"});
            s.preview_arrive(review_step("Bash", input, false), cx)
        });
    });
    // `update` leaves its effects for the next window update.
    cx.update_window(handle.into(), |_, _, _| {}).unwrap();
    cx.run_until_parked();
    assert!(!shown(&mut cx, "review-peek-retry"));
    assert!(!shown(&mut cx, "review-back"));
    assert_eq!(palette(&mut cx).as_deref(), Some("Open code review"));
    click(&mut cx, "review-peek");
    assert_eq!(active(&mut cx), reviewer);

    // Its bar leads back, and has no card of its own.
    assert!(!shown(&mut cx, "review-peek"));
    assert_eq!(
        palette(&mut cx).as_deref(),
        Some("Open ticket conversation")
    );
    click(&mut cx, "review-back");
    assert_eq!(active(&mut cx), ticket.session_id);

    // So do their buttons, and the key.
    click(&mut cx, "review-peek-open");
    assert_eq!(active(&mut cx), reviewer);
    click(&mut cx, "review-back-open");
    assert_eq!(active(&mut cx), ticket.session_id);
    press(&mut cx);
    assert_eq!(active(&mut cx), reviewer);
    press(&mut cx);
    assert_eq!(active(&mut cx), ticket.session_id);

    // Once the findings are in the chat, their card leads there instead.
    cx.update(|cx| {
        workspace.update(cx, |w, cx| {
            let t = w.workflow.tickets.iter_mut().find(|t| t.id == ticket.id);
            t.unwrap().review.as_mut().unwrap().status = ReviewStatus::Findings;
            let session = w.session_by_id(&ticket.session_id, cx).unwrap();
            session.update(cx, |s, cx| {
                let finding = store::ReviewItem {
                    checked: true,
                    text: "The last page is skipped".into(),
                    severity: Some("high".into()),
                };
                s.add_review_findings("Codex".into(), vec![finding], cx)
            });
            cx.notify();
        })
    });
    cx.update_window(handle.into(), |_, _, _| {}).unwrap();
    cx.run_until_parked();
    assert!(!shown(&mut cx, "review-peek"));
    let ix = cx.update(|cx| {
        let session = workspace.read(cx).session_by_id(&ticket.session_id, cx);
        session.unwrap().read(cx).pending_review().unwrap()
    });
    click(
        &mut cx,
        &format!("review-header-{}-{ix}", ticket.session_id),
    );
    assert_eq!(active(&mut cx), reviewer);
    press(&mut cx);
    assert_eq!(active(&mut cx), ticket.session_id);

    // A ticket that runs elsewhere has neither side here.
    let remote = |cx: &mut HeadlessAppContext, remote: bool, id: &str| {
        cx.update(|cx| {
            workspace.update(cx, |w, cx| {
                let t = w.workflow.tickets.iter_mut().find(|t| t.id == ticket.id);
                t.unwrap().remote = remote;
                w.active = w.session_by_id(id, cx);
                cx.notify();
            })
        })
    };
    for side in [&ticket.session_id, &reviewer] {
        remote(&mut cx, true, side);
        assert_eq!(palette(&mut cx), None);
        assert!(!shown(&mut cx, "review-back"));
        press(&mut cx);
        assert_eq!(&active(&mut cx), side);
    }
    remote(&mut cx, false, &ticket.session_id);

    // Other conversations have neither, and the key does nothing.
    let other = cx.update(|cx| {
        workspace.update(cx, |w, cx| {
            let record = store::SessionRecord::new(&project, store::AgentSetup::default());
            let id = record.id.clone();
            let session = cx.new(|cx| Session::new(record, cx));
            w.sessions.push(session.clone());
            w.active = Some(session);
            cx.notify();
            id
        })
    });
    cx.run_until_parked();
    assert!(!shown(&mut cx, "review-peek") && !shown(&mut cx, "review-back"));
    assert_eq!(palette(&mut cx), None);
    press(&mut cx);
    assert_eq!(active(&mut cx), other);
}

/// The review's card is drawn again for what the reviewer does and each
/// second of its turn, also while it waits for you, but not for each step of
/// its spinner.
#[test]
fn the_review_card_keeps_time_without_redrawing_for_its_spinner() {
    use crate::{kanban::Review, store};
    let temp = tempfile::tempdir().unwrap();
    let _data = store::TestDataDir::new(temp.path().join("data"));
    let _offline = crate::workspace::OfflineWorkspaces::new();
    let project = store::ProjectRecord::new("Girard".into(), temp.path().join("girard"));
    store::save_projects(std::slice::from_ref(&project)).unwrap();
    let (ticket, reviewer) = ticket_under_review(&project);
    let mut cx = plain_cx();
    let (handle, workspace) = cx.open_workspace((1100., 720.));
    cx.run_until_parked();
    cx.update(|cx| {
        workspace.update(cx, |w, cx| {
            let t = w.workflow.tickets.iter_mut().find(|t| t.id == ticket.id);
            t.unwrap().review = Some(Review::running(reviewer.clone()));
            w.active = w.session_by_id(&ticket.session_id, cx);
            w.settings.active_board = None;
            cx.notify();
        })
    });
    let arrive = |cx: &mut HeadlessAppContext, item: store::ChatItem| {
        cx.update(|cx| {
            let session = workspace.read(cx).session_by_id(&reviewer, cx).unwrap();
            session.update(cx, |s, cx| s.preview_arrive(item, cx));
        });
    };
    // How often the card is drawn over `SECONDS`, a frame every 80ms.
    const SECONDS: usize = 4;
    let drawn = |cx: &mut HeadlessAppContext| {
        let count = |cx: &mut HeadlessAppContext| {
            // Unlike `render_frame`, keeps what didn't change.
            cx.update_window(handle.into(), |_, window, cx| window.draw(cx).clear(cx))
                .unwrap();
            cx.update(|cx| {
                let peek = workspace.read(cx).review_peek.clone();
                peek.unwrap().read(cx).drawn
            })
        };
        // A session drawn lately ticks faster, for its transcript's spinner.
        cx.advance_clock(Duration::from_secs(1));
        cx.run_until_parked();
        let before = count(cx);
        for _ in 0..SECONDS * 1000 / 80 {
            cx.advance_clock(design::SPINNER_STEP);
            cx.run_until_parked();
            count(cx);
        }
        count(cx) - before
    };
    // A frame's worth of slack at either end.
    let each_second = SECONDS - 1..=SECONDS + 1;

    let diff = serde_json::json!({"command": "git diff master"});
    arrive(&mut cx, review_step("Bash", diff, false));
    let running = drawn(&mut cx);
    arrive(
        &mut cx,
        store::ChatItem::Permission {
            request_id: "1".into(),
            tool_name: "Bash".into(),
            input: serde_json::json!({"command": "cargo test"}),
            reason: None,
            suggestions: serde_json::json!([]),
            mcp_server: None,
            decision: store::Decision::Pending,
        },
    );
    let waiting = drawn(&mut cx);
    assert!(each_second.contains(&waiting), "waiting: {waiting}");
    assert!(each_second.contains(&running), "running: {running}");
}

/// The card over a ticket's composer in each state of its code review, and
/// the bar that leads back, in both appearances and in the narrowest pane.
#[test]
#[ignore = "requires Vulkan; writes isolated screenshots under target/review-link-test"]
fn review_link_preview() {
    use crate::kanban::{Review, ReviewStatus};
    use crate::store;
    let output = preview_output("review-link-test");
    for (appearance, mode) in [("light", ThemeMode::Light), ("dark", ThemeMode::Dark)] {
        let temp = tempfile::tempdir().unwrap();
        let _data = store::TestDataDir::new(temp.path().join("data"));
        let _offline = crate::workspace::OfflineWorkspaces::new();
        let project = store::ProjectRecord::new("Girard".into(), temp.path().join("girard"));
        store::save_projects(std::slice::from_ref(&project)).unwrap();
        let (ticket, reviewer) = ticket_under_review(&project);
        let mut cx = preview_cx(mode);
        for (pane, width) in [("", 1100.), ("-narrow", 700.)] {
            let (handle, workspace, ()) =
                cx.open_workspace_with((width, 480.), |w, _window, cx| {
                    w.hub
                        .update(cx, |h, _| h.seed_usage_preview(providers::CHATGPT_ID))
                });
            cx.run_until_parked();
            let show = |cx: &mut HeadlessAppContext, id: &str| {
                cx.update(|cx| {
                    workspace.update(cx, |w, cx| {
                        w.active = w.session_by_id(id, cx);
                        w.settings.active_board = None;
                        cx.notify();
                    })
                });
            };
            let review = |cx: &mut HeadlessAppContext, change: &dyn Fn(&mut Review)| {
                cx.update(|cx| {
                    workspace.update(cx, |w, cx| {
                        let t = w.workflow.tickets.iter_mut().find(|t| t.id == ticket.id);
                        change(t.unwrap().review.as_mut().unwrap());
                        cx.notify();
                    })
                })
            };
            let works = |cx: &mut HeadlessAppContext, item: store::ChatItem| {
                cx.update(|cx| {
                    let session = workspace.read(cx).session_by_id(&reviewer, cx).unwrap();
                    session.update(cx, |s, cx| s.preview_arrive(item, cx));
                });
            };
            let shoot = |cx: &mut HeadlessAppContext, name: &str| {
                cx.run_until_parked();
                cx.redraw(handle);
                cx.save_shot(
                    handle,
                    output.join(format!("{name}{pane}-{appearance}.png")),
                );
            };
            show(&mut cx, &ticket.session_id);
            review(&mut cx, &|r| {
                r.status = ReviewStatus::Failed;
                r.error = Some("The reviewer did not return its findings".into());
            });
            shoot(&mut cx, "failed");
            review(&mut cx, &|r| *r = Review::running(reviewer.clone()));
            cx.update(|cx| {
                workspace.update(cx, |w, cx| {
                    w.workflow.ticket_operations.insert(ticket.id.clone());
                    cx.notify();
                })
            });
            shoot(&mut cx, "starting");
            cx.update(|cx| {
                workspace.update(cx, |w, cx| {
                    w.workflow.ticket_operations.remove(&ticket.id);
                    cx.notify();
                })
            });
            let path = |p: &str| serde_json::json!({ "file_path": p });
            works(&mut cx, review_step("Read", path("src/scheduler.rs"), true));
            shoot(&mut cx, "first-step");
            // The card follows the reviewer by itself.
            works(&mut cx, review_step("Read", path("src/wakeups.rs"), true));
            let diff = serde_json::json!({"command": "git diff master...HEAD"});
            works(&mut cx, review_step("Bash", diff, false));
            shoot(&mut cx, "running");
            // Streamed text doesn't change the session's summary, which is
            // what notifies the workspace.
            cx.update(|cx| {
                let session = workspace.read(cx).session_by_id(&reviewer, cx).unwrap();
                session.update(cx, |s, cx| s.preview_stream("The scheduler", cx));
            });
            shoot(&mut cx, "writing");
            show(&mut cx, &reviewer);
            shoot(&mut cx, "review");
            show(&mut cx, &ticket.session_id);
            works(
                &mut cx,
                store::ChatItem::Permission {
                    request_id: "1".into(),
                    tool_name: "Bash".into(),
                    input: serde_json::json!({"command": "cargo test -p girard automations"}),
                    reason: None,
                    suggestions: serde_json::json!([]),
                    mcp_server: None,
                    decision: store::Decision::Pending,
                },
            );
            shoot(&mut cx, "waiting");
            review(&mut cx, &|r| {
                let finding = store::ReviewItem {
                    checked: true,
                    text: "The last page is skipped".into(),
                    severity: None,
                };
                r.status = ReviewStatus::Findings;
                r.held = Some(("Codex".into(), vec![finding; 3]));
            });
            shoot(&mut cx, "held");
        }
    }
}

#[test]
#[ignore = "requires Vulkan; writes isolated screenshots under target/worktree-setup-ui-test"]
fn worktree_setup_ui_preview() {
    use crate::worktree_setup_dialog::WorktreeSetupDialog;
    let temp = tempfile::tempdir().unwrap();
    let _data = crate::store::TestDataDir::new(temp.path().join("data"));
    let main = temp.path().join("main");
    std::fs::create_dir_all(main.join(".girard")).unwrap();
    std::fs::write(main.join(".girard/setup.sh"), "npm ci\n").unwrap();
    std::fs::write(main.join(".worktreeinclude"), "node_modules/\n.venv/\n").unwrap();
    let output = preview_output("worktree-setup-ui-test");
    let config = crate::store::WorktreeConfig {
        copy: vec![".env*".into(), "/config/local.json".into()],
        setup: "npm ci\ncp \"$GIRARD_MAIN_PATH/.env\" .".into(),
        teardown: "docker compose down".into(),
        ..Default::default()
    };
    for (appearance, mode) in [("light", ThemeMode::Light), ("dark", ThemeMode::Dark)] {
        let mut cx = preview_cx(mode);
        let (handle, workspace) = cx.open_workspace((1000., 900.));
        cx.run_until_parked();
        cx.update_window(handle.into(), |_, window, cx| {
            workspace.update(cx, |_, cx| {
                let view = cx.new(|cx| WorktreeSetupDialog::new(config.clone(), &main, window, cx));
                WorktreeSetupDialog::open(view, window, cx);
            })
        })
        .unwrap();
        cx.frames(handle, 3, Duration::from_millis(250));
        cx.save_shot(
            handle,
            output.join(format!("worktree-setup-{appearance}.png")),
        );
        // The variable menu lists what each variable holds.
        cx.update_window(handle.into(), |_, window, cx| {
            window.click("worktree-setup-variable", cx)
        })
        .unwrap();
        cx.run_until_parked();
        cx.redraw(handle);
        cx.save_shot(
            handle,
            output.join(format!("worktree-setup-variables-{appearance}.png")),
        );
    }
}
