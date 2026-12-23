//! The window around it all: chats, find, palette, shortcuts, Home.

use super::*;
use crate::movable_dialog::FitChildExt as _;

/// The sidebar with a project, the footer's appearance toggle, and
/// Settings' General and Shortcuts tabs, at two sizes in both appearances.
#[test]
#[ignore = "requires Vulkan; writes isolated screenshots under target/workspace-ui-test"]
fn workspace_ui_preview() {
    // Settings › Auto mode checks for a decider key: keep it off the real
    // keychain.
    secrets::use_memory_store();
    let temp = tempfile::tempdir().unwrap();
    let _data = crate::store::TestDataDir::new(temp.path().join("data"));
    let checkout = temp.path().join("checkout");
    std::fs::create_dir_all(&checkout).unwrap();
    let mut project = crate::store::ProjectRecord::new("Girard".into(), checkout);
    project.id = "preview-project".into();
    crate::store::save_projects(std::slice::from_ref(&project)).unwrap();
    for (ix, title) in [
        "Orchestrator",
        "Improve the sidebar",
        "Fix local Markdown links",
        "A long session title that should truncate neatly",
    ]
    .into_iter()
    .enumerate()
    {
        let mut session =
            crate::store::SessionRecord::new(&project, crate::store::AgentSetup::default());
        session.id = format!("preview-project-session-{ix}");
        session.title = title.into();
        if ix == 0 {
            session.role = crate::store::SessionRole::Orchestrator;
        }
        crate::store::save_session(&session).unwrap();
    }
    project.orchestrator_session_id = Some("preview-project-session-0".into());
    crate::store::save_projects(std::slice::from_ref(&project)).unwrap();
    crate::store::save_ui_state(&crate::store::UiState {
        active_session: Some("preview-project-session-1".into()),
        ..Default::default()
    })
    .unwrap();
    let output = preview_output("workspace-ui-test");
    for (width, height) in [(1240., 820.), (760., 480.)] {
        for (appearance, mode) in [("light", ThemeMode::Light), ("dark", ThemeMode::Dark)] {
            let mut cx = preview_cx(mode);
            let (handle, workspace) = cx.open_workspace((width, height));
            cx.run_until_parked();
            cx.advance_clock(Duration::from_secs(4));
            cx.run_until_parked();
            cx.redraw(handle);
            cx.run_until_parked();
            cx.update_window(handle.into(), |_, window, cx| {
                workspace.update(cx, |w, cx| {
                    let id = w
                        .active
                        .as_ref()
                        .unwrap()
                        .read(cx)
                        .record
                        .setup
                        .provider
                        .clone();
                    w.hub.update(cx, |h, _| h.seed_usage_preview(&id));
                });
                window.render_frame(cx);
                let settings = window.find("settings").bounds();
                let appearance_bounds = window.find("appearance-toggle").bounds();
                assert_eq!(settings.size, size(px(32.), px(32.)));
                assert_eq!(appearance_bounds.size, settings.size);
                // Side by side at the foot of the tree.
                assert_eq!(appearance_bounds.top(), settings.top());
                assert!(appearance_bounds.right() <= settings.left());
                let project = window.find("project-preview-project").bounds();
                assert_eq!(project.size.height, px(32.));
                // Exercise the actual footer control in both directions.
                window.click("appearance-toggle", cx);
                assert_eq!(cx.global::<Theme>().is_dark(), appearance == "light");
                window.render_frame(cx);
                window.click("appearance-toggle", cx);
                assert_eq!(cx.global::<Theme>().is_dark(), appearance == "dark");
                design::init(cx);
                assert_eq!(cx.global::<Theme>().is_dark(), appearance == "dark");
                window.render_frame(cx);
            })
            .unwrap();
            cx.run_until_parked();
            cx.redraw(handle);
            cx.save_shot(
                handle,
                output.join(format!("workspace-{appearance}-{width}.png")),
            );
            let general = cx
                .update_window(handle.into(), |_, window, cx| {
                    let settings = workspace.update(cx, |w, cx| {
                        let settings = cx.new(|cx| {
                            crate::settings_dialog::SettingsDialog::new(
                                w.hub.clone(),
                                w.mcp.clone(),
                                window,
                                cx,
                            )
                        });
                        settings.update(cx, |s, _| s.preview_general());
                        let dialog = settings.clone();
                        window.open_dialog(cx, move |d, _, _| {
                            d.title("Settings")
                                .w(design::layout_px(crate::settings_dialog::WIDTH))
                                .fit_child(dialog.clone())
                        });
                        settings
                    });
                    window.render_frame(cx);
                    settings
                })
                .unwrap();
            cx.run_until_parked();
            cx.redraw(handle);
            cx.save_shot(
                handle,
                output.join(format!("general-{appearance}-{width}.png")),
            );
            cx.update_window(handle.into(), |_, window, cx| {
                // Each alert can be turned off on its own (below the fold in
                // the small window).
                if height > 600. {
                    window.click("notify-finished", cx);
                    let prefs = crate::notifications::preference(cx);
                    assert!(!prefs.finished && prefs.needs_input && prefs.enabled);
                    window.click("notify-finished", cx);
                    assert!(crate::notifications::preference(cx).finished);
                    window.click("app-icon-badge", cx);
                    let prefs = crate::notifications::preference(cx);
                    assert!(!prefs.badge && prefs.enabled);
                    window.click("app-icon-badge", cx);
                    assert!(crate::notifications::preference(cx).badge);
                }
                general.update(cx, |s, cx| {
                    s.preview_appearance();
                    cx.notify();
                });
                window.render_frame(cx);
            })
            .unwrap();
            cx.run_until_parked();
            cx.redraw(handle);
            cx.save_shot(
                handle,
                output.join(format!("appearance-{appearance}-{width}.png")),
            );
            // Auto mode: the matrix and cards as they start, then with a
            // decision model chosen.
            cx.update_window(handle.into(), |_, window, cx| {
                general.update(cx, |s, cx| {
                    s.preview_section(crate::settings_dialog::Section::AutoMode, cx)
                });
                window.render_frame(cx);
            })
            .unwrap();
            cx.run_until_parked();
            cx.redraw(handle);
            cx.save_shot(
                handle,
                output.join(format!("auto-mode-{appearance}-{width}.png")),
            );
            if height <= 600. {
                // The cards are below the fold.
                cx.update_window(handle.into(), |_, window, cx| {
                    general.update(cx, |s, cx| {
                        s.preview_section(crate::settings_dialog::Section::Appearance, cx)
                    });
                    window.render_frame(cx);
                })
                .unwrap();
            } else {
                cx.update_window(handle.into(), |_, window, cx| {
                    window.click("decider-decision-model", cx);
                    window.scroll(
                        "settings-content",
                        gpui_kit::ScrollDelta::Pixels(gpui_kit::point(
                            gpui_kit::px(0.),
                            gpui_kit::px(-2000.),
                        )),
                        cx,
                    );
                    window.render_frame(cx);
                })
                .unwrap();
                cx.run_until_parked();
                cx.redraw(handle);
                cx.save_shot(
                    handle,
                    output.join(format!("auto-mode-decision-{appearance}-{width}.png")),
                );
                cx.update_window(handle.into(), |_, window, cx| {
                    window.scroll(
                        "settings-content",
                        gpui_kit::ScrollDelta::Pixels(gpui_kit::point(
                            gpui_kit::px(0.),
                            gpui_kit::px(2000.),
                        )),
                        cx,
                    );
                    window.render_frame(cx);
                    window.click("decider-harness-default", cx);
                    general.update(cx, |s, cx| {
                        s.preview_section(crate::settings_dialog::Section::Appearance, cx)
                    });
                    window.render_frame(cx);
                })
                .unwrap();
            }
            cx.update_window(handle.into(), |_, window, cx| {
                window.click("System", cx);
                assert_eq!(design::preference(cx), design::Appearance::System);
                window.close_dialog(cx);
                Theme::change(mode, Some(window), cx);
            })
            .unwrap();
            let settings = cx
                .update_window(handle.into(), |_, window, cx| {
                    let settings = workspace.update(cx, |w, cx| {
                        cx.new(|cx| {
                            crate::settings_dialog::SettingsDialog::new(
                                w.hub.clone(),
                                w.mcp.clone(),
                                window,
                                cx,
                            )
                        })
                    });
                    let dialog = settings.clone();
                    window.open_dialog(cx, move |d, _, _| {
                        d.title("Settings")
                            .w(design::layout_px(crate::settings_dialog::WIDTH))
                            .fit_child(dialog.clone())
                    });
                    settings
                })
                .unwrap();
            for (name, query) in [("shortcuts", ""), ("shortcuts-search", "esc")] {
                cx.update_window(handle.into(), |_, window, cx| {
                    settings.update(cx, |s, cx| s.preview_shortcuts(query, window, cx));
                    window.render_frame(cx);
                })
                .unwrap();
                cx.run_until_parked();
                cx.advance_clock(Duration::from_millis(250));
                cx.redraw(handle);
                cx.save_shot(
                    handle,
                    output.join(format!("{name}-{appearance}-{width}.png")),
                );
            }
            cx.update_window(handle.into(), |_, window, cx| window.close_dialog(cx))
                .unwrap();
        }
    }
}

#[test]
#[ignore = "requires Vulkan; writes isolated screenshots under target/find-ui-test"]
fn find_ui_preview() {
    use crate::store::{self, ChatItem};
    let output = preview_output("find-ui-test");
    let temp = tempfile::tempdir().unwrap();
    let _data = store::TestDataDir::new(temp.path().join("data"));
    let project = store::ProjectRecord::new("Find preview".into(), temp.path().into());
    store::save_projects(std::slice::from_ref(&project)).unwrap();
    for (appearance, mode) in [("light", ThemeMode::Light), ("dark", ThemeMode::Dark)] {
        let mut cx = preview_cx(mode);
        let mut record = store::SessionRecord::new(&project, store::AgentSetup::default());
        record.title = "Search".into();
        record.items = crate::transcript::Transcript::from(vec![
            ChatItem::User {
                text: "Why does the parser drop the last token?".into(),
                presentation: None,
                attachments: Vec::new(),
                at: None,
            },
            ChatItem::Thinking {
                text: "The parser loop exits before pushing the final token.".into(),
            },
            ChatItem::Tool {
                id: "t1".into(),
                name: "Bash".into(),
                input: serde_json::json!({ "command": "grep -n token src/parser.rs" }),
                result: Some("12: let token = next();\n40: tokens.push(token);".into()),
                images: Vec::new(),
                is_error: false,
                nested: false,
                edit: None,
            },
            ChatItem::Assistant {
                text: "The **parser** returns early at line 38, so the final `token` is never \
                       pushed.\n\n- Move the push before the `break`.\n- Add a test with a \
                       trailing token."
                    .into(),
                presentation: None,
            },
        ]);
        let (handle, workspace, ()) = cx.open_workspace_with((1000., 760.), |w, window, cx| {
            let session = w.add_test_session(record, window, cx);
            w.active = Some(session);
            w.settings.ui.active_board = None;
            w.settings.ui.canvas_open = false;
            cx.notify();
        });
        let shot = |cx: &mut HeadlessAppContext, name: &str| {
            cx.frames(handle, 6, Duration::from_millis(100));
            cx.save_shot(handle, output.join(format!("{name}-{appearance}.png")));
        };
        cx.update(|cx| {
            cx.bind_keys([
                crate::key_binding(cx, crate::FIND_KEY, crate::FindInConversation, None),
                crate::key_binding(cx, crate::FIND_NEXT_KEY, crate::FindNext, None),
                crate::key_binding(cx, crate::FIND_PREVIOUS_KEY, crate::FindPrevious, None),
            ]);
            crate::workspace::register_find_actions(handle.into(), workspace.downgrade(), cx);
        });
        let press = |cx: &mut HeadlessAppContext, keys: &str| {
            for key in keys.split(' ') {
                cx.update_window(handle.into(), |_, window, cx| {
                    window.dispatch_keystroke(
                        crate::keystroke(key, cx.platform_info().os).unwrap(),
                        cx,
                    );
                })
                .unwrap();
                cx.run_until_parked();
            }
        };
        let status = |cx: &mut HeadlessAppContext| {
            cx.update(|cx| {
                let w = workspace.read(cx);
                (
                    w.chat_search.is_some(),
                    w.active.as_ref().unwrap().read(cx).search_status(),
                )
            })
        };
        // The find key reaches the workspace from the composer.
        cx.update_window(handle.into(), |_, window, cx| {
            workspace.update(cx, |w, cx| {
                w.composer.update(cx, |c, cx| c.focus(window, cx))
            })
        })
        .unwrap();
        shot(&mut cx, "find-closed");
        press(&mut cx, crate::FIND_KEY);
        press(&mut cx, "t o k e n");
        assert_eq!(status(&mut cx), (true, Some((Some(7), 8))));
        shot(&mut cx, "find-newest");
        press(&mut cx, "shift-enter shift-enter shift-enter enter");
        assert_eq!(status(&mut cx), (true, Some((Some(5), 8))));
        press(
            &mut cx,
            &format!("{} {}", crate::FIND_PREVIOUS_KEY, crate::FIND_PREVIOUS_KEY),
        );
        assert_eq!(status(&mut cx), (true, Some((Some(3), 8))));
        shot(&mut cx, "find-tool");
        cx.update_window(handle.into(), |_, window, cx| {
            workspace.update(cx, |w, cx| {
                let input = w.chat_search.as_ref().unwrap().input.clone();
                input.update(cx, |i, cx| i.set_value("nothing here", window, cx));
                w.run_chat_search(cx);
            })
        })
        .unwrap();
        shot(&mut cx, "find-none");
        press(&mut cx, "escape");
        assert_eq!(status(&mut cx), (false, None));
        cx.update(|cx| {
            let session = workspace.read(cx).active.clone().unwrap();
            assert!(session.read(cx).expanded.is_empty());
        });
        shot(&mut cx, "find-closed-again");
    }
}

/// The conversation as a turn plays live: your message slides in, the reply
/// arrives and glides as it streams, and the working label shimmers.
#[test]
#[ignore = "requires Vulkan; writes screenshots under target/transcript-motion-test"]
fn transcript_motion_ui_preview() {
    use crate::{
        session::Session,
        store::{self, ChatItem},
    };
    let output = preview_output("transcript-motion-test");
    let temp = tempfile::tempdir().unwrap();
    let _data = store::TestDataDir::new(temp.path().join("data"));
    let project = store::ProjectRecord::new("Motion".into(), temp.path().into());
    store::save_projects(std::slice::from_ref(&project)).unwrap();
    let mut cx = preview_cx(ThemeMode::Light);
    let mut record = store::SessionRecord::new(&project, store::AgentSetup::default());
    record.title = "Motion".into();
    record.items = crate::transcript::Transcript::from(vec![
        ChatItem::User {
            text: "What does the parser do with a trailing token?".into(),
            presentation: None,
            attachments: Vec::new(),
            at: None,
        },
        ChatItem::Assistant {
            text: "It drops it: the loop exits before the last push.".into(),
            presentation: None,
        },
    ]);
    let session = cx.update(|cx| cx.new(|cx| Session::new(record, cx)));
    let (handle, _view, ()) = cx.open_workspace_with((1000., 760.), |w, window, cx| {
        w._subscriptions
            .extend(Workspace::watch_session(&session, window, cx));
        w.sessions.push(session.clone());
        w.active = Some(session.clone());
        w.settings.ui.active_board = None;
        w.settings.ui.canvas_open = false;
        cx.notify();
    });
    let draw = |cx: &mut HeadlessAppContext| {
        cx.run_until_parked();
        cx.redraw(handle);
        cx.run_until_parked();
    };
    // As the next animation frame would, `by` ms on.
    let frame = |cx: &mut HeadlessAppContext, by: u64| {
        cx.advance_clock(Duration::from_millis(by));
        cx.update(|cx| session.update(cx, |_, cx| cx.notify()));
        draw(cx);
    };
    let shoot = |cx: &mut HeadlessAppContext, name: &str| {
        cx.save_shot(handle, output.join(format!("{name}.png")));
    };
    for _ in 0..4 {
        frame(&mut cx, 100);
    }
    cx.update(|cx| cx.set_reduce_motion(false));
    shoot(&mut cx, "motion-before");

    cx.update(|cx| {
        session.update(cx, |s, cx| {
            s.preview_arrive(
                ChatItem::User {
                    text: "Fix it, and add a test with a trailing token.".into(),
                    presentation: None,
                    attachments: Vec::new(),
                    at: None,
                },
                cx,
            )
        })
    });
    frame(&mut cx, 0);
    frame(&mut cx, 0);
    shoot(&mut cx, "motion-sent-0ms");
    frame(&mut cx, 90);
    shoot(&mut cx, "motion-sent-90ms");
    frame(&mut cx, 190);
    shoot(&mut cx, "motion-sent-280ms");

    cx.update(|cx| session.update(cx, |s, cx| s.preview_stream("Moving the push ", cx)));
    frame(&mut cx, 0);
    frame(&mut cx, 90);
    shoot(&mut cx, "motion-reply-arriving");
    frame(&mut cx, 300);
    let more = "before the `break` keeps the last token.\n\n- The loop now pushes, then \
                checks for the end.\n- `parses_a_trailing_token` covers it.\n\nRunning the \
                tests next.";
    cx.update(|cx| session.update(cx, |s, cx| s.preview_stream(more, cx)));
    frame(&mut cx, 0);
    frame(&mut cx, 0);
    frame(&mut cx, 60);
    shoot(&mut cx, "motion-reply-gliding");
    frame(&mut cx, 300);
    shoot(&mut cx, "motion-reply-settled");
    cx.update(|cx| {
        let s = session.read(cx);
        assert!(s.is_busy());
        assert!(s.scroller.read(cx).is_following_tail());
    });
    // The label's sweep, part of the way across.
    frame(&mut cx, 700);
    shoot(&mut cx, "motion-shimmer");
}

/// The command palette: recent targets first, a fuzzy query, Enter to open a
/// ticket's session or a To Do ticket's form, Esc to close; in both
/// appearances.
#[test]
#[ignore = "requires Vulkan; writes isolated screenshots under target/palette-ui-test"]
fn palette_ui_preview() {
    use crate::{
        kanban::{Stage, Ticket},
        store,
    };
    let output = preview_output("palette-ui-test");
    for (appearance, mode) in [("light", ThemeMode::Light), ("dark", ThemeMode::Dark)] {
        // Each appearance starts from empty data, so restored tickets don't double up.
        let temp = tempfile::tempdir().unwrap();
        let _data = store::TestDataDir::new(temp.path().join("data"));
        let girard = store::ProjectRecord::new("Girard".into(), temp.path().join("girard"));
        let atlas = store::ProjectRecord::new("Atlas".into(), temp.path().join("atlas"));
        store::save_projects(&[girard.clone(), atlas.clone()]).unwrap();
        let mut cx = preview_cx(mode);
        let (handle, workspace, ()) = cx.open_workspace_with((1100., 720.), |w, window, cx| {
            let mut started = Ticket::new(
                &girard,
                "Fix the login bug".into(),
                "Prompt".into(),
                store::AgentSetup::default(),
            );
            started.stage = Stage::InProgress;
            let mut record = store::SessionRecord::new(&girard, store::AgentSetup::default());
            record.title = started.title.clone();
            started.session_id = record.id.clone();
            let todo = Ticket::new(
                &atlas,
                "Write the README".into(),
                "Prompt".into(),
                store::AgentSetup::default(),
            );
            for ticket in [&started, &todo] {
                ticket.save().unwrap();
                w.workflow.tickets.push(ticket.clone());
            }
            let mut orchestrator = store::SessionRecord::new(&girard, store::AgentSetup::default());
            orchestrator.role = crate::store::SessionRole::Orchestrator;
            orchestrator.title = "Orchestrator".into();
            for record in [record, orchestrator] {
                let session = w.add_test_session(record, window, cx);
                w.active = Some(session);
            }
            w.settings.ui.recent_targets = vec![format!("project:{}", atlas.id)];
            w.settings.ui.active_board = None;
            w.settings.ui.canvas_open = false;
            cx.notify();
        });
        cx.update(|cx| {
            cx.bind_keys(crate::app_bindings(cx));
            crate::register_palette_action(handle.into(), &workspace.downgrade(), cx);
        });
        let shot = |cx: &mut HeadlessAppContext, name: &str| {
            cx.frames(handle, 6, Duration::from_millis(100));
            cx.save_shot(handle, output.join(format!("{name}-{appearance}.png")));
        };
        let press = |cx: &mut HeadlessAppContext, keys: &str| {
            for key in keys.split(' ') {
                cx.update_window(handle.into(), |_, window, cx| {
                    window.dispatch_keystroke(
                        crate::keystroke(key, cx.platform_info().os).unwrap(),
                        cx,
                    );
                })
                .unwrap();
                cx.run_until_parked();
            }
        };
        let open = |cx: &mut HeadlessAppContext| {
            cx.update_window(handle.into(), |_, window, cx| {
                let palette = workspace
                    .read(cx)
                    .palette
                    .as_ref()
                    .is_some_and(|p| p.upgrade().is_some());
                (palette, window.has_active_dialog(cx))
            })
            .unwrap()
        };
        let ticket = |cx: &mut HeadlessAppContext, title: &str| {
            cx.update(|cx| {
                workspace
                    .read(cx)
                    .workflow
                    .tickets
                    .iter()
                    .find(|t| t.title == title)
                    .cloned()
                    .unwrap()
            })
        };
        // The key reaches the workspace from the composer.
        cx.update_window(handle.into(), |_, window, cx| {
            window.clear_notifications(cx);
            workspace.update(cx, |w, cx| {
                w.composer.update(cx, |c, cx| c.focus(window, cx))
            })
        })
        .unwrap();
        shot(&mut cx, "palette-closed");

        press(&mut cx, crate::COMMAND_PALETTE_KEY);
        assert_eq!(open(&mut cx), (true, true));
        shot(&mut cx, "palette-recent");
        // The same key closes it.
        press(&mut cx, crate::COMMAND_PALETTE_KEY);
        assert_eq!(open(&mut cx), (false, false));

        press(&mut cx, crate::COMMAND_PALETTE_KEY);
        press(&mut cx, "l o g i n");
        shot(&mut cx, "palette-query");
        press(&mut cx, "enter");
        assert_eq!(open(&mut cx), (false, false));
        let started = ticket(&mut cx, "Fix the login bug");
        cx.update(|cx| {
            let w = workspace.read(cx);
            assert_eq!(
                w.active.as_ref().map(|s| s.read(cx).id().to_string()),
                Some(started.session_id.clone())
            );
            assert_eq!(
                w.settings.ui.recent_targets[0],
                format!("ticket:{}", started.id)
            );
            // Opening it brought the panel to its project.
            assert_eq!(
                w.settings.ui.recent_targets[1],
                format!("project:{}", started.project_id)
            );
            assert!(
                w.settings
                    .ui
                    .recent_targets
                    .contains(&format!("project:{}", atlas.id))
            );
        });

        // Esc clears the query, then closes.
        press(&mut cx, crate::COMMAND_PALETTE_KEY);
        press(&mut cx, "x y z");
        shot(&mut cx, "palette-empty");
        press(&mut cx, "escape");
        assert_eq!(open(&mut cx), (true, true));
        press(&mut cx, "escape");
        assert_eq!(open(&mut cx), (false, false));

        // A To Do ticket opens its form.
        press(&mut cx, crate::COMMAND_PALETTE_KEY);
        press(&mut cx, "r e a d m e enter");
        let (palette, dialog) = open(&mut cx);
        assert!(!palette && dialog, "the ticket form is open");
        let todo = ticket(&mut cx, "Write the README");
        cx.update(|cx| {
            assert_eq!(
                workspace.read(cx).settings.ui.recent_targets[0],
                format!("ticket:{}", todo.id)
            );
        });
        shot(&mut cx, "palette-todo-form");
    }
}

/// The app's shortcuts reach the workspace from the composer: the sidebar and
/// canvas, the board of the conversation's project, a new ticket on it and
/// settings, also from the app menu. Needs no renderer, so it runs with the
/// default tests.
#[test]
fn app_shortcuts_reach_the_workspace() {
    use crate::store;
    let temp = tempfile::tempdir().unwrap();
    let _data = store::TestDataDir::new(temp.path().join("data"));
    let _offline = crate::workspace::OfflineWorkspaces::new();
    let girard = store::ProjectRecord::new("Girard".into(), temp.path().join("girard"));
    let atlas = store::ProjectRecord::new("Atlas".into(), temp.path().join("atlas"));
    store::save_projects(&[girard.clone(), atlas.clone()]).unwrap();
    let mut cx = plain_cx();
    let (handle, workspace, ()) = cx.open_workspace_with((1100., 720.), |w, window, cx| {
        let record = store::SessionRecord::new(&girard, store::AgentSetup::default());
        let session = w.add_test_session(record, window, cx);
        w.active = Some(session);
        // Another project was opened last; the keys follow the conversation.
        w.settings.ui.recent_targets = vec![format!("project:{}", atlas.id)];
        w.settings.ui.active_board = None;
        cx.notify();
    });
    cx.update(|cx| {
        cx.bind_keys(crate::app_bindings(cx));
        crate::register_workspace_actions(handle.into(), &workspace.downgrade(), cx);
    });
    cx.run_until_parked();
    let press = |cx: &mut HeadlessAppContext, keys: &str| {
        for key in keys.split(' ') {
            cx.update_window(handle.into(), |_, window, cx| {
                window
                    .dispatch_keystroke(crate::keystroke(key, cx.platform_info().os).unwrap(), cx);
            })
            .unwrap();
            cx.run_until_parked();
        }
    };
    let shown = |cx: &mut HeadlessAppContext, id: &'static str| {
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            (window.try_find(id).is_some(), window.has_active_dialog(cx))
        })
        .unwrap()
    };
    cx.update_window(handle.into(), |_, window, cx| {
        workspace.update(cx, |w, cx| {
            w.composer.update(cx, |c, cx| c.focus(window, cx))
        })
    })
    .unwrap();
    assert_eq!(shown(&mut cx, "column-To Do"), (false, false));

    let panels = |cx: &mut HeadlessAppContext| {
        cx.update(|cx| {
            let settings = &workspace.read(cx).settings;
            (settings.ui.sidebar_collapsed, settings.ui.canvas_open)
        })
    };
    let (collapsed, open) = panels(&mut cx);
    press(&mut cx, crate::TOGGLE_SIDEBAR_KEY);
    press(&mut cx, crate::TOGGLE_CANVAS_KEY);
    assert_eq!(panels(&mut cx), (!collapsed, !open));

    press(&mut cx, crate::OPEN_KANBAN_KEY);
    assert_eq!(
        shown(&mut cx, "column-To Do"),
        (true, false),
        "the board is shown"
    );
    assert_eq!(
        cx.update(|cx| workspace.read(cx).settings.ui.active_board.clone()),
        Some(girard.id.clone())
    );

    // The form behind its bar files the ticket on that board.
    press(&mut cx, crate::NEW_TICKET_KEY);
    press(&mut cx, "tab");
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("save-ticket").label(), Some("Add ticket"));
        window.input("Ship it\n\nCut the release.", cx);
        window.click("save-ticket", cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert!(!shown(&mut cx, "column-To Do").1, "saving closed the form");
    let filed = cx.update(|cx| {
        workspace
            .read(cx)
            .workflow
            .tickets
            .iter()
            .map(|t| (t.title.clone(), t.project_id.clone()))
            .collect::<Vec<_>>()
    });
    assert_eq!(filed, [("Ship it".to_string(), girard.id.clone())]);

    press(&mut cx, crate::OPEN_SETTINGS_KEY);
    assert_eq!(shown(&mut cx, "settings-content"), (true, true));
    press(&mut cx, "escape");
    assert_eq!(shown(&mut cx, "settings-content"), (false, false));
    // The app menu dispatches outside any window update. Unlike the
    // platform's, the headless context's `update` leaves the effects queued.
    cx.update(|cx| cx.dispatch_action(&crate::OpenSettings));
    cx.update_window(handle.into(), |_, _, _| {}).unwrap();
    cx.run_until_parked();
    assert_eq!(shown(&mut cx, "settings-content"), (true, true));
    press(&mut cx, "escape");
    assert_eq!(shown(&mut cx, "settings-content"), (false, false));
}

/// The sidebar, main and canvas headers form one band: their controls sit
/// on its middle line, in a session, on the board and beside the rail. The
/// tools share the toolbar's.
#[test]
#[ignore = "requires Vulkan"]
fn header_bands_line_up() {
    use crate::{session::Session, store};
    let temp = tempfile::tempdir().unwrap();
    let _data = store::TestDataDir::new(temp.path().join("data"));
    let project = store::ProjectRecord::new("Header band".into(), temp.path().into());
    store::save_projects(std::slice::from_ref(&project)).unwrap();
    let mut cx = drawing_cx();
    let (handle, workspace, ()) = cx.open_workspace_with((1240., 820.), |w, _window, cx| {
        let mut record = store::SessionRecord::new(&project, store::AgentSetup::default());
        record.title = "Header band".into();
        let session = cx.new(|cx| Session::new(record, cx));
        w.sessions.push(session.clone());
        w.active = Some(session);
        w.settings.ui.active_board = None;
        w.settings.ui.sidebar_collapsed = false;
        w.settings.ui.canvas_tabs.clear();
        w.settings.ui.canvas_open = true;
        cx.notify();
    });
    let on_the_line = |cx: &mut HeadlessAppContext, ids: &[&'static str]| {
        cx.run_until_parked();
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            let band = design::HEADER_HEIGHT / 2.;
            let toolbar = design::HEADER_HEIGHT + design::TOOLBAR_HEIGHT / 2.;
            let tools = [
                "find-in-conversation",
                "reveal",
                "board-settings",
                "board-sync",
            ];
            for &id in ids {
                let middle = px(if tools.contains(&id) { toolbar } else { band });
                let bounds = window.find(id).bounds();
                assert_eq!(bounds.size.height, px(design::COMPACT_CONTROL), "{id}");
                assert!(
                    (bounds.center().y - middle).abs() <= px(0.5),
                    "{id} at {bounds:?}"
                );
            }
        })
        .unwrap();
    };
    on_the_line(
        &mut cx,
        &[
            "sidebar-toggle",
            "session-project",
            "find-in-conversation",
            "reveal",
            "board-resources",
            "canvas-place",
            "canvas-add-tab",
            "canvas-toggle",
        ],
    );
    cx.update(|cx| workspace.update(cx, |w, cx| w.open_board(&project.id, cx)));
    on_the_line(
        &mut cx,
        &[
            "sidebar-toggle",
            "board-settings",
            "board-sync",
            "canvas-toggle",
        ],
    );
    cx.update(|cx| workspace.update(cx, |w, cx| w.toggle_sidebar(cx)));
    on_the_line(&mut cx, &["sidebar-toggle", "board-sync", "canvas-toggle"]);
}

/// Home before it is set up, then with a brief and to-dos, in both
/// appearances.
#[test]
#[ignore = "requires Vulkan; writes isolated screenshots under target/home-ui-test"]
fn home_ui_preview() {
    use chrono::{Local, TimeZone as _};

    use crate::{automations::Automation, home, store};
    let output = preview_output("home-ui-test");
    let temp = tempfile::tempdir().unwrap();
    let _data = store::TestDataDir::new(temp.path().join("data"));
    let today = Local::now().date_naive();
    let at = |h: u32, m: u32| {
        Local
            .from_local_datetime(&today.and_hms_opt(h, m, 0).unwrap())
            .unwrap()
            .with_timezone(&chrono::Utc)
            .to_rfc3339()
    };
    let brief = home::parse_brief(serde_json::json!({
        "headline": "Answer Petra on the budget before the roadmap review.",
        "events": [
            { "id": "1", "title": "Daily standup", "start": at(9, 0), "end": at(9, 15) },
            { "id": "2", "title": "Q4 roadmap review", "start": at(10, 30), "end": at(11, 30),
              "people": "Petra, Martin +4", "join_url": "https://teams.microsoft.com/l/x",
              "prep": "Skim the roadmap deck Martin shared yesterday." },
            { "id": "3", "title": "Lunch", "start": at(12, 0), "end": at(13, 0) },
            { "id": "4", "title": "1:1 with Lucie", "start": at(14, 0), "end": at(14, 30),
              "location": "Room 4.02" },
            { "id": "5", "title": "Contoso security review", "start": at(15, 30), "end": at(16, 30),
              "cancelled": true },
            { "id": "6", "title": "Focus time", "start": at(17, 0), "end": at(18, 0) },
        ],
        "needs_you": [
            { "id": "m1", "source": "email", "title": "Approve the Q4 budget split",
              "from": "Petra Novák", "due": "before 10:30",
              "quote": "Can you confirm the 60/40 split so I can present it at the review?",
              "link": "https://outlook.office.com/mail/m1" },
            { "id": "m2", "source": "teams", "title": "Review the release notes",
              "from": "Martin Král", "link": "https://teams.microsoft.com/l/m2" },
            { "id": "m3", "source": "email", "title": "Return the signed DPA",
              "from": "Contoso Legal", "due": "Friday" },
        ],
        "watch": [
            { "text": "The nightly build has failed since Monday; nobody owns it.", "source": "teams" },
            { "text": "Fabrikam's invoice 2026-114 is 9 days overdue.", "source": "email" },
        ],
        "skipped": 14,
    }))
    .unwrap();
    for (appearance, mode) in [("light", ThemeMode::Light), ("dark", ThemeMode::Dark)] {
        let mut cx = preview_cx(mode);
        let (handle, workspace, ()) = cx.open_workspace_with((1440., 900.), |w, _window, cx| {
            w.active = None;
            w.settings.ui.active_board = None;
            w.settings.ui.canvas_open = false;
            w.settings.home = home::HomeSettings::default();
            w.open_home(cx);
        });
        let shot = |cx: &mut HeadlessAppContext, name: &str| {
            cx.frames(handle, 6, Duration::from_millis(100));
            cx.save_shot(handle, output.join(format!("{name}-{appearance}.png")));
        };
        shot(&mut cx, "home-setup");
        cx.update(|cx| {
            workspace.update(cx, |w, cx| {
                let now = chrono::Utc::now();
                let mut automation = Automation {
                    id: format!("home-{appearance}"),
                    name: "Home brief".into(),
                    schedule: home::SCHEDULE.into(),
                    instructions: home::INSTRUCTIONS.into(),
                    project_id: None,
                    session_id: "none".into(),
                    enabled: true,
                    created_at: now,
                    last_run_at: None,
                    next_run_at: None,
                };
                automation.reschedule(now);
                w.settings.home.automation_id = Some(automation.id.clone());
                w.automations
                    .update(cx, |a, cx| a.add(automation, cx))
                    .unwrap();
                w.home.update(cx, |h, cx| {
                    h.publish(brief.clone(), cx).unwrap();
                    for text in [
                        "Draft the Girard home page plan",
                        "Call the accountant about VAT",
                    ] {
                        h.add(text, None, cx).unwrap();
                    }
                    let source = home::TodoSource {
                        item_id: "m1".into(),
                        link: None,
                    };
                    h.add("Approve the Q4 budget split", Some(source), cx)
                        .unwrap();
                    h.add("Book flights to Lisbon", None, cx).unwrap();
                    let done = h.todos().last().unwrap().id.clone();
                    h.toggle(&done, cx).unwrap();
                });
                cx.notify();
            })
        });
        shot(&mut cx, "home-brief");
    }
}
