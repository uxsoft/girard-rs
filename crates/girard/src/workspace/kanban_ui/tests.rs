use super::*;
use gpui_kit::{
    HeadlessAppContext, InputEvent as _,
    component::{Theme, ThemeMode},
    test::TestWindowExt as _,
};
use std::{sync::Arc, time::Duration};
#[::core::prelude::v1::test]
#[ignore = "requires Vulkan; writes isolated screenshots under target/kanban-ui-test"]
fn kanban_ui_preview() {
    let output = std::env::current_dir()
        .unwrap()
        .join("../../target/kanban-ui-test");
    std::fs::create_dir_all(&output).unwrap();
    let temp = tempfile::tempdir().unwrap();
    let _data = store::TestDataDir::new(temp.path().join("data"));
    let mut project = ProjectRecord::new("Girard".into(), temp.path().into());
    project.target_branch = Some("main".into());
    let mut orchestrator = SessionRecord::new(&project, AgentSetup::default());
    orchestrator.project_orchestrator = true;
    orchestrator.title = "Orchestrator".into();
    project.orchestrator_session_id = Some(orchestrator.id.clone());
    store::save_session(&orchestrator).unwrap();
    store::save_projects(&[project.clone()]).unwrap();
    for (stage, title) in [
        (Stage::Todo, "Keyboard shortcuts for the board"),
        (Stage::Todo, "Improve repository error messages"),
        (Stage::Planning, "Search conversations across projects"),
        (Stage::InProgress, "Stream tool output in the transcript"),
        (Stage::CodeReview, "Retry failed provider requests"),
        (Stage::Merge, "Persist window layout"),
        (Stage::Done, "Support light and dark themes"),
    ] {
        let mut ticket = Ticket::new(
            &project,
            title.into(),
            "Explore the current behavior and prepare a plan for this change.".into(),
            AgentSetup {
                agent: None,
                effort: None,
                harness: HarnessKind::Codex,
                provider: "chatgpt".into(),
                model: Some("gpt-5.4".into()),
                mode: "auto".into(),
            },
        );
        ticket.stage = stage;
        // The card's last row at its fullest, and its longest agent name.
        if stage == Stage::Planning {
            ticket.issue = Some(kanban::IssueLink {
                number: 142,
                url: "https://github.com/example/girard/issues/142".into(),
                title: ticket.title.clone(),
                body: String::new(),
                stage,
                closed: false,
            });
            ticket.pull_request = Some(kanban::PullRequest {
                number: 171,
                url: "https://github.com/example/girard/pull/171".into(),
                node_id: "PR_171".into(),
            });
            let mut usage = crate::token_usage::UsageTotal {
                turns: 4,
                ..Default::default()
            };
            usage.models.add(
                "gpt-5.4",
                providers::api_cost::TokenCount {
                    input: 412_000,
                    ..Default::default()
                },
            );
            ticket.usage.insert(
                ticket.session_id.clone(),
                crate::token_usage::TicketSessionUsage {
                    role: crate::token_usage::UsageRole::Implementation,
                    usage,
                },
            );
            ticket.setup.model = Some("a-very-long-model-name-that-needs-truncating".into());
        }
        if title.starts_with("Keyboard") {
            ticket.setup.model = Some("a-very-long-model-name-that-needs-truncating".into());
        }
        if stage != Stage::Todo {
            ticket.prepared = true;
            ticket.initial_sent = true;
            let mut r = SessionRecord::new(&project, ticket.setup.clone());
            r.id = ticket.session_id.clone();
            r.title = ticket.title.clone();
            r.ticket = Some(stage.phase());
            r.items.push(store::ChatItem::Assistant {
                presentation: None,
                text: "Ready for review.".into(),
            });
            if stage == Stage::Planning {
                r.final_plan = Some("Add project search with keyboard navigation.".into());
            }
            if stage == Stage::Merge {
                ticket.error = Some(
                    "Orchestrator has uncommitted files. Commit or move them, then retry.".into(),
                );
            }
            store::save_session(&r).unwrap();
        }
        ticket.save().unwrap();
    }
    if std::env::var_os("GIRARD_KANBAN_BENCH").is_some() {
        for index in 0..94 {
            let mut ticket = Ticket::new(
                &project,
                format!("Benchmark ticket {index}: a longer title to exercise wrapping"),
                "Plan this task".into(),
                AgentSetup::default(),
            );
            if std::env::var("GIRARD_KANBAN_BENCH").as_deref() == Ok("distributed") {
                ticket.stage = Stage::ALL[index % Stage::ALL.len()];
                if ticket.stage != Stage::Todo {
                    ticket.prepared = true;
                    ticket.initial_sent = true;
                    let mut record = SessionRecord::new(&project, ticket.setup.clone());
                    record.id = ticket.session_id.clone();
                    record.title = ticket.title.clone();
                    record.ticket = Some(ticket.stage.phase());
                    if ticket.stage == Stage::Planning {
                        record.final_plan = Some("Benchmark plan".into());
                    }
                    record.items.push(store::ChatItem::Assistant {
                        presentation: None,
                        text: "Ready".into(),
                    });
                    store::save_session(&record).unwrap();
                }
            }
            ticket.save().unwrap();
        }
    }
    let settings = Settings {
        active_board: Some(project.id.clone()),
        ..Default::default()
    };
    store::save_settings(&settings).unwrap();
    // Invalid presentation metadata must warn after Root is installed, never
    // prevent the workspace from opening or lock the ticket workflow.
    store::write_atomic(
        &store::data_dir()
            .join("board-order")
            .join(format!("{}.json", project.id)),
        b"{invalid}",
    )
    .unwrap();
    for (width, height) in [(1540., 820.), (760., 600.)] {
        for (appearance, mode) in [("light", ThemeMode::Light), ("dark", ThemeMode::Dark)] {
            let mut cx = HeadlessAppContext::with_platform(
                Arc::new(gpui_wgpu::CosmicTextSystem::new("DejaVu Sans")),
                Arc::new(crate::assets::Assets),
                gpui_kit::platform::current_headless_renderer,
            );
            cx.update(|cx| {
                gpui_kit::init(cx);
                crate::design::init(cx);
                Theme::change(mode, None, cx);
            });
            let mut workspace = None;
            let handle = cx
                .open_window(size(px(width), px(height)), |window, cx| {
                    let view = cx.new(|cx| Workspace::new(window, cx));
                    workspace = Some(view.clone());
                    cx.new(|cx| gpui_kit::base::Root::new(view, window, cx))
                })
                .unwrap();
            cx.run_until_parked();
            cx.advance_clock(Duration::from_secs(1));
            cx.run_until_parked();
            cx.update_window(handle.into(), |_, window, cx| {
                // Startup recovery is exercised above; its toast shadow must
                // not overlap a card during the pixel-equivalence assertion.
                window.clear_notifications(cx);
                workspace.as_ref().unwrap().update(cx, |w, cx| {
                    let verify = |w: &mut Workspace, cx: &mut Context<Workspace>| {
                        w.refresh_ticket_delete_reasons(cx);
                        for ticket in &w.workflow.tickets {
                            assert_eq!(w.render_ticket_delete_reason(ticket), w.ticket_delete_reason(ticket, cx),
                                "rendered deletion availability must match live authorization for {}", ticket.id);
                        }
                    };
                    verify(w, cx);
                    let id = w.workflow.tickets[0].id.clone();
                    w.workflow.ticket_operations.insert(id.clone());
                    verify(w, cx);
                    w.workflow.ticket_operations.remove(&id);
                    let previous_error = w.workflow.workflow_error.replace("Test metadata error".into());
                    verify(w, cx);
                    w.workflow.workflow_error = previous_error;
                    // Also protect a ticket whose session links to the Orchestrator.
                    let original_session = w.workflow.tickets[0].session_id.clone();
                    w.workflow.tickets[0].session_id = w.projects[0].orchestrator_session_id.clone().unwrap();
                    verify(w, cx);
                    w.workflow.tickets[0].session_id = original_session;
                    verify(w, cx);
                    // Started cards show their worktree's git line.
                    for ticket in &w.workflow.tickets {
                        let mut git = kanban::GitStatus::default();
                        git.target = "origin/main".into();
                        git.fetched = true;
                        git.conflicts = Some(Vec::new());
                        match ticket.stage {
                            Stage::InProgress => {
                                (git.ahead, git.behind, git.added, git.removed) = (3, 5, 120, 40);
                                git.uncommitted = 2;
                            }
                            Stage::Merge => {
                                (git.ahead, git.behind, git.added) = (2, 1, 18);
                                git.conflicts = Some(vec!["src/main.rs".into()]);
                            }
                            _ => continue,
                        }
                        w.workflow.git_status.insert(ticket.id.clone(), git);
                    }
                    cx.notify();
                });
                window.render_frame(cx);
            })
            .unwrap();
            cx.run_until_parked();
            cx.capture_screenshot(handle.into())
                .unwrap()
                .save(output.join(format!("kanban-{appearance}-{width}.png")))
                .unwrap();
            // On autopilot: the toggle, its strip and To Do's queue.
            let set_autopilot = |cx: &mut HeadlessAppContext, on: bool| {
                cx.update_window(handle.into(), |_, window, cx| {
                    workspace.as_ref().unwrap().update(cx, |w, cx| {
                        w.projects[0].autopilot = on;
                        w.revision += 1;
                        cx.notify();
                    });
                    window.render_frame(cx);
                })
                .unwrap();
                cx.run_until_parked();
            };
            set_autopilot(&mut cx, true);
            cx.update(|cx| {
                let w = workspace.as_ref().unwrap().read(cx);
                let board = w.workflow.board_views.values().next().unwrap().read(cx);
                let strip = board
                    .test_model()
                    .autopilot
                    .clone()
                    .expect("the strip shows");
                assert_eq!(strip.queued, 2);
                let ticket = strip.ticket.expect("its ticket");
                // The most finished ticket: Merging's.
                assert_eq!(ticket.title, "Persist window layout");
                let todo = &board.test_model().columns[Stage::Todo.index()];
                assert_eq!(
                    todo.iter().map(|c| c.queue).collect::<Vec<_>>(),
                    [Some(1), Some(2)]
                );
            });
            cx.capture_screenshot(handle.into())
                .unwrap()
                .save(output.join(format!("autopilot-{appearance}-{width}.png")))
                .unwrap();
            set_autopilot(&mut cx, false);
            // The step button shows its shape on hover.
            if width == 1540. {
                cx.update_window(handle.into(), |_, window, cx| {
                    let id = workspace
                        .as_ref()
                        .unwrap()
                        .read(cx)
                        .workflow
                        .tickets
                        .iter()
                        .find(|t| t.stage == Stage::Planning)
                        .unwrap()
                        .id
                        .clone();
                    window.hover(SharedString::from(format!("ticket-step-{id}")), cx);
                    window.render_frame(cx);
                })
                .unwrap();
                cx.run_until_parked();
                cx.capture_screenshot(handle.into())
                    .unwrap()
                    .save(output.join(format!("step-hover-{appearance}-{width}.png")))
                    .unwrap();
            }
            // The ⋯ menu lists what the status band doesn't offer.
            if width == 1540. {
                cx.update_window(handle.into(), |_, window, cx| {
                    let id = workspace
                        .as_ref()
                        .unwrap()
                        .read(cx)
                        .workflow
                        .tickets
                        .iter()
                        .find(|t| t.stage == Stage::InProgress)
                        .unwrap()
                        .id
                        .clone();
                    window.click(SharedString::from(format!("ticket-menu-{id}")), cx);
                    window.render_frame(cx);
                })
                .unwrap();
                cx.run_until_parked();
                cx.update_window(handle.into(), |_, window, cx| window.render_frame(cx))
                    .unwrap();
                cx.capture_screenshot(handle.into())
                    .unwrap()
                    .save(output.join(format!("menu-{appearance}-{width}.png")))
                    .unwrap();
                cx.update_window(handle.into(), |_, window, cx| {
                    window.press("escape", cx);
                    window.render_frame(cx);
                })
                .unwrap();
                cx.run_until_parked();
            }
            // Merging is off-screen right of the Backlog's extra column.
            let preview_stages = if width == 1540. {
                vec![Stage::Todo, Stage::Planning, Stage::InProgress]
            } else {
                vec![Stage::Todo]
            };
            for preview_stage in preview_stages {
                // Compare the actual dragged view with its stationary source,
                // including focus styling and all action controls.
                let (source_bounds, preview_bounds) = cx
                    .update_window(handle.into(), |_, window, cx| {
                        let workspace = workspace.as_ref().unwrap();
                        let id = workspace.read(cx).workflow.board_orders[&project.id]
                            .column(preview_stage)[0]
                            .clone();
                        let source = window
                            .find(SharedString::from(format!("ticket-{id}")))
                            .bounds();
                        // On the title, below the agent picker, which doesn't drag.
                        let start = source.origin + point(px(18.), px(64.));
                        window.dispatch_event(
                            MouseDownEvent {
                                position: start,
                                button: MouseButton::Left,
                                click_count: 1,
                                modifiers: Default::default(),
                                first_mouse: false,
                            }
                            .to_platform_input(),
                            cx,
                        );
                        window.render_frame(cx);
                        // Keep the entire preview visible and separate from its
                        // source. On narrow windows the sidebar has enough room;
                        // below the source there may be less than one card height.
                        // Integral travel also preserves the text rasterization phase.
                        let destination = if width == 760. {
                            point(px(20.) - source.size.width - px(12.), px(20.))
                        } else {
                            point(px(20.), px(260.))
                        };
                        for offset in [point(px(20.), px(20.)), destination] {
                            window.dispatch_event(
                                MouseMoveEvent {
                                    position: start + offset,
                                    pressed_button: Some(MouseButton::Left),
                                    modifiers: Default::default(),
                                }
                                .to_platform_input(),
                                cx,
                            );
                            window.render_frame(cx);
                        }
                        assert!(cx.has_active_drag());
                        let preview = window.find("ticket-preview").bounds();
                        assert_eq!(
                            source.size, preview.size,
                            "Preview must retain source dimensions"
                        );
                        (source, preview)
                    })
                    .unwrap();
                let screenshot = cx.capture_screenshot(handle.into()).unwrap();
                screenshot
                    .save(output.join(format!("drag-{appearance}-{width}-{preview_stage:?}.png")))
                    .unwrap();
                let scale = screenshot.width() as f32 / width;
                let crop = |bounds: Bounds<Pixels>| {
                    image::imageops::crop_imm(
                        &screenshot,
                        (f32::from(bounds.origin.x) * scale).round() as u32,
                        (f32::from(bounds.origin.y) * scale).round() as u32,
                        (f32::from(bounds.size.width) * scale).round() as u32,
                        (f32::from(bounds.size.height) * scale).round() as u32,
                    )
                    .to_image()
                };
                let source = crop(source_bounds);
                let preview = crop(preview_bounds);
                source
                    .save(output.join(format!("source-{appearance}-{width}-{preview_stage:?}.png")))
                    .unwrap();
                preview
                    .save(output.join(format!(
                        "preview-{appearance}-{width}-{preview_stage:?}.png"
                    )))
                    .unwrap();
                // Rounded corners expose whatever is behind the floating card.
                // Compare the complete card body/border, excluding only those four
                // corner squares whose pixels include the destination background.
                let radius = (12. * scale) as u32;
                assert!(
                    source.enumerate_pixels().all(|(x, y, pixel)| {
                        let corner = (x < radius || x >= source.width() - radius)
                            && (y < radius || y >= source.height() - radius);
                        corner || pixel == preview.get_pixel(x, y)
                    }),
                    "Drag preview pixels differ from the source card"
                );
                cx.update_window(handle.into(), |_, window, cx| {
                    window.press("escape", cx);
                    assert!(!cx.has_active_drag());
                    window.render_frame(cx);
                })
                .unwrap();
            }
            cx.update_window(handle.into(), |_, window, cx| {
                workspace.as_ref().unwrap().update(cx, |w, cx| {
                    let ticket = w
                        .workflow
                        .tickets
                        .iter()
                        .find(|t| t.stage == Stage::Planning)
                        .unwrap()
                        .clone();
                    assert!(w.ticket_delete_reason(&ticket, cx).is_none());
                    let orchestrator = w
                        .sessions
                        .iter()
                        .find(|s| s.read(cx).record.project_orchestrator)
                        .unwrap()
                        .clone();
                    let mut linked_orchestrator = ticket.clone();
                    linked_orchestrator.session_id = orchestrator.read(cx).id().into();
                    assert_eq!(
                        w.ticket_delete_reason(&linked_orchestrator, cx),
                        Some("Orchestrator cannot be deleted")
                    );
                    w.workflow.ticket_operations.insert(ticket.id.clone());
                    assert!(w.ticket_delete_reason(&ticket, cx).is_some());
                    w.workflow.ticket_operations.remove(&ticket.id);
                    let session = w.ticket_session(&ticket, cx).unwrap();
                    session.update(cx, |s, _| s.queue.push("queued".into()));
                    assert!(w.ticket_delete_reason(&ticket, cx).is_some());
                    session.update(cx, |s, _| s.queue.clear());
                    // Both entry points resolve to the same confirmation; closing cancels.
                    w.delete_session(session, window, cx);
                });
                window.render_frame(cx);
            })
            .unwrap();
            cx.run_until_parked();
            cx.advance_clock(Duration::from_millis(250));
            cx.update_window(handle.into(), |_, window, cx| window.render_frame(cx))
                .unwrap();
            cx.capture_screenshot(handle.into())
                .unwrap()
                .save(output.join(format!("delete-{appearance}-{width}.png")))
                .unwrap();
            cx.update_window(handle.into(), |_, window, cx| {
                window.close_dialog(cx);
                workspace.as_ref().unwrap().update(cx, |w, cx| {
                    let ticket = w
                        .workflow
                        .tickets
                        .iter()
                        .find(|t| t.stage == Stage::Planning)
                        .unwrap()
                        .clone();
                    assert!(!ticket.deletion_pending);
                    assert!(w.ticket_session(&ticket, cx).is_some());
                    w.delete_ticket(&ticket.id, window, cx);
                });
                window.close_dialog(cx);
            })
            .unwrap();
            cx.update_window(handle.into(), |_, window, cx| {
                window.press("escape", cx);
                assert!(!cx.has_active_drag());
                window.render_frame(cx);
                let workspace = workspace.as_ref().unwrap();
                let ids = workspace.read(cx).workflow.board_orders[&project.id]
                    .column(Stage::Todo)
                    .to_vec();
                let first = window
                    .find(SharedString::from(format!("ticket-{}", ids[0])))
                    .bounds();
                let second = window
                    .find(SharedString::from(format!("ticket-{}", ids[1])))
                    .bounds();
                window.drag(
                    second.origin + point(px(18.), px(64.)),
                    first.origin + point(px(18.), px(4.)),
                    cx,
                );
                assert_eq!(
                    workspace.read(cx).workflow.board_orders[&project.id].column(Stage::Todo)[0],
                    ids[1]
                );
                assert_eq!(
                    kanban::order::BoardOrder::load(&project.id).unwrap(),
                    workspace.read(cx).workflow.board_orders[&project.id]
                );
                assert_eq!(
                    workspace.read(cx).settings.active_board.as_deref(),
                    Some(project.id.as_str())
                );
                assert!(workspace.read(cx).active.is_none());
            })
            .unwrap();
            cx.run_until_parked();
            cx.update_window(handle.into(), |_, window, cx| {
                // Reordering changes retained list geometry. Measure the next
                // gesture only after its notification has reached the board.
                window.render_frame(cx);
                let workspace = workspace.as_ref().unwrap();
                let before = workspace.read(cx).workflow.board_orders[&project.id].clone();
                let id = before.column(Stage::Todo)[0].clone();
                let card = window
                    .find(SharedString::from(format!("ticket-{id}")))
                    .bounds();
                let start = card.origin + point(px(18.), card.size.height * 0.4);
                // Dropping into the current position does not change order.
                window.drag(start, start + point(px(32.), px(12.)), cx);
                assert_eq!(
                    workspace.read(cx).workflow.board_orders[&project.id],
                    before
                );
                assert!(
                    !window.has_active_dialog(cx),
                    "Reordering must not activate a toolbar button"
                );
                // A rejected write leaves the prior manual order visible.
                let path = store::data_dir()
                    .join("board-order")
                    .join(format!("{}.json", project.id));
                std::fs::remove_file(&path).unwrap();
                std::fs::create_dir(&path).unwrap();
                workspace.update(cx, |w, cx| {
                    w.save_board_order(&project.id, Some((&id, Stage::Todo, None)), window, cx)
                });
                assert_eq!(
                    workspace.read(cx).workflow.board_orders[&project.id],
                    before
                );
                std::fs::remove_dir(&path).unwrap();
                before.save(&project.id).unwrap();
            })
            .unwrap();
            if width == 1540. {
                let setup = cx
                    .update_window(handle.into(), |_, window, cx| {
                        let workspace = workspace.as_ref().unwrap();
                        let originals = workspace.read(cx).workflow.tickets.clone();
                        let progress_id = &workspace.read(cx).workflow.board_orders[&project.id]
                            .column(Stage::InProgress)[0];
                        let progress = originals
                            .iter()
                            .find(|t| &t.id == progress_id)
                            .unwrap()
                            .clone();

                        // Seven columns overflow the window: bring Merging
                        // into view.
                        let board = workspace.read(cx).workflow.board_views[&project.id].clone();
                        board.update(cx, |b, cx| b.test_scroll_board(px(560.), cx));
                        window.render_frame(cx);
                        let from = window
                            .find(SharedString::from(format!("ticket-{}", progress.id)))
                            .bounds()
                            .origin
                            + point(px(18.), px(64.));
                        // Drop on Merging's visible part, clear of the edge that
                        // scrolls the board.
                        let to = window.find("column-Merging").bounds().origin
                            + point(px(40.), px(300.));
                        window.drag(from, to, cx);
                        assert_eq!(
                            workspace
                                .read(cx)
                                .workflow
                                .tickets
                                .iter()
                                .find(|t| t.id == progress.id)
                                .unwrap()
                                .stage,
                            Stage::InProgress
                        );
                        workspace.update(cx, |w, cx| {
                            for ticket in &mut w.workflow.tickets {
                                if ticket.stage == Stage::Merge {
                                    ticket.stage = Stage::Done;
                                }
                            }
                            // Fixed merge target prevents Git discovery; missing test credentials
                            // prevent an agent from starting after the actual transition.
                            w.workflow
                                .tickets
                                .iter_mut()
                                .find(|t| t.id == progress.id)
                                .unwrap()
                                .target = Some("main".into());
                            cx.notify();
                        });
                        (originals, progress, from, to)
                    })
                    .unwrap();
                // The board rebuilds once the change above is flushed.
                let (originals, progress, from, to) = setup;
                cx.update_window(handle.into(), |_, window, cx| {
                    let workspace = workspace.as_ref().unwrap();
                    window.render_frame(cx);
                    window.drag(from, to, cx);
                    assert_eq!(
                        workspace
                            .read(cx)
                            .workflow
                            .tickets
                            .iter()
                            .find(|t| t.id == progress.id)
                            .unwrap()
                            .stage,
                        Stage::Merge
                    );
                    assert_eq!(
                        workspace.read(cx).settings.active_board.as_deref(),
                        Some(project.id.as_str())
                    );
                    assert!(workspace.read(cx).active.is_none());
                    assert!(
                        workspace
                            .read(cx)
                            .workflow
                            .background_tickets
                            .contains(&progress.id)
                    );
                    workspace.update(cx, |w, cx| {
                        // Late workflow callbacks must respect navigation intent too.
                        let session = w.ticket_session(&progress, cx).unwrap();
                        w.activate_workflow_session(session.clone(), window, cx);
                        assert!(w.active.is_none());
                        w.workflow.background_tickets.remove(&progress.id);
                        w.activate_workflow_session(session.clone(), window, cx);
                        assert_eq!(w.active.as_ref(), Some(&session));
                        w.open_board(&project.id, cx);
                        session.update(cx, |s, cx| {
                            s.record.ticket = Some(crate::session::TicketPhase::Implementing);
                            s.save();
                            cx.notify();
                        });
                        w.workflow.tickets = originals.clone();
                        for ticket in &originals {
                            ticket.save().unwrap();
                        }
                        w.save_board_order(&project.id, None, window, cx);
                        cx.notify();
                    });
                })
                .unwrap();
            }
            if width == 760. && appearance == "dark" {
                cx.update_window(handle.into(), |_, window, cx| {
                    workspace.as_ref().unwrap().update(cx, |w, cx| {
                        let anchor = w
                            .workflow
                            .tickets
                            .iter()
                            .find(|t| t.stage == Stage::Planning)
                            .unwrap()
                            .id
                            .clone();
                        let live = w
                            .workflow
                            .tickets
                            .iter_mut()
                            .find(|t| t.stage == Stage::Todo)
                            .unwrap();
                        live.initial_sent = true;
                        let mut prepared = live.clone();
                        let id = prepared.id.clone();
                        w.workflow.pending_board_moves.insert(
                            id.clone(),
                            PendingBoardMove {
                                destination: Stage::Planning,
                                before: Some(anchor.clone()),
                            },
                        );
                        w.workflow.background_tickets.insert(id.clone());
                        w.workflow.ticket_operations.insert(id.clone());
                        prepared.prepared = true;
                        prepared.stage = Stage::Planning;
                        w.ticket_operation_finished(
                            &id,
                            WorkflowFields::of(&prepared),
                            false,
                            false,
                            window,
                            cx,
                        );
                        assert_eq!(
                            w.workflow.board_orders[&project.id].column(Stage::Planning)[0],
                            id
                        );
                        assert!(!w.workflow.pending_board_moves.contains_key(&id));
                        assert!(!w.workflow.ticket_operations.contains(&id));
                        let session = w
                            .ticket_session(
                                w.workflow.tickets.iter().find(|t| t.id == id).unwrap(),
                                cx,
                            )
                            .unwrap();
                        w.activate_workflow_session(session, window, cx);
                        assert!(w.active.is_none());
                        assert_eq!(
                            w.settings.active_board.as_deref(),
                            Some(project.id.as_str())
                        );
                    });
                })
                .unwrap();
            }
            if std::env::var_os("GIRARD_KANBAN_BENCH").is_some() {
                cx.update_window(handle.into(), |_, window, cx| {
                    window.clear_notifications(cx);
                    for streaming in [false, true] {
                    let start = point(px(330.), px(180.));
                    window.dispatch_event(
                        MouseDownEvent {
                            position: start,
                            button: MouseButton::Left,
                            click_count: 1,
                            modifiers: Default::default(),
                            first_mouse: false,
                        }
                        .to_platform_input(),
                        cx,
                    );
                    let session = workspace.as_ref().unwrap().read(cx).sessions.iter()
                        .find(|session| session.read(cx).record.ticket == Some(crate::session::TicketPhase::Planning)).unwrap().clone();
                    let mut times = Vec::new();
                    for frame in 0..120 {
                        let time = std::time::Instant::now();
                        if streaming {
                            session.update(cx, |session, cx| {
                                if let Some(store::ChatItem::Assistant { text, .. }) = session.record.items.last_mut() {
                                    text.push_str(" token");
                                }
                                cx.notify();
                            });
                        }
                        window.dispatch_event(
                            MouseMoveEvent {
                                position: start
                                    + point(px(10. + (frame % 50) as f32 * 5.), px(15.)),
                                pressed_button: Some(MouseButton::Left),
                                modifiers: Default::default(),
                            }
                            .to_platform_input(),
                            cx,
                        );
                        window.render_frame(cx);
                        times.push(time.elapsed().as_secs_f64() * 1000.);
                    }
                    cx.stop_active_drag(window);
                    times.sort_by(f64::total_cmp);
                    eprintln!(
                        "KANBAN_BENCH {appearance} {width} streaming={streaming}: median={:.2}ms p95={:.2}ms",
                        times[60], times[114]
                    );
                    }
                })
                .unwrap();
            }
            if std::env::var_os("GIRARD_KANBAN_BENCH").is_some() {
                cx.update_window(handle.into(), |_, window, cx| {
                    window.render_frame(cx);
                    let workspace = workspace.as_ref().unwrap();
                    let board = workspace.read(cx).workflow.board_views[&project.id].clone();
                    board.update(cx, |board, cx| board.test_reset_scroll(cx));
                    window.render_frame(cx);
                    let ids = workspace.read(cx).workflow.board_orders[&project.id]
                        .column(Stage::Todo)
                        .to_vec();
                    assert!(
                        window
                            .try_find(SharedString::from(format!(
                                "ticket-{}",
                                ids.last().unwrap()
                            )))
                            .is_none(),
                        "Offscreen tickets should not be rendered"
                    );
                    let source = window
                        .find(SharedString::from(format!("ticket-{}", ids[0])))
                        .bounds();
                    let column = window.find("column-To Do").bounds();
                    let start = source.origin + point(px(18.), px(64.));
                    window.dispatch_event(
                        MouseDownEvent {
                            position: start,
                            button: MouseButton::Left,
                            click_count: 1,
                            modifiers: Default::default(),
                            first_mouse: false,
                        }
                        .to_platform_input(),
                        cx,
                    );
                    // Start the drag, then hold at the lower list edge.
                    for position in [
                        start + point(px(20.), px(20.)),
                        point(column.left() + px(80.), column.bottom() - px(5.)),
                    ] {
                        window.dispatch_event(
                            MouseMoveEvent {
                                position,
                                pressed_button: Some(MouseButton::Left),
                                modifiers: Default::default(),
                            }
                            .to_platform_input(),
                            cx,
                        );
                        window.render_frame(cx);
                    }
                    let before = board.read(cx).test_scroll_position();
                    for _ in 0..4 {
                        assert!(board.update(cx, |board, cx| board.scroll_step(window, cx)));
                        window.render_frame(cx);
                    }
                    assert!(board.read(cx).test_scroll_position().1[0] > before.1[0]);
                    window.dispatch_event(
                        MouseMoveEvent {
                            position: point(px(width - 3.), px(240.)),
                            pressed_button: Some(MouseButton::Left),
                            modifiers: Default::default(),
                        }
                        .to_platform_input(),
                        cx,
                    );
                    window.render_frame(cx);
                    for _ in 0..4 {
                        assert!(board.update(cx, |board, cx| board.scroll_step(window, cx)));
                        window.render_frame(cx);
                    }
                    assert!(board.read(cx).test_scroll_position().0.x < before.0.x);
                    window.press("escape", cx);
                    let cancelled = board.read(cx).test_scroll_position();
                    assert!(!board.update(cx, |board, cx| board.scroll_step(window, cx)));
                    assert_eq!(board.read(cx).test_scroll_position(), cancelled);
                    board.update(cx, |board, cx| board.test_reset_scroll(cx));
                })
                .unwrap();
            }
            // Commit the retained list's scroll reset before measuring a click.
            cx.update_window(handle.into(), |_, _, cx| {
                let board =
                    workspace.as_ref().unwrap().read(cx).workflow.board_views[&project.id].clone();
                board.update(cx, |board, cx| board.test_reset_scroll(cx));
            })
            .unwrap();
            cx.run_until_parked();
            cx.update_window(handle.into(), |_, window, cx| {
                window.render_frame(cx);
                let id = workspace.as_ref().unwrap().read(cx).workflow.board_orders[&project.id]
                    .column(Stage::Todo)[0]
                    .clone();
                assert!(
                    !window.has_active_dialog(cx),
                    "Unexpected dialog before card click at {width} {appearance}"
                );
                let card = window
                    .find(SharedString::from(format!("ticket-{id}")))
                    .bounds();
                window.click_at(
                    SharedString::from(format!("ticket-{id}")),
                    point(px(18.), card.size.height * 0.4),
                    cx,
                );
                assert!(
                    window.has_active_dialog(cx),
                    "Clicking a To Do card must open editing"
                );
                assert_eq!(
                    window.find("save-ticket").label(),
                    Some("Save"),
                    "Click must edit an existing ticket at {width} {appearance}"
                );
                window.close_dialog(cx);
                // Refresh the dispatch tree after removing the modal layer.
                window.render_frame(cx);
                assert_eq!(
                    window
                        .find(SharedString::from(format!("ticket-{id}")))
                        .focused(),
                    Some(true),
                    "Card focus must survive closing its dialog at {width} {appearance}"
                );
                window.press("enter", cx);
                assert!(
                    window.has_active_dialog(cx),
                    "Enter must open the focused ticket"
                );
                window.render_frame(cx);
            })
            .unwrap();
            cx.run_until_parked();
            cx.advance_clock(Duration::from_millis(250));
            cx.update_window(handle.into(), |_, window, cx| window.render_frame(cx))
                .unwrap();
            cx.capture_screenshot(handle.into())
                .unwrap()
                .save(output.join(format!("dialog-{appearance}-{width}.png")))
                .unwrap();
            cx.update_window(handle.into(), |_, window, cx| {
                window.close_dialog(cx);
                workspace.as_ref().unwrap().update(cx, |w, cx| {
                    for (title, waiting, working) in [
                        ("Badge ready preview", false, false),
                        ("Clarify keyboard behavior for very long ticket titles", true, false),
                        ("Prepare the ticket worktree", false, true),
                    ] {
                        let mut ticket = Ticket::new(&project, title.into(), "Preview".into(), AgentSetup::default());
                        ticket.stage = Stage::Planning;
                        ticket.prepared = true;
                        ticket.initial_sent = true;
                        let mut record = SessionRecord::new(&project, ticket.setup.clone());
                        record.id = ticket.session_id.clone();
                        record.title = title.into();
                        record.ticket = Some(crate::session::TicketPhase::Planning);
                        record.final_plan = Some("Add project search with keyboard navigation".into());
                        if waiting {
                            record.items.push(store::ChatItem::Question {
                                request_id: "preview-question".into(),
                                input: serde_json::json!({"questions": [{"header": "Keyboard", "question": "Which shortcut should open a ticket?", "options": [{"label": "Enter", "description": "Use the existing shortcut"}]}]}),
                                answers: vec![None],
                                decision: store::Decision::Pending,
                            });
                        }
                        let session = cx.new(|cx| Session::new(record, cx));
                        w._subscriptions.extend(Workspace::watch_session(&session, window, cx));
                        w.sessions.push(session);
                        if working { w.workflow.ticket_operations.insert(ticket.id.clone()); }
                        w.workflow.tickets.push(ticket);
                    }
                    w.workflow.board_orders.get_mut(&project.id).unwrap().reconcile(&project.id, &w.workflow.tickets);
                    w.open_board(&project.id, cx);
                });
                window.render_frame(cx);
            }).unwrap();
            cx.run_until_parked();
            cx.update_window(handle.into(), |_, window, cx| window.render_frame(cx))
                .unwrap();
            cx.capture_screenshot(handle.into())
                .unwrap()
                .save(output.join(format!("badges-{appearance}-{width}.png")))
                .unwrap();
            let ids = cx.update(|cx| {
                workspace
                    .as_ref()
                    .unwrap()
                    .read(cx)
                    .workflow
                    .tickets
                    .iter()
                    .filter(|t| t.stage != Stage::Todo)
                    .map(|t| t.id.clone())
                    .collect::<Vec<_>>()
            });
            for (index, id) in ids.iter().enumerate() {
                cx.update_window(handle.into(), |_, window, cx| {
                    workspace
                        .as_ref()
                        .unwrap()
                        .update(cx, |w, cx| w.open_ticket(id, window, cx));
                    window.render_frame(cx);
                })
                .unwrap();
                cx.run_until_parked();
                cx.update_window(handle.into(), |_, window, cx| window.render_frame(cx))
                    .unwrap();
                cx.capture_screenshot(handle.into())
                    .unwrap()
                    .save(output.join(format!("ticket-header-{appearance}-{width}-{index}.png")))
                    .unwrap();
            }
            store::save_settings(&settings).unwrap();
        }
    }
}

#[::core::prelude::v1::test]
#[ignore = "requires Vulkan"]
fn code_review_moves_and_findings() {
    use crate::code_review::CodeReviewPrefs;
    use crate::kanban::{Review, ReviewStatus};
    let temp = tempfile::tempdir().unwrap();
    let _data = store::TestDataDir::new(temp.path().join("data"));
    let project = ProjectRecord::new("Girard".into(), temp.path().into());
    store::save_projects(std::slice::from_ref(&project)).unwrap();
    let setup = AgentSetup {
        agent: None,
        effort: None,
        harness: HarnessKind::Codex,
        provider: "chatgpt".into(),
        model: Some("gpt-5.4".into()),
        mode: "auto".into(),
    };
    let mut ticket = Ticket::new(&project, "Review me".into(), "Do it".into(), setup.clone());
    ticket.stage = Stage::InProgress;
    ticket.prepared = true;
    ticket.initial_sent = true;
    let mut record = SessionRecord::new(&project, setup.clone());
    record.id = ticket.session_id.clone();
    store::save_session(&record).unwrap();
    ticket.save().unwrap();
    // The reviewing agent runs the ticket's own harness and model.
    let reviewer = crate::agents::create(
        crate::agents::AgentConfig {
            name: "Reviewer".into(),
            harness: HarnessKind::Codex,
            provider: "chatgpt".into(),
            model: "gpt-5.4".into(),
            effort: None,
            girard_tools: None,
            mcp_servers: None,
            skills: None,
            sandbox: None,
        },
        None,
    )
    .unwrap();
    let mut cx = HeadlessAppContext::with_platform(
        Arc::new(gpui_wgpu::CosmicTextSystem::new("DejaVu Sans")),
        Arc::new(crate::assets::Assets),
        gpui_kit::platform::current_headless_renderer,
    );
    cx.update(|cx| {
        gpui_kit::init(cx);
        crate::design::init(cx);
    });
    let mut workspace = None;
    let handle = cx
        .open_window(size(px(1100.), px(700.)), |window, cx| {
            let view = cx.new(|cx| Workspace::new(window, cx));
            workspace = Some(view.clone());
            cx.new(|cx| gpui_kit::base::Root::new(view, window, cx))
        })
        .unwrap();
    cx.run_until_parked();
    let workspace = workspace.unwrap();
    let id = ticket.id.clone();
    cx.update_window(handle.into(), |_, window, cx| {
        workspace.update(cx, |w, cx| {
            let reason = |w: &Workspace, destination, cx: &mut Context<Workspace>| {
                let ticket = w.workflow.tickets.iter().find(|t| t.id == id).unwrap().clone();
                let session = w.ticket_session(&ticket, cx).unwrap();
                w.move_block_reason(&ticket, destination, Some(session.read(cx)), false, false, cx)
            };
            assert_eq!(
                reason(w, Stage::CodeReview, cx).as_deref(),
                Some("Choose a code review agent in Settings → Agents")
            );
            // Skipping the review is always possible.
            assert_eq!(reason(w, Stage::Merge, cx), None);
            cx.set_global(CodeReviewPrefs {
                agent: Some("gone".into()),
            });
            assert_eq!(
                reason(w, Stage::CodeReview, cx).as_deref(),
                Some("The code review agent no longer exists; pick another in Settings → Agents")
            );
            // A reviewer may use the ticket's own harness and model.
            cx.set_global(CodeReviewPrefs {
                agent: Some(reviewer.clone()),
            });
            let blocked = reason(w, Stage::CodeReview, cx);
            assert!(
                !blocked.as_deref().is_some_and(|r| r.contains("code review agent in")
                    || r.starts_with("The code review agent no longer")),
                "{blocked:?}"
            );

            // The reviewer stays out of the project's session list.
            let mut reviewer = SessionRecord::new(&project, setup.clone());
            reviewer.review_of = Some(id.clone());
            reviewer.cwd = ticket.worktree.clone();
            // Codex's review, as it renders its findings.
            reviewer.items.push(store::ChatItem::Assistant {
                presentation: None,
                text: format!(
                    "Found one.\n\nReview comment:\n\n- [P1] Off by one — {}:3-3\n  Skips the last row.",
                    ticket.worktree.join("a.rs").display()
                ),
            });
            let reviewer_id = reviewer.id.clone();
            let reviewer = cx.new(|cx| Session::new(reviewer, cx));
            w.sessions.push(reviewer.clone());
            // The reviewer stays out of `project_sessions`; the sidebar nests
            // it under its ticket.
            assert!(!w.project_sessions(&project.id, cx).contains(&reviewer));

            let t = w.ticket_mut(&id).unwrap();
            t.stage = Stage::CodeReview;
            t.review = Some(Review::running(reviewer_id.clone()));
            reviewer.update(cx, |s, _| s.queue.push("Review".into()));
            assert_eq!(
                reason(w, Stage::Merge, cx).as_deref(),
                Some("Wait for the code review to finish")
            );
            reviewer.update(cx, |s, _| s.queue.clear());
            // A reviewer that stopped without findings doesn't hold the ticket.
            let ticket = w.workflow.tickets.iter().find(|t| t.id == id).unwrap().clone();
            assert!(w.review_stalled(&ticket, cx));
            assert_eq!(reason(w, Stage::Merge, cx), None);
            w.collect_review(&reviewer_id, window, cx);
            assert!(reviewer.read(cx).read_only());
            let ticket = w.workflow.tickets.iter().find(|t| t.id == id).unwrap().clone();
            assert_eq!(ticket.review.as_ref().unwrap().status, ReviewStatus::Findings);
            assert!(ticket.review.as_ref().unwrap().held.is_none());
            let session = w.ticket_session(&ticket, cx).unwrap();
            let ix = session.read(cx).pending_review().unwrap();
            assert_eq!(
                session.read(cx).checked_findings(ix),
                Some((
                    "Codex · gpt-5.4".into(),
                    vec!["Off by one (a.rs:3)\nSkips the last row.".into()]
                ))
            );
            // Findings may still be dismissed by moving on.
            assert_eq!(reason(w, Stage::Merge, cx), None);
            w.review_decided(&session, ix, false, window, cx);
            assert!(session.read(cx).pending_review().is_none());
            let ticket = w.workflow.tickets.iter().find(|t| t.id == id).unwrap();
            assert_eq!(ticket.review.as_ref().unwrap().status, ReviewStatus::Dismissed);
            // One round only.
            w.ticket_mut(&id).unwrap().stage = Stage::InProgress;
            assert_eq!(
                reason(w, Stage::CodeReview, cx).as_deref(),
                Some("This ticket has already been reviewed")
            );
        })
    })
    .unwrap();
}

#[::core::prelude::v1::test]
#[ignore = "requires Vulkan; writes isolated screenshots under target/kanban-ui-test"]
fn review_card_preview() {
    let output = std::env::current_dir()
        .unwrap()
        .join("../../target/kanban-ui-test");
    std::fs::create_dir_all(&output).unwrap();
    for (appearance, mode) in [("light", ThemeMode::Light), ("dark", ThemeMode::Dark)] {
        let temp = tempfile::tempdir().unwrap();
        let _data = store::TestDataDir::new(temp.path().join("data"));
        let project = ProjectRecord::new("Girard".into(), temp.path().into());
        store::save_projects(std::slice::from_ref(&project)).unwrap();
        let mut record = SessionRecord::new(&project, AgentSetup::default());
        record.title = "Review me".into();
        let findings = |sent: bool| {
            store::ChatItem::ReviewFindings {
            reviewer: "Codex · gpt-5.4".into(),
            findings: vec![
                store::ReviewItem {
                    checked: true,
                    text: "Off by one in pagination (src/page.rs:42)\nThe last page is skipped when the total is a multiple of the page size.".into(),
                    severity: Some("high".into()),
                },
                store::ReviewItem {
                    checked: !sent,
                    text: "Error is swallowed (src/sync.rs:88)\nA failed write is logged but reported as success.".into(),
                    severity: Some("medium".into()),
                },
                store::ReviewItem {
                    checked: false,
                    text: "Unused clone (src/view.rs:12)".into(),
                    severity: Some("low".into()),
                },
            ],
            decision: if sent {
                store::Decision::Allowed
            } else {
                store::Decision::Pending
            },
        }
        };
        record.items.push(findings(true));
        record.items.push(findings(false));
        let id = record.id.clone();
        store::save_session(&record).unwrap();
        let settings = Settings {
            active_session: Some(id),
            ..Default::default()
        };
        store::save_settings(&settings).unwrap();
        let mut cx = HeadlessAppContext::with_platform(
            Arc::new(gpui_wgpu::CosmicTextSystem::new("DejaVu Sans")),
            Arc::new(crate::assets::Assets),
            gpui_kit::platform::current_headless_renderer,
        );
        cx.update(|cx| {
            gpui_kit::init(cx);
            crate::design::init(cx);
            Theme::change(mode, None, cx);
        });
        let handle = cx
            .open_window(size(px(1100.), px(900.)), |window, cx| {
                let view = cx.new(|cx| Workspace::new(window, cx));
                cx.new(|cx| gpui_kit::base::Root::new(view, window, cx))
            })
            .unwrap();
        cx.run_until_parked();
        cx.update_window(handle.into(), |_, window, cx| window.render_frame(cx))
            .unwrap();
        cx.run_until_parked();
        cx.update_window(handle.into(), |_, window, cx| window.render_frame(cx))
            .unwrap();
        cx.capture_screenshot(handle.into())
            .unwrap()
            .save(output.join(format!("review-card-{appearance}.png")))
            .unwrap();
    }
}

#[::core::prelude::v1::test]
#[ignore = "requires Vulkan"]
fn worktree_setup_holds_the_agent_until_it_finishes() {
    use crate::session::SetupAction;
    use crate::store::{ChatItem, SetupStatus};
    let temp = tempfile::tempdir().unwrap();
    let _data = store::TestDataDir::new(temp.path().join("data"));
    let checkout = temp.path().join("checkout");
    std::fs::create_dir_all(&checkout).unwrap();
    let git = |args: &[&str]| crate::git::git(&checkout, args).unwrap();
    git(&["init", "--initial-branch=main"]);
    git(&["config", "user.name", "Girard test"]);
    git(&["config", "user.email", "test@example.invalid"]);
    std::fs::write(checkout.join("file.txt"), "x\n").unwrap();
    git(&["add", "."]);
    git(&["commit", "-m", "initial"]);
    let mut project = ProjectRecord::new("Girard".into(), checkout.clone());
    project.worktree.setup =
        "echo hello\nif [ \"$GIRARD_TICKET_TITLE\" = fail ]; then echo boom; exit 2; fi".into();
    store::save_projects(std::slice::from_ref(&project)).unwrap();
    let setup = AgentSetup {
        agent: None,
        effort: None,
        harness: HarnessKind::Codex,
        provider: "chatgpt".into(),
        model: Some("gpt-5.4".into()),
        mode: "auto".into(),
    };
    let mut ids = Vec::new();
    for title in ["pass", "fail"] {
        let mut ticket = Ticket::new(&project, title.into(), "Plan it".into(), setup.clone());
        ticket.stage = Stage::Planning;
        ticket.worktree_setup = Some(crate::kanban::SetupState {
            status: SetupStatus::Running,
            error: None,
        });
        git(&[
            "worktree",
            "add",
            "-b",
            &ticket.branch,
            ticket.worktree.to_str().unwrap(),
        ]);
        let mut record = SessionRecord::new(&project, setup.clone());
        record.id = ticket.session_id.clone();
        record.cwd = ticket.worktree.clone();
        store::save_session(&record).unwrap();
        ticket.save().unwrap();
        ids.push(ticket.id.clone());
    }
    let mut cx = HeadlessAppContext::with_platform(
        Arc::new(gpui_wgpu::CosmicTextSystem::new("DejaVu Sans")),
        Arc::new(crate::assets::Assets),
        gpui_kit::platform::current_headless_renderer,
    );
    cx.update(|cx| {
        gpui_kit::init(cx);
        crate::design::init(cx);
    });
    let mut workspace = None;
    let handle = cx
        .open_window(size(px(1100.), px(700.)), |window, cx| {
            let view = cx.new(|cx| Workspace::new(window, cx));
            workspace = Some(view.clone());
            cx.new(|cx| gpui_kit::base::Root::new(view, window, cx))
        })
        .unwrap();
    cx.run_until_parked();
    let workspace = workspace.unwrap();
    cx.update_window(handle.into(), |_, window, cx| {
        workspace.update(cx, |w, cx| {
            for id in &ids {
                let ticket = w.workflow.tickets.iter().find(|t| &t.id == id).unwrap();
                assert!(crate::kanban::setup_due(ticket));
                w.start_worktree_setup(id, window, cx);
                assert!(w.setup_running(id));
            }
        })
    })
    .unwrap();
    // The scripts run on threads of their own.
    for _ in 0..500 {
        cx.advance_clock(Duration::from_millis(200));
        cx.run_until_parked();
        let running = cx.update(|cx| ids.iter().any(|id| workspace.read(cx).setup_running(id)));
        if !running {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    cx.update_window(handle.into(), |_, window, cx| {
        workspace.update(cx, |w, cx| {
            let ticket = |w: &Workspace, id: &str| {
                w.workflow
                    .tickets
                    .iter()
                    .find(|t| t.id == id)
                    .unwrap()
                    .clone()
            };
            let card = |w: &Workspace, id: &str, cx: &mut Context<Workspace>| {
                let session = w.ticket_session(&ticket(w, id), cx).unwrap();
                let s = session.read(cx);
                let blocked = s.record.workflow_blocked;
                match s.record.items[s.last_setup_item().unwrap()].clone() {
                    ChatItem::WorktreeSetup { status, output, .. } => (status, output, blocked),
                    _ => unreachable!(),
                }
            };
            let passed = ticket(w, &ids[0]);
            assert!(passed.prepared && passed.error.is_none());
            assert_eq!(passed.worktree_setup.unwrap().status, SetupStatus::Done);
            let (status, output, blocked) = card(w, &ids[0], cx);
            assert_eq!(status, SetupStatus::Done);
            assert!(output.contains("hello") && !blocked);

            let failed = ticket(w, &ids[1]);
            assert!(!failed.prepared);
            assert!(failed.error.as_deref().unwrap().contains("exit 2"));
            assert!(worktree_setup::setup_stalled(&failed));
            let (status, output, blocked) = card(w, &ids[1], cx);
            assert_eq!(status, SetupStatus::Failed);
            assert!(output.contains("boom") && blocked);

            let session = w.ticket_session(&failed, cx).unwrap();
            w.setup_action(&session, SetupAction::Continue, window, cx);
            let continued = ticket(w, &ids[1]);
            assert!(continued.prepared && continued.error.is_none());
            assert_eq!(
                continued.worktree_setup.unwrap().status,
                SetupStatus::Skipped
            );
            let (status, _, blocked) = card(w, &ids[1], cx);
            assert_eq!(status, SetupStatus::Skipped);
            assert!(!blocked);
        })
    })
    .unwrap();
}

#[::core::prelude::v1::test]
fn only_idle_to_do_tickets_change_their_agent() {
    let project = ProjectRecord::new("Girard".into(), "/tmp".into());
    let mut ticket = Ticket::new(&project, "T".into(), "P".into(), AgentSetup::default());
    assert!(super::ticket_agent_editable(&ticket, false));
    assert!(!super::ticket_agent_editable(&ticket, true));
    ticket.deletion_pending = true;
    assert!(!super::ticket_agent_editable(&ticket, false));
    ticket.deletion_pending = false;
    ticket.remote = true;
    assert!(!super::ticket_agent_editable(&ticket, false));
    ticket.remote = false;
    for stage in Stage::ALL.into_iter().filter(|s| !s.is_unstarted()) {
        ticket.stage = stage;
        assert!(!super::ticket_agent_editable(&ticket, false), "{stage:?}");
    }
}

#[::core::prelude::v1::test]
#[ignore = "requires Vulkan"]
fn card_picker_sets_the_ticket_agent() {
    use super::AgentChoice;
    use crate::agent_picker::CustomPick;
    let temp = tempfile::tempdir().unwrap();
    let _data = store::TestDataDir::new(temp.path().join("data"));
    let project = ProjectRecord::new("Girard".into(), temp.path().into());
    store::save_projects(std::slice::from_ref(&project)).unwrap();
    let setup = AgentSetup {
        agent: None,
        effort: None,
        harness: HarnessKind::Codex,
        provider: "chatgpt".into(),
        model: Some("gpt-5.4".into()),
        mode: "auto".into(),
    };
    let todo = Ticket::new(&project, "Waiting".into(), "Do it".into(), setup.clone());
    todo.save().unwrap();
    let mut started = Ticket::new(&project, "Started".into(), "Do it".into(), setup.clone());
    started.stage = Stage::Planning;
    started.save().unwrap();
    let planner = crate::agents::create(
        crate::agents::AgentConfig {
            name: "Planner".into(),
            harness: HarnessKind::ClaudeCode,
            provider: "claude".into(),
            model: "opus".into(),
            effort: Some("high".into()),
            girard_tools: None,
            mcp_servers: None,
            skills: None,
            sandbox: None,
        },
        None,
    )
    .unwrap();
    let mut cx = HeadlessAppContext::with_platform(
        Arc::new(gpui_wgpu::CosmicTextSystem::new("DejaVu Sans")),
        Arc::new(crate::assets::Assets),
        gpui_kit::platform::current_headless_renderer,
    );
    cx.update(|cx| {
        gpui_kit::init(cx);
        crate::design::init(cx);
    });
    let mut workspace = None;
    let handle = cx
        .open_window(size(px(1100.), px(700.)), |window, cx| {
            let view = cx.new(|cx| Workspace::new(window, cx));
            workspace = Some(view.clone());
            cx.new(|cx| gpui_kit::base::Root::new(view, window, cx))
        })
        .unwrap();
    cx.run_until_parked();
    let workspace = workspace.unwrap();
    let saved = |id: &str| {
        kanban::load()
            .unwrap()
            .tickets
            .into_iter()
            .find(|t| t.id == id)
            .unwrap()
            .setup
    };
    cx.update_window(handle.into(), |_, window, cx| {
        workspace.update(cx, |w, cx| {
            w.set_ticket_agent(
                &todo.id,
                AgentChoice::Agent(Some(planner.clone())),
                window,
                cx,
            );
        });
    })
    .unwrap();
    let picked = saved(&todo.id);
    assert_eq!(picked.agent.as_deref(), Some(planner.as_str()));
    assert_eq!(picked.harness, HarnessKind::ClaudeCode);
    assert_eq!(picked.model.as_deref(), Some("opus"));
    let custom = CustomPick {
        harness: HarnessKind::Codex,
        provider: "chatgpt".into(),
        model: Some("gpt-5.4-mini".into()),
    };
    cx.update_window(handle.into(), |_, window, cx| {
        workspace.update(cx, |w, cx| {
            w.set_ticket_agent(&todo.id, AgentChoice::Custom(custom.clone()), window, cx);
            // A ticket past To Do keeps its agent.
            w.set_ticket_agent(&started.id, AgentChoice::Custom(custom.clone()), window, cx);
            let live = &w
                .workflow
                .tickets
                .iter()
                .find(|t| t.id == todo.id)
                .unwrap()
                .setup;
            assert_eq!(CustomPick::of(live), custom);
        });
    })
    .unwrap();
    let picked = saved(&todo.id);
    assert_eq!(picked.agent, None);
    assert_eq!(CustomPick::of(&picked), custom);
    assert_eq!(
        picked.mode,
        crate::harnesses::get(HarnessKind::Codex).default_mode()
    );
    assert_eq!(saved(&started.id), setup);
}

#[::core::prelude::v1::test]
#[ignore = "requires Vulkan"]
fn a_finished_operation_keeps_changes_made_while_it_ran() {
    let temp = tempfile::tempdir().unwrap();
    let _data = store::TestDataDir::new(temp.path().join("data"));
    let project = ProjectRecord::new("Girard".into(), temp.path().into());
    store::save_projects(std::slice::from_ref(&project)).unwrap();
    let ticket = Ticket::new(&project, "T".into(), "P".into(), AgentSetup::default());
    ticket.save().unwrap();
    let mut cx = HeadlessAppContext::with_platform(
        Arc::new(gpui_wgpu::CosmicTextSystem::new("DejaVu Sans")),
        Arc::new(crate::assets::Assets),
        gpui_kit::platform::current_headless_renderer,
    );
    cx.update(|cx| {
        gpui_kit::init(cx);
        crate::design::init(cx);
    });
    let mut workspace = None;
    let handle = cx
        .open_window(size(px(1100.), px(700.)), |window, cx| {
            let view = cx.new(|cx| Workspace::new(window, cx));
            workspace = Some(view.clone());
            cx.new(|cx| gpui_kit::base::Root::new(view, window, cx))
        })
        .unwrap();
    cx.run_until_parked();
    let workspace = workspace.unwrap();
    let id = ticket.id.clone();
    cx.update_window(handle.into(), |_, window, cx| {
        workspace.update(cx, |w, cx| {
            // The operation's copy, taken when it started.
            let mut copy = w
                .workflow
                .tickets
                .iter()
                .find(|t| t.id == id)
                .unwrap()
                .clone();
            w.workflow.ticket_operations.insert(id.clone());
            // While it runs, the ticket is flagged and reviewed.
            w.set_ticket_flagged(&id, true, window, cx);
            let live = w.ticket_mut(&id).unwrap();
            live.review = Some(kanban::Review::running("reviewer".into()));
            live.save().unwrap();
            copy.base = Some("abc".into());
            copy.error = Some("boom".into());
            w.ticket_operation_finished(&id, WorkflowFields::of(&copy), false, false, window, cx);
            assert!(!w.workflow.ticket_operations.contains(&id));
        });
    })
    .unwrap();
    let live = workspace.read_with(&cx, |w, _| {
        w.workflow
            .tickets
            .iter()
            .find(|t| t.id == id)
            .unwrap()
            .clone()
    });
    let saved = kanban::load()
        .unwrap()
        .tickets
        .into_iter()
        .find(|t| t.id == id)
        .unwrap();
    for ticket in [live, saved] {
        assert!(ticket.flagged);
        assert!(ticket.review.is_some());
        assert_eq!(ticket.base.as_deref(), Some("abc"));
        assert_eq!(ticket.error.as_deref(), Some("boom"));
    }
}

#[::core::prelude::v1::test]
fn a_refused_retry_keeps_the_error() {
    let temp = tempfile::tempdir().unwrap();
    let _data = store::TestDataDir::new(temp.path().join("data"));
    let project = ProjectRecord::new("Girard".into(), temp.path().into());
    let mut ticket = Ticket::new(&project, "T".into(), "P".into(), AgentSetup::default());
    ticket.error = Some("Merge failed".into());
    ticket.save().unwrap();
    let saved_error = |id: &str| {
        crate::kanban::load()
            .unwrap()
            .tickets
            .into_iter()
            .find(|t| t.id == id)
            .unwrap()
            .error
    };

    assert_eq!(
        super::operations::begin_operation(&mut ticket, true),
        Err("Wait for the session to finish before retrying.".into())
    );
    assert_eq!(ticket.error.as_deref(), Some("Merge failed"));
    assert_eq!(saved_error(&ticket.id).as_deref(), Some("Merge failed"));

    assert_eq!(
        super::operations::begin_operation(&mut ticket, false),
        Ok(())
    );
    assert_eq!(ticket.error, None);
    assert_eq!(saved_error(&ticket.id), None);
}

#[::core::prelude::v1::test]
#[ignore = "requires Vulkan"]
fn a_remote_pointed_at_another_repository_stops_the_issue_sync() {
    let temp = tempfile::tempdir().unwrap();
    let _data = store::TestDataDir::new(temp.path().join("data"));
    let mut project = ProjectRecord::new("Girard".into(), temp.path().into());
    project.remote = String::new();
    project.target_branch = Some("dev".into());
    project.sync_issues = true;
    store::save_projects(std::slice::from_ref(&project)).unwrap();
    let mut ticket = Ticket::new(&project, "T".into(), "P".into(), AgentSetup::default());
    ticket.issue = Some(kanban::IssueLink {
        number: 7,
        url: "https://github.com/uxsoft/girard/issues/7".into(),
        title: "T".into(),
        body: "P".into(),
        stage: Stage::Todo,
        closed: false,
    });
    ticket.save().unwrap();
    let mut cx = HeadlessAppContext::with_platform(
        Arc::new(gpui_wgpu::CosmicTextSystem::new("DejaVu Sans")),
        Arc::new(crate::assets::Assets),
        gpui_kit::platform::current_headless_renderer,
    );
    cx.update(|cx| {
        gpui_kit::init(cx);
        crate::design::init(cx);
    });
    let mut workspace = None;
    let handle = cx
        .open_window(size(px(1100.), px(700.)), |window, cx| {
            let view = cx.new(|cx| Workspace::new(window, cx));
            workspace = Some(view.clone());
            cx.new(|cx| gpui_kit::base::Root::new(view, window, cx))
        })
        .unwrap();
    cx.run_until_parked();
    let workspace = workspace.unwrap();
    let (id, ticket_id) = (project.id.clone(), ticket.id.clone());
    let link_closed = |w: &Workspace| {
        let live = w.workflow.tickets.iter().find(|t| t.id == ticket_id);
        live.unwrap().issue.as_ref().unwrap().closed
    };
    cx.update_window(handle.into(), |_, window, cx| {
        workspace.update(cx, |w, cx| {
            // The same repository at a new URL selects origin and keeps the rest.
            assert!(w.remote_url_changed(&id, "origin", false, window, cx));
            let saved = w.project(&id).unwrap();
            assert_eq!(saved.remote, "origin");
            assert_eq!(saved.target_branch.as_deref(), Some("dev"));
            assert!(saved.sync_issues && !link_closed(w));

            // Another repository merges into its own default, without the
            // old repository's issues.
            assert!(w.remote_url_changed(&id, "origin", true, window, cx));
            let saved = w.project(&id).unwrap();
            assert_eq!(saved.target_branch, None);
            assert!(!saved.sync_issues && link_closed(w));
        });
    })
    .unwrap();
    let saved = kanban::load()
        .unwrap()
        .tickets
        .into_iter()
        .find(|t| t.id == ticket.id)
        .unwrap();
    assert!(saved.issue.unwrap().closed);
    let project = store::load_projects()
        .into_iter()
        .find(|p| p.id == id)
        .unwrap();
    assert!(!project.sync_issues && project.target_branch.is_none());
}

#[::core::prelude::v1::test]
#[ignore = "requires Vulkan"]
fn resetting_the_orchestrator_replaces_it_unless_merging() {
    let temp = tempfile::tempdir().unwrap();
    let _data = store::TestDataDir::new(temp.path().join("data"));
    let project = ProjectRecord::new("Girard".into(), temp.path().into());
    store::save_projects(std::slice::from_ref(&project)).unwrap();
    let mut cx = HeadlessAppContext::with_platform(
        Arc::new(gpui_wgpu::CosmicTextSystem::new("DejaVu Sans")),
        Arc::new(crate::assets::Assets),
        gpui_kit::platform::current_headless_renderer,
    );
    cx.update(|cx| {
        gpui_kit::init(cx);
        crate::design::init(cx);
    });
    let mut workspace = None;
    let handle = cx
        .open_window(size(px(1100.), px(700.)), |window, cx| {
            let view = cx.new(|cx| Workspace::new(window, cx));
            workspace = Some(view.clone());
            cx.new(|cx| gpui_kit::base::Root::new(view, window, cx))
        })
        .unwrap();
    cx.run_until_parked();
    let workspace = workspace.unwrap();
    let orchestrator = |w: &Workspace| {
        w.project(&project.id)
            .unwrap()
            .orchestrator_session_id
            .clone()
            .unwrap()
    };
    let old = workspace.read_with(&cx, |w, _| orchestrator(w));
    cx.update_window(handle.into(), |_, window, cx| {
        workspace.update(cx, |w, cx| {
            let session = w.session_by_id(&old, cx).unwrap();
            session.update(cx, |s, _| {
                s.record.items.push(store::ChatItem::User {
                    text: "Hello".into(),
                    presentation: None,
                    attachments: Vec::new(),
                    at: None,
                });
                s.record.harness_session_id = Some("broken".into());
                store::save_session(&s.record).unwrap();
            });
            w.activate(session.clone(), window, cx);

            // Not while a ticket of the project merges.
            let mut merging = Ticket::new(&project, "T".into(), "P".into(), AgentSetup::default());
            merging.stage = Stage::Merge;
            w.workflow.tickets.push(merging);
            w.reset_orchestrator_now(session.clone(), window, cx);
            assert_eq!(orchestrator(w), old);
            assert!(w.sessions.contains(&session));

            w.workflow.tickets.clear();
            w.reset_orchestrator_now(session.clone(), window, cx);
            assert!(!w.sessions.contains(&session));
        });
    })
    .unwrap();
    cx.run_until_parked();
    workspace.read_with(&cx, |w, cx| {
        let new = orchestrator(w);
        assert_ne!(new, old);
        let fresh = w.session_by_id(&new, cx).unwrap();
        assert_eq!(w.active.as_ref(), Some(&fresh));
        let record = &fresh.read(cx).record;
        assert!(record.project_orchestrator);
        assert_eq!(record.title, "Orchestrator");
        assert!(record.items.is_empty());
        assert_eq!(record.harness_session_id, None);
    });
    let saved: Vec<_> = store::load_sessions().into_iter().map(|r| r.id).collect();
    assert!(!saved.contains(&old));
    let new = workspace.read_with(&cx, |w, _| orchestrator(w));
    assert!(saved.contains(&new));
    assert_eq!(
        store::load_projects()[0].orchestrator_session_id.as_deref(),
        Some(new.as_str())
    );
}

/// Reaching Done deletes the ticket's reviewer and keeps its turns on the
/// ticket, for the archive to count once the conversation is gone.
#[::core::prelude::v1::test]
#[ignore = "requires Vulkan"]
fn done_deletes_the_reviewer_and_keeps_its_days() {
    use crate::kanban::Review;
    let temp = tempfile::tempdir().unwrap();
    let _data = store::TestDataDir::new(temp.path().join("data"));
    let project = ProjectRecord::new("Girard".into(), temp.path().into());
    store::save_projects(std::slice::from_ref(&project)).unwrap();
    let mut ticket = Ticket::new(
        &project,
        "Review me".into(),
        "Do it".into(),
        AgentSetup::default(),
    );
    ticket.stage = Stage::Merge;
    ticket.prepared = true;
    ticket.initial_sent = true;
    let mut record = SessionRecord::new(&project, AgentSetup::default());
    record.id = ticket.session_id.clone();
    store::save_session(&record).unwrap();
    let footer = store::ChatItem::Result {
        is_error: false,
        duration_ms: 1000,
        num_turns: 1,
        input_tokens: 10,
        output_tokens: 5,
        cached_tokens: 0,
        at: Some(chrono::Utc::now()),
        model: Some("m".into()),
        harness: None,
        timing: None,
        files: Vec::new(),
    };
    let mut reviewer = SessionRecord::new(&project, AgentSetup::default());
    reviewer.title = "Review: Review me".into();
    reviewer.review_of = Some(ticket.id.clone());
    reviewer.items = crate::transcript::Transcript::from(vec![footer.clone(), footer]);
    store::save_session(&reviewer).unwrap();
    ticket.review = Some(Review::running(reviewer.id.clone()));
    ticket.save().unwrap();

    let mut cx = HeadlessAppContext::with_platform(
        Arc::new(gpui_wgpu::CosmicTextSystem::new("DejaVu Sans")),
        Arc::new(crate::assets::Assets),
        gpui_kit::platform::current_headless_renderer,
    );
    cx.update(|cx| {
        gpui_kit::init(cx);
        crate::design::init(cx);
    });
    let mut workspace = None;
    let handle = cx
        .open_window(size(px(1100.), px(700.)), |window, cx| {
            let view = cx.new(|cx| Workspace::new(window, cx));
            workspace = Some(view.clone());
            cx.new(|cx| gpui_kit::base::Root::new(view, window, cx))
        })
        .unwrap();
    cx.run_until_parked();
    let workspace = workspace.unwrap();
    let (id, reviewer_id) = (ticket.id.clone(), reviewer.id.clone());
    // A ticket that leaves Done while the reviewer's count runs keeps it,
    // stopped and read-only but not cut off.
    cx.update_window(handle.into(), |_, window, cx| {
        workspace.update(cx, |w, cx| {
            w.ticket_mut(&id).unwrap().set_stage(Stage::Done);
            w.retire_reviewer(&id, window, cx);
            w.ticket_mut(&id).unwrap().set_stage(Stage::Merge);
        })
    })
    .unwrap();
    cx.run_until_parked();
    cx.update(|cx| {
        let w = workspace.read(cx);
        let reviewer = w.session_by_id(&reviewer_id, cx).expect("kept");
        let r = &reviewer.read(cx).record;
        assert!(
            r.review_done && !r.workflow_blocked,
            "read-only, not detached"
        );
        assert!(
            w.workflow.tickets[0]
                .review
                .as_ref()
                .unwrap()
                .days
                .is_empty()
        );
    });
    cx.update_window(handle.into(), |_, window, cx| {
        workspace.update(cx, |w, cx| {
            let reviewer = w.session_by_id(&reviewer_id, cx).expect("kept until Done");
            w.activate(reviewer, window, cx);
            let t = w.ticket_mut(&id).unwrap();
            t.set_stage(Stage::Done);
            t.save().unwrap();
            let ticket = t.clone();
            w.finish_done_session(&ticket, window, cx);
        })
    })
    .unwrap();
    cx.run_until_parked();
    cx.update(|cx| {
        let w = workspace.read(cx);
        assert!(
            w.session_by_id(&reviewer_id, cx).is_none(),
            "gone from the app"
        );
        assert!(
            !store::load_sessions().iter().any(|r| r.id == reviewer_id),
            "and from disk"
        );
        let active = w.active.as_ref().expect("its ticket opens in its place");
        assert_eq!(active.read(cx).id(), ticket.session_id);
        let t = w.workflow.tickets.iter().find(|t| t.id == id).unwrap();
        let review = t.review.as_ref().unwrap();
        assert_eq!(review.days.iter().map(|d| d.turns).sum::<u32>(), 2);
        // Archived again without the reviewer, its turns still count.
        let entry = w.ticket_archive_entry(t, cx);
        assert_eq!(entry.days, review.days);
    });
    let saved = crate::kanban::load().unwrap().tickets;
    let saved = saved.iter().find(|t| t.id == id).unwrap();
    assert_eq!(saved.review.as_ref().unwrap().days.len(), 1);
}

#[::core::prelude::v1::test]
#[ignore = "requires Vulkan"]
fn autopilot_runs_one_ticket_at_a_time() {
    use crate::code_review::CodeReviewPrefs;
    use crate::kanban::{Review, ReviewStatus};
    let temp = tempfile::tempdir().unwrap();
    let _data = store::TestDataDir::new(temp.path().join("data"));
    // Off at startup: switched on below, without counting idle agents done.
    let project = ProjectRecord::new("Girard".into(), temp.path().into());
    store::save_projects(std::slice::from_ref(&project)).unwrap();
    // No harness here can run, so starting a ticket fails.
    let setup = AgentSetup {
        agent: None,
        effort: None,
        harness: HarnessKind::Codex,
        provider: "missing".into(),
        model: None,
        mode: "auto".into(),
    };
    let queued = |title: &str| {
        let mut ticket = Ticket::new(&project, title.into(), "Do it".into(), setup.clone());
        ticket.stage = Stage::Todo;
        ticket.save().unwrap();
        ticket.id
    };
    let (first, second) = (queued("First"), queued("Second"));
    let backlog = Ticket::new(&project, "Later".into(), "".into(), setup.clone());
    backlog.save().unwrap();
    // The ticket autopilot is on: implemented, its agent idle.
    let mut current = Ticket::new(&project, "Current".into(), "Do it".into(), setup.clone());
    current.stage = Stage::InProgress;
    current.prepared = true;
    current.initial_sent = true;
    let mut record = SessionRecord::new(&project, setup.clone());
    record.id = current.session_id.clone();
    record.ticket = Some(Stage::InProgress.phase());
    store::save_session(&record).unwrap();
    current.save().unwrap();
    let mut cx = HeadlessAppContext::with_platform(
        Arc::new(gpui_wgpu::CosmicTextSystem::new("DejaVu Sans")),
        Arc::new(crate::assets::Assets),
        gpui_kit::platform::current_headless_renderer,
    );
    cx.update(|cx| {
        gpui_kit::init(cx);
        crate::design::init(cx);
        cx.set_global(CodeReviewPrefs { agent: None });
    });
    let mut workspace = None;
    let handle = cx
        .open_window(size(px(1100.), px(700.)), |window, cx| {
            let view = cx.new(|cx| Workspace::new(window, cx));
            workspace = Some(view.clone());
            cx.new(|cx| gpui_kit::base::Root::new(view, window, cx))
        })
        .unwrap();
    cx.run_until_parked();
    let workspace = workspace.unwrap();
    let id = current.id.clone();
    let stage = |w: &Workspace, id: &str| {
        w.workflow
            .tickets
            .iter()
            .find(|t| t.id == id)
            .unwrap()
            .stage
    };
    cx.update_window(handle.into(), |_, window, cx| {
        workspace.update(cx, |w, cx| {
            // "First" on top of To Do.
            w.store_board_order(&project.id, Some((&first, Stage::Todo, Some(&second))), cx)
                .unwrap();
            w.projects[0].autopilot = true;
            // One ticket is started, so none of the queue is; and after a
            // restart, In Progress waits for a turn of its agent.
            w.run_autopilot(&project.id, window, cx);
            assert_eq!(stage(w, &id), Stage::InProgress);
            assert_eq!(stage(w, &first), Stage::Todo);

            // The strip and the queue.
            let snapshot = w.autopilot_snapshot(&project.id, cx);
            assert!(snapshot.on && !snapshot.reviewer);
            // Most finished first: the rightmost column, then each top down.
            let stages: Vec<Stage> = snapshot.tickets.iter().map(|t| t.stage).collect();
            assert_eq!(
                stages,
                [Stage::InProgress, Stage::Todo, Stage::Todo, Stage::Backlog]
            );
            assert_eq!(snapshot.tickets[1].id, first);
            assert_eq!(super::autopilot::focus(&snapshot).unwrap().id, id);
            let ticket = w
                .workflow
                .tickets
                .iter()
                .find(|t| t.id == id)
                .unwrap()
                .clone();
            assert_eq!(super::autopilot::step(&ticket), 1);

            // At startup, as on turning autopilot on, an idle agent's step
            // counts as done; so does a finished turn.
            w.note_idle_turns(&project.id, cx);
            let snapshot = w.autopilot_snapshot(&project.id, cx);
            assert!(
                snapshot
                    .tickets
                    .iter()
                    .any(|t| t.id == id && t.finished_here)
            );
            w.workflow.autopilot_turns.clear();
            // Without a reviewer, review is skipped.
            w.note_ticket_turn(&ticket);
            let actions = super::autopilot::decide(&w.autopilot_snapshot(&project.id, cx));
            assert_eq!(
                actions,
                Some(super::autopilot::Action::Move(id.clone(), Stage::Merge))
            );

            // In Code Review, found findings go to the agent, and none at all
            // move it to Merging.
            let t = w.ticket_mut(&id).unwrap();
            t.stage = Stage::CodeReview;
            t.review = Some(Review::running("reviewer".into()));
            t.review.as_mut().unwrap().status = ReviewStatus::Dismissed;
            let actions = super::autopilot::decide(&w.autopilot_snapshot(&project.id, cx));
            assert_eq!(
                actions,
                Some(super::autopilot::Action::Move(id.clone(), Stage::Merge))
            );

            // Done: the top of To Do starts next, the Backlog never. Starting
            // fails without a usable model, which pauses autopilot.
            let t = w.ticket_mut(&id).unwrap();
            t.stage = Stage::Done;
            w.run_autopilot(&project.id, window, cx);
            assert_eq!(stage(w, &first), Stage::Todo);
            assert_eq!(stage(w, &second), Stage::Todo);
            assert_eq!(stage(w, &backlog.id), Stage::Backlog);
            assert!(!w.project(&project.id).unwrap().autopilot);
            assert!(!store::load_projects()[0].autopilot);
            assert!(super::autopilot::decide(&w.autopilot_snapshot(&project.id, cx)).is_none());

            // Only a ticket that can plan joins the queue; leaving it needs
            // nothing.
            let ticket = w
                .workflow
                .tickets
                .iter()
                .find(|t| t.id == backlog.id)
                .unwrap()
                .clone();
            assert_eq!(
                w.move_block_reason(&ticket, Stage::Todo, None, false, false, cx)
                    .as_deref(),
                Some("Choose an installed harness and a connected provider/model before queueing")
            );
            w.transition_ticket(&backlog.id, Stage::Todo, window, cx);
            assert_eq!(stage(w, &backlog.id), Stage::Backlog);
            w.transition_ticket(&first, Stage::Backlog, window, cx);
            assert_eq!(stage(w, &first), Stage::Backlog);

            // A Backlog ticket starting without queueing holds the queue
            // while it prepares there.
            w.set_autopilot(&project.id, true, window, cx);
            w.workflow.ticket_operations.insert(first.clone());
            assert_eq!(w.autopilot_focus(&project.id).unwrap().id, first);
            assert!(super::autopilot::decide(&w.autopilot_snapshot(&project.id, cx)).is_none());
            w.workflow.ticket_operations.remove(&first);
        })
    })
    .unwrap();
}

#[::core::prelude::v1::test]
#[ignore = "requires Vulkan"]
fn the_card_menu_moves_a_ticket_to_the_top_or_bottom() {
    let temp = tempfile::tempdir().unwrap();
    let _data = store::TestDataDir::new(temp.path().join("data"));
    let project = ProjectRecord::new("Girard".into(), temp.path().into());
    store::save_projects(std::slice::from_ref(&project)).unwrap();
    let queued = |title: &str| {
        let mut ticket = Ticket::new(&project, title.into(), "P".into(), AgentSetup::default());
        ticket.stage = Stage::Todo;
        ticket.save().unwrap();
        ticket.id
    };
    for title in ["A", "B", "C"] {
        queued(title);
    }
    let mut cx = HeadlessAppContext::with_platform(
        Arc::new(gpui_wgpu::CosmicTextSystem::new("DejaVu Sans")),
        Arc::new(crate::assets::Assets),
        gpui_kit::platform::current_headless_renderer,
    );
    cx.update(|cx| {
        gpui_kit::init(cx);
        crate::design::init(cx);
    });
    let mut workspace = None;
    let handle = cx
        .open_window(size(px(1100.), px(700.)), |window, cx| {
            let view = cx.new(|cx| Workspace::new(window, cx));
            workspace = Some(view.clone());
            cx.new(|cx| gpui_kit::base::Root::new(view, window, cx))
        })
        .unwrap();
    cx.run_until_parked();
    let workspace = workspace.unwrap();
    cx.update_window(handle.into(), |_, window, cx| {
        workspace.update(cx, |w, cx| {
            let todo = |w: &Workspace| {
                w.workflow.board_orders[&project.id]
                    .column(Stage::Todo)
                    .to_vec()
            };
            w.store_board_order(&project.id, None, cx).unwrap();
            let [a, b, c] = <[String; 3]>::try_from(todo(w)).unwrap();

            // Idle cards can move.
            w.render_board(&project.id, cx);
            let board = w.workflow.board_views[&project.id].clone();
            assert!(
                board.read(cx).test_model().columns[Stage::Todo.index()]
                    .iter()
                    .all(|card| card.reorder_blocked.is_none())
            );

            w.move_ticket_to_edge(&c, true, window, cx);
            assert_eq!(todo(w), [c.clone(), a.clone(), b.clone()]);
            w.move_ticket_to_edge(&c, false, window, cx);
            assert_eq!(todo(w), [a.clone(), b.clone(), c.clone()]);
            assert_eq!(
                kanban::order::BoardOrder::load(&project.id).unwrap(),
                w.workflow.board_orders[&project.id]
            );
            // Again is a no-op.
            w.move_ticket_to_edge(&c, false, window, cx);
            w.move_ticket_to_edge(&a, true, window, cx);
            assert_eq!(todo(w), [a.clone(), b.clone(), c.clone()]);

            // A ticket being deleted keeps its place, and its card says why.
            w.ticket_mut(&b).unwrap().deletion_pending = true;
            let ticket = w.workflow.tickets.iter().find(|t| t.id == b).unwrap();
            assert_eq!(
                w.reorder_block_reason(ticket),
                Some("Finish ticket deletion before moving tickets")
            );
            w.move_ticket_to_edge(&b, true, window, cx);
            assert_eq!(todo(w), [a.clone(), b.clone(), c.clone()]);
            // So does every ticket while the workflow metadata is broken.
            w.ticket_mut(&b).unwrap().deletion_pending = false;
            w.workflow.workflow_error = Some("broken".into());
            w.move_ticket_to_edge(&c, true, window, cx);
            assert_eq!(todo(w), [a.clone(), b.clone(), c.clone()]);
        });
    })
    .unwrap();
}

/// A ticket with a picture and two files: its card on the board, then its
/// dialog with the attachment tray.
#[::core::prelude::v1::test]
#[ignore = "requires Vulkan; writes isolated screenshots under target/ticket-attachments-test"]
fn ticket_attachments_preview() {
    let output = std::env::current_dir()
        .unwrap()
        .join("../../target/ticket-attachments-test");
    std::fs::create_dir_all(&output).unwrap();
    let temp = tempfile::tempdir().unwrap();
    let _data = store::TestDataDir::new(temp.path().join("data"));
    let mut project = ProjectRecord::new("Girard".into(), temp.path().into());
    project.target_branch = Some("main".into());
    let mut orchestrator = SessionRecord::new(&project, AgentSetup::default());
    orchestrator.project_orchestrator = true;
    orchestrator.title = "Orchestrator".into();
    project.orchestrator_session_id = Some(orchestrator.id.clone());
    store::save_session(&orchestrator).unwrap();
    store::save_projects(&[project.clone()]).unwrap();
    let setup = AgentSetup {
        agent: None,
        effort: None,
        harness: HarnessKind::Codex,
        provider: "chatgpt".into(),
        model: Some("gpt-5.4".into()),
        mode: "auto".into(),
    };
    let files = temp.path().join("files");
    std::fs::create_dir_all(&files).unwrap();
    let picture = files.join("login-flow.png");
    image::RgbImage::from_fn(1440, 900, |x, y| {
        if (200..1240).contains(&x) && (300..700).contains(&y) {
            image::Rgb([255, 255, 255])
        } else {
            image::Rgb([227, 234, 244])
        }
    })
    .save(&picture)
    .unwrap();
    std::fs::write(files.join("girard-crash.log"), "panic\n".repeat(8000)).unwrap();
    std::fs::write(files.join("attachments-spec.pdf"), vec![b'%'; 212 * 1024]).unwrap();
    let mut attached = Ticket::new(
        &project,
        "Attach files to Tickets".into(),
        "Add the ability to attach files to tickets. The login screenshot shows where the \
         button jumps; the log has the panic from the last run."
            .into(),
        setup.clone(),
    );
    attached.stage = Stage::Todo;
    for name in ["login-flow.png", "girard-crash.log", "attachments-spec.pdf"] {
        attached
            .attachments
            .push(kanban::attachments::import_path(&attached.id, &files.join(name)).unwrap());
    }
    attached.save().unwrap();
    let mut plain = Ticket::new(
        &project,
        "Faster board scrolling".into(),
        "Scroll the board without dropping frames.".into(),
        setup,
    );
    plain.stage = Stage::Todo;
    plain.save().unwrap();
    store::save_settings(&Settings {
        active_board: Some(project.id.clone()),
        ..Default::default()
    })
    .unwrap();
    for (appearance, mode) in [("light", ThemeMode::Light), ("dark", ThemeMode::Dark)] {
        let mut cx = HeadlessAppContext::with_platform(
            Arc::new(gpui_wgpu::CosmicTextSystem::new("DejaVu Sans")),
            Arc::new(crate::assets::Assets),
            gpui_kit::platform::current_headless_renderer,
        );
        cx.update(|cx| {
            gpui_kit::init(cx);
            crate::design::init(cx);
            Theme::change(mode, None, cx);
        });
        let mut workspace = None;
        let handle = cx
            .open_window(size(px(1240.), px(820.)), |window, cx| {
                let view = cx.new(|cx| Workspace::new(window, cx));
                workspace = Some(view.clone());
                cx.new(|cx| gpui_kit::base::Root::new(view, window, cx))
            })
            .unwrap();
        let workspace = workspace.unwrap();
        cx.run_until_parked();
        cx.advance_clock(Duration::from_secs(1));
        cx.run_until_parked();
        cx.update_window(handle.into(), |_, window, cx| {
            window.clear_notifications(cx);
            window.render_frame(cx);
        })
        .unwrap();
        cx.capture_screenshot(handle.into())
            .unwrap()
            .save(output.join(format!("board-{appearance}.png")))
            .unwrap();
        let (project_id, id) = (project.id.clone(), attached.id.clone());
        cx.update_window(handle.into(), |_, window, cx| {
            workspace.update(cx, |w, cx| w.edit_ticket(&project_id, Some(id), window, cx));
            window.render_frame(cx);
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find("ticket-attach").is_some());
        })
        .unwrap();
        cx.capture_screenshot(handle.into())
            .unwrap()
            .save(output.join(format!("dialog-{appearance}.png")))
            .unwrap();
    }
}
